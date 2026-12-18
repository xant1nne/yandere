// Config: build-gated parent GeneratePrimitives hook and KV3 API.
// Layer ordering/material definitions ported from user-provided wallbang-main.
use super::*;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;
use yandere_config::offsets::{ENTITY_IDENTITY, PAWN_HEALTH, PAWN_TEAM};
use yandere_config::settings::{ChamsPreset, ChamsSettings};
use yandere_config::signatures::ANIM_SCENE_GENERATE_PRIMITIVES_SLOT_RVA;
use yandere_core::hooks::VTableHook;
use yandere_core::{entity::EntityList, pawn::Pawn};

const CLASS_FROM_IDENTITY: usize = 0x8;
const CLASS_SCHEMA_INFO: usize = 0x8;
const CLASS_SCHEMA_INFO_ALTERNATE: usize = 0x10;
const SCHEMA_CLASS_NAME: usize = 0x8;
const DRAW_ORDER: usize = 0x58;
const DRAW_FLAGS: usize = 0x62;
const DRAW_LAST: u16 = 8;
const CHAMS_COUNT: usize = 20;
/// Ignorez (XQZ) twin for each visible material, mirroring subtick
/// `cham_ids::to_occluded_cham` (`settings.hpp:909-949`): the dedicated
/// ignorez bodies already live at indices 11..=18 of `SOURCES`, and the three
/// materials without a twin (metallic, electric, pearl) fall back to `flat`'s
/// ignorez body (index 13), exactly like the `default:` case.
const OCCLUDED_SOURCE: [usize; CHAMS_COUNT] = [
    11, 13, 13, 13, 14, 15, 16, 13, 17, 18, 13, 11, 12, 13, 14, 15, 16, 17, 18, 19,
];
const SIG_ANIM_DRAW_ARRAY: &str = "48 8B C4 48 89 50 10 48 89 48 08 53 56 41 57 48";
const ANIM_VTABLE_START_RVA: usize = ANIM_SCENE_GENERATE_PRIMITIVES_SLOT_RVA - 4 * 8;
type DrawArrayFn =
    unsafe extern "system" fn(usize, usize, usize, i32, usize, usize, usize) -> usize;
static DRAW_ARRAY_HOOK: Mutex<Option<VTableHook>> = Mutex::new(None);
static DRAW_ARRAY_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static ENABLED: AtomicBool = AtomicBool::new(false);
static WANTED: AtomicBool = AtomicBool::new(false);
static SETTINGS: parking_lot::RwLock<Option<(ChamsSettings, usize, u8)>> =
    parking_lot::RwLock::new(None);
static MATERIALS: OnceLock<([usize; CHAMS_COUNT], [usize; CHAMS_COUNT])> = OnceLock::new();
static MATERIALS_IGNOREZ: OnceLock<([usize; CHAMS_COUNT], [usize; CHAMS_COUNT])> = OnceLock::new();
static HOOK_CALLS: AtomicUsize = AtomicUsize::new(0);
static SKIPPED: AtomicUsize = AtomicUsize::new(0);
static PATCHED: AtomicUsize = AtomicUsize::new(0);
static FAILED: AtomicUsize = AtomicUsize::new(0);
/// Bit `i` set when `SOURCES`/`OCCLUDED_SOURCE` index `i` failed to build.
static FAILED_MASK: AtomicUsize = AtomicUsize::new(0);
static OWNER_MISSES: AtomicUsize = AtomicUsize::new(0);
static CLASS_MISSES: AtomicUsize = AtomicUsize::new(0);
// `select` returned no preset group for the entity's class (normal filtering,
// e.g. world/prop scenes) vs. the group exists but every layer is disabled.
static PRESET_CLASS_UNMATCHED: AtomicUsize = AtomicUsize::new(0);
static PRESET_DISABLED: AtomicUsize = AtomicUsize::new(0);

