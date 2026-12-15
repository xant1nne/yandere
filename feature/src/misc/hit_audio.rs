// In-memory synthesized and custom WAV playback for hit/death sounds.
// Uses WinMM `PlaySoundW(SND_MEMORY | SND_ASYNC | SND_NODEFAULT)` with a
// stop-before-swap static buffer so the async audio thread never reads freed RAM.

use parking_lot::Mutex;
use std::f32::consts::TAU;
use std::path::PathBuf;

const SAMPLE_RATE: u32 = 44_100;
const SND_ASYNC: u32 = 0x0001;
const SND_NODEFAULT: u32 = 0x0002;
const SND_MEMORY: u32 = 0x0004;

#[link(name = "winmm")]
extern "system" {
    fn PlaySoundW(sound: *const u8, module: usize, flags: u32) -> i32;
}

static ACTIVE_WAV: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn encode_wav_i16(samples: &[i16]) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

fn synth_hit(kind: usize, volume: f32, headshot: bool, kill: bool) -> Vec<u8> {
    let vol = volume.clamp(0.0, 1.0);
    let pitch_mul = if headshot {
        1.14
    } else if kill {
        0.92
    } else {
        1.0
    };
    let duration_sec = match kind {
        0 => 0.085, // Metallic
        1 => 0.058, // Skeet
        2 => 0.140, // Bell
        3 => 0.072, // Bubble
        5 => 0.115, // Crystal
        6 => 0.105, // Bass
        _ => 0.065,
    };
    let count = (SAMPLE_RATE as f32 * duration_sec) as usize;
    let mut samples = Vec::with_capacity(count);
    let mut phase = 0.0f32;

    for i in 0..count {
        let t = i as f32 / SAMPLE_RATE as f32;
        let attack = (t / 0.0014).min(1.0);
        let raw = match kind {
            // 0: Metallic — crisp bright high-Q ping
            0 => {
                let env = attack * (-t * 44.0).exp();
                let f = 2350.0 * pitch_mul;
                let s = (TAU * f * t).sin() * 0.62
                    + (TAU * f * 2.02 * t).sin() * 0.28
                    + (TAU * f * 3.05 * t).sin() * 0.14;
                s * env
            }
            // 1: Skeet — snappy click transient + tight resonant tick
            1 => {
                let click_env = attack * (-t * 210.0).exp();
                let body_env = attack * (-t * 68.0).exp();
                let click =
                    (TAU * 3650.0 * pitch_mul * t).sin() * 0.55 + (TAU * 5200.0 * t).sin() * 0.30;
                let body = (TAU * 1820.0 * pitch_mul * t).sin() * 0.65
                    + (TAU * 910.0 * pitch_mul * t).sin() * 0.25;
                click * click_env + body * body_env
            }
            // 2: Bell — clean harmonic chime
            2 => {
                let env = attack * (-t * 26.0).exp();
                let f = 1760.0 * pitch_mul;
                let s = (TAU * f * t).sin() * 0.58
                    + (TAU * f * 2.0 * t).sin() * 0.26
                    + (TAU * f * 3.0 * t).sin() * 0.16;
                s * env
            }
            // 3: Bubble — upward pitch-swept water-drop pop
            3 => {
                let env = attack * (1.0 - (t / duration_sec).powf(1.6)).max(0.0);
                let freq = (480.0 + 960.0 * (t / duration_sec)) * pitch_mul;
                phase += TAU * freq / SAMPLE_RATE as f32;
                phase.sin() * env * 0.92
            }
            // 4: Crystal — layered glass transient with a clean tail.
            5 => {
                let env = attack * (-t * 34.0).exp();
                let f = 2480.0 * pitch_mul;
                ((TAU * f * t).sin() * 0.46
                    + (TAU * f * 1.51 * t).sin() * 0.32
                    + (TAU * f * 2.17 * t).sin() * 0.18)
                    * env
            }
            // 5: Bass — short low punch for kills without a muddy long tail.
            6 => {
                let env = attack * (-t * 31.0).exp();
                let sweep = (132.0 - 54.0 * (t / duration_sec).min(1.0)) * pitch_mul;
                phase += TAU * sweep / SAMPLE_RATE as f32;
                (phase.sin() * 0.86 + (TAU * 264.0 * t).sin() * 0.18) * env
            }
            _ => {
                let env = attack * (-t * 60.0).exp();
                (TAU * 2200.0 * pitch_mul * t).sin() * env
            }
        };
        let v = (raw * vol * 28000.0).clamp(-32767.0, 32767.0) as i16;
        samples.push(v);
    }

    encode_wav_i16(&samples)
}

fn load_custom_wav(name: &str, volume: f32) -> Option<Vec<u8>> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidates = [
        PathBuf::from(trimmed),
        yandere_config::storage::default_dir().join(trimmed),
        yandere_config::storage::default_dir()
            .join("sounds")
            .join(trimmed),
    ];
    let mut bytes = None;
    for path in candidates {
        if let Ok(data) = std::fs::read(&path) {
            if data.len() > 44 && &data[0..4] == b"RIFF" && &data[8..12] == b"WAVE" {
                bytes = Some(data);
                break;
            }
        }
    }
    let mut wav = bytes?;
    let vol = volume.clamp(0.0, 1.0);
    if (vol - 1.0).abs() > 0.01 && wav.len() >= 44 {
        let bits = u16::from_le_bytes([wav[34], wav[35]]);
        let fmt = u16::from_le_bytes([wav[20], wav[21]]);
        if fmt == 1 && bits == 16 {
            // Find "data" chunk and scale 16-bit PCM samples cleanly.
            let mut pos = 12usize;
            while pos + 8 <= wav.len() {
                let chunk_id = &wav[pos..pos + 4];
                let chunk_len =
                    u32::from_le_bytes([wav[pos + 4], wav[pos + 5], wav[pos + 6], wav[pos + 7]])
                        as usize;
                let data_start = pos + 8;
                let data_end = data_start.saturating_add(chunk_len).min(wav.len());
                if chunk_id == b"data" {
                    let mut i = data_start;
                    while i + 1 < data_end {
                        let s = i16::from_le_bytes([wav[i], wav[i + 1]]);
                        let scaled = (s as f32 * vol).clamp(-32768.0, 32767.0) as i16;
                        let le = scaled.to_le_bytes();
                        wav[i] = le[0];
                        wav[i + 1] = le[1];
                        i += 2;
                    }
                    break;
                }
                pos = data_end + (chunk_len & 1);
            }
        }
    }
    Some(wav)
}

pub fn play_hit(kind: usize, volume_pct: f32, custom_file: &str, headshot: bool, kill: bool) {
    let vol = (volume_pct / 100.0).clamp(0.0, 1.0);
    if vol <= 0.001 {
        return;
    }
    let wav = if kind == 4 {
        load_custom_wav(custom_file, vol).unwrap_or_else(|| synth_hit(1, vol, headshot, kill))
    } else {
        synth_hit(kind, vol, headshot, kill)
    };
    let mut guard = ACTIVE_WAV.lock();
    unsafe {
        // Stop any active async playback before replacing the backing buffer.
        PlaySoundW(std::ptr::null(), 0, 0);
        *guard = wav;
        PlaySoundW(guard.as_ptr(), 0, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesized_wavs_have_valid_riff_headers() {
        for kind in 0..7 {
            let wav = synth_hit(kind, 0.5, false, false);
            assert!(wav.len() > 44);
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(&wav[36..40], b"data");
        }
    }
}
