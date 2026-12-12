//! Decodes an audio (or video) file into 48 kHz stereo for the soundboard.
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSourceStream;

use crate::engine::{Frame, Resampler, RATE};

/// Shown in the file dialog. MP2 and the last row need FFmpeg.
#[cfg_attr(not(windows), allow(dead_code))] // the file dialog is Windows-only
pub const EXTENSIONS: [&str; 24] = [
    "mp3", "mp2", "mp1", "wav", "aif", "aiff", "caf", "flac", "ogg", "oga", "opus", "m4a", "m4b",
    "aac", "mp4", "m4v", "mov", "mkv", "mka", "webm", //
    "wma", "avi", "amr", "ac3",
];
/// Clips live in memory, so very long files are cut.
const MAX_SECONDS: usize = 600;
const MAX_FRAMES: usize = RATE as usize * MAX_SECONDS;

pub fn decode(path: &Path) -> Result<Vec<Frame>, String> {
    decode_built_in(path).or_else(|built_in| match ffmpeg() {
        Some(program) => decode_ffmpeg(&program, path),
        None => Err(format!(
            "Cannot open this file ({built_in}). Install FFmpeg for more formats: \
             winget install ffmpeg, then restart audioM."
        )),
    })
}

fn decode_built_in(path: &Path) -> Result<Vec<Frame>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, stream, Default::default(), Default::default())
        .map_err(|e| e.to_string())?;

    let mut codecs = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut codecs);
    codecs.register_audio_decoder::<symphonia_opus::OpusDecoder>();
    // videos hold several tracks: take the first audio one that can be decoded
    let (id, mut decoder) = format
        .tracks()
        .iter()
        .find_map(|track| {
            let params = track.codec_params.as_ref()?.audio()?;
            let decoder = codecs.make_audio_decoder(params, &AudioDecoderOptions::default()).ok()?;
            Some((track.id, decoder))
        })
        .ok_or("no supported audio track")?;

    let mut resampler: Option<Resampler> = None;
    let mut out = Vec::new();
    let mut block = Vec::new();
    let mut samples = Vec::<f32>::new();
    while out.len() < MAX_FRAMES {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e.to_string()),
        };
        if packet.track_id != id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
            Ok(audio) => audio,
            Err(Error::DecodeError(_)) => continue, // skip a damaged packet
            Err(e) => return Err(e.to_string()),
        };
        let rate = audio.spec().rate();
        let channels = audio.spec().channels().count().max(1);
        audio.copy_to_vec_interleaved(&mut samples);
        block.clear();
        block.extend(samples.chunks_exact(channels).map(|c| [c[0], *c.get(1).unwrap_or(&c[0])]));
        resampler.get_or_insert_with(|| Resampler::new(rate, RATE)).process(&block, &mut out);
    }
    out.truncate(MAX_FRAMES);
    if out.is_empty() {
        return Err("no audio in this file".to_string());
    }
    Ok(out)
}

/// FFmpeg next to the app or on the PATH, if the user has it.
fn ffmpeg() -> Option<PathBuf> {
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let beside = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join(name)));
    let path = std::env::var_os("PATH").unwrap_or_default();
    beside
        .into_iter()
        .chain(std::env::split_paths(&path).map(|dir| dir.join(name)))
        .find(|p| p.is_file())
}

fn decode_ffmpeg(program: &Path, file: &Path) -> Result<Vec<Frame>, String> {
    let mut command = Command::new(program);
    command
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(file)
        .args(["-vn", "-ac", "2", "-ar", &RATE.to_string(), "-t", &MAX_SECONDS.to_string()])
        .args(["-f", "f32le", "-"]);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // no console
    let output = command.output().map_err(|e| e.to_string())?;
    let out: Vec<Frame> = output
        .stdout
        .chunks_exact(8)
        .map(|b| {
            let sample = |i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
            [sample(0), sample(4)]
        })
        .collect();
    if !output.status.success() || out.is_empty() {
        return Err(format!("FFmpeg: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 0.1 s of 16-bit mono at 24 kHz.
    fn wav() -> Vec<u8> {
        let data: Vec<u8> = std::iter::repeat(8192i16.to_le_bytes()).take(2400).flatten().collect();
        let mut w = b"RIFF".to_vec();
        w.extend((36 + data.len() as u32).to_le_bytes());
        w.extend(b"WAVEfmt ");
        w.extend(16u32.to_le_bytes());
        w.extend([1u16, 1].iter().flat_map(|v| v.to_le_bytes()));
        w.extend([24_000u32, 48_000].iter().flat_map(|v| v.to_le_bytes()));
        w.extend([2u16, 16].iter().flat_map(|v| v.to_le_bytes()));
        w.extend(b"data");
        w.extend((data.len() as u32).to_le_bytes());
        w.extend(data);
        w
    }

    #[test]
    fn decodes_to_48k_stereo() {
        let path = std::env::temp_dir().join(format!("audiom-test-{}.wav", std::process::id()));
        std::fs::write(&path, wav()).unwrap();
        let out = decode_built_in(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!((out.len() as i64 - 4800).abs() <= 2, "{}", out.len());
        assert!(out.iter().all(|f| (f[0] - 0.25).abs() < 1e-3 && f[0] == f[1]));
    }

    #[test]
    fn rejects_non_audio() {
        assert!(decode_built_in(Path::new("Cargo.toml")).is_err());
    }

    /// Manual check for real files, each 1 s long:
    /// SOUNDS=a.mp3:b.mp4 cargo test -- --ignored --nocapture decodes_files_from_env
    #[test]
    #[ignore]
    fn decodes_files_from_env() {
        let mut bad = Vec::new();
        for path in std::env::var("SOUNDS").unwrap().split(':') {
            let path = Path::new(path);
            let (how, result) = match decode_built_in(path) {
                Ok(out) => ("built-in", Ok(out)),
                Err(_) => ("ffmpeg", decode(path)),
            };
            let seconds = result.as_ref().map(|out| out.len() as f32 / RATE as f32);
            let peak = result
                .as_ref()
                .map(|out| out.iter().fold(0.0f32, |p, f| p.max(f[0].abs())));
            println!("{}: {how} {seconds:?} peak {peak:?}", path.display());
            if !seconds.is_ok_and(|s| (s - 1.0).abs() < 0.15) || !peak.is_ok_and(|p| p > 0.05) {
                bad.push(path.to_path_buf());
            }
        }
        assert!(bad.is_empty(), "{bad:?}");
    }
}
