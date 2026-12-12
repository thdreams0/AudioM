//! Mixing engine: no hardware access, so it can be tested.
use std::collections::VecDeque;
use std::sync::Arc;

use crate::eq::Equalizer;

pub const RATE: u32 = 48_000;
/// 10 ms at 48 kHz.
pub const BLOCK: usize = 480;
/// Audio buffered before playback starts.
const TARGET: usize = BLOCK * 3;
/// Above this, old audio is dropped so the delay cannot grow.
const MAX_FILL: usize = BLOCK * 15;

/// Inputs backed by a device: mic, PC audio, aux.
pub const DEVICE_INPUTS: usize = 3;
/// Device inputs plus the soundboard.
pub const INPUTS: usize = 4;
pub const OUTPUTS: usize = 2;
pub const MIC: usize = 0;
pub const PC: usize = 1;
#[allow(dead_code)] // used by tests
pub const AUX: usize = 2;
pub const SOUNDBOARD: usize = 3;
pub const MONITOR: usize = 0;
pub const VIRTUAL_MIC: usize = 1;

/// Fader range. The bottom of the fader is silence.
pub const MIN_DB: f32 = -60.0;
pub const MAX_DB: f32 = 12.0;

pub type Frame = [f32; 2];
pub type Routes = [[bool; OUTPUTS]; INPUTS];

pub fn db_to_gain(db: f32) -> f32 {
    if db <= MIN_DB { 0.0 } else { 10f32.powf(db / 20.0) }
}

/// Peak level in dBFS, never below `MIN_DB`.
pub fn gain_to_db(gain: f32) -> f32 {
    (20.0 * gain.max(1e-6).log10()).max(MIN_DB)
}

/// Limiter: leaves the signal untouched up to 0.9 and keeps the rest below 1.0.
pub fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = 0.9;
    const ROOM: f32 = 1.0 - KNEE;
    if x.abs() <= KNEE {
        x
    } else {
        x.signum() * (KNEE + ROOM * ((x.abs() - KNEE) / ROOM).tanh())
    }
}

/// Stateful linear resampler, to mix 44.1 and 48 kHz sources.
pub struct Resampler {
    step: f64,
    pos: f64,
    pending: Vec<Frame>,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Self { step: from as f64 / to as f64, pos: 0.0, pending: Vec::new() }
    }

    pub fn process(&mut self, input: &[Frame], out: &mut Vec<Frame>) {
        if self.step == 1.0 {
            out.extend_from_slice(input);
            return;
        }
        self.pending.extend_from_slice(input);
        while self.pos + 1.0 < self.pending.len() as f64 {
            let i = self.pos as usize;
            let t = (self.pos - i as f64) as f32;
            let (a, b) = (self.pending[i], self.pending[i + 1]);
            out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            self.pos += self.step;
        }
        let used = (self.pos as usize).min(self.pending.len().saturating_sub(1));
        self.pending.drain(..used);
        self.pos -= used as f64;
    }
}

/// Queue between the clock of an input device and that of an output device.
#[derive(Default)]
struct Ring {
    data: VecDeque<Frame>,
    primed: bool,
}

impl Ring {
    fn clear(&mut self) {
        self.data.clear();
        self.primed = false;
    }

    fn write(&mut self, block: impl Iterator<Item = Frame>) {
        self.data.extend(block);
        if self.data.len() > MAX_FILL {
            self.data.drain(..self.data.len() - TARGET);
        }
    }

    /// Adds up to `mix.len()` frames into the mix.
    fn read_into(&mut self, mix: &mut [Frame]) {
        if !self.primed {
            if self.data.len() < mix.len().max(TARGET).min(MAX_FILL) {
                return;
            }
            self.primed = true;
        }
        let take = mix.len().min(self.data.len());
        for (m, f) in mix.iter_mut().zip(self.data.drain(..take)) {
            m[0] += f[0];
            m[1] += f[1];
        }
        if take < mix.len() {
            self.primed = false; // ran dry: buffer again
        }
    }
}

/// Gain, mute, balance and peak meter of a channel.
#[derive(Clone, Copy)]
pub struct Strip {
    pub gain_db: f32,
    pub muted: bool,
    /// Balance: -1 is left only, +1 is right only, 0 keeps both sides.
    pub pan: f32,
    level: f32,
}

impl Default for Strip {
    fn default() -> Self {
        Self { gain_db: 0.0, muted: false, pan: 0.0, level: 0.0 }
    }
}

impl Strip {
    fn gain(&self) -> f32 {
        if self.muted { 0.0 } else { db_to_gain(self.gain_db) }
    }

