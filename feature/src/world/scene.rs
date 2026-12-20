// World overlay + guarded world-color mutation.
//
// Both paths are written from scratch against local CS2 dumps / web signatures.
// Fire area is read-only. World color only writes after MutationGuard is
// acquired, and every cached original value is restored when the toggle is off.
use parking_lot::Mutex;
use std::hash::{Hash, Hasher};
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::OnceLock;

use yandere_config::offsets::{
    ENTITY_DESIGNER_NAME, INFERNO_FIRE_COUNT, INFERNO_FIRE_POSITIONS, INFERNO_LIFETIME,
    INFERNO_MAX_FIRES,
};
use yandere_config::signatures::{
    DRAW_SCENE_OBJECT_ARRAY_RVA, DRAW_SCENE_OBJECT_ARRAY_SLOT_RVA, DRAW_SCENE_OBJECT_RVA,
    DRAW_SKYBOX_ARRAY_RVA, DRAW_SKYBOX_ARRAY_SLOT_RVA, SIG_SETUP_FOG,
};
use yandere_core::entity::EntityList;
use yandere_core::hooks::{CallHook, VTableHook};
use yandere_core::math::{w2s, Vec3};
use yandere_core::memory;
use yandere_core::modules::module_base;
use yandere_core::state::GameState;
use yandere_render::DrawList;

use super::materials;

// Build 14201: DrawSkyboxArray takes 8 parameters.
type DrawSkyboxFn =
    unsafe extern "system" fn(usize, usize, usize, i32, i32, usize, usize, usize) -> usize;
type DrawAggregateArrayFn = unsafe extern "system" fn(usize, usize, usize) -> usize;
type DrawSceneObjectFn =
    unsafe extern "system" fn(usize, usize, usize, i32, i32, usize, usize, usize) -> usize;
type SetupFogFn = unsafe extern "system" fn(usize, usize) -> usize;

const SCENE_BATCH_STRIDE: usize = 0x70;
const PROP_BATCH_STRIDE: usize = 0x70;
const PROP_BATCH_COLOR: usize = 0x50;
const PROP_BATCH_MATERIAL: usize = 0x20;
const MAX_PROP_BATCH: usize = 8192;
const LIGHT_FUNCTION_RVA: usize = 0x19F300;
// Verified local scenesystem PE: slot -> E9 thunk -> UpdateLightObject.
const LIGHT_SLOT_RVA: usize = 0x5FE6B0;
const LIGHT_THUNK_RVA: usize = 0x19F5B0;
const LIGHT_CALL_RVAS: [usize; 3] = [0x1A30A6, 0x1A369C, 0x1C0CC7];
const LIGHT_COLOR_OFFSET: usize = 0xE4;
type DrawLightFn = unsafe extern "system" fn(usize, usize, usize) -> usize;
static LIGHT_HOOKS: Mutex<Vec<CallHook>> = Mutex::new(Vec::new());
static LIGHT_VTABLE_HOOK: Mutex<Option<VTableHook>> = Mutex::new(None);
static LIGHT_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static LIGHT_ENABLED: AtomicBool = AtomicBool::new(false);
static LIGHT_COLOR: AtomicU32 = AtomicU32::new(u32::MAX);
static LIGHT_INTENSITY: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static LIGHT_CALLS: AtomicUsize = AtomicUsize::new(0);
static LIGHT_HITS: AtomicUsize = AtomicUsize::new(0);
static SUN_LIGHT_HITS: AtomicUsize = AtomicUsize::new(0);
static FLASH_COLOR: AtomicU32 = AtomicU32::new(u32::MAX);
static FLASH_STRENGTH: AtomicU32 = AtomicU32::new(0);
// Physical night shader (amphs nightmode port): every hook MULTIPLIES the
// value the engine computed instead of replacing it, so map lighting detail
// survives. Strength 1.0 is the exact amphs look; lower values blend toward
// neutral (identity multipliers).
static NIGHT_ENABLED: AtomicBool = AtomicBool::new(false);
static NIGHT_R: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static NIGHT_G: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static NIGHT_B: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static NIGHT_SKY_R: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static NIGHT_SKY_G: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static NIGHT_SKY_B: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static NIGHT_CLOUD_R: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static NIGHT_CLOUD_G: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static NIGHT_CLOUD_B: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static NIGHT_SUN_FACTOR: AtomicU32 = AtomicU32::new(1.0f32.to_bits());

// amphs nightmode constants (neverwin port): k_night_sky / k_night_clouds and
// the default world multiplier color {64, 68, 92}.
const NIGHT_WORLD_BASE: [f32; 3] = [64.0 / 255.0, 68.0 / 255.0, 92.0 / 255.0];
const NIGHT_SKY_BASE: [f32; 3] = [0.5373, 0.5412, 0.5686];
const NIGHT_CLOUD_BASE: [f32; 3] = [0.4706, 0.4824, 0.5059];

fn scale_multiplier(base: [f32; 3], strength: f32) -> [f32; 3] {
    let s = if strength.is_finite() {
        strength.clamp(0.0, 1.0)
    } else {
        0.0
    };
    [
        1.0 + (base[0] - 1.0) * s,
        1.0 + (base[1] - 1.0) * s,
        1.0 + (base[2] - 1.0) * s,
    ]
}

fn store_rgb(r: &AtomicU32, g: &AtomicU32, b: &AtomicU32, value: [f32; 3]) {
    r.store(value[0].to_bits(), Ordering::Relaxed);
    g.store(value[1].to_bits(), Ordering::Relaxed);
    b.store(value[2].to_bits(), Ordering::Relaxed);
}

fn load_rgb(r: &AtomicU32, g: &AtomicU32, b: &AtomicU32) -> [f32; 3] {
    [
        f32::from_bits(r.load(Ordering::Relaxed)),
        f32::from_bits(g.load(Ordering::Relaxed)),
        f32::from_bits(b.load(Ordering::Relaxed)),
    ]
}

fn night_rgb() -> [f32; 3] {
    load_rgb(&NIGHT_R, &NIGHT_G, &NIGHT_B)
}

fn night_sky_rgb() -> [f32; 3] {
    load_rgb(&NIGHT_SKY_R, &NIGHT_SKY_G, &NIGHT_SKY_B)
}

fn night_cloud_rgb() -> [f32; 3] {
    load_rgb(&NIGHT_CLOUD_R, &NIGHT_CLOUD_G, &NIGHT_CLOUD_B)
}

/// RGBA8 multiply (amphs `time_of_day::tint_rgba` layout: r low byte).
fn tint_rgba(rgba: u32, m: [f32; 3]) -> u32 {
    let channel = |v: u32, k: f32| -> u32 {
        let k = if k.is_finite() { k } else { 1.0 };
        (v as f32 * k + 0.5).clamp(0.0, 255.0) as u32
    };
    let r = channel(rgba & 0xFF, m[0]);
    let g = channel((rgba >> 8) & 0xFF, m[1]);
    let b = channel((rgba >> 16) & 0xFF, m[2]);
    let a = (rgba >> 24) & 0xFF;
    r | (g << 8) | (b << 16) | (a << 24)
}

const SUN_FRAME_OFFSET: usize = 0x178;

