// Config: physical/command jump intent; publish explicit landing press / air release.
// Offsets: command layouts and pawn fields are owned by yandere_core/schema.
// Source: amphs/project/core/features/movement/impl/bunnyhop.cpp.
use std::sync::atomic::{AtomicU64, Ordering};
use yandere_core::{math::Vec3, usercmd::UserCmd};

static GROUND_PASSES: AtomicU64 = AtomicU64::new(0);
static AIR_CLEARS: AtomicU64 = AtomicU64::new(0);
static WRITE_FAILURES: AtomicU64 = AtomicU64::new(0);
const RECOVERY_PRESS_WHEN: f32 = 2.0 / 64.0;
const PREDICTION_REASONS: usize = 8;
static PREDICTION_COUNTS: [AtomicU64; PREDICTION_REASONS] =
    [const { AtomicU64::new(0) }; PREDICTION_REASONS];
#[derive(Clone, Copy)]
enum PredictionReason {
    Velocity,
    Rising,
    Origin,
    GravityScale,
    Bounds,
    Trace,
    Miss,
    Hit,
}
pub(super) fn diagnostics() -> String {
    format!(
        "hop_mode=landing_edges hop_ground_passes={} hop_air_clears={} hop_write_failures={} hop_forecast=[velocity:{} rising:{} origin:{} gravity:{} bounds:{} trace:{} miss:{} hit:{}]",
        GROUND_PASSES.swap(0, Ordering::Relaxed),
        AIR_CLEARS.swap(0, Ordering::Relaxed),
        WRITE_FAILURES.swap(0, Ordering::Relaxed),
        PREDICTION_COUNTS[0].swap(0, Ordering::Relaxed),
        PREDICTION_COUNTS[1].swap(0, Ordering::Relaxed),
        PREDICTION_COUNTS[2].swap(0, Ordering::Relaxed),
        PREDICTION_COUNTS[3].swap(0, Ordering::Relaxed),
        PREDICTION_COUNTS[4].swap(0, Ordering::Relaxed),
        PREDICTION_COUNTS[5].swap(0, Ordering::Relaxed),
        PREDICTION_COUNTS[6].swap(0, Ordering::Relaxed),
        PREDICTION_COUNTS[7].swap(0, Ordering::Relaxed),
    )
}

pub fn reset() {}

/// Predicted landing moment inside the current tick, quantised to 1/64 like
/// amphs `bunnyhop.cpp::predict_landing_fraction` (`round(f*64)/64`). Only
/// returns a value when the player is falling and will touch the floor this tick,
/// so the scheduled press never leaves `IN_JUMP` held across the boundary.
fn predicted_landing(pawn: yandere_core::pawn::Pawn) -> Option<f32> {
    let result = predict_landing_checked(pawn);
    let reason = match result {
        Ok(_) => PredictionReason::Hit,
        Err(reason) => reason,
    };
    PREDICTION_COUNTS[reason as usize].fetch_add(1, Ordering::Relaxed);
    result.ok()
}

fn predict_landing_checked(pawn: yandere_core::pawn::Pawn) -> Result<f32, PredictionReason> {
    let velocity = pawn.velocity().ok_or(PredictionReason::Velocity)?;
    if velocity.z > 0.0 {
        return Err(PredictionReason::Rising);
    }
    let origin = pawn.origin().ok_or(PredictionReason::Origin)?;
    let gravity = super::forecast::Physics::live_or_default().gravity;
    let gravity_scale = crate::combat::weapon::field("C_BaseEntity", "m_flGravityScale")
        .and_then(|offset| unsafe { yandere_core::memory::read::<f32>(pawn.address + offset) })
        .filter(|v| v.is_finite())
        .ok_or(PredictionReason::GravityScale)?;
    let standable = crate::cvar::read_command_number("sv_standable_normal")
        .filter(|v| v.is_finite())
        .unwrap_or(0.7) as f32;
    let (mins, maxs) = pawn.collision_bounds().ok_or(PredictionReason::Bounds)?;
    let dt = 1.0 / 64.0;
    let delta = Vec3::new(
        velocity.x * dt,
        velocity.y * dt,
        (velocity.z - gravity_scale * gravity * dt * 0.5) * dt - 2.0,
    );
    let hit = yandere_core::trace::player_bbox_trace_with_mask(
        origin,
        delta,
        mins,
        maxs,
        pawn.address,
        pawn_interact_mask(pawn.address),
    )
    .ok_or(PredictionReason::Trace)?;
    if hit.all_solid || hit.fraction <= 0.0 || hit.fraction >= 1.0 || hit.normal.z < standable {
        return Err(PredictionReason::Miss);
    }
    let fraction = hit.fraction;
    let when = ((fraction * 64.0).round() / 64.0).clamp(1.0 / 64.0, 63.0 / 64.0);
    Ok(when)
}

