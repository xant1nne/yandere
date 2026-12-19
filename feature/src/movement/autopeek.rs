// Quick Peek Assist (neverlose semantics): saves an anchor before a peek,
// draws it, retreats to it on a confirmed shot or bind release, with optional
// auto stop on arrival and duck assist while peeking out. Movement writes occur
// only through UserCmd under MutationGuard; view angles are never modified.
use parking_lot::Mutex;
use std::time::Instant;
use yandere_core::{
    input::BindLatch,
    math::{w2s, Vec3},
    memory,
    pawn::Pawn,
    state::GameState,
    trace,
    usercmd::UserCmd,
};
use yandere_render::DrawList;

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

#[derive(Clone, Copy, Debug)]
struct PeekState {
    pawn: usize,
    anchor: Vec3,
    returning: bool,
    moved_away: bool,
    last_shots: Option<i32>,
    started_at: Instant,
}

static STATE: Mutex<Option<PeekState>> = Mutex::new(None);
static BIND_LATCH: Mutex<BindLatch> = Mutex::new(BindLatch::new());

/// Clears the anchor state; the bind latch is kept so toggle binds survive
/// transient resets (menu open, respawn, ...).
fn clear_state() {
    *STATE.lock() = None;
    yandere_core::state::set_quickpeek_activity(false);
}

pub fn reset() {
    clear_state();
}

/// Full reset used when the feature is switched off: also forgets toggle state.
fn disable() {
    reset();
    BIND_LATCH.lock().reset();
}

