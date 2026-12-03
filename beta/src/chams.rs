// Config: build-gated parent GeneratePrimitives hook and KV3 API.
// Layer ordering/material definitions ported from user-provided wallbang-main.
use super::*;
use std::sync::atomic::AtomicBool;
use yandere_config::offsets::{ENTITY_IDENTITY, PAWN_HEALTH, PAWN_TEAM};
use yandere_config::settings::{ChamsPreset, ChamsSettings};
use yandere_core::{entity::EntityList, pawn::Pawn};

const CLASS_FROM_IDENTITY: usize = 0x8;
const CLASS_SCHEMA_INFO: usize = 0x58;
const SCHEMA_CLASS_NAME: usize = 0x8;
const DRAW_ORDER: usize = 0x58;
const DRAW_FLAGS: usize = 0x62;
const DRAW_LAST: u16 = 8;
const CHAMS_COUNT: usize = 20;
static ENABLED: AtomicBool = AtomicBool::new(false);
static SETTINGS: Mutex<Option<(ChamsSettings, usize, u8)>> = Mutex::new(None);
static MATERIALS: OnceLock<[usize; CHAMS_COUNT]> = OnceLock::new();
static PATCHED: AtomicUsize = AtomicUsize::new(0);

pub(super) fn active() -> bool {
    ENABLED.load(Ordering::Acquire)
}
pub(super) fn diagnostics() -> String {
    format!(
        "chams active={} materials={} patched={}",
        active(),
        MATERIALS
            .get()
            .map_or(0, |m| m.iter().filter(|&&p| p != 0).count()),
        PATCHED.load(Ordering::Relaxed)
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
unsafe fn initialize() -> [usize; CHAMS_COUNT] {
    let mut materials = [0; CHAMS_COUNT];
    let Some(create) = scan_module("materialsystem2.dll", SIG_CREATE_MATERIAL) else {
        return materials;
    };
    let Ok(kv3) = crate::kv3::Api::resolve() else {
        return materials;
    };
    for (i, body) in crate::chams_materials::SOURCES.iter().enumerate() {
        let name = format!("materials/yandere/chams_{i}.vmat");
        if let Some((_, material)) = create_one_material(
            &name,
            body,
            kv3,
            std::mem::transmute::<usize, CreateMaterialFn>(create),
        ) {
            materials[i] = material;
        }
    }
    materials
}
unsafe fn class_name(entity: usize) -> Option<String> {
    let identity = memory::read_ptr(entity + ENTITY_IDENTITY)?;
    let class = memory::read_ptr(identity + CLASS_FROM_IDENTITY)?;
    let info = memory::read_ptr(class + CLASS_SCHEMA_INFO)?;
    memory::read_cstr(memory::read_ptr(info + SCHEMA_CLASS_NAME)?, 128)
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
    let Some(handle) = memory::read::<u32>(scene.checked_add(SCENE_OWNER_HANDLE).unwrap_or(0))
    else {
        return false;
    };
    if handle == INVALID_HANDLE || handle & 0x7fff == 0x7fff {
        return false;
    }
    let Some(entity) = EntityList::slot((handle & 0x7fff) as usize) else {
        return false;
    };
    let Some(class) = class_name(entity) else {
        return false;
    };
    let preset = {
        let Some(settings) = SETTINGS.try_lock() else {
            return false;
        };
        let Some((settings, local, local_team)) = settings.as_ref() else {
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
        return false;
    };
    let Some(materials) = MATERIALS.get() else {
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
