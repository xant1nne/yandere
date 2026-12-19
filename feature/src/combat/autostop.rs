// Config: selected-target HC feedback braking on ground and in air; no apex gate.
// No raw offsets: pawn and command accessors own the verified layout.
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use yandere_core::math::Vec3;
use yandere_core::pawn::Pawn;
use yandere_core::usercmd::{UserCmd, FL_ONGROUND, IN_BACK, IN_FORWARD, IN_MOVELEFT, IN_MOVERIGHT};

static WAS_AIRBORNE: AtomicBool = AtomicBool::new(false);
static APPLIED_GROUND: AtomicU64 = AtomicU64::new(0);
static APPLIED_AIR: AtomicU64 = AtomicU64::new(0);
static APPLIED_BETWEEN: AtomicU64 = AtomicU64::new(0);
static APPLIED_ON_LAND: AtomicU64 = AtomicU64::new(0);
#[derive(Default)]
struct WeaponCycle {
    pawn: usize,
    weapon: u32,
    seen_ready: bool,
}
impl WeaponCycle {
    fn observe(&mut self, pawn: usize, weapon: u32, ready: bool) -> bool {
        if self.pawn != pawn || self.weapon != weapon {
            *self = Self {
                pawn,
                weapon,
                seen_ready: false,
            };
        }
        self.seen_ready |= ready;
        self.seen_ready
    }
}
static WEAPON_CYCLE: Mutex<WeaponCycle> = Mutex::new(WeaponCycle {
    pawn: 0,
    weapon: 0,
    seen_ready: false,
});

#[derive(Clone, Copy, Debug, Default)]
pub struct AutoStopOptions {
    pub ground: bool,
    pub air: bool,
    pub between_shots: bool,
    pub on_land: bool,
}

const SPEED_EPSILON: f32 = 0.1;
const ACCURATE_SPEED_RATIO: f32 = 0.34;
const MAX_ACCURATE_FLOOR: f32 = 85.0;
const TICK_INTERVAL: f32 = 1.0 / 64.0;
const REF_MAX_SPEED: f32 = 250.0;
const DEFAULT_ACCELERATE: f32 = 5.5;
const DEFAULT_FRICTION: f32 = 5.2;
const DEFAULT_AIR_ACCELERATE: f32 = 12.0;
const STOP_SPEED: f32 = 80.0;
const MOVETYPE_NOCLIP: u8 = 7;
const MOVETYPE_OBSERVER: u8 = 8;
const MOVETYPE_LADDER: u8 = 9;

/// Minimum speed autostop keeps so braking never becomes a full stop. In the
/// air there is no friction, so braking to 0 took many ticks and killed all
/// momentum (weapon pickup kept `weapon.ready == false` with between-shots on).
fn accurate_floor(on_ground: bool, ground_speed: f32) -> f32 {
    let base = if on_ground {
        if ground_speed.is_finite() {
            ground_speed.max(0.0)
        } else {
            0.0
        }
    } else {
        REF_MAX_SPEED
    };
    (base * ACCURATE_SPEED_RATIO)
        .min(MAX_ACCURATE_FLOOR)
        .max(0.0)
}

