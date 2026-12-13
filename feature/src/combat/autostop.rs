// Config: selected-target HC feedback braking on ground and in air; no apex gate.
// No raw offsets: pawn and command accessors own the verified layout.
use yandere_core::math::Vec3;
use yandere_core::pawn::Pawn;
use yandere_core::usercmd::{UserCmd, FL_ONGROUND, IN_BACK, IN_FORWARD, IN_MOVELEFT, IN_MOVERIGHT};

const SPEED_EPSILON: f32 = 0.1;
const FULL_BRAKE_DEFICIT: f32 = 0.25;
const TICK_INTERVAL: f32 = 1.0 / 64.0;
const REF_MAX_SPEED: f32 = 250.0;
const DEFAULT_ACCELERATE: f32 = 5.5;
const DEFAULT_FRICTION: f32 = 5.2;
const DEFAULT_AIR_ACCELERATE: f32 = 12.0;
const STOP_SPEED: f32 = 80.0;
const MOVETYPE_NOCLIP: u8 = 7;
const MOVETYPE_OBSERVER: u8 = 8;
const MOVETYPE_LADDER: u8 = 9;

// Request full counter-strafe when hitchance deficit is significant, and
// proportional braking when close to the threshold, re-measuring HC next tick.
fn target_speed(speed: f32, chance: f32, required: f32) -> Option<f32> {
    if !speed.is_finite()
        || !chance.is_finite()
        || !required.is_finite()
        || speed <= SPEED_EPSILON
        || required <= 0.0
        || chance >= required
    {
        return None;
    }
    let deficit = ((required - chance) / required).clamp(0.0, 1.0);
    if deficit >= FULL_BRAKE_DEFICIT {
        Some(0.0)
    } else {
        let factor = (1.0 - deficit / FULL_BRAKE_DEFICIT).clamp(0.0, 1.0);
        Some(speed * factor)
    }
}

#[cfg(test)]
fn compute_brake(
    velocity: Vec3,
    yaw: f32,
    target: f32,
    accel: f32,
    friction: f32,
) -> Option<(f32, f32)> {
    compute_brake_with_budget(
        velocity,
        yaw,
        target,
        accel,
        friction,
        REF_MAX_SPEED,
        STOP_SPEED,
    )
}

// Flat-ground arithmetic from movement 0x2d0840 / 0x2d1490.
// The predictive candidate/rollback controller is not represented by this helper.
fn compute_brake_with_budget(
    velocity: Vec3,
    yaw: f32,
    target: f32,
    accel: f32,
    friction: f32,
    wish_speed: f32,
    stop_speed: f32,
) -> Option<(f32, f32)> {
    if ![
        velocity.x, velocity.y, yaw, target, accel, friction, wish_speed, stop_speed,
    ]
    .iter()
    .all(|v| v.is_finite())
        || accel <= 0.0
        || friction < 0.0
        || wish_speed <= 0.0
        || stop_speed < 0.0
    {
        return None;
    }
    let speed = velocity.x.hypot(velocity.y);
    if !speed.is_finite() || speed <= SPEED_EPSILON || target < 0.0 || speed <= target {
        return None;
    }
    let after_friction = (speed - speed.max(stop_speed) * friction * TICK_INTERVAL).max(0.0);
    let excess = (after_friction - target).max(0.0);
    let budget = (accel * wish_speed.max(REF_MAX_SPEED) * TICK_INTERVAL).min(wish_speed);
    if !budget.is_finite() || budget <= 0.0 {
        return None;
    }
    let scale = (excess / budget).clamp(0.0, 1.0);
    let (sin, cos) = yaw.to_radians().sin_cos();
    Some((
        (-(velocity.x * cos + velocity.y * sin) / speed * scale).clamp(-1.0, 1.0),
        (-(-velocity.x * sin + velocity.y * cos) / speed * scale).clamp(-1.0, 1.0),
    ))
}

