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

/// Source units -> metres. standard multiplies the distance by 0.0254.
const UNIT_TO_METRE: f32 = 0.0254;
const PROJECTION_MARGIN: f32 = 100.0;
/// Collision height fallback when the collision property is not streamed yet.
const FALLBACK_HEIGHT: f32 = 72.0;
const LEGIT_FOV_SEGMENTS: usize = 96;
const LEGIT_FOV_LINE_WIDTH: f32 = 1.0;
/// Reference pixel radii that map the Head/Body radius sliders to a size
/// multiplier of 1.0. The zone size itself is projected from the real hitbox
/// radius over the target distance (subtick `legit.cpp:961`), so the sliders only
/// scale that projection instead of forcing a fixed on-screen radius.
const HEAD_ZONE_REFERENCE: f32 = 30.0;
const BODY_ZONE_REFERENCE: f32 = 60.0;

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

/// `draw()` body from standard, applied to one target class.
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

        // Smoothed health drain, same animation as standard.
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
    draw_legit_fov(dl, state);
    draw_local_cosmetics(dl, state);
    crate::misc::bullet_tracers::draw(dl, state);
    crate::misc::surface_crosshair::draw_all(dl, state);
    if let Some(esp) = state.try_settings().map(|s| s.esp.clone()) {
        if esp.enabled {
            draw_targets(dl, state, &esp.enemies, false);
            draw_targets(dl, state, &esp.teammates, true);
        }
    }
    crate::movement::recorder::draw(dl, state);
    crate::movement::autopeek::draw(dl, state);
    crate::misc::projectile::draw(dl, state);
    crate::misc::nade_helper::draw(dl, state);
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

static COSMETIC_CLOCK: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);

fn draw_local_cosmetics(dl: &mut DrawList, state: &GameState) {
    let Some(settings) = state.try_settings() else {
        return;
    };
    let vm = &settings.visual.viewmodel;
    let hat_on = vm.china_hat;
    let wings_on = vm.angel_wings;
    let thirdperson = vm.thirdperson;
    if (!hat_on && !wings_on) || !thirdperson {
        return;
    }
    let hat_color = vm.china_hat_color;
    let hat_rainbow = vm.china_hat_rainbow;
    let hat_radius = vm.china_hat_radius;
    let wings_color = vm.angel_wings_color;
    let wings_rainbow = vm.angel_wings_rainbow;
    let wings_scale = vm.angel_wings_scale;
    drop(settings);

    let Some(snapshot) = state.try_snapshot() else {
        return;
    };
    if !snapshot.valid || !snapshot.local_alive || snapshot.local_address == 0 {
        return;
    }
    let (matrix, viewport) = (snapshot.view_matrix, (snapshot.screen_w, snapshot.screen_h));
    let local_addr = snapshot.local_address;
    let origin = snapshot.local_origin;
    drop(snapshot);

    let (head_pos, spine_pos) = unsafe {
        if let Some(bones) = BoneArray::from_pawn(local_addr) {
            let pos = bones.read_positions::<8>();
            let head = pos[yandere_core::bone::ids::HEAD]
                .filter(|p| p.x.is_finite() && p.y.is_finite() && p.z.is_finite())
                .unwrap_or(Vec3::new(origin.x, origin.y, origin.z + 64.0));
            let spine = pos[yandere_core::bone::ids::SPINE_2]
                .filter(|p| p.x.is_finite() && p.y.is_finite() && p.z.is_finite())
                .unwrap_or(Vec3::new(origin.x, origin.y, origin.z + 46.0));
            (head, spine)
        } else {
            (
                Vec3::new(origin.x, origin.y, origin.z + 64.0),
                Vec3::new(origin.x, origin.y, origin.z + 46.0),
            )
        }
    };

    let time_sec = COSMETIC_CLOCK.elapsed().as_secs_f32();
    if wings_on {
        // Use the model's real world-space rotation (CGameSceneNode::m_angAbsRotation.yaw)
        // so wings always stay anchored to the back even under backward/jitter AA.
        let model_yaw = unsafe {
            yandere_core::memory::read_ptr(local_addr + yandere_config::offsets::PAWN_SCENE_NODE)
                .and_then(|node| {
                    let off = crate::combat::weapon::field("CGameSceneNode", "m_angAbsRotation")?;
                    yandere_core::memory::read::<f32>(node + off + 4)
                })
                .filter(|y| y.is_finite())
        };
        let yaw_deg = model_yaw
            .or_else(|| crate::misc::camera::real_view().map(|(_, ang)| ang.yaw))
            .unwrap_or_else(|| matrix[13].atan2(matrix[12]).to_degrees());
        yandere_render::tracers::draw_angel_wings(
            dl,
            &matrix,
            viewport,
            spine_pos,
            yaw_deg,
            wings_scale,
            wings_color,
            wings_rainbow,
            time_sec,
        );
    }
    if hat_on {
        yandere_render::tracers::draw_china_hat(
            dl,
            &matrix,
            viewport,
            head_pos,
            hat_radius,
            hat_color,
            hat_rainbow,
            time_sec,
        );
    }
}

