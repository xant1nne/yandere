// Config: Auto Peek (hold bind, On Shot / Default modes, ground circle marker).
// Movement writes occur only through UserCmd under MutationGuard; view angles are never modified.
use parking_lot::Mutex;
use std::time::Instant;
use yandere_core::{
    math::{w2s, Vec3},
    memory,
    pawn::Pawn,
    state::GameState,
    trace,
    usercmd::UserCmd,
};
use yandere_render::DrawList;

const VK_W: u16 = 0x57;
const VK_A: u16 = 0x41;
const VK_S: u16 = 0x53;
const VK_D: u16 = 0x44;

const MOVETYPE_NONE: u8 = 0;
const MOVETYPE_NOCLIP: u8 = 7;
const MOVETYPE_OBSERVER: u8 = 8;
const MOVETYPE_LADDER: u8 = 9;

const ARRIVE_DIST: f32 = 6.0;
const ARRIVE_SPEED: f32 = 18.0;
const MOVED_AWAY_DIST: f32 = 12.0;
const MAX_VERTICAL_DELTA: f32 = 160.0;
const MARKER_RADIUS: f32 = 18.0;
const MARKER_SEGMENTS: usize = 32;

// Menu accent pink (#E0689A).
const ACCENT_RGB: [u8; 3] = [224, 104, 154];

#[derive(Clone, Copy, Debug)]
struct PeekState {
    pawn: usize,
    anchor: Vec3,
    returning: bool,
    moved_away: bool,
    last_shots: i32,
    started_at: Instant,
}

static STATE: Mutex<Option<PeekState>> = Mutex::new(None);

pub fn reset() {
    *STATE.lock() = None;
}

fn physical_wasd_held() -> bool {
    yandere_core::input::key_down(VK_W)
        || yandere_core::input::key_down(VK_A)
        || yandere_core::input::key_down(VK_S)
        || yandere_core::input::key_down(VK_D)
}

fn read_shots_fired(pawn: usize) -> Option<i32> {
    let offset = crate::combat::weapon::field("C_CSPlayerPawn", "m_iShotsFired")?;
    unsafe { memory::read::<i32>(pawn + offset) }
}

fn snap_to_ground(pawn: usize, feet: Vec3) -> Vec3 {
    if !trace::available() {
        return feet;
    }
    let start = Vec3::new(feet.x, feet.y, feet.z + 32.0);
    let delta = Vec3::new(0.0, 0.0, -256.0);
    if let Some(hit) = trace::trace_checked(start, delta, pawn, trace::MASK_SOLID) {
        if hit.fraction > 0.0 && hit.fraction < 0.995 {
            let z = start.z + delta.z * hit.fraction + 1.0;
            if z.is_finite() {
                return Vec3::new(feet.x, feet.y, z);
            }
        }
    }
    feet
}

/// Pure steering helper: returns `(forward, side)` in CS2 `[-1, 1]` axes
/// (positive `side` = leftmove) to steer or brake cleanly onto `anchor`.
fn compute_return_move(
    origin: Vec3,
    anchor: Vec3,
    velocity: Vec3,
    view_yaw: f32,
) -> Option<(f32, f32)> {
    if ![
        origin.x, origin.y, origin.z, anchor.x, anchor.y, anchor.z, velocity.x, velocity.y,
        view_yaw,
    ]
    .iter()
    .all(|v| v.is_finite())
    {
        return None;
    }
    if (anchor.z - origin.z).abs() > MAX_VERTICAL_DELTA {
        return None;
    }
    let dx = anchor.x - origin.x;
    let dy = anchor.y - origin.y;
    let dist = dx.hypot(dy);
    let speed = velocity.x.hypot(velocity.y);
    if dist < ARRIVE_DIST && speed < ARRIVE_SPEED {
        return None;
    }
    let brake_dist = (speed * 0.10).max(8.0);
    let target_yaw = if dist < brake_dist && speed > ARRIVE_SPEED {
        (-velocity.y).atan2(-velocity.x).to_degrees()
    } else {
        dy.atan2(dx).to_degrees()
    };
    let yaw_diff = (view_yaw - target_yaw).to_radians();
    let forward = yaw_diff.cos().clamp(-1.0, 1.0);
    let side = (-yaw_diff.sin()).clamp(-1.0, 1.0);
    Some((forward, side))
}