pub fn apply(cmd: UserCmd, chance: f32, required: f32, ground: bool, air: bool) -> bool {
    let Some(pawn) = (unsafe { Pawn::local() }).filter(|p| p.alive()) else {
        return false;
    };
    if matches!(
        pawn.move_type(),
        None | Some(MOVETYPE_LADDER | MOVETYPE_NOCLIP | MOVETYPE_OBSERVER)
    ) {
        return false;
    }
    let Some(flags) = pawn.flags() else {
        return false;
    };
    let on_ground = flags & FL_ONGROUND != 0;
    if (on_ground && !ground) || (!on_ground && !air) {
        return false;
    }
    let Some(weapon) = super::weapon::Weapon::read_for_scan(cmd.client_tick(), false) else {
        return false;
    };
    if !weapon.ready {
        return false;
    }
    let (Some(velocity), Some(angles)) = (pawn.abs_velocity(), cmd.view_angles()) else {
        return false;
    };
    let Some(target) = target_speed(velocity.x.hypot(velocity.y), chance, required) else {
        return false;
    };
    let read = |name, default| {
        crate::cvar::read_command_number(name)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map_or(default, |v| v as f32)
    };
    let wish_speed = if on_ground {
        let physics = crate::movement::impls::strafe_physics(pawn);
        crate::movement::AirBudget::live(pawn, physics.max_speed).next_speed(TICK_INTERVAL)
    } else {
        REF_MAX_SPEED
    };
    let accel = if on_ground {
        read("sv_accelerate", DEFAULT_ACCELERATE)
    } else {
        read("sv_airaccelerate", DEFAULT_AIR_ACCELERATE)
    };
    let friction = if on_ground {
        read("sv_friction", DEFAULT_FRICTION)
    } else {
        0.0
    };
    let stop_speed = read("sv_stopspeed", STOP_SPEED);
    // Dump 0x2d0840: when doing a full ground stop within one tick's accel budget,
    // emit a 1/64-quantized timed counter-strafe + zero subtick instead of only base axes.
    if on_ground && target <= 0.0 {
        if let Some(crate::movement::impls::StopPlan::TimedStop {
            start_when,
            stop_when,
            forward,
            left,
        }) = crate::movement::impls::quick_stop_plan(
            velocity, angles.yaw, accel, friction, wish_speed, stop_speed, 0.0,
        ) {
            let initial = crate::movement::capture_tick()
                .and_then(|t| t.impulses())
                .unwrap_or((0.0, 0.0));
            let steps = [(start_when, forward, left), (stop_when, 0.0, 0.0)];
            if cmd.timed_movement_trajectory(&steps, initial) {
                let _ = cmd.set_forward_move(0.0);
                let _ = cmd.set_side_move(0.0);
                return cmd.sync_movement_buttons();
            }
        }
    }
    let Some((forward, left)) = compute_brake_with_budget(
        velocity, angles.yaw, target, accel, friction, wish_speed, stop_speed,
    ) else {
        return false;
    };
    if !cmd.set_forward_move(forward) || !cmd.set_side_move(left) {
        return false;
    }
    cmd.clear_button_events(IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT);
    cmd.clear_analog_movement_events() && cmd.sync_movement_buttons()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_ground_budget_uses_live_speed_and_friction_cannot_reverse_velocity() {
        let velocity = Vec3::new(10.0, 0.0, 0.0);
        let slow = compute_brake_with_budget(velocity, 0.0, 0.0, 5.5, 0.0, 250.0, 80.0).unwrap();
        let fast = compute_brake_with_budget(velocity, 0.0, 0.0, 5.5, 0.0, 1000.0, 80.0).unwrap();
        assert!((slow.0 - fast.0 * 4.0).abs() < 0.0001);
        let neutral =
            compute_brake_with_budget(velocity, 0.0, 0.0, 5.5, 64.0, 250.0, 80.0).unwrap();
        assert_eq!(neutral, (0.0, 0.0));
        assert!(compute_brake_with_budget(velocity, 0.0, 0.0, 5.5, 0.0, 0.0, 80.0).is_none());
    }
    #[test]
    fn reached_hitchance_releases_movement_without_a_fixed_speed_floor() {
        assert!(target_speed(250.0, 60.0, 60.0).is_none());
        assert!(target_speed(250.0, 0.0, 0.0).is_none());
        assert!(target_speed(20.0, 30.0, 60.0).unwrap() < 20.0);
        assert!(target_speed(0.0, 0.0, 60.0).is_none());
        assert!(target_speed(250.0, f32::NAN, 60.0).is_none());
        assert!(compute_brake(Vec3::new(20.0, 0.0, 0.0), 0.0, 30.0, 5.5, 5.2).is_none());
    }
    #[test]
    fn small_chance_deficit_keeps_more_speed_while_large_deficit_counter_strafes() {
        let near = target_speed(250.0, 59.0, 60.0).unwrap();
        let far = target_speed(250.0, 10.0, 60.0).unwrap();
        assert!(near > far && near > 200.0);
        assert_eq!(target_speed(250.0, 0.0, 60.0), Some(0.0));
        let (f, s) = compute_brake(Vec3::new(250.0, 0.0, 0.0), 0.0, 0.0, 5.5, 5.2).unwrap();
        assert!((f + 1.0).abs() < 0.0001 && s.abs() < 0.0001);
    }

    #[test]
    fn airborne_brake_uses_no_ground_friction_or_vertical_velocity_gate() {
        let target = target_speed(250.0, 30.0, 60.0).unwrap();
        let rising = compute_brake(Vec3::new(250.0, 0.0, 200.0), 0.0, target, 12.0, 0.0).unwrap();
        let falling = compute_brake(Vec3::new(250.0, 0.0, -200.0), 0.0, target, 12.0, 0.0).unwrap();
        assert_eq!(rising, falling);
        assert!((rising.0 + 1.0).abs() < 0.0001);
        assert!(target_speed(250.0, 60.0, 60.0).is_none());
    }
}