fn draw_legit_fov(dl: &mut DrawList, state: &GameState) {
    if yandere_render::menu::is_menu_open() {
        return;
    }
    let Some(settings) = state.try_settings() else {
        return;
    };
    let legit = &settings.combat.legit;
    let Some(group) = crate::combat::rage::active_group_index().and_then(|i| legit.groups.get(i))
    else {
        return;
    };
    if !legit.enabled || !group.aimbot || !group.visualize_fov {
        return;
    }
    let group = group.clone();
    let (fov, color) = (group.fov.clamp(0.0, 30.0), group.fov_color);
    drop(settings);
    let Some(snapshot) = state.try_snapshot() else {
        return;
    };
    if !snapshot.valid || !snapshot.local_alive {
        return;
    }
    if group.aim_type == 1 {
        let (width, height) = dl.size();
        if (width - snapshot.screen_w).abs() > 1.0 || (height - snapshot.screen_h).abs() > 1.0 {
            return;
        }
        let ffa = crate::cvar::read_command_number("mp_teammates_are_enemies")
            .is_some_and(|value| value.is_finite() && value != 0.0);
        for player in snapshot
            .players
            .iter()
            .filter(|player| crate::combat::target::is_enemy(player, snapshot.local_address, ffa))
        {
            for capsule in crate::combat::hitbox::capsules(player.address, &group.hitboxes) {
                let (factor, color) = match capsule.group {
                    crate::combat::math::HitGroup::Head => (
                        group.head_zone_radius / HEAD_ZONE_REFERENCE,
                        group.head_zone_color,
                    ),
                    crate::combat::math::HitGroup::Chest => (
                        group.body_zone_radius / BODY_ZONE_REFERENCE,
                        group.body_zone_color,
                    ),
                    _ => continue,
                };
                if !factor.is_finite() || factor <= 0.0 {
                    continue;
                }
                let center = capsule.start.add(capsule.end).scale(0.5);
                if let Some(zone) = crate::combat::target::projected_zone(
                    &snapshot.view_matrix,
                    center,
                    width,
                    height,
                    capsule.radius * factor,
                ) {
                    draw_fov_circle(dl, zone.center.x, zone.center.y, zone.radius, color);
                }
            }
        }
        return;
    }
    if !group.fov.is_finite() || group.fov <= 0.0 {
        return;
    }
    let m = &snapshot.view_matrix;
    // The view-projection row length gives the live vertical focal scale,
    // including scoped FOV and aspect changes, without a guessed camera FOV.
    let scale = (m[4] * m[4] + m[5] * m[5] + m[6] * m[6]).sqrt();
    let (width, height) = dl.size();
    let radius = fov.to_radians().tan() * height * 0.5 * scale;
    if !radius.is_finite() || radius <= 0.0 || width <= 0.0 || height <= 0.0 {
        return;
    }
    draw_fov_circle(dl, width * 0.5, height * 0.5, radius, color);
}

fn draw_fov_circle(dl: &mut DrawList, x: f32, y: f32, radius: f32, color: [u8; 4]) {
    let points: [(f32, f32); LEGIT_FOV_SEGMENTS + 1] = std::array::from_fn(|i| {
        let angle = std::f32::consts::TAU * i as f32 / LEGIT_FOV_SEGMENTS as f32;
        (x + angle.cos() * radius, y + angle.sin() * radius)
    });
    dl.polyline(&points, LEGIT_FOV_LINE_WIDTH, color);
}
