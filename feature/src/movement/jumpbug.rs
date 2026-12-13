// CS2 midair-unduck jumpbug controller:
// 1. Pre-duck 2..=3 ticks before predicted floor contact (`IN_DUCK = true`, `IN_JUMP` cleared)
//    so `FL_DUCKING` is already active and feet are lifted +9 units before the landing window.
// 2. While airborne and ducked, sweep both the unducked hull (`origin.z - 9`, height 72) and
//    the ducked hull (`origin.z`, height 54) 1 tick ahead.
// 3. On the airborne tick where unducking contacts standable ground, release `IN_DUCK` while
//    keeping `IN_JUMP` clear (pressing `IN_JUMP` while airborne would poison `m_nOldButtons`
//    and block the jump on the landing tick).
// 4. On the grounded landing tick, release `IN_DUCK` and press `IN_JUMP` cleanly.
use parking_lot::Mutex;
use yandere_core::{
    math::Vec3,
    trace,
    usercmd::{UserCmd, FL_ONGROUND, IN_DUCK, IN_JUMP},
};

const TICK_INTERVAL: f32 = 1.0 / 64.0;
const FL_DUCKING: u32 = 2;
const STANDABLE_NORMAL: f32 = 0.7;
const UNDUCK_FEET_DROP: f32 = 9.0;
const PREDUCK_LOOKAHEAD_TICKS: u32 = 3;
const LAND_MARGIN_Z: f32 = 2.0;
const MIN_FALL_SPEED: f32 = 80.0;

#[derive(Clone, Copy, Debug, Default)]
struct JumpbugState {
    armed_duck: bool,
    pending_jump: bool,
    unduck_seq: i64,
    trigger_seq: i64,
    last_event_when: Option<f32>,
}

static STATE: Mutex<JumpbugState> = Mutex::new(JumpbugState {
    armed_duck: false,
    pending_jump: false,
    unduck_seq: -1,
    trigger_seq: -1,
    last_event_when: None,
});

pub(super) fn reset() {
    *STATE.lock() = JumpbugState {
        armed_duck: false,
        pending_jump: false,
        unduck_seq: -1,
        trigger_seq: -1,
        last_event_when: None,
    };
}

/// Returns the subtick fraction (`when`) where jumpbug fired this command, if any.
pub(super) fn last_event_when() -> Option<f32> {
    STATE.lock().last_event_when
}

/// Pure downward displacement over `ticks` ticks under gravity with a small Z margin.
#[inline]
fn predict_fall_delta(velocity: Vec3, gravity: f32, ticks: u32) -> Vec3 {
    let dt = TICK_INTERVAL * ticks as f32;
    Vec3::new(
        velocity.x * dt,
        velocity.y * dt,
        velocity.z * dt - 0.5 * gravity * dt * dt - LAND_MARGIN_Z,
    )
}

