// Ground-preserving bunnyhop controller
// paired with pre-original `FL_ONGROUND` capture:
// - On ground (`grounded_at_start == true`): publish a fresh `IN_JUMP` press
//   edge (held + changed) so a held Spacebar jumps on every landing command.
// - Airborne (`grounded_at_start == false`): strip `IN_JUMP` from all 3 button words
//   (both `CUserCmd::buttons` and `CBaseUserCmdPB::buttons_pb`) and all subtick steps,
//   unless a predicted landing writes the subtick release/press pair first.
use crate::combat::lagcomp::SelfForecast;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicI8, AtomicU64, Ordering};
use yandere_core::{
    math::Vec3,
    usercmd::{UserCmd, FL_ONGROUND, IN_JUMP},
};

const MOVETYPE_NOCLIP: u8 = 7;
const MOVETYPE_OBSERVER: u8 = 8;
const MOVETYPE_LADDER: u8 = 9;

static AIR_CLEARS: AtomicU64 = AtomicU64::new(0);
static GROUND_PASSES: AtomicU64 = AtomicU64::new(0);
static SUBTICK_LANDS: AtomicU64 = AtomicU64::new(0);
static WRITE_FAILURES: AtomicU64 = AtomicU64::new(0);
// Bhop prediction is intrinsic to bhop. This is diagnostic state, not a user
// option: when bhop is active the controller always tries the landing pass.
static PREDICTIVE: AtomicBool = AtomicBool::new(false);
static LANDING_JUMP_THIS_TICK: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(super) fn landing_jump_written() -> bool {
    LANDING_JUMP_THIS_TICK.load(Ordering::Acquire)
}
// -1 = unavailable, 0 = airborne, 1 = grounded (captured before original CreateMove).
static PRE_ORIGINAL_GROUNDED: AtomicI8 = AtomicI8::new(-1);
// Last command sequence where we passed native IN_JUMP on ground; prevents false clears
// on overwrite CreateMove calls of the same tick while allowing 1-tick recovery if stuck.
static LAST_GROUND_PASS_SEQ: AtomicI64 = AtomicI64::new(-1);

/// Record `FL_ONGROUND` immediately before calling `original(CreateMove)`.
pub fn set_pre_original_grounded(grounded: Option<bool>) {
    let encoded = match grounded {
        Some(true) => 1,
        Some(false) => 0,
        None => -1,
    };
    PRE_ORIGINAL_GROUNDED.store(encoded, Ordering::Release);
}

