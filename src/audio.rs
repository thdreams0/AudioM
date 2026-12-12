//! Windows audio (WASAPI) through cpal.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, StreamConfig};

use crate::engine::{Frame, Mixer, Resampler, BLOCK, RATE};

#[derive(Clone)]
pub struct Device {
    pub name: String,
    /// Captures everything that plays on an output device.
    pub loopback: bool,
    pub default: bool,
    handle: cpal::Device,
}

impl Device {
    /// Identifier stored in the settings.
    pub fn key(&self) -> String {
        if self.loopback { format!("loop:{}", self.name) } else { self.name.clone() }
    }

    pub fn label(&self) -> String {
        if self.loopback { format!("Loopback: {}", self.name) } else { self.name.clone() }
    }
}

/// Returns (inputs, outputs).
pub fn devices() -> (Vec<Device>, Vec<Device>) {
    let host = cpal::default_host();
    let default_in = host.default_input_device().and_then(|d| d.name().ok());
    let default_out = host.default_output_device().and_then(|d| d.name().ok());
    let collect = |list: Vec<cpal::Device>, default: &Option<String>, loopback: bool| {
        list.into_iter()
            .filter_map(|handle| {
                let name = handle.name().ok()?;
                let is_default = default.as_ref() == Some(&name);
                Some(Device { name, loopback, default: is_default, handle })
            })
            .collect::<Vec<_>>()
    };
    let list_in = || host.input_devices().map(|d| d.collect()).unwrap_or_default();
    let list_out = || host.output_devices().map(|d| d.collect()).unwrap_or_default();

    let mut inputs = collect(list_in(), &default_in, false);
    let outputs = collect(list_out(), &default_out, false);
    if cfg!(windows) {
        // in WASAPI, opening an output as an input records what plays there
        inputs.extend(collect(list_out(), &default_out, true));
    }
    (inputs, outputs)
}

/// What the audio thread reports back.
#[derive(Default)]
struct Health {
    callbacks: AtomicU64,
    error: Mutex<Option<String>>,
}

impl Health {
    fn tick(&self) {
        self.callbacks.fetch_add(1, Ordering::Relaxed);
    }

    fn fail(&self, error: cpal::StreamError) {
        if let Ok(mut e) = self.error.lock() {
            *e = Some(error.to_string());
        }
    }
}

pub struct Running {
    _stream: cpal::Stream,
    health: Arc<Health>,
    /// Such as "48000 Hz, 2 ch, f32".
    pub format: String,
}

impl Running {
    pub fn alive(&self) -> bool {
        self.error().is_none()
    }

    pub fn error(&self) -> Option<String> {
        self.health.error.lock().ok().and_then(|e| e.clone())
    }

    /// How many times Windows has asked for (or delivered) audio.
    pub fn callbacks(&self) -> u64 {
        self.health.callbacks.load(Ordering::Relaxed)
    }
}

/// Opens an input (`is_input`) or output and connects it to mixer channel `index`.
pub fn start(
    mixer: &Arc<Mutex<Mixer>>,
    device: &Device,
    is_input: bool,
    index: usize,
) -> Result<Running, String> {
    let supported = if is_input && !device.loopback {
        device.handle.default_input_config()
    } else {
        device.handle.default_output_config()
    }
    .map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let description =
        format!("{} Hz, {} ch, {format}", config.sample_rate.0, config.channels);
    let health = Arc::new(Health::default());

    macro_rules! open {
        ($t:ty) => {
            if is_input {
                input::<$t>(&device.handle, &config, mixer.clone(), index, health.clone())
            } else {
                output::<$t>(&device.handle, &config, mixer.clone(), index, health.clone())
            }
        };
    }
    let stream = match format {
        SampleFormat::F32 => open!(f32),
        SampleFormat::I16 => open!(i16),
        SampleFormat::U16 => open!(u16),
        SampleFormat::I32 => open!(i32),
        other => return Err(format!("unsupported sample format: {other}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(Running { _stream: stream, health, format: description })
}

fn input<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    mixer: Arc<Mutex<Mixer>>,
    index: usize,
    health: Arc<Health>,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let mut resampler = Resampler::new(config.sample_rate.0, RATE);
    let (mut raw, mut out) = (Vec::<Frame>::new(), Vec::<Frame>::new());
    let errors = health.clone();
    device.build_input_stream(
        config,
        move |data: &[T], _: &_| {
            health.tick();
            raw.clear();
            // mono is duplicated; surround keeps only the front pair
            raw.extend(data.chunks_exact(channels).map(|c| {
                let left = f32::from_sample(c[0]);
                [left, c.get(1).map_or(left, |&s| f32::from_sample(s))]
            }));
            out.clear();
            resampler.process(&raw, &mut out);
            if let Ok(mut m) = mixer.lock() {
                m.push(index, &out);
            }
        },
        move |e| errors.fail(e),
        None,
    )
}

fn output<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    mixer: Arc<Mutex<Mixer>>,
    index: usize,
    health: Arc<Health>,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    let mut resampler = Resampler::new(RATE, config.sample_rate.0);
    let mut queue = VecDeque::<Frame>::new();
    let mut out = Vec::<Frame>::new();
    let errors = health.clone();
    device.build_output_stream(
        config,
        move |data: &mut [T], _: &_| {
            health.tick();
            let frames = data.len() / channels;
            while queue.len() < frames {
                let mut mix = [[0.0; 2]; BLOCK];
                if let Ok(mut m) = mixer.lock() {
                    m.pull(index, &mut mix);
                }
                out.clear();
                resampler.process(&mix, &mut out);
                queue.extend(out.iter().copied());
            }
            for (chunk, f) in data.chunks_exact_mut(channels).zip(queue.drain(..frames)) {
                for (c, sample) in chunk.iter_mut().enumerate() {
                    let value = match (channels, c) {
                        (1, _) => (f[0] + f[1]) / 2.0,
                        (_, 0 | 1) => f[c],
                        _ => 0.0,
                    };
                    *sample = T::from_sample(value);
                }
            }
        },
        move |e| errors.fail(e),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Manual check of the real output path. With ALSA, point the default device
    /// at a file and inspect it: cargo test -- --ignored writes_to_default_output
    #[test]
    #[ignore]
    fn writes_to_default_output() {
        let (_, outputs) = devices();
        let device = outputs.iter().find(|d| d.name == "default").expect("default output");
        let mixer: Arc<Mutex<Mixer>> = Arc::default();
        let running = start(&mixer, device, false, 0).unwrap();
        {
            let mut m = mixer.lock().unwrap();
            m.set_active([true, false]);
            m.play_test(0);
        }
        std::thread::sleep(std::time::Duration::from_millis(600));
        println!("{} callbacks={}", running.format, running.callbacks());
        assert!(running.callbacks() > 0 && running.alive());
    }
}