/// Runs inside `combat::cmd::on_create_move` under `MutationGuard`.
/// Returns `true` when Auto Peek is actively driving return movement.
pub fn on_create_move(cmd: UserCmd, state: &GameState, confirmed_rage_shot: bool) -> bool {
    let Some((enabled, key, mode)) = state.try_settings().map(|s| {
        (
            s.misc.allow_writes && s.misc.movement.auto_peek,
            s.misc.movement.auto_peek_bind.key,
            s.misc.movement.auto_peek_mode,
        )
    }) else {
        return false;
    };
    if !enabled
        || key == 0
        || key > 0xFF
        || !yandere_core::input::key_down(key)
        || yandere_render::menu::is_menu_open()
        || !super::game_has_input_focus()
        || !state.snapshot().valid
    {
        reset();
        return false;
    }
    let Some(pawn) = (unsafe { Pawn::local() }) else {
        reset();
        return false;
    };
    if !pawn.alive()
        || matches!(
            pawn.move_type(),
            None | Some(MOVETYPE_NONE | MOVETYPE_NOCLIP | MOVETYPE_OBSERVER | MOVETYPE_LADDER)
        )
    {
        reset();
        return false;
    }
    let Some(origin) = pawn.origin() else {
        reset();
        return false;
    };
    let velocity = pawn.velocity().unwrap_or(Vec3::default());
    let shots = read_shots_fired(pawn.address).unwrap_or(0);
    let wasd = physical_wasd_held();

    let mut slot = STATE.lock();
    if slot.as_ref().is_some_and(|s| s.pawn != pawn.address) {
        *slot = None;
    }
    let entry = slot.get_or_insert_with(|| PeekState {
        pawn: pawn.address,
        anchor: snap_to_ground(pawn.address, origin),
        returning: false,
        moved_away: false,
        last_shots: shots,
        started_at: Instant::now(),
    });

    let dist_2d = (origin.x - entry.anchor.x).hypot(origin.y - entry.anchor.y);
    if dist_2d > MOVED_AWAY_DIST {
        entry.moved_away = true;
    }

    let shot_confirmed = confirmed_rage_shot || shots > entry.last_shots;
    entry.last_shots = shots;

    if mode == 0 {
        // On Shot: only begin returning after a confirmed shot.
        if shot_confirmed {
            entry.returning = true;
        }
    } else {
        // Default: return immediately when physical WASD is released after moving away.
        if wasd {
            entry.returning = false;
        } else if entry.moved_away {
            entry.returning = true;
        }
    }

    if !entry.returning {
        return false;
    }

    let view_yaw = cmd
        .view_angles()
        .map(|a| a.yaw)
        .or_else(|| crate::misc::camera::real_view().map(|(_, a)| a.yaw));
    let Some(view_yaw) = view_yaw else {
        return false;
    };

    let grounded = super::bhop::pre_original_grounded().unwrap_or_else(|| {
        pawn.flags()
            .is_some_and(|f| f & yandere_core::usercmd::FL_ONGROUND != 0)
    });
    if let Some((forward, side)) = compute_return_move(origin, entry.anchor, velocity, view_yaw) {
        cmd.clear_analog_movement_events();
        cmd.set_forward_move(forward);
        cmd.set_side_move(side);
        if grounded {
            cmd.sync_movement_buttons();
        }
        true
    } else {
        entry.returning = false;
        entry.moved_away = false;
        cmd.clear_analog_movement_events();
        cmd.set_forward_move(0.0);
        cmd.set_side_move(0.0);
        if grounded {
            cmd.sync_movement_buttons();
        }
        true
    }
}