    /// (left, right) volume of the balance control. The centre leaves both sides at 1.0.
    fn balance(&self) -> (f32, f32) {
        let pan = self.pan.clamp(-1.0, 1.0);
        (if pan > 0.0 { 1.0 - pan } else { 1.0 }, if pan < 0.0 { 1.0 + pan } else { 1.0 })
    }

    fn measure(&mut self, value: f32) {
        self.level = self.level.max(value.abs());
    }

    pub fn take_level(&mut self) -> f32 {
        std::mem::take(&mut self.level)
    }
}

/// A soundboard clip that is playing. Each output reads it at its own pace.
struct Voice {
    id: String,
    frames: Arc<Vec<Frame>>,
    pos: [usize; OUTPUTS],
    /// A test tone goes to its bus directly, ignoring routing and the soundboard fader.
    test: bool,
}

#[derive(Default)]
pub struct Mixer {
    voices: Vec<Voice>,
    /// Which outputs have a running device.
    active: [bool; OUTPUTS],
    pub inputs: [Strip; INPUTS],
    pub outputs: [Strip; OUTPUTS],
    /// One EQ per input and per output, so each bus keeps its own filter state.
    pub eq: [[Equalizer; OUTPUTS]; INPUTS],
    routes: Routes,
    /// Routes that would create an endless echo.
    blocked: Routes,
    /// Channels the user wants to hear alone.
    solo: [bool; INPUTS],
    rings: [[Ring; OUTPUTS]; INPUTS],
    /// Work space for one block, reused so the audio thread does not allocate.
    scratch: Vec<Frame>,
}

/// Is input `i` heard on output `o`? Solo silences the other inputs.
fn audible(routes: Routes, blocked: Routes, solo: [bool; INPUTS], i: usize, o: usize) -> bool {
    let soloing = solo.iter().any(|&s| s);
    routes[i][o] && !blocked[i][o] && (!soloing || solo[i])
}

impl Mixer {
    pub fn set_routes(&mut self, routes: Routes, blocked: Routes) {
        for i in 0..INPUTS {
            for o in 0..OUTPUTS {
                if audible(routes, blocked, self.solo, i, o) != self.is_routed(i, o) {
                    self.rings[i][o].clear();
                }
            }
        }
        self.routes = routes;
        self.blocked = blocked;
    }

    /// Solo: while any input is soloed, the other inputs are silent.
    pub fn set_solo(&mut self, solo: [bool; INPUTS]) {
        if solo == self.solo {
            return;
        }
        for i in 0..INPUTS {
            for o in 0..OUTPUTS {
                if audible(self.routes, self.blocked, solo, i, o) != self.is_routed(i, o) {
                    self.rings[i][o].clear();
                }
            }
        }
        self.solo = solo;
    }

    fn is_routed(&self, i: usize, o: usize) -> bool {
        audible(self.routes, self.blocked, self.solo, i, o)
    }

    pub fn set_active(&mut self, active: [bool; OUTPUTS]) {
        self.active = active;
        self.drop_finished();
    }

    fn drop_finished(&mut self) {
        let active = self.active;
        self.voices.retain(|v| (0..OUTPUTS).any(|o| active[o] && v.pos[o] < v.frames.len()));
    }

    /// Starts a clip from the beginning. Does nothing without a running output.
    pub fn play(&mut self, id: &str, frames: Arc<Vec<Frame>>) {
        self.stop(id);
        self.voices.push(Voice { id: id.to_string(), frames, pos: [0; OUTPUTS], test: false });
        self.drop_finished();
    }

    /// One second of 440 Hz straight into one bus, to check that its device works.
    pub fn play_test(&mut self, output: usize) {
        let step = std::f32::consts::TAU * 440.0 / RATE as f32;
        let frames: Vec<Frame> =
            (0..RATE).map(|n| [0.25 * (n as f32 * step).sin(); 2]).collect();
        let mut pos = [frames.len(); OUTPUTS];
        pos[output] = 0;
        let id = format!("test tone {output}");
        self.stop(&id);
        self.voices.push(Voice { id, frames: Arc::new(frames), pos, test: true });
        self.drop_finished();
    }

    pub fn stop(&mut self, id: &str) {
        self.voices.retain(|v| v.id != id);
    }

    pub fn stop_all(&mut self) {
        self.voices.clear();
    }

    pub fn is_playing(&self, id: &str) -> bool {
        self.voices.iter().any(|v| v.id == id)
    }

