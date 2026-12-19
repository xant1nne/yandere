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
const WORLD_MESH_STRIDE: usize = 0x50;
const WORLD_MESH_COLOR: usize = 0x28;
const MAX_WORLD_MESHES: usize = 8192;
const PROP_BATCH_STRIDE: usize = 0x70;
const PROP_BATCH_COLOR: usize = 0x50;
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
static FLASH_COLOR: AtomicU32 = AtomicU32::new(u32::MAX);
static FLASH_STRENGTH: AtomicU32 = AtomicU32::new(0);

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
    let flash = f32::from_bits(FLASH_STRENGTH.load(Ordering::Acquire));
    if (!lighting && flash <= 0.0) || !memory::is_plausible_ptr(object) {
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

    static OBSERVED_LIGHT: Mutex<[f32; 3]> = Mutex::new([0.0; 3]);

    unsafe extern "system" fn light_original(a1: usize, object: usize, a3: usize) -> usize {
        *OBSERVED_LIGHT.lock() =
            std::ptr::read_unaligned((object + LIGHT_COLOR_OFFSET) as *const [f32; 3]);
        a1 ^ a3
    }

    #[test]
    fn scene_light_color_is_overridden_only_during_the_original_call() {
        let mut object = [0u8; 0x100];
        let address = object.as_mut_ptr() as usize;
        let saved = [1.5f32, 2.5, 3.5];
        let original = LIGHT_ORIGINAL.swap(light_original as *const () as usize, Ordering::AcqRel);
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

    unsafe extern "system" fn aggregate_original(_: usize, _: usize, object_array: usize) -> usize {
        let head = std::ptr::read_unaligned(object_array as *const usize);
        let object = std::ptr::read_unaligned((head + 0x28) as *const usize);
        let meshes = std::ptr::read_unaligned((object + 0x168) as *const usize);
        OBSERVED_WORLD_COLOR.store(
            std::ptr::read_unaligned((meshes + WORLD_MESH_COLOR) as *const u32),
            Ordering::Relaxed,
        );
        0xC0DE
    }

    #[test]
    fn world_mesh_tint_exists_only_during_original_draw() {
        let mut meshes = [0u8; WORLD_MESH_STRIDE * 2];
        let mut object = [0u8; 0x200];
        let mut head = [0u8; 0x40];
        let mut object_array = [0usize; 1];
        let mesh_base = meshes.as_mut_ptr() as usize;
        unsafe {
            std::ptr::write_unaligned((mesh_base + WORLD_MESH_COLOR) as *mut u32, 0x4433_2211);
            std::ptr::write_unaligned(
                (mesh_base + WORLD_MESH_STRIDE + WORLD_MESH_COLOR) as *mut u32,
                0x8877_6655,
            );
            std::ptr::write_unaligned(
                (object.as_mut_ptr() as usize + 0x168) as *mut usize,
                mesh_base,
            );
            std::ptr::write_unaligned((object.as_mut_ptr() as usize + 0x194) as *mut i32, 2);
            std::ptr::write_unaligned(
                (head.as_mut_ptr() as usize + 0x28) as *mut usize,
                object.as_mut_ptr() as usize,
            );
        }
        object_array[0] = head.as_mut_ptr() as usize;
        let old =
            ORIGINAL_DRAW_WORLD.swap(aggregate_original as *const () as usize, Ordering::SeqCst);
        WORLD_COLOR.store(0xFFAA_BBCC, Ordering::Relaxed);
        WORLD_COLOR_ENABLED.store(true, Ordering::Release);
        let result = unsafe { hk_draw_world(1, 2, object_array.as_mut_ptr() as usize) };
        WORLD_COLOR_ENABLED.store(false, Ordering::Release);
        ORIGINAL_DRAW_WORLD.store(old, Ordering::SeqCst);
        assert_eq!(result, 0xC0DE);
        assert_eq!(OBSERVED_WORLD_COLOR.load(Ordering::Relaxed), 0x44AA_BBCC);
        assert_eq!(
            unsafe { std::ptr::read_unaligned((mesh_base + WORLD_MESH_COLOR) as *const u32) },
            0x4433_2211
        );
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
        assert_eq!(OBSERVED_PROP_COLOR.load(Ordering::Relaxed), 0xFFAA_BBCC);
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
static WORLD_COLOR: AtomicU32 = AtomicU32::new(u32::MAX);
static SKY_REMOVE: AtomicBool = AtomicBool::new(false);
static SKY_TINT_ENABLED: AtomicBool = AtomicBool::new(false);
static SKY_TINT_COLOR: AtomicU32 = AtomicU32::new(u32::MAX);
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

unsafe extern "system" fn hk_draw_world(a1: usize, a2: usize, object_array: usize) -> usize {
    let original = ORIGINAL_DRAW_WORLD.load(Ordering::Relaxed);
    if original == 0 {
        return 0;
    }
    let call: DrawAggregateArrayFn = std::mem::transmute(original);
    if !WORLD_COLOR_ENABLED.load(Ordering::Relaxed) || !memory::is_plausible_ptr(object_array) {
        return call(a1, a2, object_array);
    }
    WORLD_HITS.fetch_add(1, Ordering::Relaxed);
    let head = std::ptr::read_unaligned(object_array as *const usize);
    if !memory::is_plausible_ptr(head) {
        return call(a1, a2, object_array);
    }
    let object = std::ptr::read_unaligned((head + 0x28) as *const usize);
    if !memory::is_plausible_ptr(object) {
        return call(a1, a2, object_array);
    }
    let meshes = std::ptr::read_unaligned((object + 0x168) as *const usize);
    let count = std::ptr::read_unaligned((object + 0x194) as *const i32);
    if !memory::is_plausible_ptr(meshes) || count <= 0 || count as usize > MAX_WORLD_MESHES {
        return call(a1, a2, object_array);
    }
    let count = count as usize;
    let tint = WORLD_COLOR.load(Ordering::Relaxed).to_le_bytes();
    // MaybeUninit avoids clearing a 32 KiB stack buffer on every scene call.
    let mut originals = [const { MaybeUninit::<u32>::uninit() }; MAX_WORLD_MESHES];
    for (index, saved) in originals[..count].iter_mut().enumerate() {
        let address = meshes + index * WORLD_MESH_STRIDE + WORLD_MESH_COLOR;
        let original = std::ptr::read_unaligned(address as *const u32);
        saved.write(original);
        let alpha = original.to_le_bytes()[3];
        std::ptr::write_unaligned(
            address as *mut u32,
            u32::from_le_bytes([tint[0], tint[1], tint[2], alpha]),
        );
    }
    WORLD_TINTED.fetch_add(count, Ordering::Relaxed);
    let result = call(a1, a2, object_array);
    for (index, saved) in originals[..count].iter().enumerate() {
        std::ptr::write_unaligned(
            (meshes + index * WORLD_MESH_STRIDE + WORLD_MESH_COLOR) as *mut u32,
            saved.assume_init(),
        );
    }
    result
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
    let material_active = materials::is_active();
    if (!tint_enabled && !material_active)
        || !memory::is_plausible_ptr(batch)
        || batch_count <= 0
        || batch_count as usize > MAX_PROP_BATCH
    {
        return call(a1, a2, batch, batch_count, a5, a6, a7, a8);
    }
    let count = batch_count as usize;
    // World material swaps the clone in (+0x20/+0x28) and tints; the world-color
    // pass then overrides the tint. `end_batch` restores the material afterwards.
    let material_patched = if material_active {
        materials::begin_batch(batch, count)
    } else {
        0
    };
    let mut originals = [const { MaybeUninit::<u32>::uninit() }; MAX_PROP_BATCH];
    let painted = if tint_enabled {
        let tint = WORLD_COLOR.load(Ordering::Relaxed);
        for (index, saved) in originals[..count].iter_mut().enumerate() {
            let address = batch + index * PROP_BATCH_STRIDE + PROP_BATCH_COLOR;
            saved.write(std::ptr::read_unaligned(address as *const u32));
            std::ptr::write_unaligned(address as *mut u32, tint);
        }
        PROP_TINTED.fetch_add(count, Ordering::Relaxed);
        count
    } else {
        0
    };
    let result = call(a1, a2, batch, batch_count, a5, a6, a7, a8);
    for (index, saved) in originals[..painted].iter().enumerate() {
        std::ptr::write_unaligned(
            (batch + index * PROP_BATCH_STRIDE + PROP_BATCH_COLOR) as *mut u32,
            saved.assume_init(),
        );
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
    let night = settings.visual.ambience.night_shader;
    // Night is a render-side override. It must not depend on the inventory
    // mutation gate; only the explicit custom/selected skybox remains gated.
    let enabled = night || (settings.misc.allow_writes && settings.visual.ambience.skybox);
    // Rain Night is the physical night pass fallback; an explicitly selected
    // skybox always wins, including a user supplied cubemap.
    let idx = if night && !settings.visual.ambience.skybox {
        12
    } else {
        settings.visual.ambience.skybox_idx
    };
    let custom_file = settings.visual.ambience.custom_skybox_file.clone();
    drop(settings);

    let paths = &yandere_config::settings::SKYBOX_PATHS;
    let custom_idx = paths.len();
    if !enabled || idx == 0 || idx > custom_idx {
        CUSTOM_SKY_MATERIAL.store(0, Ordering::Release);
        return;
    }
    let path = if idx == custom_idx {
        if !super::weather::set_custom_skybox_file(&custom_file) {
            CUSTOM_SKY_MATERIAL.store(0, Ordering::Release);
            return;
        }
        "materials/embedded/yandere_custom_sky.vtex"
    } else {
        paths[idx]
    };
    let custom_key = if idx == custom_idx {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        custom_file.hash(&mut hasher);
        hasher.finish()
    } else {
        0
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
    let Some(tex_binding) = (unsafe { super::weather::preload_vtex(path) }) else {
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
    // Night shader is a render-side scene override; do not silently disable it
    // because the unrelated inventory/mutation gate is closed.
    let night = ambience.night_shader;
    let night_strength = if ambience.night_shader_strength.is_finite() {
        ambience.night_shader_strength.clamp(0.0, 1.0)
    } else {
        0.72
    };
    let light_intensity = if night {
        1.0 - night_strength * 0.82
    } else if ambience.lighting_intensity.is_finite() {
        ambience.lighting_intensity.clamp(0.0, 4.0)
    } else {
        1.0
    };
    let light_color = if night {
        [112, 138, 190, 255]
    } else {
        ambience.lighting_color
    };
    LIGHT_COLOR.store(u32::from_le_bytes(light_color), Ordering::Relaxed);
    LIGHT_INTENSITY.store(light_intensity.to_bits(), Ordering::Relaxed);
    LIGHT_ENABLED.store(night || (allowed && ambience.lighting), Ordering::Release);
    let sky_remove = allowed && ambience.remove_3d_skybox;
    let sky_tint = night || (allowed && ambience.skybox_color);
    let sky_color = if night {
        [40, 54, 88, 255]
    } else {
        ambience.sky_color
    };
    let fog_override = night || (allowed && (ambience.fog || ambience.remove_skybox_fog));
    let fog_remove = ambience.remove_skybox_fog;
    let fog_end = if ambience.fog_end.is_finite() {
        ambience.fog_end.clamp(100.0, 20_000.0)
    } else {
        4000.0
    };
    let fog_density = if fog_remove {
        0.0
    } else if night {
        0.035 + night_strength * 0.055
    } else if ambience.fog_density.is_finite() {
        ambience.fog_density.clamp(0.0, 1.0)
    } else {
        0.25
    };
    let fog_color = if night {
        [25, 35, 58, 255]
    } else {
        ambience.fog_color
    };
    let world_color = if night {
        let floor = 1.0 - night_strength * 0.68;
        [
            (104.0 * floor) as u8,
            (126.0 * floor) as u8,
            (174.0 * floor) as u8,
            255,
        ]
    } else {
        ambience.world_color_tint
    };
    let world_color_enabled = night || (allowed && ambience.world_color);
    drop(settings);
    if CLIENT_BASE_CACHED.load(Ordering::Relaxed) == 0 {
        if let Some(base) = module_base("client.dll") {
            CLIENT_BASE_CACHED.store(base, Ordering::Release);
        }
    }
    SKY_REMOVE.store(sky_remove, Ordering::Release);
    WORLD_COLOR.store(u32::from_le_bytes(world_color), Ordering::Relaxed);
    WORLD_COLOR_ENABLED.store(world_color_enabled, Ordering::Release);
    SKY_TINT_COLOR.store(u32::from_le_bytes(sky_color), Ordering::Relaxed);
    SKY_TINT_ENABLED.store(sky_tint, Ordering::Release);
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
    let tint = SKY_TINT_ENABLED.load(Ordering::Acquire);
    let valid_batch = (custom_mat != 0 || tint) && a4 > 0 && a4 <= 4096;
    let descriptor = if valid_batch {
        memory::read_ptr_unchecked(a3 + (a4 as usize) * SCENE_BATCH_STRIDE - 0x58)
    } else {
        None
    };
    let mut saved_binding: Option<(usize, usize)> = None;
    if let (Some(desc), true) = (descriptor, custom_mat != 0) {
        if let Some(binding) = memory::read_ptr_unchecked(desc + SKY_MATERIAL_BINDING) {
            if let Some(orig_mat) = memory::read_ptr_unchecked(binding) {
                std::ptr::write_unaligned(binding as *mut usize, custom_mat);
                saved_binding = Some((binding, orig_mat));
            }
        }
    }
    let rgb_address = descriptor.map(|desc| desc + SKY_RGB);
    let saved_rgb = rgb_address.and_then(|addr| memory::read_unchecked::<[f32; 3]>(addr));
    if let (Some(addr), Some(_)) = (rgb_address, saved_rgb) {
        let replacement = if tint {
            let c = SKY_TINT_COLOR.load(Ordering::Relaxed).to_le_bytes();
            [
                c[0] as f32 / 255.0,
                c[1] as f32 / 255.0,
                c[2] as f32 / 255.0,
            ]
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