/// Draws a pink ground circle at the saved Auto Peek anchor (menu accent style).
pub fn draw(dl: &mut DrawList, state: &GameState) {
    let Some(entry) = STATE.try_lock().and_then(|s| *s) else {
        return;
    };
    let snapshot = state.snapshot();
    if !snapshot.valid {
        return;
    }
    let elapsed = entry.started_at.elapsed().as_secs_f32();
    let pulse = if entry.returning {
        0.5 + 0.5 * (elapsed * 6.0).sin()
    } else {
        0.5 + 0.5 * (elapsed * 2.5).sin()
    };

    let project_ring = |radius: f32| -> Vec<(f32, f32)> {
        let mut pts = Vec::with_capacity(MARKER_SEGMENTS + 1);
        for i in 0..MARKER_SEGMENTS {
            let theta = (i as f32 / MARKER_SEGMENTS as f32) * std::f32::consts::TAU;
            let (s, c) = theta.sin_cos();
            let world = Vec3::new(
                entry.anchor.x + c * radius,
                entry.anchor.y + s * radius,
                entry.anchor.z,
            );
            let Some(p) = w2s(
                &snapshot.view_matrix,
                world,
                snapshot.screen_w,
                snapshot.screen_h,
            ) else {
                return Vec::new();
            };
            if !p.x.is_finite() || !p.y.is_finite() {
                return Vec::new();
            }
            pts.push((p.x, p.y));
        }
        pts
    };

    let outer = project_ring(MARKER_RADIUS);
    if outer.len() < 3 {
        return;
    }
    let fill_alpha = if entry.returning {
        (54.0 + pulse * 36.0) as u8
    } else {
        (28.0 + pulse * 18.0) as u8
    };
    let border_alpha = if entry.returning { 240 } else { 195 };
    dl.convex_poly(
        &outer,
        [ACCENT_RGB[0], ACCENT_RGB[1], ACCENT_RGB[2], fill_alpha],
    );

    let mut closed = outer;
    closed.push(closed[0]);
    dl.polyline(
        &closed,
        1.5,
        [ACCENT_RGB[0], ACCENT_RGB[1], ACCENT_RGB[2], border_alpha],
    );

    // Subtle animated inner ring to show waiting vs returning state.
    let inner_r = if entry.returning {
        MARKER_RADIUS * (1.0 - (elapsed * 1.4).fract() * 0.7)
    } else {
        MARKER_RADIUS * (0.45 + pulse * 0.2)
    };
    let mut inner = project_ring(inner_r);
    if inner.len() >= 3 {
        inner.push(inner[0]);
        dl.polyline(
            &inner,
            1.0,
            [
                ACCENT_RGB[0],
                ACCENT_RGB[1],
                ACCENT_RGB[2],
                if entry.returning { 180 } else { 95 },
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_move_steers_toward_anchor_and_stops_when_arrived() {
        let anchor = Vec3::new(100.0, 0.0, 0.0);
        // Standing at origin looking +X (yaw = 0) -> should move forward (+1, 0).
        let (f, s) = compute_return_move(Vec3::default(), anchor, Vec3::default(), 0.0).unwrap();
        assert!((f - 1.0).abs() < 1e-4);
        assert!(s.abs() < 1e-4);

        // Already at anchor with low speed -> stops without jitter.
        assert!(compute_return_move(
            Vec3::new(97.0, 1.0, 0.0),
            anchor,
            Vec3::new(5.0, 0.0, 0.0),
            0.0
        )
        .is_none());

        // Unreachable vertical difference -> stops safely.
        assert!(
            compute_return_move(Vec3::new(0.0, 0.0, -200.0), anchor, Vec3::default(), 0.0)
                .is_none()
        );
    }

    #[test]
    fn return_move_brakes_opposite_velocity_near_anchor() {
        let anchor = Vec3::new(100.0, 0.0, 0.0);
        // 10 units away moving +X at 200 u/s (brake_dist = 20) -> counter-strafe backward (-1, 0).
        let (f, s) = compute_return_move(
            Vec3::new(90.0, 0.0, 0.0),
            anchor,
            Vec3::new(200.0, 0.0, 0.0),
            0.0,
        )
        .unwrap();
        assert!((f + 1.0).abs() < 1e-4);
        assert!(s.abs() < 1e-4);
    }
}