pub(super) fn run(cmd: UserCmd, enabled: bool) -> bool {
    if !enabled {
        reset();
        return false;
    }
    // amphs leaves jump handling to servers with native autobhop enabled.
    if crate::cvar::read_command_number("sv_autobunnyhopping").is_some_and(|v| v != 0.0) {
        return false;
    }
    let Some(pawn) = super::impls::live_pawn() else {
        reset();
        return false;
    };
    let Some(flags) = pawn.flags() else {
        return false;
    };
    let grounded = flags & yandere_core::usercmd::FL_ONGROUND != 0;
    // Preserve the engine's jump binding; no hard-coded physical-key fallback.
    let jump_requested = (cmd.buttons() | cmd.base_buttons()) & yandere_core::usercmd::IN_JUMP != 0;
    if !jump_requested {
        return false;
    }
    // amphs always predicts a landing while airborne; this is the core hop
    // path, not an optional enhancement to ground-only recovery taps.
    let landing = if !grounded {
        predicted_landing(pawn)
    } else {
        None
    };
    apply_jump(cmd, grounded, jump_requested, landing)
}

// Shared production/test publisher. Reserve native edges before replacing input.
fn apply_jump(cmd: UserCmd, grounded: bool, requested: bool, landing: Option<f32>) -> bool {
    publish_jump(cmd, grounded, requested, landing).unwrap_or(false)
}

fn publish_jump(
    cmd: UserCmd,
    grounded: bool,
    requested: bool,
    landing: Option<f32>,
) -> Result<bool, ()> {
    if !requested {
        return Ok(false);
    }
    // Reserve/reuse the edge before replacing native jump state. A failed
    // allocation must not clear the player's input or count as a landing press.
    if grounded {
        if !cmd.write_jump_cycle(true, true, RECOVERY_PRESS_WHEN, true) {
            WRITE_FAILURES.fetch_add(1, Ordering::Relaxed);
            return Err(());
        }
        GROUND_PASSES.fetch_add(1, Ordering::Relaxed);
    } else {
        let written = if let Some(when) = landing {
            // amphs apply_landing_jump: release one quantum before the press,
            // omitting the release when the press is at the first quantum.
            cmd.write_jump_cycle(true, true, when, when > 1.0 / 64.0)
                && cmd.set_button(yandere_core::usercmd::IN_JUMP, false)
        } else {
            cmd.write_jump_subtick(false, Some((false, 0.0)))
        };
        if !written {
            WRITE_FAILURES.fetch_add(1, Ordering::Relaxed);
            return Err(());
        }
        AIR_CLEARS.fetch_add(1, Ordering::Relaxed);
    }
    Ok(grounded)
}

/// Resolves `m_Collision.m_collisionAttribute.m_nInteractsWith` from live CS2 schema
/// (Solas `solace_common.cpp:153-156`).
pub(super) fn pawn_interact_mask(pawn_address: usize) -> Option<u64> {
    let collision = crate::combat::weapon::field("C_BaseModelEntity", "m_Collision")?;
    let attribute = crate::combat::weapon::field("CCollisionProperty", "m_collisionAttribute")?;
    let interacts =
        crate::combat::weapon::field("VPhysicsCollisionAttribute_t", "m_nInteractsWith")?;
    unsafe { yandere_core::memory::read::<u64>(pawn_address + collision + attribute + interacts) }
        .filter(|&m| m != 0)
}

/// Matches Solas `PlayerHull` (`solace_common.cpp:88-125`): falls back to the engine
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
mod command_tests {
    use super::*;
    use yandere_config::offsets::*;
    use yandere_core::{memory, mutation, usercmd::IN_JUMP};

