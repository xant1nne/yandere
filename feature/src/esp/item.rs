// Lightweight cached Dropped Weapons ESP (`yandere-main/src/core/features/esp/item/`).
// Entity discovery is throttled to 300ms; per-frame rendering only projects cached items.
use parking_lot::Mutex;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use yandere_config::offsets::{
    ENTITY_DESIGNER_NAME, ENTITY_OWNER_HANDLE, PAWN_ABS_ORIGIN, PAWN_SCENE_NODE, WEAPON_DEF_INDEX,
};
use yandere_core::entity::EntityList;
use yandere_core::math::{w2s, Vec3};
use yandere_core::memory;
use yandere_core::state::GameState;
use yandere_render::DrawList;

const ENTITY_IDENTITY_OFFSET: usize = 0x10;
const INVALID_HANDLE: u32 = u32::MAX;
const UNIT_TO_METRE: f32 = 0.0254;
const DISCOVERY_INTERVAL: Duration = Duration::from_millis(500);
const DISCOVERY_BATCH: usize = 32;
const MAX_CACHED_ITEMS: usize = 96;

#[derive(Clone)]
struct CachedItem {
    entity: usize,
    identity: usize,
    label: String,
    definition: i16,
    group: usize,
}

#[derive(Default)]
struct ItemCache {
    refreshed_at: Option<Instant>,
    candidates: Vec<usize>,
    cursor: usize,
    pending: Vec<CachedItem>,
    items: Vec<CachedItem>,
}

static ITEM_CACHE: OnceLock<Mutex<ItemCache>> = OnceLock::new();

fn format_weapon_label(designer_name: &str) -> Option<String> {
    let raw = designer_name.strip_prefix("weapon_")?;
    if raw.is_empty() || raw.contains("knife") || raw.contains("bayonet") {
        return None;
    }
    let label = match raw {
        "ak47" => "AK-47",
        "m4a1" => "M4A4",
        "m4a1_silencer" => "M4A1-S",
        "awp" => "AWP",
        "deagle" => "Deagle",
        "usp_silencer" => "USP-S",
        "glock" => "Glock-18",
        "ssg08" => "SSG 08",
        "c4" => "C4",
        "hegrenade" => "HE",
        "flashbang" => "Flash",
        "smokegrenade" => "Smoke",
        "molotov" => "Molotov",
        "incgrenade" => "Incendiary",
        "decoy" => "Decoy",
        _ => return Some(raw.replace('_', " ").to_ascii_uppercase()),
    };
    Some(label.to_string())
}

