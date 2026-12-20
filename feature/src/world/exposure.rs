// Night exposure lock (amphs exposure.cpp port).
//
// Nightmode dims the scene per light/material; the engine's auto exposure
// would otherwise just brighten it back. While nightmode is active the local
// player's post-processing volumes are pinned to 2^-0.5 (neverwin's -0.5 EV
// compensation). Original map values are remembered and restored when the
// night shader turns off, on level unload and on shutdown.
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;

use yandere_core::engine;
use yandere_core::entity::EntityList;
use yandere_core::memory;
use yandere_core::pawn::Pawn;
use yandere_core::state::GameState;

use crate::combat::weapon::field;

// 2^-0.5: neverwin's -0.5 EV night exposure compensation.
const NIGHT_EXPOSURE_FACTOR: f32 = std::f32::consts::FRAC_1_SQRT_2;
const MAX_VOLUMES: usize = 8;
const MAX_CAMERA_VOLUMES: usize = 16;

#[derive(Clone, Copy)]
struct Offsets {
    min_log: usize,
    max_log: usize,
    min: usize,
    max: usize,
    control: usize,
    services: usize,
    active: usize,
    list: usize,
    span: usize,
}

#[derive(Clone, Copy)]
struct Original {
    volume: usize,
    min_log: f32,
    max_log: f32,
    min: f32,
    max: f32,
    control: bool,
}

static ORIGINALS: Mutex<Vec<Original>> = Mutex::new(Vec::new());
static OFFSETS: OnceLock<Offsets> = OnceLock::new();
static MISSING_VOLUME: AtomicBool = AtomicBool::new(false);
static LOCKED_FRAMES: AtomicUsize = AtomicUsize::new(0);

fn resolve_offsets() -> Option<Offsets> {
    let min_log = field("C_PostProcessingVolume", "m_flMinLogExposure")?;
    let max_log = field("C_PostProcessingVolume", "m_flMaxLogExposure")?;
    let min = field("C_PostProcessingVolume", "m_flMinExposure")?;
    let max = field("C_PostProcessingVolume", "m_flMaxExposure")?;
    let control = field("C_PostProcessingVolume", "m_bExposureControl")?;
    let services = field("C_BasePlayerPawn", "m_pCameraServices")?;
    let active = field("CPlayer_CameraServices", "m_hActivePostProcessingVolume")?;
    let list = field("CPlayer_CameraServices", "m_PostProcessingVolumes")?;
    let span = [min_log, max_log, min, max, control]
        .into_iter()
        .max()?
        .checked_add(4)?;
    Some(Offsets {
        min_log,
        max_log,
        min,
        max,
        control,
        services,
        active,
        list,
        span,
    })
}

fn offsets() -> Option<Offsets> {
    if let Some(&value) = OFFSETS.get() {
        return Some(value);
    }
    let value = resolve_offsets()?;
    let _ = OFFSETS.set(value);
    Some(value)
}

fn sane(value: f32) -> bool {
    value.is_finite() && value > 0.001 && value < 64.0
}

/// Map's own exposure floor multiplied by the lock factor, clamped to the
/// engine's valid exposure range. Returns (log2 value, linear value).
fn locked_exposure(original: &Original, factor: f32) -> (f32, f32) {
    let base = if original.control && sane(original.min) {
        original.min
    } else {
        1.0
    };
    let value = (base * factor).clamp(0.01, 16.0);
    (value.log2(), value)
}

unsafe fn read_original(volume: usize, f: &Offsets) -> Option<Original> {
    if !memory::is_plausible_ptr(volume) || !memory::validate_range(volume, f.span) {
        return None;
    }
    Some(Original {
        volume,
        min_log: memory::read::<f32>(volume + f.min_log)?,
        max_log: memory::read::<f32>(volume + f.max_log)?,
        min: memory::read::<f32>(volume + f.min)?,
        max: memory::read::<f32>(volume + f.max)?,
        control: memory::read::<u8>(volume + f.control)? != 0,
    })
}

unsafe fn write_volume(
    volume: usize,
    f: &Offsets,
    min_log: f32,
    max_log: f32,
    min: f32,
    max: f32,
    control: bool,
) {
    if !memory::validate_range(volume, f.span) {
        return;
    }
    memory::write::<f32>(volume + f.min_log, min_log);
    memory::write::<f32>(volume + f.max_log, max_log);
    memory::write::<f32>(volume + f.min, min);
    memory::write::<f32>(volume + f.max, max);
    memory::write::<u8>(volume + f.control, u8::from(control));
}

unsafe fn lock_volume(volume: usize, f: &Offsets, factor: f32, originals: &mut Vec<Original>) {
    let index = match originals.iter().position(|entry| entry.volume == volume) {
        Some(index) => index,
        None => {
            if originals.len() >= MAX_VOLUMES {
                return;
            }
            let Some(original) = read_original(volume, f) else {
                return;
            };
            originals.push(original);
            originals.len() - 1
        }
    };
    let (min_log, value) = locked_exposure(&originals[index], factor);
    write_volume(volume, f, min_log, min_log, value, value, true);
}

