// Ground-preserving bunnyhop controller
// paired with pre-original `FL_ONGROUND` capture:
// - On ground (`grounded_at_start == true`): leave native Spacebar `IN_JUMP` untouched.
// - Airborne (`grounded_at_start == false`): strip `IN_JUMP` from all 3 button words
//   (both `CUserCmd::buttons` and `CBaseUserCmdPB::buttons_pb`) and all subtick steps.
use std::sync::atomic::{AtomicI64, AtomicI8, AtomicU64, Ordering};
use yandere_core::{
    math::Vec3,
    usercmd::{UserCmd, FL_ONGROUND, IN_JUMP},
};

const MOVETYPE_NOCLIP: u8 = 7;
const MOVETYPE_OBSERVER: u8 = 8;
const MOVETYPE_LADDER: u8 = 9;

static AIR_CLEARS: AtomicU64 = AtomicU64::new(0);
static GROUND_PASSES: AtomicU64 = AtomicU64::new(0);
static WRITE_FAILURES: AtomicU64 = AtomicU64::new(0);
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
        "hop_mode=native_ground hop_air_clears={} hop_subtick_lands={} hop_write_failures={}",
        AIR_CLEARS.swap(0, Ordering::Relaxed),
        GROUND_PASSES.swap(0, Ordering::Relaxed),
        WRITE_FAILURES.swap(0, Ordering::Relaxed),
    )
}

pub fn reset() {
    PRE_ORIGINAL_GROUNDED.store(-1, Ordering::Release);
    LAST_GROUND_PASS_SEQ.store(-1, Ordering::Release);
}

/// Runs ground-preserving bhop. Does not claim exclusive movement
/// ownership so autostrafe runs alongside bhop on the same tick.
pub(super) fn run(cmd: UserCmd, enabled: bool, _predictive: bool) -> bool {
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
        let stuck_on_ground = seq > 0
            && last_pass > 0
            && seq > last_pass
            && super::impls::movement_services_state().is_some_and(|st| {
                st.buttons[0] & IN_JUMP != 0
                    && st.local_processed_command.is_none_or(|p| (p as i64) < seq)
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
        // Bhop: on ground, leave native IN_JUMP untouched.
        GROUND_PASSES.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    LAST_GROUND_PASS_SEQ.store(-1, Ordering::Release);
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
    fn pre_original_grounded_roundtrips_all_states() {
        set_pre_original_grounded(None);
        assert_eq!(PRE_ORIGINAL_GROUNDED.load(Ordering::Acquire), -1);
        set_pre_original_grounded(Some(true));
        assert_eq!(PRE_ORIGINAL_GROUNDED.load(Ordering::Acquire), 1);
        set_pre_original_grounded(Some(false));
        assert_eq!(PRE_ORIGINAL_GROUNDED.load(Ordering::Acquire), 0);
        reset();
        assert_eq!(PRE_ORIGINAL_GROUNDED.load(Ordering::Acquire), -1);
    }
}
