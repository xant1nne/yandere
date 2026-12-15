// Config: read-only impact marker; trace on client thread, cached geometry on Present.
// Native offsets/ABI belong to core::trace; penetration verdict comes from the native bullet trace.
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use yandere_core::{
    math::{w2s, Vec3},
    pawn::Pawn,
    state::GameState,
    trace,
    usercmd::UserCmd,
};
use yandere_render::DrawList;

const TRACE_DISTANCE: f32 = 8192.0;
const PEN_RECHECK_INTERVAL: Duration = Duration::from_millis(50);
const PEN_MOVE_THRESHOLD_SQ: f32 = 4.0;
const PEN_NORMAL_DOT_THRESHOLD: f32 = 0.995;
const MAX_SAMPLE_AGE: Duration = Duration::from_millis(150);
const SURFACE_OFFSET: f32 = 0.05;
const MIN_HALF_SIZE: f32 = 1.0;
const MAX_HALF_SIZE: f32 = 16.0;
const OUTLINE_WIDTH: f32 = 1.0;
const SCOPE_LINE_WIDTH: f32 = 1.0;
const ARROW_GAP: f32 = 4.0;
const ARROW_WIDTH: f32 = 6.0;
const ARROW_HALF_HEIGHT: f32 = 3.0;
const ARROW_COLOR: [u8; 4] = [155, 105, 235, 230];
const MARKER_DEPTH: f32 = 2.5;
const DEPTH_LINE_WIDTH: f32 = 1.0;

pub fn shutdown_scope() {
    super::scope::shutdown();
}

pub fn restore_scope() {
    super::scope::shutdown();
}

fn update_scope_removal(state: &GameState) {
    super::scope::on_frame(state);
}

const UNKNOWN_FILL: [u8; 4] = [160, 160, 160, 60];
const UNKNOWN_OUTLINE: [u8; 4] = [160, 160, 160, 180];

#[derive(Clone, Copy)]
struct Marker {
    damage: Option<f32>,
    center: Vec3,
    normal: Vec3,
    pawn: usize,
    time: Instant,
}
#[derive(Clone, Copy)]
struct PenSample {
    weapon: u32,
    pawn: usize,
    center: Vec3,
    normal: Vec3,
    damage: Option<f32>,
    time: Instant,
}
#[derive(Clone, Copy, Default)]
struct ReticleFrame {
    marker: Option<Marker>,
    shot_point: Option<(usize, Vec3, Instant)>,
    penetration: Option<PenSample>,
}
// Publish only complete camera samples; no empty intermediate state while tracing.
static RETICLE: Mutex<ReticleFrame> = Mutex::new(ReticleFrame {
    marker: None,
    shot_point: None,
    penetration: None,
});
static CAMERA_SAMPLES: AtomicU64 = AtomicU64::new(0);
static RETICLE_DRAWS: AtomicU64 = AtomicU64::new(0);
static PEN_ATTEMPTS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn diagnostics() -> String {
    format!(
        "reticle camera_samples={} draws={} pen_attempts={}",
        CAMERA_SAMPLES.swap(0, Ordering::Relaxed),
        RETICLE_DRAWS.swap(0, Ordering::Relaxed),
        PEN_ATTEMPTS.swap(0, Ordering::Relaxed)
    )
}

fn finite(v: Vec3) -> bool {
    [v.x, v.y, v.z].iter().all(|f| f.is_finite())
}

fn plane_quad(center: Vec3, normal: Vec3, half_size: f32) -> Option<[Vec3; 4]> {
    if !finite(center) || !finite(normal) || normal.length_sqr() < 0.25 || !half_size.is_finite() {
        return None;
    }
    let normal = normal.normalized();
    let axis = if normal.z.abs() < 0.9 {
        Vec3::new(0.0, 0.0, 1.0)
    } else {
        Vec3::new(0.0, 1.0, 0.0)
    };
    let size = half_size.clamp(MIN_HALF_SIZE, MAX_HALF_SIZE);
    let u = normal.cross(axis).normalized().scale(size);
    let v = normal.cross(u).normalized().scale(size);
    let center = center.add(normal.scale(SURFACE_OFFSET));
    Some([
        center.sub(u).sub(v),
        center.add(u).sub(v),
        center.add(u).add(v),
        center.sub(u).add(v),
    ])
}