/// CSceneLightObject light frame (amphs sun direction RE): position run out
/// along the sun direction, normalized direction and up axis. Re-validated
/// before any write so an engine layout shift makes the feature a no-op.
fn is_sun_light_frame(frame: &[f32; 9]) -> bool {
    if !frame.iter().all(|v| v.is_finite()) {
        return false;
    }
    let position = [frame[0], frame[1], frame[2]];
    let direction = [frame[3], frame[4], frame[5]];
    let up = [frame[6], frame[7], frame[8]];
    let len = |v: [f32; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let tol = 0.03;
    if (len(direction) - 1.0).abs() > tol || (len(up) - 1.0).abs() > tol {
        return false;
    }
    let dot = direction[0] * up[0] + direction[1] * up[1] + direction[2] * up[2];
    if dot.abs() > tol {
        return false;
    }
    let distance = len(position);
    if !distance.is_finite() || distance < 1000.0 {
        return false;
    }
    let position_dir = [
        position[0] / distance,
        position[1] / distance,
        position[2] / distance,
    ];
    let alignment = position_dir[0] * direction[0]
        + position_dir[1] * direction[1]
        + position_dir[2] * direction[2];
    (alignment - 1.0).abs() <= tol
}

pub(crate) fn set_lightning_flash(color: [u8; 4], strength: f32) {
    FLASH_COLOR.store(u32::from_le_bytes(color), Ordering::Relaxed);
    FLASH_STRENGTH.store(strength.clamp(0.0, 2.0).to_bits(), Ordering::Release);
}

fn install_lighting() {
    let Some(base) = module_base("scenesystem.dll") else {
        return;
    };
    let target = base + LIGHT_FUNCTION_RVA;
    let thunk = base + LIGHT_THUNK_RVA;
    let verified_slot = unsafe {
        memory::read_ptr(base + LIGHT_SLOT_RVA) == Some(thunk)
            && memory::read::<u8>(thunk) == Some(0xE9)
            && memory::read::<i32>(thunk + 1)
                .is_some_and(|rel| (thunk + 5).wrapping_add_signed(rel as isize) == target)
    };
    if verified_slot {
        let mut hook = LIGHT_VTABLE_HOOK.lock();
        if hook.is_none() {
            LIGHT_ORIGINAL.store(target, Ordering::Release);
            *hook = unsafe {
                VTableHook::install_slot(base + LIGHT_SLOT_RVA, hk_draw_light as *const () as usize)
            };
        }
    }
    let sites = LIGHT_CALL_RVAS.map(|rva| base + rva);
    // All three instruction boundaries and targets were verified on local PE.
    if sites.iter().any(|&site| unsafe {
        memory::read::<u8>(site) != Some(0xE8)
            || memory::read::<i32>(site + 1)
                .is_none_or(|rel| (site + 5).wrapping_add_signed(rel as isize) != target)
    }) {
        return;
    }
    LIGHT_ORIGINAL.store(target, Ordering::Release);
    if let Ok(hooks) =
        unsafe { CallHook::install_batch(&sites, hk_draw_light as *const () as usize) }
    {
        *LIGHT_HOOKS.lock() = hooks;
    }
}

unsafe extern "system" fn hk_draw_light(a1: usize, object: usize, a3: usize) -> usize {
    LIGHT_CALLS.fetch_add(1, Ordering::Relaxed);
    let target = LIGHT_ORIGINAL.load(Ordering::Acquire);
    if target == 0 {
        return 0;
    }
    let call: DrawLightFn = std::mem::transmute(target);
    let lighting = LIGHT_ENABLED.load(Ordering::Acquire);
    let night = NIGHT_ENABLED.load(Ordering::Acquire);
    let flash = f32::from_bits(FLASH_STRENGTH.load(Ordering::Acquire));
    if (!lighting && !night && flash <= 0.0) || !memory::is_plausible_ptr(object) {
        return call(a1, object, a3);
    }
    let address = (object + LIGHT_COLOR_OFFSET) as *mut [f32; 3];
    let saved = std::ptr::read_unaligned(address);
    let color = LIGHT_COLOR.load(Ordering::Relaxed).to_le_bytes();
    let intensity = f32::from_bits(LIGHT_INTENSITY.load(Ordering::Relaxed));
    let mut output = if lighting {
        [
            color[0] as f32 / 255.0 * intensity,
            color[1] as f32 / 255.0 * intensity,
            color[2] as f32 / 255.0 * intensity,
        ]
    } else {
        saved
    };
    // Nightmode: only the sun light_environment (validated frame at +0x178)
    // is killed; point/spot lights keep their own / lighting color so they pop
    // against the dark world.
    if night {
        if let Some(frame) = unsafe { memory::read::<[f32; 9]>(object + SUN_FRAME_OFFSET) } {
            if is_sun_light_frame(&frame) {
                let factor = f32::from_bits(NIGHT_SUN_FACTOR.load(Ordering::Relaxed));
                for channel in &mut output {
                    *channel *= factor;
                }
                SUN_LIGHT_HITS.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    let flash_color = FLASH_COLOR.load(Ordering::Relaxed).to_le_bytes();
    for channel in 0..3 {
        output[channel] += flash_color[channel] as f32 / 255.0 * flash;
    }
    std::ptr::write_unaligned(address, output);
    LIGHT_HITS.fetch_add(1, Ordering::Relaxed);
    let result = call(a1, object, a3);
    std::ptr::write_unaligned(address, saved);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    // Tests mutate process-wide hook/atomic state; run them one at a time.
    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn night_multipliers_blend_from_identity_to_amphs_constants() {
        let close = |value: [f32; 3], expected: [f32; 3]| {
            value
                .iter()
                .zip(expected)
                .all(|(left, right)| (left - right).abs() < 1e-6)
        };
        assert_eq!(scale_multiplier(NIGHT_WORLD_BASE, 0.0), [1.0; 3]);
        assert!(close(
            scale_multiplier(NIGHT_WORLD_BASE, 1.0),
            NIGHT_WORLD_BASE
        ));
        assert!(close(scale_multiplier(NIGHT_SKY_BASE, 1.0), NIGHT_SKY_BASE));
        assert!(close(
            scale_multiplier(NIGHT_CLOUD_BASE, 1.0),
            NIGHT_CLOUD_BASE
        ));
        assert!(close(
            scale_multiplier(NIGHT_WORLD_BASE, 2.0),
            NIGHT_WORLD_BASE
        ));
        assert_eq!(scale_multiplier(NIGHT_SKY_BASE, -1.0), [1.0; 3]);
        assert_eq!(scale_multiplier(NIGHT_SKY_BASE, f32::NAN), [1.0; 3]);
        let half = scale_multiplier(NIGHT_WORLD_BASE, 0.5);
        for channel in 0..3 {
            assert!((half[channel] - (1.0 + (NIGHT_WORLD_BASE[channel] - 1.0) * 0.5)).abs() < 1e-6);
        }
    }

    #[test]
    fn sun_light_frame_validation_requires_aligned_unit_frame() {
        let valid = [0.0, 0.0, 2000.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0];
        assert!(is_sun_light_frame(&valid));
        let mut bad = valid;
        bad[5] = 1.2;
        assert!(!is_sun_light_frame(&bad));
        let mut bad = valid;
        bad[6] = 0.0;
        bad[8] = 1.0;
        bad[7] = 1.0;
        assert!(!is_sun_light_frame(&bad));
        let mut bad = valid;
        bad[2] = 999.0;
        assert!(!is_sun_light_frame(&bad));
        let mut bad = valid;
        bad[1] = 1000.0;
        assert!(!is_sun_light_frame(&bad));
        let mut bad = valid;
        bad[0] = f32::NAN;
        assert!(!is_sun_light_frame(&bad));
    }

    #[test]
    fn night_modulates_original_rgb_without_changing_opacity() {
        let source = u32::from_le_bytes([255, 128, 0, 79]);
        assert_eq!(
            tint_rgba(source, scale_multiplier(NIGHT_WORLD_BASE, 0.0)),
            source
        );
        assert_eq!(
            tint_rgba(source, scale_multiplier(NIGHT_WORLD_BASE, 1.0)).to_le_bytes(),
            [64, 34, 0, 79]
        );
        assert_eq!(
            tint_rgba(u32::MAX, NIGHT_SKY_BASE).to_le_bytes(),
            [137, 138, 145, 255]
        );
    }

    #[test]
    fn night_separates_sun_clouds_and_world_without_changing_opacity() {
        let source = u32::from_le_bytes([255, 255, 255, 121]);
        let shade = |class, manual| {
            prop_color(
                source,
                class,
                false,
                0,
                true,
                NIGHT_WORLD_BASE,
                manual,
                [80, 90, 100, 255],
                [100, 120, 140, 255],
                false,
                NIGHT_CLOUD_BASE,
                0.0,
            )
            .to_le_bytes()
        };
        assert_eq!(shade(materials::SCENE_CLOUD, false), [120, 123, 129, 121]);
        assert_eq!(shade(materials::SCENE_SUN, false), [0, 0, 0, 121]);
        assert_eq!(shade(materials::SCENE_PAINT, false), [64, 68, 92, 121]);
        assert_eq!(shade(materials::SCENE_SKIP, false), source.to_le_bytes());
        assert_eq!(shade(materials::SCENE_CLOUD, true), [80, 90, 100, 121]);
        assert_eq!(shade(materials::SCENE_SUN, true), [100, 120, 140, 121]);
    }

    #[test]
    fn material_tint_has_priority_and_falls_back_without_changing_settings() {
        let mut a = yandere_config::settings::AmbienceSettings {
            world_material: true,
            world_material_color: [60, 90, 150, 255],
            world_color: true,
            world_color_tint: [30, 40, 80, 255],
            ..Default::default()
        };
        assert_eq!(surface_tint(&a, true), Some(a.world_material_color));
        assert_eq!(surface_tint(&a, false), None);
        a.world_material = false;
        assert_eq!(surface_tint(&a, true), Some(a.world_color_tint));
    }

    static OBSERVED_LIGHT: Mutex<[f32; 3]> = Mutex::new([0.0; 3]);

    unsafe extern "system" fn light_original(a1: usize, object: usize, a3: usize) -> usize {
        *OBSERVED_LIGHT.lock() =
            std::ptr::read_unaligned((object + LIGHT_COLOR_OFFSET) as *const [f32; 3]);
        a1 ^ a3
    }

    #[test]
    fn scene_light_color_is_overridden_only_during_the_original_call() {
        let _guard = TEST_SERIAL.lock();
        let mut object = [0u8; 0x100];
        let address = object.as_mut_ptr() as usize;
        let saved = [1.5f32, 2.5, 3.5];
        let original = LIGHT_ORIGINAL.swap(light_original as *const () as usize, Ordering::AcqRel);
        NIGHT_ENABLED.store(false, Ordering::Release);
        LIGHT_COLOR.store(u32::from_le_bytes([255, 128, 0, 255]), Ordering::Relaxed);
        LIGHT_INTENSITY.store(2.0f32.to_bits(), Ordering::Relaxed);
        LIGHT_ENABLED.store(true, Ordering::Release);
        unsafe {
            std::ptr::write_unaligned((address + LIGHT_COLOR_OFFSET) as *mut [f32; 3], saved);
            assert_eq!(hk_draw_light(123, address, 456), 123 ^ 456);
            assert_eq!(
                std::ptr::read_unaligned((address + LIGHT_COLOR_OFFSET) as *const [f32; 3]),
                saved
            );
        }
        assert_eq!(*OBSERVED_LIGHT.lock(), [2.0, 128.0 / 255.0 * 2.0, 0.0]);
        LIGHT_ENABLED.store(false, Ordering::Release);
        LIGHT_ORIGINAL.store(original, Ordering::Release);
    }

    #[test]
    fn night_scales_only_the_validated_sun_light_and_restores_it() {
        let _guard = TEST_SERIAL.lock();
        let mut object = [0x7Fu8; 0x200];
        let address = object.as_mut_ptr() as usize;
        let saved = [1.5f32, 2.5, 3.5];
        let original = LIGHT_ORIGINAL.swap(light_original as *const () as usize, Ordering::AcqRel);
        let previous_factor = NIGHT_SUN_FACTOR.swap(0.25f32.to_bits(), Ordering::AcqRel);
        LIGHT_ENABLED.store(false, Ordering::Release);
        NIGHT_ENABLED.store(true, Ordering::Release);
        unsafe {
            std::ptr::write_unaligned((address + LIGHT_COLOR_OFFSET) as *mut [f32; 3], saved);
            // Valid sun frame: position along the unit direction, unit up axis.
            let frame = [0.0f32, 0.0, 2000.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0];
            std::ptr::write_unaligned((address + SUN_FRAME_OFFSET) as *mut [f32; 9], frame);
            assert_eq!(hk_draw_light(1, address, 2), 1 ^ 2);
            assert_eq!(*OBSERVED_LIGHT.lock(), [0.375, 0.625, 0.875]);
            assert_eq!(
                std::ptr::read_unaligned((address + LIGHT_COLOR_OFFSET) as *const [f32; 3]),
                saved
            );
            // Point light frame (position too close): night leaves it untouched.
            let frame = [0.0f32, 0.0, 10.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0];
            std::ptr::write_unaligned((address + SUN_FRAME_OFFSET) as *mut [f32; 9], frame);
            assert_eq!(hk_draw_light(1, address, 2), 1 ^ 2);
            assert_eq!(*OBSERVED_LIGHT.lock(), saved);
            assert_eq!(
                std::ptr::read_unaligned((address + LIGHT_COLOR_OFFSET) as *const [f32; 3]),
                saved
            );
        }
        NIGHT_ENABLED.store(false, Ordering::Release);
        NIGHT_SUN_FACTOR.store(previous_factor, Ordering::Release);
        LIGHT_ORIGINAL.store(original, Ordering::Release);
    }

    unsafe extern "system" fn skybox_original(
        a1: usize,
        a2: usize,
        a3: usize,
        a4: i32,
        a5: i32,
        a6: usize,
        a7: usize,
        a8: usize,
    ) -> usize {
        usize::from(
            a1 == 11
                && a2 == 22
                && a3 == 33
                && a4 == 44
                && a5 == 55
                && a6 == 0x1234_5678
                && a7 == 0x7FFF_9999_1234
                && a8 == 0xDEAD_BEEF,
        )
    }

    #[test]
    fn skybox_hook_preserves_register_and_stack_arguments() {
        let _guard = TEST_SERIAL.lock();
        let previous =
            ORIGINAL_DRAW_SKYBOX.swap(skybox_original as *const () as usize, Ordering::SeqCst);
        struct Restore(usize);
        impl Drop for Restore {
            fn drop(&mut self) {
                ORIGINAL_DRAW_SKYBOX.store(self.0, Ordering::SeqCst);
            }
        }
        let _restore = Restore(previous);
        assert!(
            !yandere_core::state()
                .settings()
                .visual
                .ambience
                .remove_3d_skybox
        );
        let result = unsafe {
            hk_draw_skybox_array(
                11,
                22,
                33,
                44,
                55,
                0x1234_5678,
                0x7FFF_9999_1234,
                0xDEAD_BEEF,
            )
        };
        assert_eq!(
            result, 1,
            "disabled skybox hook must transparently forward all eight parameters"
        );
    }

    static OBSERVED_WORLD_COLOR: AtomicU32 = AtomicU32::new(0);

    unsafe extern "system" fn aggregate_original(_: usize, _: usize, _: usize) -> usize {
        OBSERVED_WORLD_COLOR.store(0x1111_1111, Ordering::Relaxed);
        0xC0DE
    }

    #[test]
    fn aggregate_tint_preserves_opacity_and_leaves_source_mesh_unchanged() {
        let _guard = TEST_SERIAL.lock();
        // Mixing helper: RGB absolute tint keeps alpha, night multiplies.
        assert_eq!(
            surface_rgb(0x4433_2211, Some(0xFFAA_BBCC), None),
            0x44AA_BBCC
        );
        assert_eq!(
            surface_rgb(0x4433_2211, None, Some([0.0, 1.0, 0.0])),
            0x4400_2200
        );

        // amphs `on_draw_scene_object_array` record path: the original draw
        // runs first, then the committed light records are tinted.
        let mut records = [0u8; 0x40];
        let rec_base = records.as_mut_ptr() as usize;
        let mut queue = [0u8; 0x20];
        let queue_base = queue.as_mut_ptr() as usize;
        let mut object_data = [0u8; 0x40];
        let data_base = object_data.as_mut_ptr() as usize;
        let mut object_array = [0usize; 2];
        unsafe {
            std::ptr::write_unaligned(rec_base as *mut u32, 0x4433_2211);
            std::ptr::write_unaligned((rec_base + 0x20) as *mut u32, 0x8877_6655);
            std::ptr::write_unaligned((queue_base + 0x8) as *mut usize, rec_base + 0x40);
            std::ptr::write_unaligned((queue_base + 0x18) as *mut usize, rec_base);
            std::ptr::write_unaligned((data_base + 0x4) as *mut i32, 2);
            std::ptr::write_unaligned((data_base + 0x38) as *mut i32, 0);
            std::ptr::write_unaligned(
                (object_array.as_mut_ptr() as usize + 0x8) as *mut usize,
                data_base,
            );
        }
        let queue_global = Box::new(queue_base);
        let global_address = &*queue_global as *const usize as usize;
        let previous_global = LIGHT_QUEUE_GLOBAL.swap(global_address, Ordering::SeqCst);
        let previous_original =
            ORIGINAL_DRAW_WORLD.swap(aggregate_original as *const () as usize, Ordering::SeqCst);
        struct Restore {
            global: usize,
            original: usize,
        }
        impl Drop for Restore {
            fn drop(&mut self) {
                LIGHT_QUEUE_GLOBAL.store(self.global, Ordering::SeqCst);
                ORIGINAL_DRAW_WORLD.store(self.original, Ordering::SeqCst);
            }
        }
        let _restore = Restore {
            global: previous_global,
            original: previous_original,
        };
        OBSERVED_WORLD_COLOR.store(0, Ordering::Relaxed);
        WORLD_COLOR.store(0xFFAA_BBCC, Ordering::Relaxed);
        WORLD_COLOR_ENABLED.store(true, Ordering::Release);
        NIGHT_ENABLED.store(false, Ordering::Release);
        let result = unsafe { hk_draw_world(1, 2, object_array.as_mut_ptr() as usize) };
        WORLD_COLOR_ENABLED.store(false, Ordering::Release);
        assert_eq!(result, 0xC0DE);
        assert_eq!(OBSERVED_WORLD_COLOR.load(Ordering::Relaxed), 0x1111_1111);
        unsafe {
            assert_eq!(
                std::ptr::read_unaligned(rec_base as *const u32),
                0x44AA_BBCC
            );
            assert_eq!(
                std::ptr::read_unaligned((rec_base + 0x20) as *const u32),
                0x88AA_BBCC
            );
        }

        // Night without world color keeps the engine base and multiplies it.
        let previous_night = night_rgb();
        store_rgb(&NIGHT_R, &NIGHT_G, &NIGHT_B, NIGHT_WORLD_BASE);
        NIGHT_ENABLED.store(true, Ordering::Release);
        unsafe {
            std::ptr::write_unaligned(rec_base as *mut u32, 0x4433_2211);
            std::ptr::write_unaligned((rec_base + 0x20) as *mut u32, 0xFFFF_FFFF);
            assert_eq!(
                hk_draw_world(1, 2, object_array.as_mut_ptr() as usize),
                0xC0DE
            );
        }
        NIGHT_ENABLED.store(false, Ordering::Release);
        store_rgb(&NIGHT_R, &NIGHT_G, &NIGHT_B, previous_night);
        unsafe {
            assert_eq!(
                std::ptr::read_unaligned(rec_base as *const u32).to_le_bytes(),
                [4, 9, 18, 0x44]
            );
            assert_eq!(
                std::ptr::read_unaligned((rec_base + 0x20) as *const u32).to_le_bytes(),
                [64, 68, 92, 255]
            );
        }
    }

    static OBSERVED_PROP_COLOR: AtomicU32 = AtomicU32::new(0);

    unsafe extern "system" fn prop_original(
        a1: usize,
        a2: usize,
        batch: usize,
        count: i32,
        a5: i32,
        a6: usize,
        a7: usize,
        a8: usize,
    ) -> usize {
        OBSERVED_PROP_COLOR.store(
            std::ptr::read_unaligned((batch + PROP_BATCH_COLOR) as *const u32),
            Ordering::Relaxed,
        );
        usize::from(
            a1 == 11 && a2 == 22 && count == 2 && a5 == 55 && a6 == 66 && a7 == 77 && a8 == 88,
        )
    }

    #[test]
    fn prop_tint_preserves_arguments_and_restores_batch() {
        let _guard = TEST_SERIAL.lock();
        let mut batch = [0u8; PROP_BATCH_STRIDE * 2];
        let base = batch.as_mut_ptr() as usize;
        unsafe {
            std::ptr::write_unaligned((base + PROP_BATCH_COLOR) as *mut u32, 0x4433_2211);
            std::ptr::write_unaligned(
                (base + PROP_BATCH_STRIDE + PROP_BATCH_COLOR) as *mut u32,
                0x8877_6655,
            );
        }
        let old = ORIGINAL_DRAW_PROP.swap(prop_original as *const () as usize, Ordering::SeqCst);
        WORLD_COLOR.store(0xFFAA_BBCC, Ordering::Relaxed);
        WORLD_COLOR_ENABLED.store(true, Ordering::Release);
        let result = unsafe { hk_draw_prop(11, 22, base, 2, 55, 66, 77, 88) };
        WORLD_COLOR_ENABLED.store(false, Ordering::Release);
        ORIGINAL_DRAW_PROP.store(old, Ordering::SeqCst);
        assert_eq!(result, 1);
        // Only RGB comes from the tint. Opacity belongs to the original prop.
        assert_eq!(OBSERVED_PROP_COLOR.load(Ordering::Relaxed), 0x44AA_BBCC);
        assert_eq!(
            unsafe { std::ptr::read_unaligned((base + PROP_BATCH_COLOR) as *const u32) },
            0x4433_2211
        );
    }
}

static WORLD_HOOK: Mutex<Option<VTableHook>> = Mutex::new(None);
static ORIGINAL_DRAW_WORLD: AtomicUsize = AtomicUsize::new(0);
static PROP_HOOKS: Mutex<Vec<CallHook>> = Mutex::new(Vec::new());
static ORIGINAL_DRAW_PROP: AtomicUsize = AtomicUsize::new(0);
static WORLD_COLOR_ENABLED: AtomicBool = AtomicBool::new(false);

// Static surfaces can receive a tint; world_material color takes priority.
fn surface_tint(a: &yandere_config::settings::AmbienceSettings, allowed: bool) -> Option<[u8; 4]> {
    if !allowed {
        None
    } else if a.world_material {
        Some(a.world_material_color)
    } else {
        a.world_color.then_some(a.world_color_tint)
    }
}

fn surface_rgb(source: u32, tint: Option<u32>, night: Option<[f32; 3]>) -> u32 {
    let rgba = (tint.unwrap_or(source) & 0x00ff_ffff) | (source & 0xff00_0000);
    night.map_or(rgba, |scale| tint_rgba(rgba, scale))
}

static WORLD_COLOR: AtomicU32 = AtomicU32::new(u32::MAX);
static SKY_REMOVE: AtomicBool = AtomicBool::new(false);
static SKY_COLOR_ENABLED: AtomicBool = AtomicBool::new(false);
static SKY_COLOR: AtomicU32 = AtomicU32::new(u32::MAX);
static SKY_CLOUD_COLOR: AtomicU32 = AtomicU32::new(u32::MAX);
static SKY_SUN_COLOR: AtomicU32 = AtomicU32::new(u32::MAX);
const LIGHT_QUEUE_PATTERN: &str = "48 8B 05 ? ? ? ? 48 C1 E1 04 48 03 48 18";
static LIGHT_QUEUE_GLOBAL: AtomicUsize = AtomicUsize::new(0);
static FOG_OVERRIDE: AtomicBool = AtomicBool::new(false);
static FOG_REMOVE: AtomicBool = AtomicBool::new(false);
static FOG_END_BITS: AtomicU32 = AtomicU32::new(4000.0f32.to_bits());
static FOG_DENSITY_BITS: AtomicU32 = AtomicU32::new(0.25f32.to_bits());
static FOG_COLOR_U32: AtomicU32 = AtomicU32::new(u32::MAX);
static CLIENT_BASE_CACHED: AtomicUsize = AtomicUsize::new(0);
static SKYBOX_HOOK: Mutex<Option<VTableHook>> = Mutex::new(None);
static ORIGINAL_DRAW_SKYBOX: AtomicUsize = AtomicUsize::new(0);
static FOG_HOOKS: Mutex<Vec<CallHook>> = Mutex::new(Vec::new());
static ORIGINAL_SETUP_FOG: AtomicUsize = AtomicUsize::new(0);
static WORLD_HITS: AtomicUsize = AtomicUsize::new(0);
static WORLD_TINTED: AtomicUsize = AtomicUsize::new(0);
static PROP_HITS: AtomicUsize = AtomicUsize::new(0);
static PROP_TINTED: AtomicUsize = AtomicUsize::new(0);
static SKYBOX_HITS: AtomicUsize = AtomicUsize::new(0);
static FOG_HITS: AtomicUsize = AtomicUsize::new(0);
/// Install the scene-draw hook through its vtable slot. The old prologue hook
/// copied relative code into a trampoline and crashed in scenesystem.dll; a
/// slot swap keeps the original function untouched and is branch-safe.
pub fn install() {
    if yandere_core::modules::build_supported() != Some(true) {
        return;
    }
    install_world_color();
    install_prop_color();
    install_skybox_removal();
    install_fog_removal();
    install_lighting();
}

/// Build 14201 reaches DrawSceneObject through one direct call at RVA 0x7D791.
/// Patching the call-site avoids the dead vtable slot and does not relocate the
/// callee prologue.
fn install_prop_color() {
    let Some(base) = module_base("scenesystem.dll") else {
        return;
    };
    let target = base + DRAW_SCENE_OBJECT_RVA;
    ORIGINAL_DRAW_PROP.store(target, Ordering::Release);
    let mut hooks = Vec::new();
    // The shared scanner reads pages. read_unchecked is a guarded OS read,
    // so reading one byte per iteration stalls initialization for whole modules.
    for address in yandere_core::pattern::scan_module_all("scenesystem.dll", "E8 ? ? ? ?") {
        if let Some(rel) = unsafe { memory::read::<i32>(address + 1) } {
            if (address + 5).wrapping_add_signed(rel as isize) == target {
                if let Some(hook) =
                    unsafe { CallHook::install(address, hk_draw_prop as *const () as usize) }
                {
                    hooks.push(hook);
                }
            }
        }
    }
    if !hooks.is_empty() {
        ORIGINAL_DRAW_PROP.store(target, Ordering::Release);
    }
    *PROP_HOOKS.lock() = hooks;
}

fn install_world_color() {
    let Some(base) = module_base("scenesystem.dll") else {
        return;
    };
    let slot = base + DRAW_SCENE_OBJECT_ARRAY_SLOT_RVA;
    let expected = base + DRAW_SCENE_OBJECT_ARRAY_RVA;
    if unsafe { memory::read_ptr(slot) } != Some(expected) {
        return;
    }
    ORIGINAL_DRAW_WORLD.store(expected, Ordering::Release);
    let Some(hook) =
        (unsafe { VTableHook::install_slot(slot, hk_draw_world as *const () as usize) })
    else {
        ORIGINAL_DRAW_WORLD.store(0, Ordering::Release);
        return;
    };
    *WORLD_HOOK.lock() = Some(hook);
}

fn light_queue_global() -> usize {
    let cached = LIGHT_QUEUE_GLOBAL.load(Ordering::Acquire);
    if cached != 0 {
        return cached;
    }
    let Some(address) = yandere_core::pattern::scan_module("scenesystem.dll", LIGHT_QUEUE_PATTERN)
    else {
        return 0;
    };
    let Some(rel) = (unsafe { memory::read::<i32>(address + 3) }) else {
        return 0;
    };
    let global = (address + 7).wrapping_add_signed(rel as isize);
    if !memory::is_plausible_ptr(global) {
        return 0;
    }
    LIGHT_QUEUE_GLOBAL.store(global, Ordering::Release);
    global
}

/// Amphs `on_draw_scene_object_array`: after the original draw the aggregate
/// light records (light_data_queue base + index<<5) hold the colour/alpha of
/// world and static props. Tint them with the configured world colour and/or
/// multiply by the night colour. Alpha is preserved.
unsafe fn apply_aggregate_colors(
    object_array: usize,
    tint_world: bool,
    night: bool,
) -> Option<usize> {
    let global = light_queue_global();
    let queue = memory::read_ptr(global)?;
    if !memory::is_plausible_ptr(queue) {
        return None;
    }
    let object_data = memory::read_ptr(object_array + 0x8)?;
    if !memory::is_plausible_ptr(object_data) {
        return None;
    }
    let base = memory::read_ptr(queue + 0x18)?;
    if !memory::is_plausible_ptr(base) {
        return None;
    }
    let count = memory::read::<i32>(object_data + 0x4)?;
    let index = memory::read::<i32>(object_data + 0x38)?;
    if !(1..=(1 << 20)).contains(&count) || !(0..=(1 << 22)).contains(&index) {
        return None;
    }
    let committed_end = memory::read_ptr(queue + 0x8)?;
    let count = count as usize;
    let index = index as usize;
    let end_offset = (index + count) * 0x20;
    if committed_end == 0 || committed_end < base || end_offset > committed_end - base {
        return None;
    }
    let start = base + index * 0x20;
    let length = count * 0x20;
    if !memory::is_plausible_ptr(start) || !memory::validate_range(start, length) {
        return None;
    }
    let world_tint = WORLD_COLOR.load(Ordering::Relaxed);
    let night_mult = night_rgb();
    let mut changed = 0usize;
    for i in 0..count {
        let address = (start + i * 0x20) as *mut u32;
        let current = std::ptr::read_unaligned(address);
        let out = surface_rgb(
            current,
            tint_world.then_some(world_tint),
            night.then_some(night_mult),
        );
        if out != current {
            std::ptr::write_unaligned(address, out);
            changed += 1;
        }
    }
    Some(changed)
}

unsafe extern "system" fn hk_draw_world(a1: usize, a2: usize, object_array: usize) -> usize {
    let original = ORIGINAL_DRAW_WORLD.load(Ordering::Relaxed);
    if original == 0 {
        return 0;
    }
    let call: DrawAggregateArrayFn = std::mem::transmute(original);
    let result = call(a1, a2, object_array);
    let tint_world = WORLD_COLOR_ENABLED.load(Ordering::Acquire);
    let night = NIGHT_ENABLED.load(Ordering::Acquire);
    if (!tint_world && !night) || !memory::is_plausible_ptr(object_array) {
        return result;
    }
    WORLD_HITS.fetch_add(1, Ordering::Relaxed);
    if let Some(changed) = apply_aggregate_colors(object_array, tint_world, night) {
        WORLD_TINTED.fetch_add(changed, Ordering::Relaxed);
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn prop_color(
    original: u32,
    class: u8,
    world_enabled: bool,
    world_tint: u32,
    night: bool,
    night_mult: [f32; 3],
    sky_color_enabled: bool,
    cloud_color: [u8; 4],
    sun_color: [u8; 4],
    custom_sky: bool,
    cloud_mult: [f32; 3],
    sun_factor: f32,
) -> u32 {
    let rgb_scale = |rgba: u32, c: [u8; 4]| -> u32 {
        tint_rgba(
            rgba,
            [
                c[0] as f32 / 255.0,
                c[1] as f32 / 255.0,
                c[2] as f32 / 255.0,
            ],
        )
    };
    match class {
        materials::SCENE_CLOUD => {
            if sky_color_enabled {
                rgb_scale(original, cloud_color)
            } else if custom_sky {
                0
            } else if night {
                tint_rgba(original, cloud_mult)
            } else {
                original
            }
        }
        materials::SCENE_SUN => {
            if sky_color_enabled {
                rgb_scale(original, sun_color)
            } else if custom_sky {
                0
            } else if night {
                tint_rgba(original, [sun_factor; 3])
            } else {
                original
            }
        }
        _ => {
            let paint = class == materials::SCENE_PAINT;
            if world_enabled || (paint && night) {
                surface_rgb(
                    original,
                    world_enabled.then_some(world_tint),
                    (paint && night).then_some(night_mult),
                )
            } else {
                original
            }
        }
    }
}

unsafe extern "system" fn hk_draw_prop(
    a1: usize,
    a2: usize,
    batch: usize,
    batch_count: i32,
    a5: i32,
    a6: usize,
    a7: usize,
    a8: usize,
) -> usize {
    PROP_HITS.fetch_add(1, Ordering::Relaxed);
    let original = ORIGINAL_DRAW_PROP.load(Ordering::Acquire);
    if original == 0 {
        return 0;
    }
    let call: DrawSceneObjectFn = std::mem::transmute(original);
    let tint_enabled = WORLD_COLOR_ENABLED.load(Ordering::Acquire);
    let night = NIGHT_ENABLED.load(Ordering::Acquire);
    let sky_color_enabled = SKY_COLOR_ENABLED.load(Ordering::Acquire);
    let custom_sky = CUSTOM_SKY_MATERIAL.load(Ordering::Acquire) != 0;
    let material_active = materials::is_active();
    if (!tint_enabled && !night && !sky_color_enabled && !custom_sky && !material_active)
        || !memory::is_plausible_ptr(batch)
        || batch_count <= 0
        || batch_count as usize > MAX_PROP_BATCH
    {
        return call(a1, a2, batch, batch_count, a5, a6, a7, a8);
    }
    let count = batch_count as usize;
    // Classify before the material swap replaces the primitive material with
    // the world-material clone: clouds/sun/skip tokens must match the map's
    // original material name.
    let mut originals = [const { MaybeUninit::<u32>::uninit() }; MAX_PROP_BATCH];
    let mut classes = [const { MaybeUninit::<u8>::uninit() }; MAX_PROP_BATCH];
    for index in 0..count {
        let entry = batch + index * PROP_BATCH_STRIDE;
        originals[index].write(std::ptr::read_unaligned(
            (entry + PROP_BATCH_COLOR) as *const u32,
        ));
        let material = memory::read_ptr_unchecked(entry + PROP_BATCH_MATERIAL).unwrap_or(0);
        classes[index].write(if material != 0 {
            materials::scene_material_kind(material)
        } else {
            materials::SCENE_SKIP
        });
    }
    let material_patched = if material_active {
        materials::begin_batch(batch, count)
    } else {
        0
    };
    let world_tint = WORLD_COLOR.load(Ordering::Relaxed);
    let night_mult = night_rgb();
    let cloud_mult = night_cloud_rgb();
    let sun_factor = f32::from_bits(NIGHT_SUN_FACTOR.load(Ordering::Relaxed));
    let cloud_color = SKY_CLOUD_COLOR.load(Ordering::Relaxed).to_le_bytes();
    let sun_color = SKY_SUN_COLOR.load(Ordering::Relaxed).to_le_bytes();
    let mut changed = 0usize;
    for index in 0..count {
        let original = originals[index].assume_init();
        let painted = prop_color(
            original,
            classes[index].assume_init(),
            tint_enabled,
            world_tint,
            night,
            night_mult,
            sky_color_enabled,
            cloud_color,
            sun_color,
            custom_sky,
            cloud_mult,
            sun_factor,
        );
        if painted != original {
            let address = (batch + index * PROP_BATCH_STRIDE + PROP_BATCH_COLOR) as *mut u32;
            std::ptr::write_unaligned(address, painted);
            changed += 1;
        }
    }
    PROP_TINTED.fetch_add(changed, Ordering::Relaxed);
    let result = call(a1, a2, batch, batch_count, a5, a6, a7, a8);
    for (index, saved) in originals[..count].iter().enumerate() {
        let address = (batch + index * PROP_BATCH_STRIDE + PROP_BATCH_COLOR) as *mut u32;
        std::ptr::write_unaligned(address, saved.assume_init());
    }
    if material_patched > 0 {
        materials::end_batch(material_patched);
    }
    result
}

const SKY_MATERIAL_BINDING: usize = 0xD0;
const SKY_RGB: usize = 0xE8;
static CUSTOM_SKY_MATERIAL: AtomicUsize = AtomicUsize::new(0);
static SKYBOX_CACHE: Mutex<Vec<(usize, u64, usize, usize, usize)>> = Mutex::new(Vec::new());

/// Game-thread skybox material loader (native Source 2 loader).
pub fn sync_skybox_game_thread(state: &GameState) {
    let Some(settings) = state.try_settings() else {
        return;
    };
    // Night modulates the map sky without swapping its material.
    let enabled = settings.misc.allow_writes && settings.visual.ambience.skybox;
    let idx = settings.visual.ambience.skybox_idx;
    let custom_file = settings.visual.ambience.custom_skybox_file.clone();
    drop(settings);

    let paths = &yandere_config::settings::SKYBOX_PATHS;
    let builtin = paths.len();
    if !enabled || idx == 0 {
        CUSTOM_SKY_MATERIAL.store(0, Ordering::Release);
        return;
    }
    // Indices past the built-in list address local loose skies, then the
    // manual "Local .vtex_c" slot. The local list is only needed there.
    // `Cow` keeps the per-frame builtin path allocation-free.
    let (path, custom_key): (std::borrow::Cow<'_, str>, u64) = if idx < builtin {
        (paths[idx].into(), 0)
    } else {
        let local = yandere_config::settings::local_skyboxes();
        let custom_idx = builtin + local.len();
        if idx > custom_idx {
            CUSTOM_SKY_MATERIAL.store(0, Ordering::Release);
            return;
        }
        let file = if idx == custom_idx {
            custom_file
        } else {
            local[idx - builtin].1.clone()
        };
        let Some(resource) = super::weather::register_custom_sky_file(&file) else {
            CUSTOM_SKY_MATERIAL.store(0, Ordering::Release);
            return;
        };
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        file.hash(&mut hasher);
        (resource.into(), hasher.finish())
    };
    if path.is_empty() {
        CUSTOM_SKY_MATERIAL.store(0, Ordering::Release);
        return;
    }
    let mut cache = SKYBOX_CACHE.lock();
    if let Some(&(_, _, _, _, material)) = cache
        .iter()
        .find(|&&(i, key, _, _, _)| i == idx && key == custom_key)
    {
        CUSTOM_SKY_MATERIAL.store(material, Ordering::Release);
        return;
    }
    let Some(tex_binding) = (unsafe { super::weather::preload_vtex(&path) }) else {
        cache.push((idx, custom_key, 0, 0, 0));
        CUSTOM_SKY_MATERIAL.store(0, Ordering::Release);
        return;
    };
    let vmat = format!(
        "<!-- kv3 encoding:text:version{{e21c7f3c-8a33-41c5-9977-a76d3a32aa0d}} format:generic:version{{7412167c-06e9-4698-aff2-e63eb59037e7}} -->\n{{\n\tShader = \"sky.vfx\"\n\tg_flBrightnessExposureBias = 0.0\n\tg_flRenderOnlyExposureBias = 0.0\n\tSkyTexture = resource:\"{path}\"\n\tg_tSkyTexture = resource:\"{path}\"\n}}\n"
    );
    let name = format!("materials/dev/yandere_skybox_{idx}.vmat");
    let created = unsafe { super::materials::create_vmat(&name, &vmat) };
    if let Some((mat_binding, material)) = created {
        cache.push((idx, custom_key, tex_binding, mat_binding, material));
        CUSTOM_SKY_MATERIAL.store(material, Ordering::Release);
    } else {
        cache.push((idx, custom_key, tex_binding, 0, 0));
        CUSTOM_SKY_MATERIAL.store(0, Ordering::Release);
    }
}
const SHADER_FLOAT_RVA: usize = 0x16A960;
const SHADER_INT_RVA: usize = 0x16A530;
/// Same branch-safe approach as world color: swap the verified skybox vtable
/// slot instead of copying a relative prologue.
fn install_skybox_removal() {
    let Some(base) = module_base("scenesystem.dll") else {
        return;
    };
    let slot = base + DRAW_SKYBOX_ARRAY_SLOT_RVA;
    let expected = base + DRAW_SKYBOX_ARRAY_RVA;
    let Some(original) = (unsafe { memory::read_ptr(slot) }) else {
        return;
    };
    if original != expected {
        return;
    }
    let Some(hook) =
        (unsafe { VTableHook::install_slot(slot, hk_draw_skybox_array as *const () as usize) })
    else {
        return;
    };
    ORIGINAL_DRAW_SKYBOX.store(original, Ordering::SeqCst);
    *SKYBOX_HOOK.lock() = Some(hook);
}

/// `SetupFog` is reached through three direct calls in client.dll. Replacing
/// the call sites (instead of the callee prologue) keeps relative branches in
/// the original function intact and lets us skip the pass on demand.
fn install_fog_removal() {
    let Some(target) = yandere_core::pattern::scan_module("client.dll", SIG_SETUP_FOG) else {
        return;
    };
    ORIGINAL_SETUP_FOG.store(target, Ordering::SeqCst);
    let mut hooks = Vec::new();
    for address in yandere_core::pattern::scan_module_all("client.dll", "E8 ? ? ? ?") {
        if let Some(rel) = unsafe { memory::read::<i32>(address + 1) } {
            let call = (address + 5).wrapping_add_signed(rel as isize);
            if call == target {
                if let Some(hook) =
                    unsafe { CallHook::install(address, hk_setup_fog as *const () as usize) }
                {
                    hooks.push(hook);
                }
            }
        }
    }
    *FOG_HOOKS.lock() = hooks;
}

pub fn installed() -> bool {
    ORIGINAL_DRAW_WORLD.load(Ordering::Relaxed) != 0
}

pub fn props_installed() -> bool {
    ORIGINAL_DRAW_PROP.load(Ordering::Relaxed) != 0
}

pub fn skybox_installed() -> bool {
    ORIGINAL_DRAW_SKYBOX.load(Ordering::Relaxed) != 0
}

pub fn fog_installed() -> bool {
    !FOG_HOOKS.lock().is_empty()
}

/// Whether the physical night shader is currently active. Read by the
/// exposure lock so auto exposure cannot brighten the darkened scene back.
pub fn night_active() -> bool {
    NIGHT_ENABLED.load(Ordering::Acquire)
}

pub fn diag_summary() -> String {
    format!(
        "world diag: hits={} tinted={} prop_hits={} prop_tinted={} skybox_hits={} fog_hits={} light_hooks={} light_calls={} light_hits={}",
        WORLD_HITS.load(Ordering::Relaxed),
        WORLD_TINTED.load(Ordering::Relaxed),
        PROP_HITS.load(Ordering::Relaxed),
        PROP_TINTED.load(Ordering::Relaxed),
        SKYBOX_HITS.load(Ordering::Relaxed),
        FOG_HITS.load(Ordering::Relaxed),
        LIGHT_HOOKS.lock().len() + usize::from(LIGHT_VTABLE_HOOK.lock().is_some()),
        LIGHT_CALLS.load(Ordering::Relaxed),
        LIGHT_HITS.load(Ordering::Relaxed),
    )
}

pub fn sync_settings(state: &GameState) {
    let settings = state.settings();
    let ambience = &settings.visual.ambience;
    let allowed = settings.misc.allow_writes;
    let strength = if ambience.night_shader_strength.is_finite() {
        ambience.night_shader_strength.clamp(0.0, 1.0)
    } else {
        0.72
    };
    let night = ambience.night_shader && strength > 0.0;
    // The light pass covers local lamps too. Leave their original brightness
    // intact unless a manual override was selected.
    let light_intensity = if ambience.lighting_intensity.is_finite() {
        ambience.lighting_intensity.clamp(0.0, 4.0)
    } else {
        1.0
    };
    LIGHT_COLOR.store(
        u32::from_le_bytes(ambience.lighting_color),
        Ordering::Relaxed,
    );
    LIGHT_INTENSITY.store(light_intensity.to_bits(), Ordering::Relaxed);
    LIGHT_ENABLED.store(allowed && ambience.lighting, Ordering::Release);
    let sky_remove = allowed && ambience.remove_3d_skybox;
    let manual_sky = allowed && ambience.skybox_color;
    let sky_color = ambience.sky_color;
    let fog_override = allowed && (ambience.fog || ambience.remove_skybox_fog);
    let fog_remove = ambience.remove_skybox_fog;
    let fog_end = if ambience.fog_end.is_finite() {
        ambience.fog_end.clamp(100.0, 20_000.0)
    } else {
        4000.0
    };
    let fog_density = if fog_remove {
        0.0
    } else if ambience.fog_density.is_finite() {
        ambience.fog_density.clamp(0.0, 1.0)
    } else {
        0.25
    };
    let fog_color = ambience.fog_color;
    let surface = surface_tint(ambience, allowed);
    let world_color = surface.unwrap_or([255; 4]);
    let material = allowed && ambience.world_material;
    let cloud = ambience.cloud_color;
    let sun = ambience.sun_color;
    drop(settings);
    if CLIENT_BASE_CACHED.load(Ordering::Relaxed) == 0 {
        if let Some(base) = module_base("client.dll") {
            CLIENT_BASE_CACHED.store(base, Ordering::Release);
        }
    }
    SKY_REMOVE.store(sky_remove, Ordering::Release);
    store_rgb(
        &NIGHT_R,
        &NIGHT_G,
        &NIGHT_B,
        scale_multiplier(NIGHT_WORLD_BASE, if material { 0.0 } else { strength }),
    );
    store_rgb(
        &NIGHT_SKY_R,
        &NIGHT_SKY_G,
        &NIGHT_SKY_B,
        scale_multiplier(NIGHT_SKY_BASE, strength),
    );
    store_rgb(
        &NIGHT_CLOUD_R,
        &NIGHT_CLOUD_G,
        &NIGHT_CLOUD_B,
        scale_multiplier(NIGHT_CLOUD_BASE, strength),
    );
    NIGHT_SUN_FACTOR.store((1.0 - strength).to_bits(), Ordering::Relaxed);
    NIGHT_ENABLED.store(night, Ordering::Release);
    WORLD_COLOR.store(u32::from_le_bytes(world_color), Ordering::Relaxed);
    WORLD_COLOR_ENABLED.store(surface.is_some(), Ordering::Release);
    SKY_COLOR.store(u32::from_le_bytes(sky_color), Ordering::Relaxed);
    SKY_CLOUD_COLOR.store(u32::from_le_bytes(cloud), Ordering::Relaxed);
    SKY_SUN_COLOR.store(u32::from_le_bytes(sun), Ordering::Relaxed);
    SKY_COLOR_ENABLED.store(manual_sky, Ordering::Release);
    FOG_END_BITS.store(fog_end.to_bits(), Ordering::Relaxed);
    FOG_DENSITY_BITS.store(fog_density.to_bits(), Ordering::Relaxed);
    FOG_COLOR_U32.store(u32::from_le_bytes(fog_color), Ordering::Relaxed);
    FOG_REMOVE.store(fog_remove, Ordering::Relaxed);
    FOG_OVERRIDE.store(fog_override, Ordering::Release);
}

pub fn shutdown() {
    CUSTOM_SKY_MATERIAL.store(0, Ordering::Release);
    FLASH_STRENGTH.store(0, Ordering::Release);
    LIGHT_ENABLED.store(false, Ordering::Release);
    NIGHT_ENABLED.store(false, Ordering::Release);
    SKY_COLOR_ENABLED.store(false, Ordering::Release);
    if let Some(hook) = LIGHT_VTABLE_HOOK.lock().take() {
        unsafe { hook.restore() };
    }
    LIGHT_HOOKS.lock().clear();
    WORLD_COLOR_ENABLED.store(false, Ordering::SeqCst);
    for mut hook in FOG_HOOKS.lock().drain(..) {
        unsafe { hook.remove() };
    }
    for mut hook in PROP_HOOKS.lock().drain(..) {
        unsafe { hook.remove() };
    }
    if let Some(hook) = SKYBOX_HOOK.lock().take() {
        unsafe { hook.restore() };
    }
    if let Some(hook) = WORLD_HOOK.lock().take() {
        unsafe { hook.restore() };
    }
}

unsafe extern "system" fn hk_draw_skybox_array(
    a1: usize,
    a2: usize,
    a3: usize,
    a4: i32,
    a5: i32,
    a6: usize,
    a7: usize,
    a8: usize,
) -> usize {
    let original = ORIGINAL_DRAW_SKYBOX.load(Ordering::Relaxed);
    if original == 0 {
        return 0;
    }
    SKYBOX_HITS.fetch_add(1, Ordering::Relaxed);
    if SKY_REMOVE.load(Ordering::Acquire) {
        return 0;
    }
    let original: DrawSkyboxFn = std::mem::transmute(original);
    let custom_mat = CUSTOM_SKY_MATERIAL.load(Ordering::Acquire);
    let manual = SKY_COLOR_ENABLED.load(Ordering::Acquire);
    let replace_material = custom_mat != 0;
    // amphs nightmode: custom sky colour wins, otherwise the map sky tint is
    // multiplied by k_night_sky (never replaced).
    let night_sky = NIGHT_ENABLED.load(Ordering::Acquire) && !manual;
    let tint = replace_material || manual || night_sky;
    let valid_batch = tint && a4 > 0 && a4 <= 4096;
    let descriptor = if valid_batch {
        memory::read_ptr_unchecked(a3 + (a4 as usize) * SCENE_BATCH_STRIDE - 0x58)
    } else {
        None
    };
    let mut saved_binding: Option<(usize, usize)> = None;
    if let (Some(desc), true) = (descriptor, replace_material) {
        if let Some(binding) = memory::read_ptr_unchecked(desc + SKY_MATERIAL_BINDING) {
            if let Some(orig_mat) = memory::read_ptr_unchecked(binding) {
                std::ptr::write_unaligned(binding as *mut usize, custom_mat);
                saved_binding = Some((binding, orig_mat));
            }
        }
    }
    let rgb_address = descriptor.map(|desc| desc + SKY_RGB);
    let saved_rgb = rgb_address.and_then(|addr| memory::read_unchecked::<[f32; 3]>(addr));
    if let (Some(addr), Some(rgb)) = (rgb_address, saved_rgb) {
        let replacement = if tint {
            // A replaced sky material carries its own texture tint, so start
            // neutral; the map sky keeps its engine tint as the base.
            let mut base = if replace_material { [1.0; 3] } else { rgb };
            if manual {
                let c = SKY_COLOR.load(Ordering::Relaxed).to_le_bytes();
                let mult = [
                    c[0] as f32 / 255.0,
                    c[1] as f32 / 255.0,
                    c[2] as f32 / 255.0,
                ];
                for i in 0..3 {
                    base[i] *= mult[i];
                }
            } else if night_sky {
                let mult = night_sky_rgb();
                for i in 0..3 {
                    base[i] *= mult[i];
                }
            }
            base
        } else {
            // Command pipeline: — neutralize map tint to (1,1,1) when custom skybox is active.
            [1.0, 1.0, 1.0]
        };
        std::ptr::write_unaligned(addr as *mut [f32; 3], replacement);
    }
    let result = original(a1, a2, a3, a4, a5, a6, a7, a8);
    if let Some((binding, orig_mat)) = saved_binding {
        std::ptr::write_unaligned(binding as *mut usize, orig_mat);
    }
    if let (Some(addr), Some(saved)) = (rgb_address, saved_rgb) {
        std::ptr::write_unaligned(addr as *mut [f32; 3], saved);
    }
    result
}

unsafe extern "system" fn hk_setup_fog(a1: usize, a2: usize) -> usize {
    let original = ORIGINAL_SETUP_FOG.load(Ordering::Relaxed);
    if original == 0 {
        return 0;
    }
    FOG_HITS.fetch_add(1, Ordering::Relaxed);
    let original: SetupFogFn = std::mem::transmute(original);
    if FOG_OVERRIDE.load(Ordering::Acquire) && a1 != 0 && a2 != 0 {
        let base = CLIENT_BASE_CACHED.load(Ordering::Acquire);
        if base != 0 {
            let set: unsafe extern "system" fn(usize, u32, *const FogVector) -> usize =
                std::mem::transmute(base + SHADER_FLOAT_RVA);
            let set_int: unsafe extern "system" fn(usize, u32, i32) -> usize =
                std::mem::transmute(base + SHADER_INT_RVA);
            let end = f32::from_bits(FOG_END_BITS.load(Ordering::Relaxed));
            let density = f32::from_bits(FOG_DENSITY_BITS.load(Ordering::Relaxed));
            let c = FOG_COLOR_U32.load(Ordering::Relaxed).to_le_bytes();
            let remove = FOG_REMOVE.load(Ordering::Relaxed);
            set(a1, 0x4B01FF63, &FogVector([0.0, end, 0.0, 0.0]));
            set(a1, 0x0AA49C2A, &FogVector([density, 1.0, 0.0, 0.0]));
            set(
                a1,
                0xFBF6448D,
                &FogVector([
                    c[0] as f32 / 255.0,
                    c[1] as f32 / 255.0,
                    c[2] as f32 / 255.0,
                    0.0,
                ]),
            );
            set_int(a1 + 17 * 16, 0x6E0FAD7E, i32::from(!remove));
            std::ptr::write_unaligned(a2 as *mut i32, 0i32);
            return 0;
        }
    }
    original(a1, a2)
}

#[repr(C, align(16))]
struct FogVector([f32; 4]);

const FIRE_DISCOVERY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);
const FIRE_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_millis(80);
const FIRE_DISCOVERY_BATCH: usize = 24;
const ENTITY_IDENTITY_OFFSET: usize = 0x10;
#[derive(Default)]
struct FireCache {
    discovered_at: Option<std::time::Instant>,
    refreshed_at: Option<std::time::Instant>,
    candidates: Vec<usize>,
    cursor: usize,
    entities: Vec<(usize, usize)>,
    groups: Vec<Vec<Vec3>>,
}
static FIRE_CACHE: OnceLock<Mutex<FireCache>> = OnceLock::new();

fn convex_hull_2d(pts: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut pts = pts.to_vec();
    if pts.len() < 3 {
        return pts;
    }
    pts.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    pts.dedup_by(|a, b| (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5);
    if pts.len() < 3 {
        return pts;
    }
    let cross = |o: (f32, f32), a: (f32, f32), b: (f32, f32)| {
        (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
    };
    let mut lower = Vec::with_capacity(pts.len());
    for &p in &pts {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0.0 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper = Vec::with_capacity(pts.len());
    for &p in pts.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0.0 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// Entity discovery is bounded per frame; drawing only projects cached points.
pub fn draw_world_overlay(dl: &mut DrawList, state: &GameState) {
    let Some((enabled, color)) = state
        .try_settings()
        .map(|s| (s.visual.fire_area, s.visual.fire_area_color))
    else {
        return;
    };
    let snapshot = state.snapshot();
    if !enabled || !snapshot.valid {
        if let Some(cache) = FIRE_CACHE.get() {
            *cache.lock() = FireCache::default();
        }
        return;
    }
    let mut cache = FIRE_CACHE
        .get_or_init(|| Mutex::new(FireCache::default()))
        .lock();
    let now = std::time::Instant::now();
    if cache
        .discovered_at
        .is_none_or(|last| now.duration_since(last) >= FIRE_DISCOVERY_INTERVAL)
        && cache.cursor >= cache.candidates.len()
    {
        cache.candidates = unsafe { EntityList::iterate() }
            .into_iter()
            .map(|(_, entity)| entity)
            .collect();
        cache.cursor = 0;
        cache.discovered_at = Some(now);
    }
    let end = (cache.cursor + FIRE_DISCOVERY_BATCH).min(cache.candidates.len());
    for index in cache.cursor..end {
        let entity = cache.candidates[index];
        unsafe {
            let Some(identity) = memory::read_ptr_unchecked(entity + ENTITY_IDENTITY_OFFSET) else {
                continue;
            };
            let Some(name) = memory::read_ptr_unchecked(identity + ENTITY_DESIGNER_NAME) else {
                continue;
            };
            let name = memory::read_cstr_unchecked(name, 32).unwrap_or_default();
            if (name == "inferno" || name == "C_Inferno")
                && !cache.entities.contains(&(entity, identity))
            {
                cache.entities.push((entity, identity));
            }
        }
    }
    cache.cursor = end;
    if cache
        .refreshed_at
        .is_none_or(|last| now.duration_since(last) >= FIRE_REFRESH_INTERVAL)
    {
        let pos_off = crate::combat::weapon::field("C_Inferno", "m_firePositions")
            .unwrap_or(INFERNO_FIRE_POSITIONS);
        let burn_off = crate::combat::weapon::field("C_Inferno", "m_bFireIsBurning");
        let count_off =
            crate::combat::weapon::field("C_Inferno", "m_fireCount").unwrap_or(INFERNO_FIRE_COUNT);
        let life_off = crate::combat::weapon::field("C_Inferno", "m_nFireLifetime")
            .unwrap_or(INFERNO_LIFETIME);
        let max_off = pos_off
            .max(count_off + 4)
            .max(life_off + 4)
            .max(burn_off.map_or(0, |o| o + INFERNO_MAX_FIRES));
        let mut groups = Vec::new();
        cache.entities.retain(|&(entity, identity)| unsafe {
            if memory::read_ptr(entity + ENTITY_IDENTITY_OFFSET) != Some(identity)
                || !memory::validate_range(entity, max_off)
            {
                return false;
            }
            let count = memory::read_unchecked::<i32>(entity + count_off).unwrap_or(-1);
            if count < 0 || count as usize > INFERNO_MAX_FIRES {
                return false;
            }
            if count == 0 {
                return true;
            }
            let start = entity + pos_off;
            if !memory::validate_range(start, count as usize * std::mem::size_of::<Vec3>()) {
                return false;
            }
            let mut group = Vec::with_capacity(count as usize);
            for index in 0..count as usize {
                if let Some(burn) = burn_off {
                    if memory::read_unchecked::<u8>(entity + burn + index).unwrap_or(0) == 0 {
                        continue;
                    }
                }
                if let Some(point) =
                    memory::read_unchecked::<Vec3>(start + index * std::mem::size_of::<Vec3>())
                {
                    if point.x.is_finite() && point.y.is_finite() && point.z.is_finite() {
                        group.push(point);
                    }
                }
            }
            if !group.is_empty() {
                groups.push(group);
            }
            true
        });
        cache.groups = groups;
        cache.refreshed_at = Some(now);
    }
    let fill = [color[0], color[1], color[2], (color[3] / 3).max(24)];
    for group in &cache.groups {
        let mut projected = Vec::with_capacity(group.len());
        for &point in group {
            let Some(screen) = w2s(
                &snapshot.view_matrix,
                point,
                snapshot.screen_w,
                snapshot.screen_h,
            ) else {
                continue;
            };
            if screen.x.is_finite() && screen.y.is_finite() {
                projected.push((screen.x, screen.y));
            }
        }
        if projected.len() >= 3 {
            let hull = convex_hull_2d(&projected);
            if hull.len() >= 3 {
                dl.convex_poly(&hull, fill);
                let mut closed = hull;
                closed.push(closed[0]);
                dl.polyline(&closed, 1.5, color);
                continue;
            }
        }
        for &(x, y) in &projected {
            if x >= 0.0 && y >= 0.0 && x <= snapshot.screen_w && y <= snapshot.screen_h {
                dl.circle_filled(x, y, 4.0, color);
            }
        }
    }
}