    fn mix_voices(&mut self, output: usize, mix: &mut [Frame]) {
        let strip = self.inputs[SOUNDBOARD];
        let routed = self.is_routed(SOUNDBOARD, output);
        let (gain, (left, right)) = (strip.gain(), strip.balance());
        let (scratch, meter) = (&mut self.scratch, &mut self.inputs[SOUNDBOARD]);
        scratch.clear();
        scratch.resize(mix.len(), [0.0; 2]);
        for voice in &mut self.voices {
            let start = voice.pos[output];
            let rest = &voice.frames[start..];
            let take = mix.len().min(rest.len());
            if voice.test {
                // a test tone goes straight to its bus, with no fader, balance or EQ
                for (m, f) in mix.iter_mut().zip(rest) {
                    m[0] += f[0];
                    m[1] += f[1];
                }
            } else {
                for f in &rest[..take] {
                    meter.measure(f[0] * gain);
                    meter.measure(f[1] * gain);
                }
                for (s, f) in scratch.iter_mut().zip(rest) {
                    s[0] += f[0] * gain * left;
                    s[1] += f[1] * gain * right;
                }
            }
            // advance even when not routed, so the clip still finishes
            voice.pos[output] = start + take;
        }
        if routed {
            let eq = &mut self.eq[SOUNDBOARD][output];
            for f in scratch.iter_mut() {
                eq.process(f);
            }
            for (m, f) in mix.iter_mut().zip(scratch.iter()) {
                m[0] += f[0];
                m[1] += f[1];
            }
        }
        self.drop_finished();
    }

    pub fn push(&mut self, input: usize, block: &[Frame]) {
        let strip = self.inputs[input];
        let (gain, (left, right)) = (strip.gain(), strip.balance());
        for f in block {
            self.inputs[input].measure(f[0] * gain);
            self.inputs[input].measure(f[1] * gain);
        }
        for o in 0..OUTPUTS {
            if self.is_routed(input, o) {
                self.rings[input][o]
                    .write(block.iter().map(|f| [f[0] * gain * left, f[1] * gain * right]));
            }
        }
    }