fn project_quad(
    matrix: &[f32; 16],
    world: [Vec3; 4],
    width: f32,
    height: f32,
) -> Option<[(f32, f32); 4]> {
    if !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
        || matrix.iter().any(|v| !v.is_finite())
    {
        return None;
    }
    let mut points = [(0.0, 0.0); 4];
    for (point, projected) in world.into_iter().zip(points.iter_mut()) {
        let screen = w2s(matrix, point, width, height)?;
        if !screen.x.is_finite() || !screen.y.is_finite() {
            return None;
        }
        *projected = (screen.x, screen.y);
    }
    Some(points)
}

pub fn on_client_frame(state: &GameState) {
    update_scope_removal(state);
    let (enabled, scope) = state
        .try_settings()
        .map(|s| {
            (
                s.combat.penetration_crosshair.enabled,
                s.visual.viewmodel.custom_scope,
            )
        })
        .unwrap_or((false, false));
    let (valid, pawn) = {
        let Some(snapshot) = state.try_snapshot() else {
            return;
        };
        (snapshot.valid, snapshot.local_address)
    };
    let local_pawn = if (enabled || scope) && valid && yandere_core::engine::map_name().is_some() {
        unsafe { Pawn::local().filter(|p| p.address == pawn && p.alive()) }
    } else {
        None
    };
    let Some(local_pawn) = local_pawn else {
        *RETICLE.lock() = ReticleFrame::default();
        return;
    };
    let now = Instant::now();
    let prev = *RETICLE.lock();
    let mut frame = ReticleFrame {
        penetration: prev.penetration,
        ..ReticleFrame::default()
    };
    let sample = (|| {
        let eye = UserCmd::local_eye_position()?;
        let (_, view) = super::camera::real_view()?;
        let (_, _, punch) = crate::combat::weapon::aim_punch()?;
        let shot_view = crate::combat::weapon::ballistic_view(view, punch)?;
        let delta = shot_view.forward().scale(TRACE_DISTANCE);
        CAMERA_SAMPLES.fetch_add(1, Ordering::Relaxed);
        frame.shot_point = Some((pawn, eye.add(delta), now));
        if !enabled {
            return None;
        }
        let hit = trace::shot_trace_checked(eye, delta, pawn)?;
        if hit.all_solid
            || !(0.0..1.0).contains(&hit.fraction)
            || !finite(hit.normal)
            || hit.normal.length_sqr() < 0.25
        {
            return None;
        }
        let center = eye.add(delta.scale(hit.fraction));
        if !finite(center) {
            return None;
        }
        frame.shot_point = Some((pawn, center, now));
        let parameters = crate::combat::weapon::penetration_parameters();
        let weapon = parameters.map(|p| p.0).unwrap_or(u32::MAX);
        let reuse_pen = prev.penetration.filter(|p| {
            p.pawn == pawn
                && p.weapon == weapon
                && now.saturating_duration_since(p.time) < PEN_RECHECK_INTERVAL
        });
        let damage = if let Some(cached) = reuse_pen {
            let same_surface = center.sub(cached.center).length_sqr() <= PEN_MOVE_THRESHOLD_SQ
                && hit.normal.dot(cached.normal) >= PEN_NORMAL_DOT_THRESHOLD;
            if same_surface {
                cached.damage
            } else {
                None
            }
        } else {
            PEN_ATTEMPTS.fetch_add(1, Ordering::Relaxed);
            let dmg = parameters.and_then(|(_, damage, power, modifier, range)| {
                let team = local_pawn.team()?;
                trace::penetration_damage(
                    eye,
                    shot_view.forward().scale(range),
                    pawn,
                    team as i32,
                    damage,
                    power,
                    modifier,
                )
            });
            frame.penetration = Some(PenSample {
                weapon,
                pawn,
                center,
                normal: hit.normal,
                damage: dmg,
                time: now,
            });
            dmg
        };
        Some(Marker {
            damage,
            center,
            normal: hit.normal,
            pawn,
            time: now,
        })
    })();
    frame.marker = sample;
    *RETICLE.lock() = frame;
}

pub fn draw(dl: &mut DrawList, state: &GameState) {
    let marker = RETICLE.lock().marker;
    draw_marker(dl, state, marker);
}