/// Returns the pre-original `FL_ONGROUND` state captured before `original(CreateMove)`.
pub(super) fn pre_original_grounded() -> Option<bool> {
    match PRE_ORIGINAL_GROUNDED.load(Ordering::Acquire) {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

pub(super) fn diagnostics() -> String {
    format!(
        "hop_mode=native_ground hop_predict={} hop_air_clears={} hop_ground_passes={} hop_subtick_lands={} hop_write_failures={}",
        PREDICTIVE.load(Ordering::Relaxed),
        AIR_CLEARS.swap(0, Ordering::Relaxed),
        GROUND_PASSES.swap(0, Ordering::Relaxed),
        SUBTICK_LANDS.swap(0, Ordering::Relaxed),
        WRITE_FAILURES.swap(0, Ordering::Relaxed),
    )
}

pub fn reset() {
    PRE_ORIGINAL_GROUNDED.store(-1, Ordering::Release);
    LAST_GROUND_PASS_SEQ.store(-1, Ordering::Release);
}

const TICK_INTERVAL: f32 = 1.0 / 64.0;
const FLOOR_NORMAL: f32 = 0.7;
const LANDING_PROBE_PAD: f32 = 2.0;

fn consumed_ground_jump(seq: i64, last_pass: i64, processed: Option<u32>, buttons: u64) -> bool {
    seq > 0
        && last_pass > 0
        && seq > last_pass
        && buttons & IN_JUMP != 0
        && processed.is_some_and(|p| (p as i64) >= last_pass && (p as i64) < seq)
}

/// Solves exact subtick fraction in `(0.0, 1.0)` when a descending body
/// (`vel_z < 0`) with downward `gravity` hits ground `dist >= 0` units below.
pub(super) fn predict_landing_fraction(vel_z: f32, gravity: f32, dist: f32) -> Option<f32> {
    if !vel_z.is_finite() || !gravity.is_finite() || !dist.is_finite() || dist < 0.0 || vel_z >= 0.0
    {
        return None;
    }
    let v0 = -vel_z;
    let t = if gravity > 1e-3 {
        let disc = v0 * v0 + 2.0 * gravity * dist;
        if !disc.is_finite() || disc < 0.0 {
            return None;
        }
        (-v0 + disc.sqrt()) / gravity
    } else if v0 > 1e-3 {
        dist / v0
    } else {
        return None;
    };
    let frac = t / TICK_INTERVAL;
    (frac.is_finite() && frac > 0.0 && frac < 1.0).then_some(frac)
}

/// Runs ground-preserving + subtick-predictive bhop. Does not claim exclusive
/// movement ownership so autostrafe runs alongside bhop on the same tick.
/// `lag` is the lagcomp ping forecast (`None` on negligible ping / invalid
/// state): networked `FL_ONGROUND` trails the server by the one-way delay, so
/// when the forecast says grounded within that horizon the ground pass still
/// fires on the server's actual landing command instead of after `ping/2`
/// ticks of landing friction.
pub(super) fn run(cmd: UserCmd, enabled: bool, lag: Option<SelfForecast>) -> bool {
    LANDING_JUMP_THIS_TICK.store(false, Ordering::Release);
    PREDICTIVE.store(enabled, Ordering::Release);
    if !enabled {
        return false;
    }
    if crate::cvar::read_command_number("sv_autobunnyhopping")
        .is_some_and(|v| v.is_finite() && v >= 0.5)
    {
        return false;
    }
    let Some(pawn) = super::impls::live_pawn() else {
        return false;
    };
    if pawn.health().unwrap_or(0) <= 0 {
        return false;
    }
    if matches!(
        pawn.move_type().unwrap_or(0),
        MOVETYPE_NOCLIP | MOVETYPE_OBSERVER | MOVETYPE_LADDER
    ) {
        return false;
    }
    let held = super::impls::jump_input_held(cmd.buttons() | cmd.base_buttons());
    if !held {
        LAST_GROUND_PASS_SEQ.store(-1, Ordering::Release);
        return false;
    }
    // Ground decision uses only the real pre-original `FL_ONGROUND` (or the
    // live flags when the capture missed): widening it with the lagcomp
    // forecast made the ground pass fire while the server still saw the pawn
    // airborne, injecting a held `IN_JUMP` with no press edge and stalling
    // whole jumps. The lag forecast stays for the landing probe below, where
    // its timing is actually right.
    let grounded = match PRE_ORIGINAL_GROUNDED.load(Ordering::Acquire) {
        1 => true,
        0 => false,
        _ => match pawn.flags() {
            Some(flags) => flags & FL_ONGROUND != 0,
            None => return false,
        },
    };
    let seq = cmd.command_number();
    if grounded {
        // If we already passed IN_JUMP on an earlier grounded tick and CS2 still shows
        // IN_JUMP held in MovementServices::m_nButtons[0], holding IN_JUMP again will
        // never trigger a rising edge. Strip IN_JUMP for 1 tick to reset old_buttons.
        let last_pass = LAST_GROUND_PASS_SEQ.load(Ordering::Acquire);
        let stuck_on_ground = super::impls::movement_services_state().is_some_and(|st| {
            consumed_ground_jump(seq, last_pass, st.local_processed_command, st.buttons[0])
        });
        if stuck_on_ground {
            cmd.clear_button_events(IN_JUMP);
            LAST_GROUND_PASS_SEQ.store(-1, Ordering::Release);
            AIR_CLEARS.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        if seq > 0 {
            LAST_GROUND_PASS_SEQ.store(seq, Ordering::Release);
        }
        // Bhop: the landing command must carry a FRESH jump press edge. While
        // Space is held the engine only sets the held bit (no changed edge), and
        // our air pass strips `IN_JUMP` entirely - a held-only restore would
        // never jump again until the player re-pressed. `press_button` sets
        // held + changed on both button copies, which CS2 consumes as the jump.
        // The `stuck_on_ground` clear above still recovers an unconsumed edge.
        if !cmd.press_button(IN_JUMP) {
            WRITE_FAILURES.fetch_add(1, Ordering::Relaxed);
        }
        GROUND_PASSES.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    LAST_GROUND_PASS_SEQ.store(-1, Ordering::Release);
    // Predictive subtick bhop: if descending onto walkable ground within this tick,
    // emit a quantized release@(when-1/64) + press@when pair so landing eats 0 friction.
    {
        // Seed the landing probe from the ping-compensated state so the
        // quantized release/press pair lands on the server's touchdown subtick,
        // not `ping/2` ticks after it.
        let probe = lag.map_or_else(
            || (pawn.origin(), pawn.velocity()),
            |f| (Some(f.origin), Some(f.velocity)),
        );
        if let (Some(origin), Some(vel), Some(bounds)) = (probe.0, probe.1, pawn.collision_bounds())
        {
            if vel.z < -1.0 {
                let gravity = crate::cvar::read_command_number("sv_gravity")
                    .filter(|v| v.is_finite() && (0.0..=4000.0).contains(v))
                    .map_or(800.0, |v| v as f32);
                let fall = (-vel.z * TICK_INTERVAL + 0.5 * gravity * TICK_INTERVAL * TICK_INTERVAL)
                    .max(0.0)
                    + LANDING_PROBE_PAD;
                let (mins, maxs) = engine_hull_bounds(pawn.address, bounds);
                let mask =
                    pawn_interact_mask(pawn.address).unwrap_or(yandere_core::trace::MASK_SOLID);
                if let Some(hit) = yandere_core::trace::hull_trace_checked(
                    origin,
                    Vec3::new(0.0, 0.0, -fall),
                    mins,
                    maxs,
                    pawn.address,
                    mask,
                ) {
                    if !hit.all_solid && hit.fraction < 1.0 && hit.normal.z >= FLOOR_NORMAL {
                        let dist = fall * hit.fraction;
                        if let Some(frac) = predict_landing_fraction(vel.z, gravity, dist) {
                            // Never press jump before the predicted contact.
                            let when = super::impls::ceil_1_64(frac)
                                .clamp(TICK_INTERVAL, 1.0 - TICK_INTERVAL);
                            if cmd.write_bhop_jump(true, Some(when)) {
                                LANDING_JUMP_THIS_TICK.store(true, Ordering::Release);
                                SUBTICK_LANDS.fetch_add(1, Ordering::Relaxed);
                                return true;
                            }
                            WRITE_FAILURES.fetch_add(1, Ordering::Relaxed);
                            // Do not clear the only jump request when the
                            // subtick arena is full or the guarded write fails.
                            // Keep native jump for this command as a recovery
                            // path; the next tick can retry the precise landing.
                            let _ = cmd.set_button(IN_JUMP, true);
                            return false;
                        }
                    }
                }
            }
        }
    }
    // Bhop: airborne, strip IN_JUMP from all 3 button
    // words (cmd + pb) and every subtick move step.
    cmd.clear_button_events(IN_JUMP);
    if cmd.buttons() & IN_JUMP != 0 {
        WRITE_FAILURES.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    AIR_CLEARS.fetch_add(1, Ordering::Relaxed);
    true
}

/// Resolves `m_Collision.m_collisionAttribute.m_nInteractsWith` from live CS2 schema
/// (Source 2 schema).
pub(super) fn pawn_interact_mask(pawn_address: usize) -> Option<u64> {
    let collision = crate::combat::weapon::field("C_BaseModelEntity", "m_Collision")?;
    let attribute = crate::combat::weapon::field("CCollisionProperty", "m_collisionAttribute")?;
    let interacts =
        crate::combat::weapon::field("VPhysicsCollisionAttribute_t", "m_nInteractsWith")?;
    unsafe { yandere_core::memory::read::<u64>(pawn_address + collision + attribute + interacts) }
        .filter(|&m| m != 0)
}

/// Validates standing/ducked hull bounds: falls back to the engine
/// standing/ducked hull if `m_Collision` bounds diverge.
pub(super) fn engine_hull_bounds(pawn_address: usize, bounds: (Vec3, Vec3)) -> (Vec3, Vec3) {
    let ducked = unsafe {
        yandere_core::memory::read_ptr(
            pawn_address + yandere_config::offsets::PAWN_MOVEMENT_SERVICES,
        )
        .and_then(|services| {
            let off = crate::combat::weapon::field("CCSPlayer_MovementServices", "m_bDucked")?;
            yandere_core::memory::read::<u8>(services + off).map(|v| v != 0)
        })
        .unwrap_or(false)
    };
    let engine_mins = Vec3::new(-16.0, -16.0, 0.0);
    let engine_maxs = Vec3::new(16.0, 16.0, if ducked { 54.0 } else { 72.0 });
    let near = |a: Vec3, b: Vec3| {
        (a.x - b.x).abs() <= 0.01 && (a.y - b.y).abs() <= 0.01 && (a.z - b.z).abs() <= 0.01
    };
    if near(bounds.0, engine_mins) && near(bounds.1, engine_maxs) {
        bounds
    } else {
        (engine_mins, engine_maxs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_local_processing_does_not_clear_a_pending_ground_jump() {
        assert!(!consumed_ground_jump(105, 104, Some(100), IN_JUMP));
        assert!(!consumed_ground_jump(105, 104, None, IN_JUMP));
        assert!(!consumed_ground_jump(104, 104, Some(104), IN_JUMP));
        assert!(!consumed_ground_jump(105, 104, Some(105), IN_JUMP));
        assert!(!consumed_ground_jump(105, 104, Some(104), 0));
        assert!(consumed_ground_jump(105, 104, Some(104), IN_JUMP));
    }

    #[test]
    fn pre_original_grounded_roundtrips_all_states() {
        set_pre_original_grounded(None);
        assert_eq!(PRE_ORIGINAL_GROUNDED.load(Ordering::Acquire), -1);
        set_pre_original_grounded(Some(true));
        assert_eq!(PRE_ORIGINAL_GROUNDED.load(Ordering::Acquire), 1);
        set_pre_original_grounded(Some(false));
        assert_eq!(PRE_ORIGINAL_GROUNDED.load(Ordering::Acquire), 0);
        LAST_GROUND_PASS_SEQ.store(42, Ordering::Release);
        crate::movement::reset_bhop_cycle();
        assert_eq!(PRE_ORIGINAL_GROUNDED.load(Ordering::Acquire), -1);
        assert_eq!(LAST_GROUND_PASS_SEQ.load(Ordering::Acquire), -1);
    }

    #[test]
    fn predict_landing_fraction_solves_exact_subtick_touchdown() {
        // Falling at -320 u/s with g=800: in half a tick (t = 1/128s),
        // distance = 320/128 + 0.5*800/(128^2) = 2.5 + 0.024414 = 2.524414u.
        let frac = predict_landing_fraction(-320.0, 800.0, 2.524_414).unwrap();
        assert!((frac - 0.5).abs() < 0.005, "frac={frac}");
        // Rising or too far -> None.
        assert!(predict_landing_fraction(100.0, 800.0, 2.0).is_none());
        assert!(predict_landing_fraction(-100.0, 800.0, 50.0).is_none());
    }
}