    #[test]
    fn production_publisher_represses_releases_predicts_and_reports_failures() {
        let mut command = [0u64; 32];
        let mut base = [0u64; 32];
        let mut buttons = [0u64; 8];
        let mut step = [0u64; 8];
        let mut second_step = [0u64; 8];
        let mut rep = [
            2usize,
            step.as_mut_ptr() as usize,
            second_step.as_mut_ptr() as usize,
        ];
        let address = command.as_mut_ptr() as usize;
        let b = base.as_mut_ptr() as usize;
        let event = step.as_mut_ptr() as usize;
        unsafe {
            memory::write(address + CMD_BASE_CMD, b);
            memory::write(b + BASE_BUTTON_STATE, buttons.as_mut_ptr() as usize);
            memory::write(b + BASE_SUBTICK_FIELD + REPEATED_COUNT, 2i32);
            memory::write(
                b + BASE_SUBTICK_FIELD + REPEATED_REP,
                rep.as_mut_ptr() as usize,
            );
            memory::write(event + SUBTICK_BUTTON, IN_JUMP);
            memory::write(event + PB_HAS_BITS, 7u32);
        }
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                mutation::set_allowed(false);
            }
        }
        mutation::set_allowed(true);
        let _reset = Reset;
        let cmd = unsafe { UserCmd::from_raw(address).unwrap() };
        for grounded in [true, false, false, true, true] {
            // Each native command supplies storage for its own jump edges.
            unsafe {
                for event in [
                    step.as_mut_ptr() as usize,
                    second_step.as_mut_ptr() as usize,
                ] {
                    memory::write(event + SUBTICK_BUTTON, IN_JUMP);
                    memory::write(event + PB_HAS_BITS, 7u32);
                }
                memory::write(address + CMD_BUTTONS + CMD_BUTTON_VALUE, [0u64; 3]);
                memory::write(buttons.as_mut_ptr() as usize + PB_BUTTON_VALUE, [0u64; 3]);
            }
            assert_eq!(apply_jump(cmd, grounded, true, None), grounded);
            assert_eq!(cmd.buttons() & IN_JUMP != 0, grounded);
            assert_eq!(cmd.base_buttons() & IN_JUMP != 0, grounded);
            let expected = if grounded {
                vec![
                    (IN_JUMP, 1.0 / 64.0, false),
                    (IN_JUMP, RECOVERY_PRESS_WHEN, true),
                ]
            } else {
                vec![(IN_JUMP, 0.0, false)]
            };
            assert_eq!(cmd.movement_steps(IN_JUMP), expected);
            unsafe {
                for changed in [
                    address + CMD_BUTTONS + CMD_BUTTON_VALUE + 8,
                    buttons.as_ptr() as usize + PB_BUTTON_VALUE + 8,
                ] {
                    assert_ne!(memory::read::<u64>(changed).unwrap() & IN_JUMP, 0);
                }
                assert_eq!(
                    memory::read::<i32>(b + BASE_SUBTICK_FIELD + REPEATED_COUNT),
                    Some(2)
                );
            }
        }
        assert!(cmd.write_jump_subtick(false, None));
        assert!(!apply_jump(cmd, true, false, None));
        assert_eq!(cmd.buttons() & IN_JUMP, 0);
        // Prediction schedules a press without retaining the held jump bit.
        unsafe {
            for event in [
                step.as_mut_ptr() as usize,
                second_step.as_mut_ptr() as usize,
            ] {
                memory::write(event + SUBTICK_BUTTON, IN_JUMP);
                memory::write(event + PB_HAS_BITS, 7u32);
            }
        }
        assert_eq!(publish_jump(cmd, false, true, Some(0.5)), Ok(false));
        assert_eq!(cmd.buttons() & IN_JUMP, 0);
        assert_eq!(cmd.base_buttons() & IN_JUMP, 0);
        assert_eq!(
            cmd.movement_steps(IN_JUMP),
            vec![(IN_JUMP, 31.0 / 64.0, false), (IN_JUMP, 0.5, true)]
        );
        for when in [1.0 / 64.0, 63.0 / 64.0] {
            unsafe {
                for event in [
                    step.as_mut_ptr() as usize,
                    second_step.as_mut_ptr() as usize,
                ] {
                    memory::write(event + SUBTICK_BUTTON, IN_JUMP);
                    memory::write(event + PB_HAS_BITS, 7u32);
                }
            }
            assert_eq!(publish_jump(cmd, false, true, Some(when)), Ok(false));
            let mut expected = Vec::new();
            if when > 1.0 / 64.0 {
                expected.push((IN_JUMP, when - 1.0 / 64.0, false));
            }
            expected.push((IN_JUMP, when, true));
            assert_eq!(cmd.movement_steps(IN_JUMP), expected);
            assert_eq!(cmd.buttons() & IN_JUMP, 0);
            assert_eq!(cmd.base_buttons() & IN_JUMP, 0);
        }
        let before = cmd.movement_steps(IN_JUMP);
        let failures = WRITE_FAILURES.load(Ordering::Relaxed);
        assert!(!apply_jump(cmd, false, true, Some(f32::NAN)));
        assert_eq!(WRITE_FAILURES.load(Ordering::Relaxed), failures + 1);
        assert_eq!(cmd.movement_steps(IN_JUMP), before);
        // A revoked mutation gate must preserve both input and existing edges.
        mutation::set_allowed(false);
        assert!(!apply_jump(cmd, true, true, None));
        assert_eq!(WRITE_FAILURES.load(Ordering::Relaxed), failures + 2);
        assert_eq!(cmd.buttons() & IN_JUMP, 0);
        assert_eq!(cmd.movement_steps(IN_JUMP), before);
    }
}