pub(crate) fn diagnostics() -> String {
    format!(
        "autostop=[ground:{} air:{} between:{} on_land:{}]",
        APPLIED_GROUND.swap(0, Ordering::Relaxed),
        APPLIED_AIR.swap(0, Ordering::Relaxed),
        APPLIED_BETWEEN.swap(0, Ordering::Relaxed),
        APPLIED_ON_LAND.swap(0, Ordering::Relaxed),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BrakeKind {
    OnLand,
    Between,
    Ground,
    Air,
}

/// A landing tick with pickup braking counts as `on_land`; other not-ready
/// between-shots brakes count as `between` on both ground and in air.
fn brake_kind(on_ground: bool, just_landed: bool, on_land: bool, pickup_brake: bool) -> BrakeKind {
    if on_ground && on_land && just_landed {
        BrakeKind::OnLand
    } else if pickup_brake {
        BrakeKind::Between
    } else if on_ground {
        BrakeKind::Ground
    } else {
        BrakeKind::Air
    }
}

// Brake smoothly down to the hitchance-allowed accurate speed (default ~34% of
// weapon max speed) rather than slamming to 0.0 and killing peek momentum.
fn target_speed_with_floor(
    speed: f32,
    chance: f32,
    required: f32,
    accurate_floor: f32,
) -> Option<f32> {
    if !speed.is_finite()
        || !chance.is_finite()
        || !required.is_finite()
        || !accurate_floor.is_finite()
        || speed <= SPEED_EPSILON
        || required <= 0.0
        || chance >= required
    {
        return None;
    }
    let floor = accurate_floor.max(0.0);
    if speed <= floor + SPEED_EPSILON {
        return None;
    }
    let deficit = ((required - chance) / required).clamp(0.0, 1.0);
    let desired = floor + (speed - floor) * (1.0 - deficit).powi(2);
    Some(desired.clamp(floor, speed))
}

#[cfg(test)]
fn target_speed(speed: f32, chance: f32, required: f32) -> Option<f32> {
    target_speed_with_floor(speed, chance, required, 0.0)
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
    apply_with_options(
        cmd,
        chance,
        required,
        AutoStopOptions {
            ground,
            air,
            between_shots: false,
            on_land: false,
        },
    )
}

pub fn apply_with_options(
    cmd: UserCmd,
    chance: f32,
    required: f32,
    options: AutoStopOptions,
) -> bool {
    let Some(pawn) = (unsafe { Pawn::local() }).filter(|p| p.alive()) else {
        WAS_AIRBORNE.store(false, Ordering::Relaxed);
        return false;
    };
    if matches!(
        pawn.move_type(),
        None | Some(MOVETYPE_LADDER | MOVETYPE_NOCLIP | MOVETYPE_OBSERVER)
    ) {
        WAS_AIRBORNE.store(false, Ordering::Relaxed);
        return false;
    }
    let Some(flags) = pawn.flags() else {
        // Flags unknown: keep the previous airborne edge state instead of
        // fabricating a landing tick from missing data.
        return false;
    };
    let on_ground = flags & FL_ONGROUND != 0;
    let was_airborne = WAS_AIRBORNE.swap(!on_ground, Ordering::Relaxed);
    let just_landed = on_ground && was_airborne;
    if (on_ground && !options.ground && !(options.on_land && just_landed))
        || (!on_ground && !options.air)
    {
        return false;
    }
    // Never autostop when holding knife, grenade, taser, or C4.
    if super::rage::active_group_index().is_none() {
        return false;
    }
    let Some(weapon) = super::weapon::Weapon::read_for_scan(cmd.client_tick(), false) else {
        return false;
    };
    let deployed = WEAPON_CYCLE
        .lock()
        .observe(pawn.address, weapon.identity, weapon.ready);
    // A newly picked-up/deploying weapon and a reload are not a shot cycle.
    // Wait for this exact weapon handle to become usable before braking its cooldown.
    if !weapon.ready && (!options.between_shots || !deployed || !weapon.cycling) {
        return false;
    }
    let (Some(velocity), Some(angles)) = (pawn.abs_velocity(), cmd.view_angles()) else {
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
    let floor = accurate_floor(on_ground, wish_speed);
    let speed = velocity.x.hypot(velocity.y);
    let pickup_brake = !weapon.ready && options.between_shots;
    let target = if (options.on_land && just_landed) || pickup_brake {
        if speed > floor + SPEED_EPSILON {
            Some(floor)
        } else {
            None
        }
    } else {
        target_speed_with_floor(speed, chance, required, floor)
    };
    let Some(target) = target else {
        return false;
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
    let outcome = if on_ground && target <= 0.0 {
        // Dump 0x2d0840: when doing a full ground stop within one tick's accel budget,
        // emit a 1/64-quantized timed counter-strafe + zero subtick instead of only base axes.
        match crate::movement::impls::quick_stop_plan(
            velocity, angles.yaw, accel, friction, wish_speed, stop_speed, 0.0,
        ) {
            Some(crate::movement::impls::StopPlan::TimedStop {
                start_when,
                stop_when,
                forward,
                left,
            }) => {
                let initial = crate::movement::capture_tick()
                    .and_then(|t| t.impulses())
                    .unwrap_or((0.0, 0.0));
                let steps = [(start_when, forward, left), (stop_when, 0.0, 0.0)];
                if cmd.timed_movement_trajectory(&steps, initial) {
                    let _ = cmd.set_forward_move(0.0);
                    let _ = cmd.set_side_move(0.0);
                    cmd.sync_movement_buttons()
                } else {
                    write_brake(
                        cmd, velocity, angles.yaw, target, accel, friction, wish_speed, stop_speed,
                    )
                }
            }
            _ => write_brake(
                cmd, velocity, angles.yaw, target, accel, friction, wish_speed, stop_speed,
            ),
        }
    } else {
        write_brake(
            cmd, velocity, angles.yaw, target, accel, friction, wish_speed, stop_speed,
        )
    };
    if outcome {
        match brake_kind(on_ground, just_landed, options.on_land, pickup_brake) {
            BrakeKind::OnLand => APPLIED_ON_LAND.fetch_add(1, Ordering::Relaxed),
            BrakeKind::Between => APPLIED_BETWEEN.fetch_add(1, Ordering::Relaxed),
            BrakeKind::Ground => APPLIED_GROUND.fetch_add(1, Ordering::Relaxed),
            BrakeKind::Air => APPLIED_AIR.fetch_add(1, Ordering::Relaxed),
        };
    }
    outcome
}

fn write_brake(
    cmd: UserCmd,
    velocity: Vec3,
    yaw: f32,
    target: f32,
    accel: f32,
    friction: f32,
    wish_speed: f32,
    stop_speed: f32,
) -> bool {
    let Some((forward, left)) = compute_brake_with_budget(
        velocity, yaw, target, accel, friction, wish_speed, stop_speed,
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
    fn deployment_is_not_a_between_shots_cycle() {
        let mut cycle = WeaponCycle::default();
        for _ in 0..80 {
            assert!(!cycle.observe(1, 100, false));
        }
        assert!(cycle.observe(1, 100, true));
        assert!(cycle.observe(1, 100, false));
        assert!(!cycle.observe(1, 101, false));
        assert!(cycle.observe(1, 101, true));
        assert!(!cycle.observe(2, 101, false));
    }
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
    fn small_chance_deficit_keeps_more_speed_while_large_deficit_brakes_to_accurate_floor() {
        let near = target_speed_with_floor(250.0, 59.0, 60.0, 80.0).unwrap();
        let far = target_speed_with_floor(250.0, 10.0, 60.0, 80.0).unwrap();
        assert!(near > far && near > 200.0);
        // Never brakes below the weapon's accurate speed floor when already slow enough.
        assert!(target_speed_with_floor(75.0, 10.0, 60.0, 80.0).is_none());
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

    #[test]
    fn air_pickup_brake_keeps_a_nonzero_accurate_floor() {
        let air_floor = accurate_floor(false, 0.0);
        assert!((air_floor - 85.0).abs() < 0.0001);
        // Ground floor scales with live speed budget and is capped at 85.
        assert!((accurate_floor(true, 250.0) - 85.0).abs() < 0.0001);
        assert!((accurate_floor(true, 100.0) - 34.0).abs() < 0.0001);
        assert_eq!(accurate_floor(true, f32::NAN), 0.0);
        // Not-ready pickup target is the floor, not a full stop.
        let target = target_speed_with_floor(250.0, 0.0, 60.0, air_floor).unwrap();
        assert!((target - 85.0).abs() < 0.0001);
        // Just above the floor the brake is partial, not a full counter-strafe.
        let (forward, left) =
            compute_brake(Vec3::new(100.0, 0.0, 0.0), 0.0, air_floor, 12.0, 0.0).unwrap();
        assert!(forward < 0.0 && forward > -1.0, "forward={forward}");
        assert!(left.abs() < 0.0001);
        // At or below the floor no brake is emitted, so momentum is preserved.
        assert!(target_speed_with_floor(80.0, 0.0, 60.0, air_floor).is_none());
    }

    #[test]
    fn applied_counters_classify_landing_pickup_ground_and_air_brakes() {
        assert_eq!(brake_kind(true, true, true, true), BrakeKind::OnLand);
        assert_eq!(brake_kind(true, false, false, true), BrakeKind::Between);
        assert_eq!(brake_kind(false, false, false, true), BrakeKind::Between);
        assert_eq!(brake_kind(true, false, true, false), BrakeKind::Ground);
        assert_eq!(brake_kind(false, false, false, false), BrakeKind::Air);
    }
}