pub(crate) fn draw_all(dl: &mut DrawList, state: &GameState) {
    let frame = *RETICLE.lock();
    if frame.shot_point.is_some() {
        RETICLE_DRAWS.fetch_add(1, Ordering::Relaxed);
    }
    draw_marker(dl, state, frame.marker);
    draw_scope(dl, state, frame.shot_point);
}

fn draw_marker(dl: &mut DrawList, state: &GameState, marker: Option<Marker>) {
    let Some(settings) = state.try_settings() else {
        return;
    };
    let cfg = settings.combat.penetration_crosshair.clone();
    drop(settings);
    if !cfg.enabled || yandere_render::menu::is_menu_open() {
        return;
    }
    let Some(marker) = marker else {
        return;
    };
    if marker.time.elapsed() > MAX_SAMPLE_AGE {
        return;
    }
    let snapshot = state.snapshot();
    if !snapshot.valid
        || snapshot.local_address != marker.pawn
        || snapshot.view_matrix.iter().any(|v| !v.is_finite())
    {
        return;
    }
    let Some(world) = plane_quad(marker.center, marker.normal, cfg.half_size) else {
        return;
    };
    let (width, height) = dl.size();
    let Some(points) = project_quad(&snapshot.view_matrix, world, width, height) else {
        return;
    };
    let back_center = marker
        .center
        .add(marker.normal.normalized().scale(-MARKER_DEPTH));
    let back_points = plane_quad(back_center, marker.normal, cfg.half_size)
        .and_then(|quad| project_quad(&snapshot.view_matrix, quad, width, height));
    drop(snapshot);
    let (fill, outline) = match marker.damage {
        Some(damage) if damage > 0.0 => (cfg.can_penetrate_fill, cfg.can_penetrate_outline),
        Some(_) => (cfg.blocked_fill, cfg.blocked_outline),
        None => (UNKNOWN_FILL, UNKNOWN_OUTLINE),
    };
    if let Some(back) = back_points {
        let shade = [
            fill[0] / 3,
            fill[1] / 3,
            fill[2] / 3,
            fill[3].saturating_add(35),
        ];
        dl.convex_poly(&back, shade);
        for index in 0..4 {
            dl.line(
                back[index].0,
                back[index].1,
                points[index].0,
                points[index].1,
                DEPTH_LINE_WIDTH,
                outline,
            );
        }
        let back_border = [back[0], back[1], back[2], back[3], back[0]];
        dl.polyline(&back_border, OUTLINE_WIDTH, shade);
    }
    dl.convex_poly(&points, fill);
    let border = [points[0], points[1], points[2], points[3], points[0]];
    dl.polyline(&border, OUTLINE_WIDTH, outline);
    let right = points.iter().map(|p| p.0).fold(f32::NEG_INFINITY, f32::max);
    let center_y = points.iter().map(|p| p.1).sum::<f32>() * 0.25;
    let x = right + ARROW_GAP;
    dl.convex_poly(
        &[
            (x, center_y - ARROW_HALF_HEIGHT),
            (x + ARROW_WIDTH, center_y),
            (x, center_y + ARROW_HALF_HEIGHT),
        ],
        ARROW_COLOR,
    );
}

/// Draws sleek gradient sniper scope lines when the local player is scoped.
pub fn draw_custom_scope(dl: &mut DrawList, state: &GameState) {
    let point = RETICLE.lock().shot_point;
    draw_scope(dl, state, point);
}

