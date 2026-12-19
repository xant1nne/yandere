// In-memory synthesized and custom WAV playback for hit/death sounds.
// Uses WinMM `PlaySoundW(SND_MEMORY | SND_ASYNC | SND_NODEFAULT)` with a
// stop-before-swap static buffer so the async audio thread never reads freed RAM.

use parking_lot::Mutex;
use std::f32::consts::TAU;
use std::path::PathBuf;

const SAMPLE_RATE: u32 = 44_100;
const ATTACK_SECONDS: f32 = 0.0014;
const RELEASE_SECONDS: f32 = 0.006;
const MAX_CUSTOM_WAV_BYTES: u64 = 8 * 1024 * 1024;
const SOUND_VARIANTS: usize = 7 * 4;
const HEADSHOT_ACCENT_HZ: f32 = 3520.0;
const KILL_CHIME_HZ: f32 = 880.0;
const SND_ASYNC: u32 = 0x0001;
const SND_NODEFAULT: u32 = 0x0002;
const SND_MEMORY: u32 = 0x0004;

#[link(name = "winmm")]
extern "system" {
    fn PlaySoundW(sound: *const u8, module: usize, flags: u32) -> i32;
}

static ACTIVE_WAV: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static SYNTH_CACHE: Mutex<[Option<Vec<u8>>; SOUND_VARIANTS]> =
    Mutex::new([const { None }; SOUND_VARIANTS]);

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
    let vol = if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.0
    };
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
        let attack = (t / ATTACK_SECONDS).min(1.0);
        let mut raw = match kind {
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
        if kill {
            raw += ((TAU * KILL_CHIME_HZ * t).sin() * 0.16
                + (TAU * KILL_CHIME_HZ * 1.5 * t).sin() * 0.10)
                * attack
                * (-t * 36.0).exp();
        }
        if headshot {
            raw += (TAU * HEADSHOT_ACCENT_HZ * t).sin() * 0.14 * attack * (-t * 95.0).exp();
        }
        // Mild soft limiting avoids harsh clipping when confirmation layers overlap.
        raw /= 1.0 + raw.abs() * 0.15;
        let release = ((count - 1 - i) as f32 / (SAMPLE_RATE as f32 * RELEASE_SECONDS)).min(1.0);
        let v = (raw * vol * release * 28000.0).clamp(-32767.0, 32767.0) as i16;
        samples.push(v);
    }

    encode_wav_i16(&samples)
}

fn cached_hit(kind: usize, volume: f32, headshot: bool, kill: bool) -> Vec<u8> {
    let kind = kind.min(6);
    let key = kind * 4 + usize::from(headshot) * 2 + usize::from(kill);
    let mut cache = SYNTH_CACHE.lock();
    let mut wav = cache[key]
        .get_or_insert_with(|| synth_hit(kind, 1.0, headshot, kill))
        .clone();
    drop(cache);
    let _ = scale_pcm_wav(&mut wav, volume);
    wav
}

