// Config: build-gated parent GeneratePrimitives hook and KV3 API.
// Layer ordering/material definitions ported from user-provided wallbang-main.
use super::*;
use std::sync::atomic::AtomicBool;
use yandere_config::offsets::{ENTITY_IDENTITY, PAWN_HEALTH, PAWN_TEAM};
use yandere_config::settings::{ChamsPreset, ChamsSettings};
use yandere_core::{entity::EntityList, pawn::Pawn};

const CLASS_FROM_IDENTITY: usize = 0x8;
const CLASS_SCHEMA_INFO: usize = 0x8;
const CLASS_SCHEMA_INFO_ALTERNATE: usize = 0x10;
const SCHEMA_CLASS_NAME: usize = 0x8;
const DRAW_ORDER: usize = 0x58;
const DRAW_FLAGS: usize = 0x62;
const DRAW_LAST: u16 = 8;
const CHAMS_COUNT: usize = 20;
static ENABLED: AtomicBool = AtomicBool::new(false);
static SETTINGS: Mutex<Option<(ChamsSettings, usize, u8)>> = Mutex::new(None);
static MATERIALS: OnceLock<([usize; CHAMS_COUNT], [usize; CHAMS_COUNT])> = OnceLock::new();
static HOOK_CALLS: AtomicUsize = AtomicUsize::new(0);
static SKIPPED: AtomicUsize = AtomicUsize::new(0);
static PATCHED: AtomicUsize = AtomicUsize::new(0);
static FAILED: AtomicUsize = AtomicUsize::new(0);
static OWNER_MISSES: AtomicUsize = AtomicUsize::new(0);
static CLASS_MISSES: AtomicUsize = AtomicUsize::new(0);
static PRESET_MISSES: AtomicUsize = AtomicUsize::new(0);

pub(super) fn active() -> bool {
    ENABLED.load(Ordering::Acquire)
}
pub(super) fn diagnostics() -> String {
    let created = MATERIALS
        .get()
        .map_or(0, |(_, m)| m.iter().filter(|&&p| p != 0).count());
    format!(
        "chams active={} created={} failed={} calls={} skipped={} patched={} owner_miss={} class_miss={} preset_miss={}",
        active(),
        created,
        FAILED.load(Ordering::Relaxed),
        HOOK_CALLS.load(Ordering::Relaxed),
        SKIPPED.load(Ordering::Relaxed),
        PATCHED.load(Ordering::Relaxed),
        OWNER_MISSES.load(Ordering::Relaxed),
        CLASS_MISSES.load(Ordering::Relaxed),
        PRESET_MISSES.load(Ordering::Relaxed)
    )
}
pub(super) fn disable() {
    ENABLED.store(false, Ordering::Release);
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
    let snapshot = state.snapshot();
    if !snapshot.valid {
        disable();
        return;
    }
    let local = snapshot.local_address;
    let team = Pawn::new(local).team().unwrap_or(0) as u8;
    drop(snapshot);
    // Native creation occurs on the host render thread, never inside a scene callback.
    if MATERIALS.get().is_none() && symbols_ready() {
        MATERIALS.get_or_init(|| unsafe { initialize() });
    }
    *SETTINGS.lock() = Some((settings, local, team));
    ENABLED.store(MATERIALS.get().is_some(), Ordering::Release);
}
unsafe fn initialize() -> ([usize; CHAMS_COUNT], [usize; CHAMS_COUNT]) {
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
    for (i, body) in super::super::chams_materials::SOURCES.iter().enumerate() {
        let name = format!("materials/yandere/chams_{i}.vmat");
        if let Some((binding, material)) = create_one_material(
            &name,
            body,
            kv3,
            std::mem::transmute::<usize, CreateMaterialFn>(create),
        ) {
            bindings[i] = binding;
            materials[i] = material;
        } else {
            FAILED.fetch_add(1, Ordering::Relaxed);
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
        let Some(settings) = SETTINGS.try_lock() else {
            SKIPPED.fetch_add(1, Ordering::Relaxed);
            return false;
        };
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
    let Some(preset) = preset.filter(wanted) else {
        PRESET_MISSES.fetch_add(1, Ordering::Relaxed);
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    let Some((_, materials)) = MATERIALS.get() else {
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    let layers = [&preset.secondary, &preset.primary, &preset.overlay];
    // Resolve every selected material before generating anything, so unavailable
    // effects fall back to the ordinary engine draw rather than hiding the model.
    let mut resolved = Vec::with_capacity(3);
    for (i, layer) in layers.into_iter().enumerate().filter(|(_, l)| l.enabled) {
        let Some(&material) = materials.get(layer.material).filter(|&&m| m != 0) else {
            return false;
        };
        let mode = resolve_material_for_mode(material, view);
        if mode == 0 {
            return false;
        }
        resolved.push((i, material, mode, u32::from_le_bytes(layer.color)));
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