/// A missing/unreadable shot count must not reset the baseline to zero or
/// fabricate a confirmed shot when the next read succeeds.
fn shot_confirmed(confirmed_rage_shot: bool, shots: Option<i32>, last: Option<i32>) -> bool {
    confirmed_rage_shot || matches!((shots, last), (Some(now), Some(previous)) if now > previous)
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

/// Pure anchor update. While nearly stationary (horizontal speed
/// `<= ARRIVE_SPEED`) before leaving, the anchor follows the player; once the
/// player moves beyond `MOVED_AWAY_DIST` it stays fixed at the peek start even
/// though each tick moves only a few units.
fn update_anchor(
    anchor: &mut Vec3,
    moved_away: &mut bool,
    origin: Vec3,
    snapped: Vec3,
    speed: f32,
) {
    let dist = (origin.x - anchor.x).hypot(origin.y - anchor.y);
    if dist > MOVED_AWAY_DIST {
        *moved_away = true;
    }
    if !*moved_away && speed.is_finite() && speed <= ARRIVE_SPEED {
        *anchor = snapped;
    }
}

fn write_return_axes(cmd: UserCmd, pawn: Pawn, motion: Option<(f32, f32)>) -> bool {
    let grounded = super::bhop::pre_original_grounded().unwrap_or_else(|| {
        pawn.flags()
            .is_some_and(|f| f & yandere_core::usercmd::FL_ONGROUND != 0)
    });
    let (forward, side) = motion.unwrap_or((0.0, 0.0));
    let mut written = cmd.clear_analog_movement_events();
    written &= cmd.set_forward_move(forward);
    written &= cmd.set_side_move(side);
    if grounded {
        cmd.clear_button_events(
            yandere_core::usercmd::IN_FORWARD
                | yandere_core::usercmd::IN_BACK
                | yandere_core::usercmd::IN_MOVELEFT
                | yandere_core::usercmd::IN_MOVERIGHT,
        );
        written &= cmd.sync_movement_buttons();
    }
    if written {
        cmd.mark_base_movement_owner();
    }
    written
}

/// Runs inside `combat::cmd::on_create_move` under `MutationGuard`.
/// Returns `true` when Quick Peek Assist is actively driving movement.
pub fn on_create_move(cmd: UserCmd, state: &GameState, confirmed_rage_shot: bool) -> bool {
    let Some((allow_writes, enabled, bind, retreat_on_shot, auto_stop, duck_peek)) =
        state.try_settings().map(|s| {
            (
                s.misc.allow_writes,
                s.combat.quickpeek.enabled,
                s.combat.quickpeek.bind,
                s.combat.quickpeek.retreat_on_shot,
                s.combat.quickpeek.auto_stop,
                s.combat.quickpeek.duck_peek,
            )
        })
    else {
        clear_state();
        return false;
    };
    if !allow_writes || !enabled || !yandere_core::mutation::is_allowed() {
        disable();
        return false;
    }
    if yandere_render::menu::is_menu_open()
        || !super::game_has_input_focus()
        || state.try_snapshot().is_none_or(|snapshot| !snapshot.valid)
        || cmd.is_base_movement_owner()
    {
        clear_state();
        return false;
    }
    let Some(pawn) = (unsafe { Pawn::local() }) else {
        clear_state();
        return false;
    };
    if !pawn.alive()
        || matches!(
            pawn.move_type(),
            None | Some(MOVETYPE_NONE | MOVETYPE_NOCLIP | MOVETYPE_OBSERVER | MOVETYPE_LADDER)
        )
    {
        clear_state();
        return false;
    }
    let Some(origin) = pawn.origin() else {
        clear_state();
        return false;
    };
    let Some(velocity) = pawn.velocity() else {
        clear_state();
        return false;
    };
    let shots = read_shots_fired(pawn.address);
    let view_yaw = cmd
        .view_angles()
        .map(|a| a.yaw)
        .or_else(|| crate::misc::camera::real_view().map(|(_, a)| a.yaw));

    // Bind arming: no key (or Always mode) keeps the assist armed.
    let armed = if bind.key == 0 {
        true
    } else {
        BIND_LATCH.lock().active(bind.key, bind.mode)
    };
    if !armed && (bind.mode != 1 || STATE.lock().is_none()) {
        clear_state();
        return false;
    }

    let snapped = snap_to_ground(pawn.address, origin);
    let mut slot = STATE.lock();
    if slot.as_ref().is_some_and(|s| s.pawn != pawn.address) {
        *slot = None;
    }
    let entry = slot.get_or_insert_with(|| PeekState {
        pawn: pawn.address,
        anchor: snapped,
        returning: false,
        moved_away: false,
        last_shots: None,
        started_at: Instant::now(),
    });

    let shot = shot_confirmed(confirmed_rage_shot, shots, entry.last_shots);
    if let Some(shots) = shots {
        entry.last_shots = Some(shots);
    }

    if !entry.returning {
        update_anchor(
            &mut entry.anchor,
            &mut entry.moved_away,
            origin,
            snapped,
            velocity.x.hypot(velocity.y),
        );
    }

    if !armed {
        // Hold bind released: retreat only if the peek actually left the anchor.
        if entry.moved_away && bind.mode == 1 {
            entry.returning = true;
        } else if !entry.returning {
            *slot = None;
            yandere_core::state::set_quickpeek_activity(false);
            return false;
        }
    }

    if retreat_on_shot && shot {
        entry.returning = true;
    }

    // Duck Peek Assist: hold duck while grounded and not firing this tick.
    if duck_peek && armed && !shot {
        let grounded = super::bhop::pre_original_grounded().unwrap_or_else(|| {
            pawn.flags()
                .is_some_and(|f| f & yandere_core::usercmd::FL_ONGROUND != 0)
        });
        if grounded {
            cmd.set_button(yandere_core::usercmd::IN_DUCK, true);
        }
    }

    if !entry.returning {
        yandere_core::state::set_quickpeek_activity(true);
        return false;
    }
    let Some(view_yaw) = view_yaw else {
        yandere_core::state::set_quickpeek_activity(true);
        return false;
    };
    let motion = compute_return_move(origin, entry.anchor, velocity, view_yaw);
    match motion {
        Some((forward, side)) => {
            let written = write_return_axes(cmd, pawn, Some((forward, side)));
            yandere_core::state::set_quickpeek_activity(true);
            written
        }
        None => {
            // Arrived (or unreachable). Auto stop actively brakes this tick;
            // otherwise release input and let friction carry the remainder.
            let written = auto_stop && write_return_axes(cmd, pawn, None);
            *slot = None;
            yandere_core::state::set_quickpeek_activity(false);
            written
        }
    }
}

fn draw_marker(
    dl: &mut DrawList,
    snapshot: &yandere_core::state::Snapshot,
    entry: &PeekState,
    color: [u8; 4],
) {
    let elapsed = entry.started_at.elapsed().as_secs_f32();
    let pulse = if entry.returning {
        0.5 + 0.5 * (elapsed * 6.0).sin()
    } else {
        0.5 + 0.5 * (elapsed * 2.5).sin()
    };
    let alpha_scale = (color[3] as f32 / 255.0).clamp(0.0, 1.0);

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
    let base_fill = if entry.returning {
        54.0 + pulse * 36.0
    } else {
        28.0 + pulse * 18.0
    };
    let fill_alpha = (base_fill * alpha_scale) as u8;
    let border_alpha = ((if entry.returning { 240.0 } else { 195.0 }) * alpha_scale) as u8;
    dl.convex_poly(&outer, [color[0], color[1], color[2], fill_alpha]);

    let mut closed = outer;
    closed.push(closed[0]);
    dl.polyline(&closed, 1.5, [color[0], color[1], color[2], border_alpha]);

    // Subtle animated inner ring to show waiting vs returning state.
    let inner_r = if entry.returning {
        MARKER_RADIUS * (1.0 - (elapsed * 1.4).fract() * 0.7)
    } else {
        MARKER_RADIUS * (0.45 + pulse * 0.2)
    };
    let mut inner = project_ring(inner_r);
    if inner.len() >= 3 {
        inner.push(inner[0]);
        let inner_alpha = ((if entry.returning { 180.0 } else { 95.0 }) * alpha_scale) as u8;
        dl.polyline(&inner, 1.0, [color[0], color[1], color[2], inner_alpha]);
    }
}

/// Draws the ground circle at the saved anchor with the configured peek/retrack
/// colors (retreat color while actively returning, like neverlose's alpha bump).
pub fn draw(dl: &mut DrawList, state: &GameState) {
    let snapshot = state.snapshot();
    if !snapshot.valid {
        return;
    }
    let quick = state.try_settings().map(|s| {
        (
            s.combat.quickpeek.enabled,
            s.combat.quickpeek.color,
            s.combat.quickpeek.retrack_color,
        )
    });
    if let Some((true, color, retrack_color)) = quick {
        let entry = STATE.try_lock().and_then(|s| *s);
        if let Some(entry) = entry {
            let color = if entry.returning {
                retrack_color
            } else {
                color
            };
            draw_marker(dl, &snapshot, &entry, color);
        }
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

    #[test]
    fn anchor_follows_while_near_and_freezes_after_peeking_out() {
        let mut anchor = Vec3::new(100.0, 0.0, 0.0);
        let mut moved_away = false;
        // Standing still: anchor follows the player.
        update_anchor(
            &mut anchor,
            &mut moved_away,
            Vec3::new(108.0, 0.0, 0.0),
            Vec3::new(108.0, 0.0, 0.0),
            0.0,
        );
        assert_eq!(anchor, Vec3::new(108.0, 0.0, 0.0));
        assert!(!moved_away);
        // Moving peeks in 4u steps: although every step is below MOVED_AWAY_DIST,
        // the anchor must stay fixed at the peek start instead of chasing the player.
        for step in 1..=4 {
            let origin = Vec3::new(108.0 + step as f32 * 4.0, 0.0, 0.0);
            update_anchor(&mut anchor, &mut moved_away, origin, origin, 250.0);
        }
        assert_eq!(anchor, Vec3::new(108.0, 0.0, 0.0));
        assert!(moved_away);
    }

    #[test]
    fn shot_read_failure_never_fabricates_a_shot() {
        let mut last = None;
        // The first successful read establishes the baseline without confirming.
        assert!(!shot_confirmed(false, Some(5), last));
        last = Some(5);
        // A missing read keeps the previous baseline instead of resetting to 0.
        assert!(!shot_confirmed(false, None, last));
        assert_eq!(last, Some(5));
        assert!(!shot_confirmed(false, Some(5), last));
        assert!(shot_confirmed(false, Some(6), last));
        assert!(shot_confirmed(true, None, None));
    }

    #[test]
    fn disabling_clears_anchor_state_and_bind_latch() {
        let entry = PeekState {
            pawn: 1,
            anchor: Vec3::new(10.0, 20.0, 30.0),
            returning: true,
            moved_away: true,
            last_shots: Some(3),
            started_at: Instant::now(),
        };
        *STATE.lock() = Some(entry);
        BIND_LATCH.lock().active(0x05, 2);
        disable();
        assert!(STATE.lock().is_none());
        // The toggle latch must forget its state on a full reset.
        assert!(!BIND_LATCH.lock().active(0, 2));
    }
}