pub fn draw_dropped_items(dl: &mut DrawList, state: &GameState) {
    let Some((enabled, max_dist, color, groups, display)) = state.try_settings().map(|s| {
        let items = &s.visual.items;
        (
            items.enabled,
            items.max_distance,
            items.color,
            items.groups.clone(),
            items.display,
        )
    }) else {
        return;
    };
    let snapshot = state.snapshot();
    if !enabled || !snapshot.valid || snapshot.screen_w <= 1.0 || snapshot.screen_h <= 1.0 {
        return;
    }

    let mut cache = ITEM_CACHE
        .get_or_init(|| Mutex::new(ItemCache::default()))
        .lock();
    let now = Instant::now();
    if cache.cursor >= cache.candidates.len()
        && cache
            .refreshed_at
            .is_none_or(|last| now.duration_since(last) >= DISCOVERY_INTERVAL)
    {
        cache.candidates = unsafe { EntityList::iterate() }
            .into_iter()
            .map(|(_, entity)| entity)
            .collect();
        cache.cursor = 0;
        cache.pending.clear();
        cache.refreshed_at = Some(now);
    }
    if cache.cursor < cache.candidates.len() {
        let end = (cache.cursor + DISCOVERY_BATCH).min(cache.candidates.len());
        for idx in cache.cursor..end {
            let entity = cache.candidates[idx];
            if cache.pending.len() >= MAX_CACHED_ITEMS {
                break;
            }
            unsafe {
                let Some(owner) = memory::read_unchecked::<u32>(entity + ENTITY_OWNER_HANDLE)
                else {
                    continue;
                };
                if owner != INVALID_HANDLE && (owner & 0x7FFF) != 0x7FFF {
                    continue;
                }
                let Some(identity) = memory::read_ptr_unchecked(entity + ENTITY_IDENTITY_OFFSET)
                else {
                    continue;
                };
                let Some(name_ptr) = memory::read_ptr_unchecked(identity + ENTITY_DESIGNER_NAME)
                else {
                    continue;
                };
                let Some(name) = memory::read_cstr_unchecked(name_ptr, 40) else {
                    continue;
                };
                let Some(label) = format_weapon_label(&name) else {
                    continue;
                };
                let Some(node) = memory::read_ptr_unchecked(entity + PAWN_SCENE_NODE) else {
                    continue;
                };
                let Some(raw) = memory::read_unchecked::<[f32; 3]>(node + PAWN_ABS_ORIGIN) else {
                    continue;
                };
                if !raw[0].is_finite() || !raw[1].is_finite() || !raw[2].is_finite() {
                    continue;
                }
                let origin = Vec3::new(raw[0], raw[1], raw[2]);
                if origin.x.abs() < 1.0 && origin.y.abs() < 1.0 && origin.z.abs() < 1.0 {
                    continue;
                }
                let definition =
                    memory::read_unchecked::<u16>(entity + WEAPON_DEF_INDEX).unwrap_or(0) as i16;
                let group = match definition {
                    1 | 2 | 3 | 4 | 30 | 32 | 36 | 61 | 63 | 64 => 0,
                    17 | 19 | 23 | 24 | 26 | 33 | 34 => 1,
                    7 | 8 | 10 | 13 | 16 | 39 | 60 => 2,
                    9 | 11 | 38 | 40 => 3,
                    14 | 25 | 27 | 28 | 29 | 35 => 4,
                    43..=48 => 5,
                    _ => continue,
                };
                cache.pending.push(CachedItem {
                    definition,
                    group,
                    entity,
                    identity,
                    label,
                });
            }
        }
        cache.cursor = end;
        if cache.cursor >= cache.candidates.len() {
            cache.items = std::mem::take(&mut cache.pending);
        }
    }

    let matrix = &snapshot.view_matrix;
    let local_origin = snapshot.local_origin;
    let max_m = if max_dist > 1.0 { max_dist } else { 60.0 };
    for item in &cache.items {
        // Quick identity check to drop picked-up or deleted items between refreshes.
        let still_valid = unsafe {
            memory::read_ptr_unchecked(item.entity + ENTITY_IDENTITY_OFFSET) == Some(item.identity)
        };
        if !still_valid || !groups.get(item.group).copied().unwrap_or(false) {
            continue;
        }
        let owner = unsafe { memory::read::<u32>(item.entity + ENTITY_OWNER_HANDLE) };
        if !owner.is_some_and(|h| h == INVALID_HANDLE || (h & 0x7fff) == 0x7fff) {
            continue;
        }
        let origin = unsafe {
            memory::read_ptr(item.entity + PAWN_SCENE_NODE)
                .and_then(|node| memory::read::<[f32; 3]>(node + PAWN_ABS_ORIGIN))
        };
        let Some(raw) = origin else {
            continue;
        };
        if !raw.iter().all(|v| v.is_finite()) {
            continue;
        }
        let origin = Vec3::new(raw[0], raw[1], raw[2]);
        let dist_m = origin.distance_to(local_origin) * UNIT_TO_METRE;
        if dist_m > max_m {
            continue;
        }
        let Some(screen) = w2s(matrix, origin, snapshot.screen_w, snapshot.screen_h) else {
            continue;
        };
        if screen.x < -40.0
            || screen.y < -40.0
            || screen.x > snapshot.screen_w + 40.0
            || screen.y > snapshot.screen_h + 40.0
        {
            continue;
        }
        if display == 1 || display == 2 {
            dl.inventory_icon(
                item.definition,
                0,
                (screen.x - 20.0, screen.y - 18.0, 40.0, 16.0),
            );
        }
        if display == 1 {
            continue;
        }
        let text = format!("{} [{:.0}m]", item.label, dist_m);
        dl.text(screen.x + 1.0, screen.y + 1.0, &text, [0, 0, 0, 200], 0.72);
        dl.text(screen.x, screen.y, &text, color, 0.72);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weapon_label_formats_dropped_weapons_and_skips_non_weapons() {
        assert_eq!(format_weapon_label("weapon_ak47").as_deref(), Some("AK-47"));
        assert_eq!(
            format_weapon_label("weapon_m4a1_silencer").as_deref(),
            Some("M4A1-S")
        );
        assert_eq!(format_weapon_label("weapon_c4").as_deref(), Some("C4"));
        assert_eq!(format_weapon_label("weapon_knife"), None);
        assert_eq!(format_weapon_label("prop_physics_multiplayer"), None);
    }
}