fn restore_all(originals: &mut Vec<Original>, f: &Offsets) {
    for entry in originals.drain(..) {
        unsafe {
            write_volume(
                entry.volume,
                f,
                entry.min_log,
                entry.max_log,
                entry.min,
                entry.max,
                entry.control,
            );
        }
    }
}

/// Game-thread tick (FRAME_STAGE_NET_UPDATE_END): lock or restore exposure.
pub fn on_frame(_state: &GameState) {
    let in_map = engine::is_in_map();
    // Material classification keys are engine pointers; drop them while out
    // of a map so a new level never inherits stale verdicts.
    if !in_map {
        crate::world::materials::clear_scene_kinds();
    }
    let Some(f) = offsets() else {
        return;
    };
    let mut originals = ORIGINALS.lock();
    if !crate::world::scene::night_active() {
        if !originals.is_empty() {
            if in_map {
                restore_all(&mut originals, &f);
            } else {
                originals.clear();
            }
        }
        MISSING_VOLUME.store(false, Ordering::Relaxed);
        return;
    }
    // Volumes die with the map; never carry remembered addresses across it.
    if !in_map {
        originals.clear();
        return;
    }
    let Some(pawn) = (unsafe { Pawn::local() }) else {
        return;
    };
    let Some(services) = (unsafe { memory::read_ptr(pawn.address + f.services) })
        .filter(|&pointer| memory::is_plausible_ptr(pointer))
    else {
        return;
    };
    let mut any = false;
    let active = unsafe { memory::read::<u32>(services + f.active) }.unwrap_or(0);
    if active != 0 && active != u32::MAX {
        if let Some(volume) = unsafe { EntityList::slot((active & 0x7FFF) as usize) } {
            unsafe { lock_volume(volume, &f, NIGHT_EXPOSURE_FACTOR, &mut originals) };
            any = true;
        }
    }
    let size = unsafe { memory::read::<i32>(services + f.list) }.unwrap_or(0);
    let data = unsafe { memory::read_ptr(services + f.list + 0x8) }.unwrap_or(0);
    if size > 0 && size as usize <= MAX_CAMERA_VOLUMES && memory::is_plausible_ptr(data) {
        for index in 0..size as usize {
            let Some(handle) = (unsafe { memory::read::<u32>(data + index * 4) }) else {
                continue;
            };
            if handle == 0 || handle == u32::MAX {
                continue;
            }
            if let Some(volume) = unsafe { EntityList::slot((handle & 0x7FFF) as usize) } {
                unsafe { lock_volume(volume, &f, NIGHT_EXPOSURE_FACTOR, &mut originals) };
                any = true;
            }
        }
    }
    MISSING_VOLUME.store(!any, Ordering::Relaxed);
    if any {
        LOCKED_FRAMES.fetch_add(1, Ordering::Relaxed);
    }
}

/// Host shutdown: restore map exposure before the module unmaps.
pub fn shutdown() {
    let mut originals = ORIGINALS.lock();
    if originals.is_empty() {
        return;
    }
    if engine::is_in_map() {
        if let Some(f) = offsets() {
            restore_all(&mut originals, &f);
            return;
        }
    }
    originals.clear();
}

pub fn diag_summary() -> String {
    format!(
        "exposure: locked={} missing={} frames={}",
        ORIGINALS.lock().len(),
        MISSING_VOLUME.load(Ordering::Relaxed),
        LOCKED_FRAMES.load(Ordering::Relaxed),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn original(control: bool, min: f32) -> Original {
        Original {
            volume: 0,
            min_log: -2.0,
            max_log: 2.0,
            min,
            max: 8.0,
            control,
        }
    }

    #[test]
    fn night_lock_pins_exposure_to_compensated_floor() {
        let (log, value) = locked_exposure(&original(true, 2.0), NIGHT_EXPOSURE_FACTOR);
        assert!((value - std::f32::consts::SQRT_2).abs() < 1e-6);
        assert!((log - 0.5).abs() < 1e-6);
        // Without map exposure control the neutral base 1.0 is used.
        let (_, value) = locked_exposure(&original(false, 8.0), NIGHT_EXPOSURE_FACTOR);
        assert!((value - NIGHT_EXPOSURE_FACTOR).abs() < 1e-6);
        // Insane map minimum falls back to neutral too.
        let (_, value) = locked_exposure(&original(true, -5.0), NIGHT_EXPOSURE_FACTOR);
        assert!((value - NIGHT_EXPOSURE_FACTOR).abs() < 1e-6);
    }

    #[test]
    fn night_lock_clamps_to_engine_exposure_range() {
        let (log, value) = locked_exposure(&original(true, 60.0), NIGHT_EXPOSURE_FACTOR);
        assert_eq!(value, 16.0);
        assert_eq!(log, 4.0);
        let (log, value) = locked_exposure(&original(true, 0.002), NIGHT_EXPOSURE_FACTOR);
        assert_eq!(value, 0.01);
        assert!((log - 0.01f32.log2()).abs() < 1e-6);
    }
}