/// Runs midair-unduck jumpbug. Returns `true` when jumpbug mutated buttons this tick.
pub(super) fn run(cmd: UserCmd, enabled: bool) -> bool {
    STATE.lock().last_event_when = None;
    if !enabled || !trace::available() {
        reset();
        return false;
    }
    let Some(pawn) = super::impls::live_pawn() else {
        reset();
        return false;
    };
    let Some(flags) = pawn.flags() else {
        reset();
        return false;
    };
    let on_ground = super::bhop::pre_original_grounded().unwrap_or(flags & FL_ONGROUND != 0);
    let is_ducking = flags & FL_DUCKING != 0;
    let seq = cmd.command_number();

    let (armed_duck, pending_jump, replaying_unduck, replaying_trigger) = {
        let st = STATE.lock();
        (
            st.armed_duck,
            st.pending_jump,
            seq > 0 && st.unduck_seq == seq,
            seq > 0 && st.trigger_seq == seq,
        )
    };

    // Replay the exact unduck (airborne) or jump (grounded) across overwrite calls of the same tick.
    if replaying_trigger {
        cmd.clear_button_events(IN_DUCK);
        let unduck = cmd.set_button(IN_DUCK, false);
        let jump = cmd.set_button_transition(IN_JUMP, true, false);
        return unduck && jump;
    }
    if replaying_unduck {
        cmd.clear_button_events(IN_DUCK | IN_JUMP);
        return cmd.set_button(IN_DUCK, false);
    }

    if on_ground {
        if pending_jump || armed_duck {
            // Landed from jumpbug unduck: release duck and emit a clean grounded IN_JUMP edge.
            cmd.clear_button_events(IN_DUCK);
            let unduck = cmd.set_button(IN_DUCK, false);
            let jump = cmd.set_button_transition(IN_JUMP, true, false);
            let mut st = STATE.lock();
            st.armed_duck = false;
            st.pending_jump = false;
            st.unduck_seq = -1;
            st.trigger_seq = seq;
            return unduck && jump;
        }
        reset();
        return false;
    }

    let (Some(origin), Some(velocity), Some(raw_bounds)) =
        (pawn.origin(), pawn.velocity(), pawn.collision_bounds())
    else {
        return false;
    };
    if !velocity.z.is_finite() || velocity.z >= -MIN_FALL_SPEED {
        let mut st = STATE.lock();
        st.armed_duck = false;
        st.pending_jump = false;
        return false;
    }

    let physics = super::impls::strafe_physics(pawn);
    let (mins, maxs) = super::bhop::engine_hull_bounds(pawn.address, raw_bounds);
    let mask = super::bhop::pawn_interact_mask(pawn.address);
    let standable = crate::cvar::read_command_number("sv_standable_normal")
        .filter(|v| v.is_finite())
        .unwrap_or(STANDABLE_NORMAL as f64) as f32;

    let hit_standable = |start: Vec3, delta: Vec3, hull_maxs: Vec3| -> bool {
        trace::player_bbox_trace_with_mask(start, delta, mins, hull_maxs, pawn.address, mask)
            .is_some_and(|h| {
                !h.all_solid
                    && h.fraction < 1.0
                    && h.normal.z.is_finite()
                    && h.normal.z >= standable
            })
    };

    let stand_maxs = Vec3::new(maxs.x, maxs.y, 72.0);
    let duck_maxs = Vec3::new(maxs.x, maxs.y, 54.0);
    let step_1 = predict_fall_delta(velocity, physics.gravity, 1);

    // If we already unducked on the previous tick and are still airborne, keep IN_JUMP clear
    // so the grounded landing tick gets a fresh rising edge.
    if pending_jump {
        cmd.clear_button_events(IN_DUCK | IN_JUMP);
        return cmd.set_button(IN_DUCK, false);
    }

    // Trigger window: once ducking in midair, check if unducking (feet drop -9u) contacts
    // standable floor within this tick. Release IN_DUCK now and keep IN_JUMP clear until grounded.
    if is_ducking || armed_duck {
        let unduck_origin = Vec3::new(origin.x, origin.y, origin.z - UNDUCK_FEET_DROP);
        let unduck_hits = hit_standable(unduck_origin, step_1, stand_maxs);
        let duck_hits = hit_standable(origin, step_1, duck_maxs);
        if unduck_hits || duck_hits {
            cmd.clear_button_events(IN_DUCK | IN_JUMP);
            let unduck = cmd.set_button(IN_DUCK, false);
            let mut st = STATE.lock();
            st.armed_duck = false;
            st.pending_jump = true;
            st.unduck_seq = seq;
            st.trigger_seq = -1;
            return unduck;
        }
        // Still approaching floor while ducked: keep duck held and jump clear.
        cmd.clear_button_events(IN_JUMP);
        return cmd.set_button(IN_DUCK, true);
    }

    // Pre-duck window: when standing hull will reach standable floor within 3 ticks,
    // press IN_DUCK now so we enter the landing tick already ducked.
    let step_pre = predict_fall_delta(velocity, physics.gravity, PREDUCK_LOOKAHEAD_TICKS);
    if hit_standable(origin, step_pre, stand_maxs) {
        cmd.clear_button_events(IN_JUMP);
        if cmd.set_button(IN_DUCK, true) {
            let mut st = STATE.lock();
            st.armed_duck = true;
            st.pending_jump = false;
            st.unduck_seq = -1;
            st.trigger_seq = -1;
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predict_fall_delta_integrates_gravity_over_multiple_ticks() {
        let d1 = predict_fall_delta(Vec3::new(64.0, 0.0, -64.0), 800.0, 1);
        assert!((d1.x - 1.0).abs() < 1e-5);
        let expected_z1 = -1.0 - 0.5 * 800.0 * TICK_INTERVAL * TICK_INTERVAL - LAND_MARGIN_Z;
        assert!((d1.z - expected_z1).abs() < 1e-5);

        let d3 = predict_fall_delta(Vec3::new(64.0, 0.0, -64.0), 800.0, 3);
        assert!((d3.x - 3.0).abs() < 1e-5);
        let dt3 = 3.0 * TICK_INTERVAL;
        let expected_z3 = -64.0 * dt3 - 0.5 * 800.0 * dt3 * dt3 - LAND_MARGIN_Z;
        assert!((d3.z - expected_z3).abs() < 1e-5);
    }
}