    pub fn pull(&mut self, output: usize, mix: &mut [Frame]) {
        mix.fill([0.0; 2]);
        for i in 0..INPUTS {
            if !self.is_routed(i, output) {
                continue;
            }
            self.scratch.clear();
            self.scratch.resize(mix.len(), [0.0; 2]);
            self.rings[i][output].read_into(&mut self.scratch);
            let eq = &mut self.eq[i][output];
            for f in self.scratch.iter_mut() {
                eq.process(f);
            }
            for (m, f) in mix.iter_mut().zip(self.scratch.iter()) {
                m[0] += f[0];
                m[1] += f[1];
            }
        }
        self.mix_voices(output, mix);
        let gain = self.outputs[output].gain();
        for f in mix.iter_mut() {
            for s in f.iter_mut() {
                *s = soft_limit(*s * gain);
                self.outputs[output].measure(*s);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routed(i: usize, o: usize) -> Routes {
        let mut r = Routes::default();
        r[i][o] = true;
        r
    }

    fn feed(m: &mut Mixer, input: usize, value: f32) {
        for _ in 0..5 {
            m.push(input, &[[value; 2]; BLOCK]);
        }
    }

    fn pull(m: &mut Mixer, output: usize) -> Frame {
        let mut mix = [[0.0; 2]; BLOCK];
        m.pull(output, &mut mix);
        mix[BLOCK - 1]
    }

    #[test]
    fn audio_goes_only_where_routed() {
        let mut m = Mixer::default();
        m.set_routes(routed(MIC, VIRTUAL_MIC), Routes::default());
        feed(&mut m, MIC, 0.5);
        assert_eq!(pull(&mut m, VIRTUAL_MIC), [0.5; 2]);
        assert_eq!(pull(&mut m, MONITOR), [0.0; 2]);
    }

    #[test]
    fn volume_mute_and_meter() {
        let mut m = Mixer::default();
        m.set_routes(routed(MIC, MONITOR), Routes::default());
        m.inputs[MIC].gain_db = -20.0;
        feed(&mut m, MIC, 0.8);
        assert!((pull(&mut m, MONITOR)[0] - 0.08).abs() < 1e-6);
        assert!((m.inputs[MIC].take_level() - 0.08).abs() < 1e-6);
        assert_eq!(m.inputs[MIC].take_level(), 0.0);
        m.outputs[MONITOR].muted = true;
        assert_eq!(pull(&mut m, MONITOR), [0.0; 2]);
    }

    #[test]
    fn inputs_are_summed_and_never_clip() {
        let mut m = Mixer::default();
        let mut r = routed(MIC, MONITOR);
        r[PC][MONITOR] = true;
        m.set_routes(r, Routes::default());
        feed(&mut m, MIC, 0.9);
        feed(&mut m, PC, 0.9);
        let out = pull(&mut m, MONITOR)[0];
        assert!(out > 0.9 && out <= 1.0, "{out}");
    }

    #[test]
    fn blocked_route_is_silent() {
        let mut m = Mixer::default();
        m.set_routes(routed(PC, MONITOR), routed(PC, MONITOR));
        feed(&mut m, PC, 0.5);
        assert_eq!(pull(&mut m, MONITOR), [0.0; 2]);
    }

    #[test]
    fn decibels() {
        assert_eq!(db_to_gain(0.0), 1.0);
        assert_eq!(db_to_gain(MIN_DB), 0.0);
        assert!((db_to_gain(-6.0) - 0.501).abs() < 0.001);
        assert!((gain_to_db(0.5) + 6.02).abs() < 0.01);
        assert_eq!(gain_to_db(0.0), MIN_DB);
    }

    fn clip(blocks: usize) -> Arc<Vec<Frame>> {
        Arc::new(vec![[0.5; 2]; BLOCK * blocks])
    }

    #[test]
    fn soundboard_reaches_both_outputs_then_ends() {
        let mut m = Mixer::default();
        let mut r = routed(SOUNDBOARD, VIRTUAL_MIC);
        r[SOUNDBOARD][MONITOR] = true;
        m.set_routes(r, Routes::default());
        m.set_active([true; 2]);
        m.play("a", clip(2));
        for _ in 0..2 {
            assert_eq!(pull(&mut m, MONITOR), [0.5; 2]);
            assert!(m.is_playing("a"));
            assert_eq!(pull(&mut m, VIRTUAL_MIC), [0.5; 2]);
        }
        assert!(!m.is_playing("a"));
    }

    #[test]
    fn test_tone_reaches_only_its_bus_without_any_routing() {
        let mut m = Mixer::default();
        m.set_active([true; 2]);
        m.play_test(VIRTUAL_MIC);
        let mut a = [[0.0; 2]; BLOCK];
        let mut b = [[0.0; 2]; BLOCK];
        m.pull(MONITOR, &mut a);
        m.pull(VIRTUAL_MIC, &mut b);
        assert!(a.iter().all(|f| f[0] == 0.0));
        assert!(b.iter().any(|f| f[0].abs() > 0.2));
    }

    #[test]
    fn soundboard_does_not_get_stuck() {
        let mut m = Mixer::default();
        m.play("no output", clip(1));
        assert!(!m.is_playing("no output"));
        m.set_active([true, false]);
        m.play("not routed", clip(1));
        assert_eq!(pull(&mut m, MONITOR), [0.0; 2]);
        assert!(!m.is_playing("not routed"));
        m.play("stopped", clip(5));
        m.stop_all();
        assert!(!m.is_playing("stopped"));
    }

    #[test]
    fn balance_moves_the_sound_to_one_side() {
        let mut left = Mixer::default();
        left.set_routes(routed(MIC, MONITOR), Routes::default());
        left.inputs[MIC].pan = -1.0; // hard left
        feed(&mut left, MIC, 0.5);
        assert_eq!(pull(&mut left, MONITOR), [0.5, 0.0]);

        let mut leaning = Mixer::default();
        leaning.set_routes(routed(MIC, MONITOR), Routes::default());
        leaning.inputs[MIC].pan = 0.5;
        feed(&mut leaning, MIC, 0.5);
        let out = pull(&mut leaning, MONITOR);
        assert!((out[0] - 0.25).abs() < 1e-6 && (out[1] - 0.5).abs() < 1e-6, "{out:?}");
    }

    #[test]
    fn solo_silences_the_other_inputs() {
        let mut m = Mixer::default();
        let mut r = routed(MIC, MONITOR);
        r[PC][MONITOR] = true;
        m.set_routes(r, Routes::default());
        m.set_solo([false, true, false, false]);
        feed(&mut m, MIC, 0.5);
        feed(&mut m, PC, 0.5);
        assert_eq!(pull(&mut m, MONITOR), [0.5; 2]);
        m.set_solo([false; INPUTS]);
        feed(&mut m, MIC, 0.5);
        feed(&mut m, PC, 0.5);
        assert!(pull(&mut m, MONITOR)[0] > 0.9);
    }

    #[test]
    fn delay_stays_bounded() {
        let mut r = Ring::default();
        for _ in 0..1000 {
            r.write([[0.1; 2]; BLOCK].into_iter());
            assert!(r.data.len() <= MAX_FILL);
        }
    }

    #[test]
    fn resampler_keeps_the_right_length_and_value() {
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (96_000, 48_000)] {
            let mut r = Resampler::new(from, to);
            let mut out = Vec::new();
            for _ in 0..100 {
                r.process(&vec![[0.25; 2]; from as usize / 100], &mut out);
            }
            assert!((out.len() as i64 - to as i64).abs() <= 2, "{from}->{to}: {}", out.len());
            assert!(out.iter().all(|f| (f[0] - 0.25).abs() < 1e-6));
        }
    }
}