pub(super) fn active() -> bool {
    ENABLED.load(Ordering::Acquire)
}
pub(super) fn is_wanted() -> bool {
    WANTED.load(Ordering::Acquire)
}
pub(super) fn diagnostics() -> String {
    let created = MATERIALS
        .get()
        .map_or(0, |(_, m)| m.iter().filter(|&&p| p != 0).count());
    let ignorez = MATERIALS_IGNOREZ
        .get()
        .map_or(0, |(_, m)| m.iter().filter(|&&p| p != 0).count());
    format!(
        "chams active={} created={} ignorez={} failed={} failed_mask=0x{:05X} calls={} skipped={} patched={} owner_miss={} class_miss={} preset_class_miss={} preset_off={}",
        active(),
        created,
        ignorez,
        FAILED.load(Ordering::Relaxed),
        FAILED_MASK.load(Ordering::Relaxed),
        HOOK_CALLS.load(Ordering::Relaxed),
        SKIPPED.load(Ordering::Relaxed),
        PATCHED.load(Ordering::Relaxed),
        OWNER_MISSES.load(Ordering::Relaxed),
        CLASS_MISSES.load(Ordering::Relaxed),
        PRESET_CLASS_UNMATCHED.load(Ordering::Relaxed),
        PRESET_DISABLED.load(Ordering::Relaxed)
    )
}
pub(super) fn disable() {
    WANTED.store(false, Ordering::Release);
    ENABLED.store(false, Ordering::Release);
}
pub(super) unsafe fn shutdown() {
    disable();
    if let Some(hook) = DRAW_ARRAY_HOOK.lock().take() {
        hook.restore();
    }
}
unsafe fn install_draw_array_hook() -> bool {
    if DRAW_ARRAY_HOOK.lock().is_some() {
        return true;
    }
    let Some(base) = module_base("scenesystem.dll") else {
        return false;
    };
    let Some(target) = scan_module("scenesystem.dll", SIG_ANIM_DRAW_ARRAY) else {
        return false;
    };
    let vtable = base + ANIM_VTABLE_START_RVA;
    let mut found_slot = 0usize;
    for i in 0..32 {
        let slot = vtable + i * 8;
        if memory::read_ptr(slot) == Some(target) {
            found_slot = slot;
            break;
        }
    }
    if found_slot == 0 {
        return false;
    }
    DRAW_ARRAY_ORIGINAL.store(target, Ordering::Release);
    let Some(hook) = VTableHook::install_slot(found_slot, hk_draw_array as *const () as usize)
    else {
        return false;
    };
    *DRAW_ARRAY_HOOK.lock() = Some(hook);
    true
}
unsafe extern "system" fn hk_draw_array(
    desc: usize,
    a2: usize,
    mesh_draw: usize,
    count: i32,
    a5: usize,
    a6: usize,
    a7: usize,
) -> usize {
    let original = DRAW_ARRAY_ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return 0;
    }
    let call: DrawArrayFn = std::mem::transmute(original);
    if !active()
        || !yandere_core::mutation::is_allowed()
        || count <= 0
        || count > 64
        || !memory::is_plausible_ptr(mesh_draw)
    {
        return call(desc, a2, mesh_draw, count, a5, a6, a7);
    }
    HOOK_CALLS.fetch_add(1, Ordering::Relaxed);
    let Some(scene) = read_engine_ptr(mesh_draw + PRIMITIVE_SCENE_OBJECT) else {
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return call(desc, a2, mesh_draw, count, a5, a6, a7);
    };
    let Some(handle) = memory::read::<u32>(scene.checked_add(SCENE_OWNER_HANDLE).unwrap_or(0))
    else {
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return call(desc, a2, mesh_draw, count, a5, a6, a7);
    };
    if handle == INVALID_HANDLE || handle & 0x7fff == 0x7fff {
        OWNER_MISSES.fetch_add(1, Ordering::Relaxed);
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return call(desc, a2, mesh_draw, count, a5, a6, a7);
    }
    let Some(entity) = EntityList::slot((handle & 0x7fff) as usize) else {
        OWNER_MISSES.fetch_add(1, Ordering::Relaxed);
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return call(desc, a2, mesh_draw, count, a5, a6, a7);
    };
    let Some(class) = class_name(entity) else {
        CLASS_MISSES.fetch_add(1, Ordering::Relaxed);
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return call(desc, a2, mesh_draw, count, a5, a6, a7);
    };
    let preset = {
        let settings = SETTINGS.read();
        let Some((settings, local, local_team)) = settings.as_ref() else {
            SKIPPED.fetch_add(1, Ordering::Relaxed);
            return call(desc, a2, mesh_draw, count, a5, a6, a7);
        };
        let team = memory::read::<u8>(entity + PAWN_TEAM).unwrap_or(0);
        let dead = memory::read::<i32>(entity + PAWN_HEALTH).is_some_and(|h| h <= 0);
        select(
            settings,
            &class,
            entity == *local,
            team >= 2 && *local_team >= 2 && team != *local_team,
            dead,
        )
        .cloned()
    };
    let Some(preset) = preset else {
        PRESET_CLASS_UNMATCHED.fetch_add(1, Ordering::Relaxed);
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return call(desc, a2, mesh_draw, count, a5, a6, a7);
    };
    if !wanted(&preset) {
        PRESET_DISABLED.fetch_add(1, Ordering::Relaxed);
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return call(desc, a2, mesh_draw, count, a5, a6, a7);
    };
    let Some((_, materials)) = MATERIALS.get() else {
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return call(desc, a2, mesh_draw, count, a5, a6, a7);
    };
    let materials_z = MATERIALS_IGNOREZ.get().map(|(_, m)| m);
    let layers = [&preset.secondary, &preset.primary, &preset.overlay];
    let mut resolved = Vec::with_capacity(3);
    for (i, layer) in layers.into_iter().enumerate().filter(|(_, l)| l.enabled) {
        // Secondary (XQZ) must be the ignorez twin. Never substitute the
        // visible material: that made Primary and Behind-walls look identical.
        let material = if i == 0 {
            materials_z.and_then(|mz| mz.get(layer.material).copied().filter(|&m| m != 0))
        } else {
            materials.get(layer.material).copied().filter(|&m| m != 0)
        };
        if let Some(material) = material {
            resolved.push((material, u32::from_le_bytes(layer.color)));
        }
    }
    if resolved.is_empty() {
        return call(desc, a2, mesh_draw, count, a5, a6, a7);
    }
    let n = count as usize;
    let mut saved = [(0usize, 0usize, 0u32); 64];
    for idx in 0..n {
        let entry = mesh_draw + idx * PRIMITIVE_STRIDE;
        saved[idx] = (
            std::ptr::read_unaligned((entry + PRIMITIVE_MATERIAL) as *const usize),
            std::ptr::read_unaligned((entry + PRIMITIVE_MATERIAL_FOR_MODE) as *const usize),
            std::ptr::read_unaligned((entry + PRIMITIVE_COLOR) as *const u32),
        );
    }
    let mut rv = 0usize;
    if !preset.primary.enabled && !preset.secondary.enabled {
        rv = call(desc, a2, mesh_draw, count, a5, a6, a7);
    }
    for (material, color) in resolved {
        for idx in 0..n {
            let entry = mesh_draw + idx * PRIMITIVE_STRIDE;
            std::ptr::write_unaligned((entry + PRIMITIVE_MATERIAL) as *mut usize, material);
            std::ptr::write_unaligned(
                (entry + PRIMITIVE_MATERIAL_FOR_MODE) as *mut usize,
                material,
            );
            std::ptr::write_unaligned((entry + PRIMITIVE_COLOR) as *mut u32, color);
        }
        rv = call(desc, a2, mesh_draw, count, a5, a6, a7);
        PATCHED.fetch_add(n, Ordering::Relaxed);
    }
    for idx in 0..n {
        let entry = mesh_draw + idx * PRIMITIVE_STRIDE;
        std::ptr::write_unaligned((entry + PRIMITIVE_MATERIAL) as *mut usize, saved[idx].0);
        std::ptr::write_unaligned(
            (entry + PRIMITIVE_MATERIAL_FOR_MODE) as *mut usize,
            saved[idx].1,
        );
        std::ptr::write_unaligned((entry + PRIMITIVE_COLOR) as *mut u32, saved[idx].2);
    }
    rv
}
fn wanted(p: &ChamsPreset) -> bool {
    p.enabled && (p.primary.enabled || p.secondary.enabled || p.overlay.enabled)
}
pub(super) fn sync(state: &GameState, settings: ChamsSettings, allowed: bool) {
    let wanted = allowed
        && [
            &settings.enemy,
            &settings.team,
            &settings.local,
            &settings.weapon,
            &settings.arms,
        ]
        .into_iter()
        .chain(settings.ragdoll.iter())
        .any(wanted);
    if !wanted || yandere_core::modules::build_supported() != Some(true) {
        disable();
        return;
    }
    let Some(snapshot) = state.try_snapshot() else {
        return;
    };
    if !snapshot.valid {
        disable();
        return;
    }
    let local = snapshot.local_address;
    let team = Pawn::new(local).team().unwrap_or(0) as u8;
    drop(snapshot);
    WANTED.store(true, Ordering::Release);
    *SETTINGS.write() = Some((settings, local, team));
    ensure_materials();
}
pub(super) fn ensure_materials() {
    if !is_wanted() {
        ENABLED.store(false, Ordering::Release);
        return;
    }
    // Native creation occurs on the host render thread, never inside a scene callback.
    if MATERIALS.get().is_none() && symbols_ready() {
        MATERIALS.get_or_init(|| unsafe { initialize(false) });
        MATERIALS_IGNOREZ.get_or_init(|| unsafe { initialize(true) });
    }
    let hooked = unsafe { install_draw_array_hook() };
    ENABLED.store(hooked && MATERIALS.get().is_some(), Ordering::Release);
}
unsafe fn initialize(ignorez: bool) -> ([usize; CHAMS_COUNT], [usize; CHAMS_COUNT]) {
    let mut bindings = [0; CHAMS_COUNT];
    let mut materials = [0; CHAMS_COUNT];
    let Some(create) = scan_module("materialsystem2.dll", SIG_CREATE_MATERIAL) else {
        FAILED.fetch_add(CHAMS_COUNT, Ordering::Relaxed);
        return (bindings, materials);
    };
    let Ok(kv3) = super::super::kv3::Api::resolve() else {
        FAILED.fetch_add(CHAMS_COUNT, Ordering::Relaxed);
        return (bindings, materials);
    };
    let suffix = if ignorez { "_z" } else { "" };
    for i in 0..CHAMS_COUNT {
        // Reuse the dedicated ignorez bodies instead of string-patching every
        // visible shader: injecting Z flags into shaders that do not declare
        // them made CreateMaterial reject the twins.
        let source =
            super::super::chams_materials::SOURCES[if ignorez { OCCLUDED_SOURCE[i] } else { i }];
        let name = format!("materials/yandere/chams_{i}{suffix}.vmat");
        if let Some((binding, material)) = create_one_material(
            &name,
            source,
            kv3,
            std::mem::transmute::<usize, CreateMaterialFn>(create),
        ) {
            bindings[i] = binding;
            materials[i] = material;
        } else {
            FAILED.fetch_add(1, Ordering::Relaxed);
            FAILED_MASK.fetch_or(1 << i, Ordering::Relaxed);
        }
    }
    (bindings, materials)
}
unsafe fn class_name(entity: usize) -> Option<String> {
    let identity = memory::read_ptr(entity + ENTITY_IDENTITY)?;
    let class = memory::read_ptr(identity + CLASS_FROM_IDENTITY)?;
    // Supplied reference entities.cpp: class-info name at +8/+10, either
    // direct or through schema binding +8. +58 was not this build's name chain.
    for offset in [CLASS_SCHEMA_INFO, CLASS_SCHEMA_INFO_ALTERNATE] {
        let Some(info) = memory::read_ptr(class + offset) else {
            continue;
        };
        for name in [Some(info), memory::read_ptr(info + SCHEMA_CLASS_NAME)]
            .into_iter()
            .flatten()
        {
            if let Some(text) = memory::read_cstr(name, 128).filter(|s| {
                s.starts_with("C_") && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            }) {
                return Some(text);
            }
        }
    }
    None
}
fn select<'a>(
    s: &'a ChamsSettings,
    class: &str,
    local: bool,
    enemy: bool,
    dead: bool,
) -> Option<&'a ChamsPreset> {
    match class {
        "C_CS2HudModelArms" => Some(&s.arms),
        "C_CS2HudModelWeapon" => Some(&s.weapon),
        "C_CSRagdoll" => {
            let index = if local {
                2
            } else if enemy {
                0
            } else {
                1
            };
            s.ragdoll.get(index)
        }
        "C_CSPlayerPawn" => {
            let index = if local {
                2
            } else if enemy {
                0
            } else {
                1
            };
            if dead {
                s.ragdoll.get(index)
            } else {
                Some(if local {
                    &s.local
                } else if enemy {
                    &s.enemy
                } else {
                    &s.team
                })
            }
        }
        _ => None,
    }
}
pub(super) unsafe fn generate(
    call: GeneratePrimitivesFn,
    this: usize,
    scene: usize,
    view: usize,
    buffer: usize,
) -> bool {
    if !active() || !yandere_core::mutation::is_allowed() {
        return false;
    }
    HOOK_CALLS.fetch_add(1, Ordering::Relaxed);
    let Some(handle) = memory::read::<u32>(scene.checked_add(SCENE_OWNER_HANDLE).unwrap_or(0))
    else {
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    if handle == INVALID_HANDLE || handle & 0x7fff == 0x7fff {
        OWNER_MISSES.fetch_add(1, Ordering::Relaxed);
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    let Some(entity) = EntityList::slot((handle & 0x7fff) as usize) else {
        OWNER_MISSES.fetch_add(1, Ordering::Relaxed);
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    let Some(class) = class_name(entity) else {
        CLASS_MISSES.fetch_add(1, Ordering::Relaxed);
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    let preset = {
        let settings = SETTINGS.read();
        let Some((settings, local, local_team)) = settings.as_ref() else {
            SKIPPED.fetch_add(1, Ordering::Relaxed);
            return false;
        };
        let team = memory::read::<u8>(entity + PAWN_TEAM).unwrap_or(0);
        let dead = memory::read::<i32>(entity + PAWN_HEALTH).is_some_and(|h| h <= 0);
        select(
            settings,
            &class,
            entity == *local,
            team >= 2 && *local_team >= 2 && team != *local_team,
            dead,
        )
        .cloned()
    };
    let Some(preset) = preset else {
        PRESET_CLASS_UNMATCHED.fetch_add(1, Ordering::Relaxed);
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    if !wanted(&preset) {
        PRESET_DISABLED.fetch_add(1, Ordering::Relaxed);
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    let Some((_, materials)) = MATERIALS.get() else {
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    let materials_z = MATERIALS_IGNOREZ.get().map(|(_, m)| m);
    let layers = [&preset.secondary, &preset.primary, &preset.overlay];
    // Resolve every selected material before generating anything, so unavailable
    // effects fall back to the ordinary engine draw rather than hiding the model.
    let mut resolved = Vec::with_capacity(3);
    for (i, layer) in layers.into_iter().enumerate().filter(|(_, l)| l.enabled) {
        let material = if i == 0 {
            materials_z.and_then(|mz| mz.get(layer.material).copied().filter(|&m| m != 0))
        } else {
            materials.get(layer.material).copied().filter(|&m| m != 0)
        };
        let Some(material) = material else {
            continue;
        };
        let mode = resolve_material_for_mode(material, view);
        if mode == 0 {
            continue;
        }
        resolved.push((i, material, mode, u32::from_le_bytes(layer.color)));
    }
    if resolved.is_empty() {
        return false;
    }
    if read_buffer_counts(buffer).is_none() {
        return false;
    }
    let _flags = SceneMaterialGuard::begin(scene);
    if !preset.primary.enabled && !preset.secondary.enabled {
        call(this, scene, view, buffer);
    }
    for (layer, material, mode, color) in resolved {
        let Some(before) = read_buffer_counts(buffer) else {
            return true;
        };
        call(this, scene, view, buffer);
        let patched = patch_new_primitives(buffer, before, scene, material, mode, color);
        PATCHED.fetch_add(patched, Ordering::Relaxed);
        finish_layer(buffer, before, scene, color, layer == 2);
    }
    true
}
unsafe fn finish_layer(
    buffer: usize,
    before: BufferCounts,
    scene: usize,
    color: u32,
    overlay: bool,
) {
    let Some(after) = read_buffer_counts(buffer) else {
        return;
    };
    let duplicate = read_engine_ptr(buffer + PRIM_BUF_DUP_VEC_PTR)
        .and_then(|v| read_engine_ptr(v + UTL_VEC_DATA_PTR));
    for (base, start, end) in [
        (
            read_engine_ptr(buffer + PRIM_BUF_FIXED_PTR),
            before.fixed,
            after.fixed,
        ),
        (
            read_engine_ptr(buffer + PRIM_BUF_OVERFLOW_PTR),
            before.overflow,
            after.overflow,
        ),
        (duplicate, before.duplicate, after.duplicate),
    ] {
        if end < start || end - start > MAX_PRIM_RANGE {
            continue;
        }
        let Some(base) = base else {
            continue;
        };
        for i in start..end {
            let entry = base + i * PRIMITIVE_STRIDE;
            if read_engine::<usize>(entry + PRIMITIVE_SCENE_OBJECT) != Some(scene) {
                continue;
            }
            std::ptr::write_unaligned((entry + PRIMITIVE_COLOR) as *mut u32, color);
            if overlay {
                let flags = read_engine::<u16>(entry + DRAW_FLAGS).unwrap_or(0);
                std::ptr::write_unaligned((entry + DRAW_FLAGS) as *mut u16, flags | DRAW_LAST);
                let order = read_engine::<i32>(entry + DRAW_ORDER).unwrap_or(0);
                std::ptr::write_unaligned(
                    (entry + DRAW_ORDER) as *mut i32,
                    order.saturating_add(1),
                );
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schema_names_resolve_direct_and_wrapped_reference_chains() {
        let mut entity = [0usize; 16];
        let mut identity = [0usize; 16];
        let mut class = [0usize; 16];
        let mut binding = [0usize; 16];
        let mut name = [0u8; 128];
        let expected = b"C_CSPlayerPawn";
        name[..expected.len()].copy_from_slice(expected);
        entity[ENTITY_IDENTITY / 8] = identity.as_mut_ptr() as usize;
        identity[CLASS_FROM_IDENTITY / 8] = class.as_mut_ptr() as usize;
        class[CLASS_SCHEMA_INFO / 8] = name.as_ptr() as usize;
        let address = entity.as_ptr() as usize;
        unsafe {
            assert_eq!(class_name(address).as_deref(), Some("C_CSPlayerPawn"));
        }
        class[CLASS_SCHEMA_INFO / 8] = binding.as_mut_ptr() as usize;
        binding[SCHEMA_CLASS_NAME / 8] = name.as_ptr() as usize;
        unsafe {
            assert_eq!(class_name(address).as_deref(), Some("C_CSPlayerPawn"));
        }
    }
    #[test]
    fn layer_finish_updates_only_appended_owner_and_preserves_unrelated_flags() {
        let mut buffer = [0u64; 0x900 / 8];
        let mut entries = [0u64; PRIMITIVE_STRIDE * 3 / 8];
        unsafe {
            let b = buffer.as_mut_ptr() as usize;
            let p = entries.as_mut_ptr() as usize;
            std::ptr::write_unaligned((b + PRIM_BUF_FIXED_PTR) as *mut usize, p);
            std::ptr::write_unaligned((b + PRIM_BUF_FIXED_COUNT) as *mut i32, 3);
            std::ptr::write_unaligned((b + PRIM_BUF_FIXED_CAP) as *mut i32, 3);
            for i in 0..3 {
                let at = p + i * PRIMITIVE_STRIDE;
                std::ptr::write_unaligned(
                    (at + PRIMITIVE_SCENE_OBJECT) as *mut usize,
                    if i == 2 { 999 } else { 123 },
                );
                std::ptr::write_unaligned((at + PRIMITIVE_COLOR) as *mut u32, 0xff010203);
                std::ptr::write_unaligned((at + DRAW_FLAGS) as *mut u16, 0x20);
            }
            finish_layer(
                b,
                BufferCounts {
                    fixed: 1,
                    ..Default::default()
                },
                123,
                0x12345678,
                true,
            );
            assert_eq!(read_engine::<u32>(p + PRIMITIVE_COLOR), Some(0xff010203));
            assert_eq!(
                read_engine::<u32>(p + PRIMITIVE_STRIDE + PRIMITIVE_COLOR),
                Some(0x12345678)
            );
            assert_eq!(
                read_engine::<u16>(p + PRIMITIVE_STRIDE + DRAW_FLAGS),
                Some(0x28)
            );
            assert_eq!(
                read_engine::<i32>(p + PRIMITIVE_STRIDE + DRAW_ORDER),
                Some(1)
            );
            assert_eq!(
                read_engine::<u32>(p + 2 * PRIMITIVE_STRIDE + PRIMITIVE_COLOR),
                Some(0xff010203)
            );
        }
    }
    #[test]
    fn target_selection_distinguishes_players_ragdolls_and_viewmodels() {
        let mut s = ChamsSettings::default();
        s.enemy.primary.material = 1;
        s.team.primary.material = 2;
        s.local.primary.material = 3;
        s.arms.primary.material = 4;
        s.weapon.primary.material = 5;
        for i in 0..3 {
            s.ragdoll[i].primary.material = 6 + i;
        }
        for (class, local, enemy, dead, id) in [
            ("C_CSPlayerPawn", false, true, false, 1),
            ("C_CSPlayerPawn", false, false, false, 2),
            ("C_CSPlayerPawn", true, false, false, 3),
            ("C_CS2HudModelArms", false, false, false, 4),
            ("C_CS2HudModelWeapon", false, false, false, 5),
            ("C_CSPlayerPawn", false, true, true, 6),
            ("C_CSPlayerPawn", false, false, true, 7),
            ("C_CSPlayerPawn", true, false, true, 8),
        ] {
            assert_eq!(
                select(&s, class, local, enemy, dead)
                    .unwrap()
                    .primary
                    .material,
                id
            );
        }
        assert!(select(&s, "C_World", false, false, false).is_none());
    }
}