fn draw_scope(dl: &mut DrawList, state: &GameState, point: Option<(usize, Vec3, Instant)>) {
    let Some(settings) = state.try_settings() else {
        return;
    };
    let vm = &settings.visual.viewmodel;
    if !vm.custom_scope {
        return;
    }
    let gap = if vm.custom_scope_gap.is_finite() {
        vm.custom_scope_gap.clamp(0.0, 80.0)
    } else {
        10.0
    };
    let len = if vm.custom_scope_length.is_finite() {
        vm.custom_scope_length.clamp(20.0, 600.0)
    } else {
        160.0
    };
    let color = vm.custom_scope_color;
    let mode = vm.custom_scope_mode;
    drop(settings);

    if yandere_render::menu::is_menu_open() || !state.snapshot().valid {
        return;
    }
    let scoped = unsafe { Pawn::local().is_some_and(|p| p.alive() && p.scoped()) };
    if !scoped {
        return;
    }
    let (w, h) = dl.size();
    let Some((pawn, point, observed)) = point else {
        return;
    };
    let snapshot = state.snapshot();
    if pawn != snapshot.local_address || observed.elapsed() > MAX_SAMPLE_AGE {
        return;
    }
    let Some(center) = w2s(&snapshot.view_matrix, point, w, h) else {
        return;
    };
    drop(snapshot);
    let (cx, cy) = (center.x, center.y);
    if !cx.is_finite() || !cy.is_finite() {
        return;
    }
    if mode == 1 {
        draw_scope_lines(dl, w, h, cx, cy);
        return;
    }
    let segments = 12usize;
    let step = len / segments as f32;
    for i in 0..segments {
        let t = 1.0 - (i as f32 / segments as f32);
        let alpha = (color[3] as f32 * t * t) as u8;
        if alpha == 0 {
            continue;
        }
        let c = [color[0], color[1], color[2], alpha];
        let a = gap + i as f32 * step;
        let b = a + step;
        // Left, Right, Top, Bottom fading lines.
        dl.line(cx - a, cy, cx - b, cy, 1.0, c);
        dl.line(cx + a, cy, cx + b, cy, 1.0, c);
        dl.line(cx, cy - a, cx, cy - b, 1.0, c);
        dl.line(cx, cy + a, cx, cy + b, 1.0, c);
    }
}

fn draw_scope_lines(dl: &mut DrawList, w: f32, h: f32, cx: f32, cy: f32) {
    if !w.is_finite() || !h.is_finite() || w < 1.0 || h < 1.0 {
        return;
    }
    // Integer pixel boundaries, no gradients/blur, no accuracy or velocity input.
    dl.rect(0.0, cy.floor(), w, SCOPE_LINE_WIDTH, [0, 0, 0, 255]);
    dl.rect(cx.floor(), 0.0, SCOPE_LINE_WIDTH, h, [0, 0, 0, 255]);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn perspective_shrinks_with_distance_and_discards_behind_camera() {
        let mut matrix = [0.0f32; 16];
        matrix[0] = 1.0;
        matrix[5] = 1.0;
        matrix[14] = 1.0;
        let normal = Vec3::new(0.0, 0.0, 1.0);
        let near = plane_quad(Vec3::new(0.0, 0.0, 10.0), normal, 5.0).unwrap();
        let far = plane_quad(Vec3::new(0.0, 0.0, 20.0), normal, 5.0).unwrap();
        let a = project_quad(&matrix, near, 1000.0, 1000.0).unwrap();
        let b = project_quad(&matrix, far, 1000.0, 1000.0).unwrap();
        let width = |p: [(f32, f32); 4]| {
            p.iter().map(|p| p.0).fold(f32::NEG_INFINITY, f32::max)
                - p.iter().map(|p| p.0).fold(f32::INFINITY, f32::min)
        };
        assert!(width(b) < width(a));
        let behind = plane_quad(Vec3::new(0.0, 0.0, -10.0), normal, 5.0).unwrap();
        assert!(project_quad(&matrix, behind, 1000.0, 1000.0).is_none());
        assert!(project_quad(&matrix, near, 0.0, 1000.0).is_none());
    }
    #[test]
    fn square_is_on_wall_floor_and_sloped_planes_with_consistent_winding() {
        let center = Vec3::new(15.0, -20.0, 30.0);
        for normal in [
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, -1.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::new(1.0, 2.0, 3.0).normalized(),
        ] {
            let points = plane_quad(center, normal, 5.0).unwrap();
            for point in points {
                assert!((point.sub(center).dot(normal) - SURFACE_OFFSET).abs() < 0.0001);
            }
            for i in 0..4 {
                assert!((points[i].distance_to(points[(i + 1) % 4]) - 10.0).abs() < 0.0001);
            }
            assert!(
                points[1]
                    .sub(points[0])
                    .cross(points[2].sub(points[1]))
                    .dot(normal)
                    > 0.0
            );
        }
        assert!(plane_quad(center, Vec3::default(), 5.0).is_none());
        assert!(plane_quad(center, Vec3::new(1.0, 0.0, 0.0), f32::NAN).is_none());
    }
}