// RIFF chunks may include metadata before fmt/data and odd-byte padding.
// Validate the entire layout before changing samples, rather than assuming
// the common 44-byte header also describes arbitrary user WAVs.
fn scale_pcm_wav(wav: &mut [u8], volume: f32) -> Option<()> {
    if wav.len() < 12 || &wav[..4] != b"RIFF" || &wav[8..12] != b"WAVE" || !volume.is_finite() {
        return None;
    }
    let limit = (u32::from_le_bytes(wav[4..8].try_into().ok()?) as usize).checked_add(8)?;
    if limit > wav.len() || limit < 12 {
        return None;
    }
    let mut pos = 12usize;
    let mut pcm16 = false;
    let mut has_format = false;
    let mut has_data = false;
    while pos < limit {
        let start = pos.checked_add(8)?;
        if start > limit {
            return None;
        }
        let size = u32::from_le_bytes(wav[pos + 4..start].try_into().ok()?) as usize;
        let end = start.checked_add(size)?;
        if end > limit {
            return None;
        }
        if &wav[pos..pos + 4] == b"fmt " {
            if size < 16 {
                return None;
            }
            pcm16 = u16::from_le_bytes(wav[start..start + 2].try_into().ok()?) == 1
                && u16::from_le_bytes(wav[start + 14..start + 16].try_into().ok()?) == 16;
            has_format = true;
        } else if &wav[pos..pos + 4] == b"data" {
            if !size.is_multiple_of(2) {
                return None;
            }
            has_data = true;
        }
        pos = end.checked_add(size & 1)?;
        if pos > limit {
            return None;
        }
    }
    let gain = volume.clamp(0.0, 1.0);
    if !has_format || !has_data {
        return None;
    }
    if !pcm16 {
        return (gain == 1.0).then_some(());
    }
    pos = 12;
    while pos < limit {
        let size = u32::from_le_bytes(wav[pos + 4..pos + 8].try_into().ok()?) as usize;
        let start = pos + 8;
        let end = start + size;
        if &wav[pos..pos + 4] == b"data" {
            for sample in wav[start..end].as_chunks_mut::<2>().0 {
                let value = i16::from_le_bytes([sample[0], sample[1]]);
                sample.copy_from_slice(&((value as f32 * gain) as i16).to_le_bytes());
            }
        }
        pos = end + (size & 1);
    }
    Some(())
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
        if std::fs::metadata(&path)
            .ok()
            .is_none_or(|meta| !meta.is_file() || meta.len() > MAX_CUSTOM_WAV_BYTES)
        {
            continue;
        }
        if let Ok(data) = std::fs::read(&path) {
            if data.len() > 44 && &data[0..4] == b"RIFF" && &data[8..12] == b"WAVE" {
                bytes = Some(data);
                break;
            }
        }
    }
    let mut wav = bytes?;
    scale_pcm_wav(&mut wav, volume)?;
    Some(wav)
}

pub fn play_hit(kind: usize, volume_pct: f32, custom_file: &str, headshot: bool, kill: bool) {
    let vol = if volume_pct.is_finite() {
        (volume_pct / 100.0).clamp(0.0, 1.0)
    } else {
        0.0
    };
    if vol <= 0.001 {
        return;
    }
    let wav = if kind == 4 {
        load_custom_wav(custom_file, vol).unwrap_or_else(|| cached_hit(1, vol, headshot, kill))
    } else {
        cached_hit(kind, vol, headshot, kill)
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
    fn cached_audio_has_silent_endpoints_and_volume_scaling() {
        for kind in [0, 1, 2, 3, 5, 6] {
            let full = cached_hit(kind, 1.0, true, true);
            let quiet = cached_hit(kind, 0.5, true, true);
            assert_eq!(&full[44..46], &[0, 0]);
            assert_eq!(&full[full.len() - 2..], &[0, 0]);
            for (a, b) in full[44..]
                .as_chunks::<2>()
                .0
                .iter()
                .zip(quiet[44..].as_chunks::<2>().0)
            {
                let a = i16::from_le_bytes([a[0], a[1]]);
                let b = i16::from_le_bytes([b[0], b[1]]);
                assert!((b as f32 - a as f32 * 0.5).abs() <= 1.0);
            }
        }
    }

    #[test]
    fn wav_parser_handles_metadata_padding_and_rejects_truncation() {
        let mut wav = encode_wav_i16(&[1000, -1000]);
        wav.splice(12..12, [b'J', b'U', b'N', b'K', 1, 0, 0, 0, 42, 0]);
        let len = (wav.len() - 8) as u32;
        wav[4..8].copy_from_slice(&len.to_le_bytes());
        assert!(scale_pcm_wav(&mut wav, 0.5).is_some());
        assert_eq!(&wav[wav.len() - 4..], &[244, 1, 12, 254]);
        wav.pop();
        assert!(scale_pcm_wav(&mut wav, 0.5).is_none());
    }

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
