// Config block: world ESP — построение экранной цели из snapshot и вызов общего
// рендера `yandere_render::esp_draw` (один и тот же код рисует мир и превью).
// Только чтение Snapshot + DrawList; запись в игру отсутствует.
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use yandere_config::settings::EspPlayerSettings;
use yandere_core::bone::BoneArray;
use yandere_core::math::{w2s, Vec2, Vec3};
use yandere_core::state::{GameState, PlayerSnapshot};
use yandere_render::esp_draw::{draw_target, EspTargetView, BONE_SLOTS};
use yandere_render::DrawList;

/// Source units -> metres. Celerity multiplies the distance by 0.0254.
const UNIT_TO_METRE: f32 = 0.0254;
const PROJECTION_MARGIN: f32 = 100.0;
/// Collision height fallback when the collision property is not streamed yet.
const FALLBACK_HEIGHT: f32 = 72.0;

static HEALTH_ANIM: std::sync::LazyLock<Mutex<std::collections::BTreeMap<usize, f32>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::BTreeMap::new()));
static PROF_CALLS: AtomicU64 = AtomicU64::new(0);
static PROF_TOTAL_US: AtomicU64 = AtomicU64::new(0);
static PROF_BONES_US: AtomicU64 = AtomicU64::new(0);
static PROF_WORLD_US: AtomicU64 = AtomicU64::new(0);
static PROF_PLAYERS_DRAWN: AtomicU64 = AtomicU64::new(0);

/// Returns averaged ESP CPU timings (in microseconds) since the last call and resets counters.
pub fn diag_summary() -> String {
    let calls = PROF_CALLS.swap(0, Ordering::Relaxed);
    let total = PROF_TOTAL_US.swap(0, Ordering::Relaxed);
    let bones = PROF_BONES_US.swap(0, Ordering::Relaxed);
    let world = PROF_WORLD_US.swap(0, Ordering::Relaxed);
    let drawn = PROF_PLAYERS_DRAWN.swap(0, Ordering::Relaxed);
    if calls == 0 {
        return "esp_prof: calls=0".to_string();
    }
    format!(
        "esp_prof: calls={calls} total_us={} bones_us={} world_us={} drawn_avg={:.1}",
        total / calls,
        bones / calls,
        world / calls,
        drawn as f64 / calls as f64
    )
}

/// Projects the 24 CS2 bone slots for one pawn into screen space with a single
/// range validation instead of 24 per-bone `VirtualQuery` syscalls.
fn project_bones(
    player: &PlayerSnapshot,
    matrix: &[f32; 16],
    screen_w: f32,
    screen_h: f32,
) -> [Option<Vec2>; BONE_SLOTS] {
    let started = Instant::now();
    let mut bones = [None; BONE_SLOTS];
    let Some(array) = (unsafe { BoneArray::from_pawn(player.address) }) else {
        return bones;
    };
    let world_positions = unsafe { array.read_positions::<BONE_SLOTS>() };
    for (world, slot) in world_positions.into_iter().zip(bones.iter_mut()) {
        if let Some(world) = world {
            *slot = w2s(matrix, world, screen_w, screen_h);
        }
    }
    PROF_BONES_US.fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
    bones
}

/// `draw()` body from Celerity, applied to one target class.
fn draw_targets(dl: &mut DrawList, state: &GameState, cfg: &EspPlayerSettings, teammates: bool) {
    if !cfg.enabled {
        return;
    }
    let snapshot = state.snapshot();
    if !snapshot.valid {
        return;
    }
    let (screen_w, screen_h) = (snapshot.screen_w, snapshot.screen_h);
    if screen_w <= 1.0 || screen_h <= 1.0 {
        return;
    }
    let matrix = snapshot.view_matrix;
    let local_origin = snapshot.local_origin;
    let local_team = snapshot.local_team;
    let local_address = snapshot.local_address;
    let mut health_anim = HEALTH_ANIM.lock();

    health_anim.retain(|address, _| snapshot.players.iter().any(|p| p.address == *address));
    for player in snapshot.players.iter() {
        if player.address == local_address || !player.alive {
            continue;
        }
        let is_teammate = player.team == local_team;
        if is_teammate != teammates {
            continue;
        }
        let scene_origin = player.origin;
        let height = (player.bounds_max.z - player.bounds_min.z).max(1.0);
        let height = if height <= 1.0 {
            FALLBACK_HEIGHT
        } else {
            height
        };
        let top_world = Vec3::new(scene_origin.x, scene_origin.y, scene_origin.z + height);
        let (Some(screen_top), Some(screen_bottom)) = (
            w2s(&matrix, top_world, screen_w, screen_h),
            w2s(&matrix, scene_origin, screen_w, screen_h),
        ) else {
            continue;
        };
        let inside = |p: Vec2| {
            p.x >= -PROJECTION_MARGIN
                && p.x <= screen_w + PROJECTION_MARGIN
                && p.y >= -PROJECTION_MARGIN
                && p.y <= screen_h + PROJECTION_MARGIN
        };
        if !inside(screen_top) || !inside(screen_bottom) {
            continue;
        }
        let box_height = screen_bottom.y - screen_top.y;
        if box_height.abs() < 1.0 {
            continue;
        }
        let box_width = box_height * 0.5;
        let box_min = Vec2::new(
            (screen_top.x - box_width * 0.5).floor(),
            screen_top.y.floor(),
        );
        let box_max = Vec2::new(
            (box_min.x + box_width).floor(),
            (box_min.y + box_height).floor(),
        );

        // Smoothed health drain, same animation as Celerity.
        let animated = health_anim
            .entry(player.address)
            .or_insert(player.health as f32);
        let health_target = player.health as f32;
        if *animated <= 0.0 || health_target > *animated {
            *animated = health_target;
        } else {
            *animated += (health_target - *animated) * 0.1;
        }

        let target = EspTargetView {
            box_min,
            box_max,
            bones: if cfg.skeleton {
                project_bones(player, &matrix, screen_w, screen_h)
            } else {
                [None; BONE_SLOTS]
            },
            name: player.name.as_deref(),
            health: player.health,
            animated_health: *animated,
            armor: player.armor,
            money: player.money,
            helmet: player.helmet,
            scoped: player.scoped,
            has_c4: player.has_c4,
            weapon: player.weapon.name.as_deref(),
            weapon_definition: player.weapon.def_index as i16,
            clip: player.weapon.clip,
            max_clip: player.weapon.max_clip,
            distance: player.origin.distance_to(local_origin) * UNIT_TO_METRE,
        };
        draw_target(dl, cfg, &target);
        PROF_PLAYERS_DRAWN.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn draw_esp(dl: &mut DrawList, state: &GameState) {
    let started = Instant::now();
    crate::misc::bullet_tracers::draw(dl, state);
    crate::misc::surface_crosshair::draw(dl, state);
    crate::misc::surface_crosshair::draw_custom_scope(dl, state);
    if let Some(esp) = state.try_settings().map(|s| s.esp.clone()) {
        if esp.enabled {
            draw_targets(dl, state, &esp.enemies, false);
            draw_targets(dl, state, &esp.teammates, true);
        }
    }
    crate::movement::recorder::draw(dl, state);
    crate::movement::autopeek::draw(dl, state);
    let world_started = Instant::now();
    super::item::draw_dropped_items(dl, state);
    crate::world::draw_world_overlay(dl, state);
    PROF_WORLD_US.fetch_add(
        world_started.elapsed().as_micros() as u64,
        Ordering::Relaxed,
    );
    PROF_TOTAL_US.fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
    PROF_CALLS.fetch_add(1, Ordering::Relaxed);
}
