// Movement subsystem controllers:
// - Orchestrator order (0x103c60): Fast Ladder (0x2cff40) -> Pixel Surf / Edge Guide ->
//   Slow Walk (0x2d1490) -> Quick/Edge Stop (0x2d0840 / 0x2d0e80) -> Bhop / Mini Jump /
//   Predictive Edge Jump / Subtick Jumpbug (0x2d21f0) -> Post-AA 1/64-quantized Autostrafe
//   (0x2cd420, 0x2cd4c0, 0x2cd860, 0x2cdde0) & Movement Fix.
// All command writes run under MutationGuard from `combat::cmd::on_create_move`.
use super::forecast::STRAFE_SUBSTEPS;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicI32, AtomicI8, AtomicU32, AtomicU64, Ordering};
use yandere_config::offsets::{MOVEMENT_LAST_IMPULSES, PAWN_MOVEMENT_SERVICES};
use yandere_config::settings::MovementBind;
use yandere_core::{
    math::{QAngle, Vec3},
    mutation,
    pawn::Pawn,
    state::GameState,
    trace,
    usercmd::{
        UserCmd, FL_ONGROUND, IN_ATTACK, IN_ATTACK2, IN_BACK, IN_DUCK, IN_FORWARD, IN_JUMP,
        IN_MOVELEFT, IN_MOVERIGHT, IN_SPEED,
    },
};

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcessId() -> u32;
}
#[link(name = "user32")]
extern "system" {
    fn GetForegroundWindow() -> *mut core::ffi::c_void;
    fn GetWindowThreadProcessId(hwnd: *mut core::ffi::c_void, pid: *mut u32) -> u32;
}

const TICK_INTERVAL: f32 = 0.015625;
const SUBTICK_QUANT_BIAS: f32 = 131_072.0; // 2^17: rounds float32 to nearest 1/64 (dump 0x2cd860/0x2d0840)
const VK_SPACE: u16 = 0x20;

const MOVETYPE_NONE: u8 = 0;
const MOVETYPE_NOCLIP: u8 = 7;
const MOVETYPE_OBSERVER: u8 = 8;
const MOVETYPE_LADDER: u8 = 9;

/// `movement_wish_keys` key index driven last command by the edge guide (-1 =
/// none); keeps the movement key sticky so it does not alternate tick to tick.
static EDGE_KEY: AtomicI32 = AtomicI32::new(-1);

/// Air-strafe budget .
const STAMINA_SCALE: f32 = 100.0;
const DUCK_SPEED_REDUCTION: f32 = 0.66;
/// Normal-air strafe direction .
const TURN_SPEED_PERCENT: f32 = 100.0;
/// `misc.movement.acceleration` slider bounds; 1.0 = reference acceleration.
const ACCELERATION_MIN: f32 = 0.1;
const ACCELERATION_MAX: f32 = 3.0;
/// `misc.movement.turn_boost` slider upper bound; 1.0 = reference turn split.
const TURN_BOOST_MAX: f32 = 2.0;
const MIN_STRAFE_SPEED: f32 = 1.0;
const REVERSE_WINDOW_DEG: f32 = 170.0;
const FULL_TURN_DEG: f32 = 360.0;
const HALF_TURN_DEG: f32 = 180.0;
const REF_MAX_SPEED: f32 = 250.0;
const DEFAULT_ACCELERATE: f32 = 5.5;
const DEFAULT_FRICTION: f32 = 5.2;
const DEFAULT_STOP_SPEED: f32 = 80.0;
/// `cstypes::entity_flags::ducking`.
const FL_DUCKING: u32 = 2;

// `airstrafe.cpp::avoid_collisions` tuning.
const AIR_CORNER_DISTANCE: f32 = 50.0;
const AIR_WALL_SLIDE_DEG: f32 = 45.0;
const AIR_STANDABLE_NORMAL: f32 = 0.7;
const AIR_APEX_SPEED: f32 = 200.0;
const AIR_APEX_RISE: f32 = 9.0;
const AIR_REACH_BASE: f32 = 300.0;
const AIR_REACH_SCALE: f32 = 1.7;
const AIR_PROBE_AHEAD: f32 = 32.0;
const AIR_FLOOR_DROP: f32 = 200.0;
const AIR_SKIN: f32 = 0.25;

/// Round a subtick fraction onto the 1/64 grid using IEEE-754 float32 bias
/// `+ 131072.0 - 131072.0`.
#[inline]
pub(crate) fn quantize_1_64(t: f32) -> f32 {
    ((t + SUBTICK_QUANT_BIAS) - SUBTICK_QUANT_BIAS).clamp(0.0, 1.0)
}

/// Dump `0x2d0840` lines 180-189: ceil a subtick fraction onto the 1/64 grid.
#[inline]
pub(crate) fn ceil_1_64(t: f32) -> f32 {
    let q = quantize_1_64(t);
    let c = if q < t { q + TICK_INTERVAL } else { q };
    c.clamp(0.0, 1.0)
}

/// Read-only state captured before the engine builds/predicts this command.
#[derive(Clone, Copy, Debug)]
pub struct MovementTick {
    pub(super) pawn: usize,
    pub(super) grounded: bool,
    pub(super) velocity: Vec3,
    impulses: Option<(f32, f32)>,
}
impl MovementTick {
    pub fn grounded_for(self, pawn: usize) -> Option<bool> {
        (self.pawn == pawn).then_some(self.grounded)
    }
    pub fn impulses(self) -> Option<(f32, f32)> {
        self.impulses
    }
    fn for_pawn(self, pawn: usize) -> Option<Self> {
        (self.pawn == pawn).then_some(self)
    }
}

fn strafe_tick(
    pawn: usize,
    current: Option<MovementTick>,
    before: Option<MovementTick>,
) -> Option<MovementTick> {
    current
        .and_then(|tick| tick.for_pawn(pawn))
        .or_else(|| before.and_then(|tick| tick.for_pawn(pawn)))
}

pub fn capture_tick() -> Option<MovementTick> {
    let pawn = live_pawn()?;
    Some(MovementTick {
        pawn: pawn.address,
        grounded: pawn.flags()? & FL_ONGROUND != 0,
        velocity: pawn.velocity()?,
        impulses: movement_impulses(pawn),
    })
}

/// Resolves a scalar movement-services field through the live schema; a numeric
/// offset is never guessed.
fn movement_scalar(services: usize, name: &'static str) -> Option<f32> {
    ["CPlayer_MovementServices", "CCSPlayer_MovementServices"]
        .iter()
        .find_map(|class| {
            crate::combat::weapon::field(class, name)
                .and_then(|offset| unsafe { yandere_core::memory::read::<f32>(services + offset) })
        })
        .filter(|v| v.is_finite() && v.abs() <= 1.001)
}

fn movement_impulses(pawn: Pawn) -> Option<(f32, f32)> {
    let services =
        unsafe { yandere_core::memory::read_ptr(pawn.address + PAWN_MOVEMENT_SERVICES) }?;
    if let (Some(forward), Some(left)) = (
        movement_scalar(services, "m_flCmdForwardMove"),
        movement_scalar(services, "m_flCmdLeftMove"),
    ) {
        let held_offset = crate::combat::weapon::field("CPlayer_MovementServices", "m_nButtons")
            .filter(|&off| off > 0)
            .unwrap_or(0x50);
        let held =
            unsafe { yandere_core::memory::read::<u64>(services + held_offset + 8) }.unwrap_or(0);
        let forward = if held & 0x18 != 0 { forward } else { 0.0 };
        let left = if held & 0x600 != 0 { left } else { 0.0 };
        return Some((forward, left));
    }
    let impulses =
        unsafe { yandere_core::memory::read::<[f32; 3]>(services + MOVEMENT_LAST_IMPULSES) }?;
    impulses[..2]
        .iter()
        .all(|v| v.is_finite() && v.abs() <= 1.001)
        .then_some((impulses[0], impulses[1]))
}

/// Read-only comparison of the subtick analog base candidates, sampled by the
/// periodic diagnostics. It writes nothing.
pub(super) fn impulse_probe() -> String {
    let Some(pawn) = live_pawn() else {
        return "impulses=none".to_string();
    };
    let Some(services) =
        (unsafe { yandere_core::memory::read_ptr(pawn.address + PAWN_MOVEMENT_SERVICES) })
    else {
        return "impulses=no_services".to_string();
    };
    let cmd = (
        movement_scalar(services, "m_flCmdForwardMove"),
        movement_scalar(services, "m_flCmdLeftMove"),
    );
    let vector =
        unsafe { yandere_core::memory::read::<[f32; 3]>(services + MOVEMENT_LAST_IMPULSES) };
    let held_offset = crate::combat::weapon::field("CPlayer_MovementServices", "m_nButtons")
        .filter(|&off| off > 0)
        .unwrap_or(0x50);
    let held =
        unsafe { yandere_core::memory::read::<u64>(services + held_offset + 8) }.unwrap_or(0);
    let seed = movement_impulses(pawn);
    format!("impulses=cmd{cmd:?} vec{vector:?} held=0x{held:X}@{held_offset:#X} seed{seed:?}")
}

/// Read-only snapshots around the native builder; no movement-services writes.
#[derive(Clone, Copy, Debug)]
pub struct MovementServicesState {
    pub pawn: usize,
    pub services: usize,
    pub buttons: [u64; 3],
    pub forward: f32,
    pub left: f32,
    pub local_processed_command: Option<u32>,
}

pub fn movement_services_state() -> Option<MovementServicesState> {
    let pawn = unsafe { Pawn::local() }?;
    let services =
        unsafe { yandere_core::memory::read_ptr(pawn.address + PAWN_MOVEMENT_SERVICES) }?;
    let button_offset = crate::combat::weapon::field("CPlayer_MovementServices", "m_nButtons")
        .filter(|&offset| offset > 0)
        .unwrap_or(0x50);
    let buttons = unsafe { yandere_core::memory::read::<[u64; 3]>(services + button_offset + 8) }?;
    let processed_offset =
        crate::combat::weapon::field("CPlayer_MovementServices", "m_nLastCommandNumberProcessed")
            .filter(|&offset| offset > 0);
    Some(MovementServicesState {
        pawn: pawn.address,
        services,
        buttons,
        forward: movement_scalar(services, "m_flCmdForwardMove")?,
        left: movement_scalar(services, "m_flCmdLeftMove")?,
        local_processed_command: processed_offset
            .and_then(|offset| unsafe { yandere_core::memory::read::<u32>(services + offset) }),
    })
}

pub(crate) fn strafe_physics(pawn: Pawn) -> super::forecast::Physics {
    limit_pawn_speed(pawn, super::forecast::Physics::live_or_default())
}

fn limit_pawn_speed(pawn: Pawn, mut physics: super::forecast::Physics) -> super::forecast::Physics {
    let max_speed = unsafe {
        yandere_core::memory::read_ptr(pawn.address + PAWN_MOVEMENT_SERVICES).and_then(|services| {
            let offset = crate::combat::weapon::field("CPlayer_MovementServices", "m_flMaxspeed")?;
            yandere_core::memory::read::<f32>(services + offset)
        })
    };
    if let Some(max_speed) = max_speed.filter(|v| v.is_finite() && *v > 0.0) {
        physics.max_speed = physics.max_speed.min(max_speed);
    }
    physics
}

fn read_cvar_f32(name: &str, fallback: f32) -> f32 {
    crate::cvar::read_command_number(name)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map_or(fallback, |v| v as f32)
}

/// Air-strafe speed budget using live Source 2 physics: wish-speed,
/// stamina and duck preparation, evaluated per air-strafe substep.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AirBudget {
    speed: f32,
    stamina: f32,
    duck_amount: f32,
    ducking: bool,
    recovery: f32,
}

impl AirBudget {
    pub fn unmodified(speed: f32) -> Self {
        Self {
            speed,
            stamina: 0.0,
            duck_amount: 0.0,
            ducking: false,
            recovery: 0.0,
        }
    }

    pub fn live(pawn: Pawn, speed: f32) -> Self {
        let services =
            unsafe { yandere_core::memory::read_ptr(pawn.address + PAWN_MOVEMENT_SERVICES) };
        let number = |name| {
            services.and_then(|services| {
                let offset = crate::combat::weapon::field("CCSPlayer_MovementServices", name)?;
                unsafe { yandere_core::memory::read::<f32>(services + offset) }
                    .filter(|v| v.is_finite() && *v >= 0.0)
            })
        };
        let ducking = services
            .and_then(|services| {
                let offset =
                    crate::combat::weapon::field("CCSPlayer_MovementServices", "m_bDucking")?;
                unsafe { yandere_core::memory::read::<u8>(services + offset) }
            })
            .is_some_and(|v| v != 0)
            || pawn.flags().is_some_and(|f| f & FL_DUCKING != 0);
        Self {
            speed,
            stamina: number("m_flStamina").unwrap_or(0.0),
            duck_amount: number("m_flDuckAmount").unwrap_or(0.0).clamp(0.0, 1.0),
            ducking,
            recovery: crate::cvar::read_command_number("sv_staminarecoveryrate")
                .filter(|v| v.is_finite() && *v >= 0.0 && *v <= f32::MAX as f64)
                .map_or(0.0, |v| v as f32),
        }
    }

    pub fn next_speed(&mut self, dt: f32) -> f32 {
        let factor = (1.0 - self.stamina / STAMINA_SCALE).max(0.0);
        let mut speed = self.speed * factor * factor;
        self.stamina = (self.stamina - dt * self.recovery).max(0.0);
        if self.ducking {
            speed *= 1.0 - DUCK_SPEED_REDUCTION * self.duck_amount;
        }
        speed
    }

    /// Dump `0x2cd860` lines 155-178: jump stamina penalty applied on first post-jump substep.
    #[allow(dead_code)]
    pub fn apply_jump_stamina(
        &mut self,
        jump_impulse: f32,
        gravity: f32,
        jump_cost: f32,
        max_stamina: f32,
    ) {
        let mut impulse = jump_impulse;
        if !self.ducking {
            impulse -= gravity * 0.5 * 0.0078125;
        }
        if self.stamina > 0.0 {
            let scale = (1.0 - self.stamina / STAMINA_SCALE).clamp(0.0, 1.0);
            impulse *= scale;
        }
        self.stamina = (self.stamina + impulse * jump_cost).clamp(0.0, max_stamina);
    }
}

/// Normal-air strafe direction using live Source 2 physics.
/// When `locked_side` is `Some(s)` (`+1.0` or `-1.0`), keeps the strafe side fixed
/// across all substeps of a tick so straight-line strafing curves smoothly instead of
/// oscillating `±170°` inside a single tick.
fn strafe_direction_with_side(
    velocity: Vec3,
    desired_yaw: f32,
    wish_cap: f32,
    acceleration: f32,
    turn_percent: f32,
    locked_side: Option<f32>,
) -> Option<Vec3> {
    if ![
        velocity.x,
        velocity.y,
        desired_yaw,
        wish_cap,
        acceleration,
        turn_percent,
    ]
    .iter()
    .all(|value| value.is_finite())
        || wish_cap < 0.0
        || acceleration < 0.0
    {
        return None;
    }
    let speed = velocity.x.hypot(velocity.y);
    if !speed.is_finite() {
        return None;
    }
    if speed < MIN_STRAFE_SPEED {
        let (sin, cos) = desired_yaw.to_radians().sin_cos();
        return Some(Vec3::new(cos, sin, 0.0));
    }
    let velocity_yaw = velocity.y.atan2(velocity.x).to_degrees();
    let mut delta = (desired_yaw - velocity_yaw) % FULL_TURN_DEG;
    if desired_yaw <= velocity_yaw && delta <= -HALF_TURN_DEG {
        delta += FULL_TURN_DEG;
    } else if desired_yaw > velocity_yaw && delta >= HALF_TURN_DEG {
        delta -= FULL_TURN_DEG;
    }
    // Optimal max-speed-gain angle: `asin((wish_cap - acceleration) / speed)`.
    // Never allow `ideal < 0.0`, which points >90° behind velocity and brakes on turns.
    let mut ideal = asin_or_zero((wish_cap - acceleration).max(0.0) / speed).max(0.0);
    let window = 2.0 * ideal;
    if window < delta.abs() {
        // Blend between max-speed angle (`turn_percent = 100`) and pure 90° zero-loss
        // turning (`turn_percent = 0`) so high `turn_boost` turns sharply without braking.
        ideal *= turn_percent.clamp(0.0, 100.0) / 100.0;
    }
    let side = locked_side.unwrap_or_else(|| {
        if delta.abs() <= REVERSE_WINDOW_DEG && delta <= window && delta <= 0.0 {
            -1.0
        } else {
            1.0
        }
    });
    let yaw = velocity_yaw - ideal * side;
    let (sin, cos) = yaw.to_radians().sin_cos();
    Some(Vec3::new(-sin * side, cos * side, 0.0))
}

#[cfg(test)]
fn strafe_direction(
    velocity: Vec3,
    desired_yaw: f32,
    wish_cap: f32,
    acceleration: f32,
    turn_percent: f32,
) -> Option<Vec3> {
    strafe_direction_with_side(
        velocity,
        desired_yaw,
        wish_cap,
        acceleration,
        turn_percent,
        None,
    )
}

fn asin_or_zero(ratio: f32) -> f32 {
    if ratio.abs() <= 1.0 {
        ratio.asin().to_degrees()
    } else {
        0.0
    }
}

/// Subtick-timed counter-strafe plan.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum StopPlan {
    FullTick {
        start_when: f32,
        forward: f32,
        left: f32,
    },
    TimedStop {
        start_when: f32,
        stop_when: f32,
        forward: f32,
        left: f32,
    },
}

/// Flat-ground quickstop with 1/64-quantized subtick release when
/// `speed_after_friction <= accel_budget`.
pub(crate) fn quick_stop_plan(
    velocity: Vec3,
    wire_yaw: f32,
    accel: f32,
    friction: f32,
    wish_speed: f32,
    stop_speed: f32,
    start_when: f32,
) -> Option<StopPlan> {
    if ![
        velocity.x, velocity.y, wire_yaw, accel, friction, wish_speed, stop_speed, start_when,
    ]
    .iter()
    .all(|v| v.is_finite())
        || accel <= 0.0
        || friction < 0.0
        || wish_speed <= 0.0
        || stop_speed < 0.0
        || !(0.0..1.0).contains(&start_when)
    {
        return None;
    }
    let span = 1.0 - start_when;
    let dt = span * TICK_INTERVAL;
    let mut vx = velocity.x;
    let mut vy = velocity.y;
    let speed = vx.hypot(vy);
    if speed >= 0.1 {
        let control = speed.max(stop_speed);
        let new_speed = (speed - control * friction * dt).max(0.0);
        let scale = new_speed / speed;
        vx *= scale;
        vy *= scale;
    }
    let speed_sq = vx * vx + vy * vy;
    if speed_sq <= 0.1 {
        return None;
    }
    let speed_after = speed_sq.sqrt();
    let budget = (accel * wish_speed.max(REF_MAX_SPEED) * dt).min(wish_speed);
    let opposite = Vec3::new(-vx / speed_after, -vy / speed_after, 0.0);
    let (forward, left) = super::forecast::movement_for_world(opposite, wire_yaw);
    if budget <= 1e-6 || speed_after > budget {
        Some(StopPlan::FullTick {
            start_when,
            forward,
            left,
        })
    } else {
        let stop_when = ceil_1_64(start_when + span * (speed_after / budget));
        Some(StopPlan::TimedStop {
            start_when,
            stop_when,
            forward,
            left,
        })
    }
}

/// Dump `0x2cdde0` lines 172-304: airborne counter-strafe stop with 1/64 subtick release.
#[allow(dead_code)]
fn air_stop_plan(
    velocity: Vec3,
    wire_yaw: f32,
    air_accel: f32,
    speed_budget: f32,
) -> Option<StopPlan> {
    if ![velocity.x, velocity.y, wire_yaw, air_accel, speed_budget]
        .iter()
        .all(|v| v.is_finite())
        || air_accel <= 0.0
        || speed_budget <= 0.0
    {
        return None;
    }
    let speed_sq = velocity.x * velocity.x + velocity.y * velocity.y;
    if speed_sq < 0.01 {
        return None;
    }
    let speed = speed_sq.sqrt();
    let ratio = speed / (air_accel * TICK_INTERVAL * speed_budget);
    let opposite = Vec3::new(-velocity.x / speed, -velocity.y / speed, 0.0);
    let (forward, left) = super::forecast::movement_for_world(opposite, wire_yaw);
    if ratio >= 1.0 {
        Some(StopPlan::FullTick {
            start_when: 0.0,
            forward,
            left,
        })
    } else {
        Some(StopPlan::TimedStop {
            start_when: 0.0,
            stop_when: quantize_1_64(ratio),
            forward,
            left,
        })
    }
}

/// Dump `0x2d1490` (`autoStopFull` / subtick-accurate slow walk):
/// predicts 1-tick post-friction + input velocity; if `>= target_speed`, searches `1..=63`
/// subtick flip fractions (`i / 64.0`) to land within `< 1.0` u/s of `target_speed`,
/// otherwise counter-strafes full tick.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SlowWalkPlan {
    TimedFlip {
        flip_when: f32,
        accel_move: (f32, f32),
        brake_move: (f32, f32),
    },
    FullBrake {
        brake_move: (f32, f32),
    },
}

#[allow(clippy::too_many_arguments)]
fn slow_walk_plan(
    velocity: Vec3,
    raw_fwd: f32,
    raw_left: f32,
    wire_yaw: f32,
    target_speed: f32,
    accel: f32,
    friction: f32,
    wish_speed: f32,
    stop_speed: f32,
) -> Option<SlowWalkPlan> {
    if ![
        velocity.x,
        velocity.y,
        raw_fwd,
        raw_left,
        wire_yaw,
        target_speed,
        accel,
        friction,
        wish_speed,
        stop_speed,
    ]
    .iter()
    .all(|v| v.is_finite())
        || target_speed < 0.0
        || accel <= 0.0
        || friction < 0.0
        || wish_speed <= 0.0
    {
        return None;
    }
    // Step 1: predict 1-tick speed with current input (0x2d1490 lines 115-161).
    let (sy, cy) = wire_yaw.to_radians().sin_cos();
    let mut vx = velocity.x;
    let mut vy = velocity.y;
    let speed0 = vx.hypot(vy);
    if speed0 >= 0.1 {
        let drop = speed0.max(stop_speed) * friction * TICK_INTERVAL;
        let new_speed = (speed0 - drop).max(0.0);
        let s = new_speed / speed0;
        vx *= s;
        vy *= s;
    }
    let wish_x = cy * raw_fwd - sy * raw_left;
    let wish_y = sy * raw_fwd + cy * raw_left;
    let wish_len = wish_x.hypot(wish_y);
    let capped_wish = wish_len.min(1.0) * wish_speed;
    if wish_len > 1e-6 {
        let wx = wish_x / wish_len;
        let wy = wish_y / wish_len;
        let add = capped_wish - (vx * wx + vy * wy);
        if add > 0.0 {
            let gain = (accel * capped_wish.max(REF_MAX_SPEED) * TICK_INTERVAL).min(add);
            vx += wx * gain;
            vy += wy * gain;
        }
    }
    if vx * vx + vy * vy < target_speed * target_speed {
        return None;
    }

    let opposite = if speed0 > 1e-4 {
        Vec3::new(-velocity.x / speed0, -velocity.y / speed0, 0.0)
    } else if wish_len > 1e-4 {
        Vec3::new(-wish_x / wish_len, -wish_y / wish_len, 0.0)
    } else {
        return None;
    };
    let brake_move = super::forecast::movement_for_world(opposite, wire_yaw);

    // Step 2: if moving with input, search i = 1..64 for optimal subtick flip (0x2d1490 lines 226-412).
    if raw_fwd != 0.0 || raw_left != 0.0 {
        let accel_rate = accel * capped_wish.max(REF_MAX_SPEED);
        let mut best_err = f32::MAX;
        let mut best_when = 0.0f32;
        for i in 1..64u32 {
            let when = i as f32 * TICK_INTERVAL;
            let dt1 = when * TICK_INTERVAL;
            let dt2 = (1.0 - when) * TICK_INTERVAL;

            // Phase 1: friction + accelerate for `dt1`.
            let mut spd = speed0;
            if spd >= 0.1 {
                spd = (spd - spd.max(stop_speed) * friction * dt1).max(0.0);
            }
            if capped_wish > spd && accel_rate > 0.0 {
                spd += (dt1 * accel_rate).min(capped_wish - spd);
            }
            // Phase 2: friction + counter-strafe for `dt2`.
            if spd >= 0.1 {
                spd = (spd - spd.max(stop_speed) * friction * dt2).max(0.0);
            }
            if capped_wish + spd > 0.0 && accel_rate > 0.0 {
                spd -= (dt2 * accel_rate).min(capped_wish + spd);
            }
            let err = (spd - target_speed).abs();
            if err < best_err {
                best_err = err;
                best_when = when;
            }
        }
        if best_err < 1.0 {
            let scale = raw_fwd.abs().max(raw_left.abs()).max(1.0);
            return Some(SlowWalkPlan::TimedFlip {
                flip_when: best_when,
                accel_move: (raw_fwd / scale, raw_left / scale),
                brake_move,
            });
        }
    }

    Some(SlowWalkPlan::FullBrake { brake_move })
}

/// Dump `0x2cff40`: Fast Ladder solver using `m_vecLadderNormal`.
/// Returns `(pitch, yaw, forward, left)` in command space when climbing vertically.
#[derive(Clone, Copy, Debug)]
struct FastLadderSolution {
    pitch: f32,
    yaw: f32,
    forward: f32,
    left: f32,
}

fn fast_ladder_solve(
    view: QAngle,
    raw_fwd: f32,
    raw_left: f32,
    ladder_normal: Vec3,
) -> Option<FastLadderSolution> {
    if ![
        view.pitch,
        view.yaw,
        view.roll,
        raw_fwd,
        raw_left,
        ladder_normal.x,
        ladder_normal.y,
        ladder_normal.z,
    ]
    .iter()
    .all(|v| v.is_finite())
    {
        return None;
    }
    let (sp, cp) = view.pitch.to_radians().sin_cos();
    let (sy, cy) = view.yaw.to_radians().sin_cos();
    let (sr, cr) = view.roll.to_radians().sin_cos();

    let fwd_x = cy * cp;
    let fwd_y = sy * cp;
    let right_x = cy * sp * sr - sy * cr;
    let right_y = sy * sp * sr + cy * cr;
    // Note: in `0x2cff40`, side_move is right-positive (or left-positive negated); match CS2 left-positive:
    let side = -raw_left;
    let wish_x = fwd_x * raw_fwd + right_x * side;
    let wish_y = fwd_y * raw_fwd + right_y * side;
    let wish_z = cp * cr * side - sp * raw_fwd;

    let nx = ladder_normal.x;
    let ny = ladder_normal.y;
    let nz = ladder_normal.z;
    let hlen = nx.hypot(ny);
    if hlen < 1e-6 {
        return None;
    }
    // Horizontal tangent perpendicular to ladder normal: `(-ny, nx, 0) / hlen`.
    let tx = -ny / hlen;
    let ty = nx / hlen;

    let dot_n = wish_x * nx + wish_y * ny + wish_z * nz;
    let cross_z = nx * ty - tx * ny;
    let up_comp = (wish_z - dot_n * nz) - dot_n * cross_z;
    if up_comp.abs() <= 0.2 {
        return None;
    }
    let bx = ny * 0.0 - ty * nz;
    let by = nz * tx - nx * 0.0;
    let rem_x = (wish_x - nx * dot_n) - dot_n * bx;
    let rem_y = (wish_y - ny * dot_n) - dot_n * by;
    if rem_x.abs() + rem_y.abs() > up_comp.abs() {
        return None;
    }

    let going_up = up_comp > 0.0;
    let normal_yaw = ny.atan2(nx).to_degrees();
    let mut yaw = normal_yaw + if going_up { 90.0 } else { -90.0 };
    while yaw > 180.0 {
        yaw -= 360.0;
    }
    while yaw < -180.0 {
        yaw += 360.0;
    }
    // Climb diagonally at 89 deg pitch (face away/along ladder normal for max speed).
    let pitch = if going_up { 89.0 } else { -89.0 };
    let forward = if going_up { -1.0 } else { 1.0 };
    let left = if going_up { 1.0 } else { -1.0 };
    Some(FastLadderSolution {
        pitch,
        yaw,
        forward,
        left,
    })
}

/// Correct only an otherwise unclaimed native movement stream after a yaw edit.
/// Angle setters that already rotated movement, and exclusive controllers, retain ownership.
pub(super) fn movement_fix(
    cmd: UserCmd,
    native: Option<yandere_core::usercmd::NativeMovement>,
    old_yaw: f32,
    wire_yaw: f32,
    initial: Option<(f32, f32)>,
) -> bool {
    if native.is_none()
        || cmd.capture_native_movement() != native
        || yandere_core::math::angle_diff(wire_yaw, old_yaw).abs() < 0.001
    {
        return false;
    }
    let Some(initial) = initial else {
        return false;
    };
    let Some((forward, side)) = yandere_core::math::correct_movement(
        cmd.forward_move(),
        cmd.side_move(),
        old_yaw,
        wire_yaw,
    ) else {
        return false;
    };
    let limit = forward.abs().max(side.abs()).max(1.0);
    cmd.movement_trajectory(&[(forward / limit, side / limit)], initial)
}

static STRAFE_ANALOG: AtomicU64 = AtomicU64::new(0);
static STRAFE_DIGITAL_EDGES: AtomicU64 = AtomicU64::new(0);
static STRAFE_FALLBACKS: AtomicU64 = AtomicU64::new(0);
static STRAFE_GROUND_GUARDS: AtomicU64 = AtomicU64::new(0);
static STRAFE_FIX: AtomicU64 = AtomicU64::new(0);
static STRAFE_MAX_SPEED: AtomicU32 = AtomicU32::new(0);

pub fn game_has_input_focus() -> bool {
    unsafe {
        let window = GetForegroundWindow();
        if window.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, &mut pid);
        pid != 0 && pid == GetCurrentProcessId()
    }
}

pub fn jump_input_held(buttons: u64) -> bool {
    buttons & IN_JUMP != 0 || yandere_core::input::key_down(VK_SPACE)
}

pub fn run_engine_prediction_before_create_move() -> bool {
    let wanted = yandere_core::state()
        .try_settings()
        .is_some_and(|s| s.misc.movement.pixel_surf);
    if !wanted {
        return false;
    }
    let Some(pawn) = live_pawn() else {
        return false;
    };
    let tickbase = unsafe {
        pawn.controller().and_then(|controller| {
            let offset = crate::combat::weapon::field("CBasePlayerController", "m_nTickBase")?;
            yandere_core::memory::read::<i32>(controller + offset)
        })
    };
    let Some(tickbase) = tickbase.filter(|&t| t > 0) else {
        return false;
    };
    let sim_time = unsafe {
        crate::combat::weapon::field("C_BaseEntity", "m_flSimulationTime")
            .and_then(|offset| yandere_core::memory::read::<f32>(pawn.address + offset))
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
    };
    yandere_core::prediction::run_before_create_move(pawn.address, tickbase, sim_time)
}

pub fn strafe_diagnostics() -> String {
    let (autostrafe_on, assist, fix, surf_bind, ladder) = yandere_core::state()
        .try_settings()
        .map(|s| {
            (
                s.misc.autostrafe,
                s.misc.movement.strafe_assist,
                s.misc.movement.movement_fix,
                s.misc.movement.surf_bind,
                s.misc.movement.fast_ladder,
            )
        })
        .unwrap_or_default();
    format!(
        "autostrafe={autostrafe_on} strafe_assist={assist} movement_fix={fix} surf_bind={surf_bind:?} fast_ladder={ladder} mutation={} focus={} menu={} prestate_source=networked strafe_analog={} digital_edges={} fallbacks={} ground_guards={} fix={} quantize={:?} subtick_view={:?} sv_gravity={:?} sv_maxspeed={:?} sv_airaccelerate={:?} sv_air_max_wishspeed={:?} strafe_maxspeed={} {} | legacy_native_{} | {} {} | {}",
        mutation::is_allowed(),
        game_has_input_focus(),
        yandere_render::menu::is_menu_open(),
        STRAFE_ANALOG.swap(0, Ordering::Relaxed),
        STRAFE_DIGITAL_EDGES.swap(0, Ordering::Relaxed),
        STRAFE_FALLBACKS.swap(0, Ordering::Relaxed),
        STRAFE_GROUND_GUARDS.swap(0, Ordering::Relaxed),
        STRAFE_FIX.swap(0, Ordering::Relaxed),
        crate::cvar::read_command_number("sv_quantize_movement_input"),
        crate::cvar::read_command_number("sv_subtick_movement_view_angles"),
        crate::cvar::read_command_number("sv_gravity"),
        crate::cvar::read_command_number("sv_maxspeed"),
        crate::cvar::read_command_number("sv_airaccelerate"),
        crate::cvar::read_command_number("sv_air_max_wishspeed"),
        f32::from_bits(STRAFE_MAX_SPEED.load(Ordering::Relaxed)),
        impulse_probe(),
        yandere_core::prediction::diagnostics(),
        super::bhop::diagnostics(),
        super::pixelsurf::diagnostics(),
        {
            let (writes, fails) = yandere_core::input_system::input().mirror_stats();
            format!("csgo_input_mirror=[wrote:{writes} fail:{fails}]")
        }
    )
}

#[derive(Default)]
struct BindTracker {
    was_down: [bool; 6],
    toggled: [bool; 6],
    config: [(u16, usize); 6],
}

impl BindTracker {
    fn active(&mut self, index: usize, cfg: MovementBind, enabled: bool) -> bool {
        if !enabled || self.config[index] != (cfg.key, cfg.mode) {
            self.was_down[index] = false;
            self.toggled[index] = false;
            self.config[index] = (cfg.key, cfg.mode);
        }
        if !enabled {
            return false;
        }
        if cfg.key == 0 {
            return true;
        }
        let down = cfg.key <= 0xFF && yandere_core::input::key_down(cfg.key);
        if cfg.mode == 2 && down && !self.was_down[index] {
            self.toggled[index] = !self.toggled[index];
        }
        self.was_down[index] = down;
        match cfg.mode {
            0 => true,
            2 => self.toggled[index],
            _ => down,
        }
    }
}

static BINDS: Mutex<BindTracker> = Mutex::new(BindTracker {
    was_down: [false; 6],
    toggled: [false; 6],
    config: [(0, 0); 6],
});

#[derive(Default)]
struct PedalTracker {
    prev_buttons: u64,
    last_fb: f32,
    last_lr: f32,
}

impl PedalTracker {
    fn resolve(&mut self, buttons: u64, last_input_priority: bool) -> (f32, f32) {
        let w = buttons & IN_FORWARD != 0;
        let s = buttons & IN_BACK != 0;
        let a = buttons & IN_MOVELEFT != 0;
        let d = buttons & IN_MOVERIGHT != 0;
        if w && (self.prev_buttons & IN_FORWARD == 0) {
            self.last_fb = 1.0;
        }
        if s && (self.prev_buttons & IN_BACK == 0) {
            self.last_fb = -1.0;
        }
        if a && (self.prev_buttons & IN_MOVELEFT == 0) {
            self.last_lr = 1.0;
        }
        if d && (self.prev_buttons & IN_MOVERIGHT == 0) {
            self.last_lr = -1.0;
        }
        self.prev_buttons = buttons;
        if !last_input_priority {
            return (f32::from(w) - f32::from(s), f32::from(a) - f32::from(d));
        }
        let fwd = match (w, s) {
            (true, false) => 1.0,
            (false, true) => -1.0,
            (true, true) => {
                if self.last_fb != 0.0 {
                    self.last_fb
                } else {
                    1.0
                }
            }
            (false, false) => 0.0,
        };
        let left = match (a, d) {
            (true, false) => 1.0,
            (false, true) => -1.0,
            (true, true) => {
                if self.last_lr != 0.0 {
                    self.last_lr
                } else {
                    1.0
                }
            }
            (false, false) => 0.0,
        };
        (fwd, left)
    }
}

static PEDALS: Mutex<PedalTracker> = Mutex::new(PedalTracker {
    prev_buttons: 0,
    last_fb: 0.0,
    last_lr: 0.0,
});
static LAST_STRAFE_SIDE: AtomicI8 = AtomicI8::new(1);
static LAST_STRAFE_YAW: AtomicU32 = AtomicU32::new(f32::NAN.to_bits());

pub fn reset_bhop_cycle() {
    super::bhop::reset();
}

pub fn shutdown() {
    reset_bhop_cycle();
    super::jumpbug::reset();
    *BINDS.lock() = BindTracker::default();
    *PEDALS.lock() = PedalTracker::default();
    LAST_STRAFE_SIDE.store(1, Ordering::Relaxed);
    LAST_STRAFE_YAW.store(f32::NAN.to_bits(), Ordering::Relaxed);
    yandere_core::state::set_movement_activity(false, false, false);
    super::recorder::stop();
    super::autopeek::reset();
}

pub(super) fn live_pawn() -> Option<Pawn> {
    let pawn = unsafe { Pawn::local() }?;
    if !pawn.alive() {
        return None;
    }
    match pawn.move_type() {
        None | Some(MOVETYPE_NONE | MOVETYPE_NOCLIP | MOVETYPE_OBSERVER | MOVETYPE_LADDER) => None,
        _ => Some(pawn),
    }
}

#[inline]
fn on_ground(pawn: Pawn) -> bool {
    pawn.flags().is_some_and(|f| f & FL_ONGROUND != 0)
}

fn command_wish_axes(buttons: u64) -> (f32, f32) {
    let f = f32::from(buttons & IN_FORWARD != 0) - f32::from(buttons & IN_BACK != 0);
    let l = f32::from(buttons & IN_MOVELEFT != 0) - f32::from(buttons & IN_MOVERIGHT != 0);
    (f, l)
}

#[cfg(test)]
fn wants_air_strafe(autostrafe: bool, assist: bool, buttons: u64) -> bool {
    if !autostrafe {
        return false;
    }
    if !assist {
        return true;
    }
    let (forward, left) = command_wish_axes(buttons);
    forward != 0.0 || left != 0.0
}

fn acceleration_scale(acceleration: f32) -> f32 {
    if acceleration.is_finite() {
        acceleration.clamp(ACCELERATION_MIN, ACCELERATION_MAX)
    } else {
        1.0
    }
}

fn turn_percent_for(turn_boost: f32) -> f32 {
    let boost = if turn_boost.is_finite() {
        turn_boost.clamp(0.0, TURN_BOOST_MAX)
    } else {
        1.0
    };
    ((TURN_BOOST_MAX - boost) * TURN_SPEED_PERCENT).clamp(0.0, TURN_SPEED_PERCENT)
}

/// Computes the desired world heading in degrees from view yaw + WASD axes.
fn wish_heading_deg(real_yaw: f32, raw_fwd: f32, raw_left: f32) -> f32 {
    if raw_fwd.abs() + raw_left.abs() > 0.01 {
        let (sy, cy) = real_yaw.to_radians().sin_cos();
        let wx = cy * raw_fwd - sy * raw_left;
        let wy = sy * raw_fwd + cy * raw_left;
        wy.atan2(wx).to_degrees()
    } else {
        real_yaw
    }
}

/// Computes optimal omnidirectional air-strafe wish direction in world space (XY).
#[allow(clippy::too_many_arguments)]
fn compute_air_strafe_dir_with_side(
    velocity: Vec3,
    real_yaw: f32,
    raw_fwd: f32,
    raw_left: f32,
    wish_cap: f32,
    acceleration: f32,
    turn_percent: f32,
    locked_side: Option<f32>,
) -> Vec3 {
    let wish_yaw = wish_heading_deg(real_yaw, raw_fwd, raw_left);
    strafe_direction_with_side(
        velocity,
        wish_yaw,
        wish_cap,
        acceleration,
        turn_percent,
        locked_side,
    )
    .unwrap_or_default()
}

#[cfg(test)]
fn compute_air_strafe_dir(
    velocity: Vec3,
    real_yaw: f32,
    raw_fwd: f32,
    raw_left: f32,
    wish_cap: f32,
    acceleration: f32,
    turn_percent: f32,
) -> Vec3 {
    compute_air_strafe_dir_with_side(
        velocity,
        real_yaw,
        raw_fwd,
        raw_left,
        wish_cap,
        acceleration,
        turn_percent,
        None,
    )
}

/// Air-strafe obstacle avoidance helper.
fn avoid_collisions(
    target_yaw: f32,
    origin: Vec3,
    velocity: Vec3,
    ducking: bool,
    gravity: f32,
    pawn: Pawn,
) -> f32 {
    if !target_yaw.is_finite()
        || !origin.x.is_finite()
        || !origin.y.is_finite()
        || !origin.z.is_finite()
    {
        return target_yaw;
    }
    let Some((mins, maxs)) = pawn.collision_bounds() else {
        return target_yaw;
    };
    let speed = velocity.x.hypot(velocity.y);
    if !speed.is_finite() || velocity.z < -200.0 {
        return target_yaw;
    }
    let reach = (speed + AIR_REACH_BASE) * AIR_REACH_SCALE * TICK_INTERVAL;
    let (sin, cos) = target_yaw.to_radians().sin_cos();
    let dir = Vec3::new(cos, sin, 0.0);
    let probe = |from: Vec3, delta: Vec3| {
        trace::player_bbox_trace_checked(from, delta, mins, maxs, pawn.address)
    };
    let Some(wall) = probe(origin, dir.scale(reach)) else {
        return target_yaw;
    };
    if wall.all_solid || wall.fraction >= 1.0 || wall.normal.z.abs() >= AIR_STANDABLE_NORMAL {
        return target_yaw;
    }
    // Ignore walls we are only glancing past horizontally so falling past a ledge
    // never snaps strafe yaw sideways in midair.
    if speed > 1.0 {
        let approach = (velocity.x * wall.normal.x + velocity.y * wall.normal.y) / speed;
        if approach > -0.35 {
            return target_yaw;
        }
    }
    if speed < AIR_APEX_SPEED && velocity.z > 0.0 {
        let rise = velocity.z;
        let mut lifted = origin;
        lifted.z += rise * rise / (gravity * 2.0);
        if !ducking {
            lifted.z += AIR_APEX_RISE;
        }
        if let Some(over) = probe(lifted, dir.scale(reach)) {
            if !over.all_solid && over.fraction > wall.fraction {
                if over.fraction >= 1.0 {
                    return target_yaw;
                }
                let ledge = lifted.add(dir.scale((over.fraction * reach - AIR_SKIN).max(0.0)));
                if let Some(floor) = probe(ledge, Vec3::new(0.0, 0.0, -AIR_FLOOR_DROP)) {
                    if floor.fraction < 1.0 && floor.normal.z.abs() >= AIR_STANDABLE_NORMAL {
                        return target_yaw;
                    }
                }
            }
        }
    }
    let hit = origin.add(dir.scale((wall.fraction * reach - AIR_SKIN).max(0.0)));
    let open_ahead = |ax: f32, ay: f32| -> Option<f32> {
        let along = Vec3::new(ax, ay, 0.0);
        let side = probe(hit, along.scale(AIR_CORNER_DISTANCE))?;
        let at = hit.add(along.scale((side.fraction * AIR_CORNER_DISTANCE - AIR_SKIN).max(0.0)));
        Some(probe(at, dir.scale(AIR_PROBE_AHEAD))?.fraction)
    };
    let (ax, ay) = (-wall.normal.y, wall.normal.x);
    let open_a = match (open_ahead(ax, ay), open_ahead(ax * 0.5, ay * 0.5)) {
        (Some(a), Some(b)) => a.max(b),
        _ => return target_yaw,
    };
    let open_b = match (open_ahead(-ax, -ay), open_ahead(-ax * 0.5, -ay * 0.5)) {
        (Some(a), Some(b)) => a.max(b),
        _ => return target_yaw,
    };
    let a_better = open_a > open_b;
    let (best_x, best_y) = if a_better { (ax, ay) } else { (-ax, -ay) };
    let a_clear = open_a == 1.0;
    let b_clear = open_b == 1.0;
    if a_clear != b_clear {
        return best_y.atan2(best_x).to_degrees();
    }
    let slide = AIR_WALL_SLIDE_DEG.to_radians();
    if !(a_clear && b_clear)
        && AIR_CORNER_DISTANCE < 200.0
        && slide.cos() >= (best_x * dir.x + best_y * dir.y).abs()
    {
        return target_yaw;
    }
    if ax * dir.x + ay * dir.y > 0.0 {
        ay.atan2(ax).to_degrees()
    } else {
        (-ay).atan2(-ax).to_degrees()
    }
}

#[cfg(test)]
fn strafe_substeps(
    velocity: Vec3,
    real_yaw: f32,
    raw: (f32, f32),
    physics: super::forecast::Physics,
    wire_yaw: f32,
) -> [(f32, f32); STRAFE_SUBSTEPS] {
    strafe_substeps_with_budget(
        velocity,
        real_yaw,
        raw,
        physics,
        wire_yaw,
        AirBudget::unmodified(physics.max_speed),
        1.0,
        TURN_SPEED_PERCENT,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn strafe_substeps_with_budget(
    mut velocity: Vec3,
    real_yaw: f32,
    raw: (f32, f32),
    physics: super::forecast::Physics,
    wire_yaw: f32,
    mut budget: AirBudget,
    accel_scale: f32,
    turn_percent: f32,
) -> [(f32, f32); STRAFE_SUBSTEPS] {
    let dt = TICK_INTERVAL / STRAFE_SUBSTEPS as f32;
    std::array::from_fn(|_| {
        let acceleration = physics.air_accelerate * budget.next_speed(dt) * dt * accel_scale;
        let dir = compute_air_strafe_dir(
            velocity,
            real_yaw,
            raw.0,
            raw.1,
            physics.wish_cap,
            acceleration,
            turn_percent,
        );
        let movement = super::forecast::movement_for_world(dir, wire_yaw);
        let add = physics.wish_cap - velocity.x * dir.x - velocity.y * dir.y;
        if add > 0.0 {
            let accel = acceleration.min(add);
            velocity.x += dir.x * accel;
            velocity.y += dir.y * accel;
        }
        movement
    })
}

/// 1/64-quantized multi-subtick air-strafe fill from `start_when` to `1.0`.
/// Supports post-jumpbug / post-bhop partial-tick fills.
#[allow(clippy::too_many_arguments)]
fn timed_strafe_substeps(
    mut velocity: Vec3,
    real_yaw: f32,
    raw: (f32, f32),
    physics: super::forecast::Physics,
    wire_yaw: f32,
    mut budget: AirBudget,
    accel_scale: f32,
    turn_percent: f32,
    start_when: f32,
    max_steps: usize,
) -> Vec<(f32, f32, f32)> {
    let start = start_when.clamp(0.0, 1.0 - TICK_INTERVAL);
    let remaining_slots = ((1.0 - start) * 64.0).floor() as usize;
    let count = max_steps.min(remaining_slots).min(32);
    if count == 0 {
        return Vec::new();
    }
    // Pick strafe side ONCE per tick from initial velocity vs desired heading so
    // straight-line strafing curves smoothly instead of oscillating ±170° per substep.
    // On ~180° back-strafing (`S`), follow mouse turn direction or preserve last side
    // so the turn never snaps or stalls.
    let prev_yaw = f32::from_bits(LAST_STRAFE_YAW.swap(real_yaw.to_bits(), Ordering::Relaxed));
    let prev_side = if LAST_STRAFE_SIDE.load(Ordering::Relaxed) < 0 {
        -1.0f32
    } else {
        1.0f32
    };
    let locked_side = {
        let speed = velocity.x.hypot(velocity.y);
        if speed >= MIN_STRAFE_SPEED {
            let wish_yaw = wish_heading_deg(real_yaw, raw.0, raw.1);
            let vel_yaw = velocity.y.atan2(velocity.x).to_degrees();
            let mut delta = (wish_yaw - vel_yaw) % FULL_TURN_DEG;
            if wish_yaw <= vel_yaw && delta <= -HALF_TURN_DEG {
                delta += FULL_TURN_DEG;
            } else if wish_yaw > vel_yaw && delta >= HALF_TURN_DEG {
                delta -= FULL_TURN_DEG;
            }
            let side = if delta.abs() <= REVERSE_WINDOW_DEG {
                if delta < -1e-3 {
                    -1.0f32
                } else if delta > 1e-3 {
                    1.0f32
                } else {
                    prev_side
                }
            } else if prev_yaw.is_finite() {
                let mouse_delta = yandere_core::math::angle_diff(real_yaw, prev_yaw);
                if mouse_delta < -0.05 {
                    -1.0f32
                } else if mouse_delta > 0.05 {
                    1.0f32
                } else {
                    prev_side
                }
            } else {
                prev_side
            };
            LAST_STRAFE_SIDE.store(if side < 0.0 { -1 } else { 1 }, Ordering::Relaxed);
            Some(side)
        } else {
            None
        }
    };
    let span = 1.0 - start;
    let mut out = Vec::with_capacity(count);
    let mut t0 = quantize_1_64(start);
    for i in 1..=count {
        let raw_next = start + (i as f32) * (span / count as f32);
        let q_next = quantize_1_64(raw_next);
        let t1 = q_next.max(t0 + TICK_INTERVAL).min(1.0);
        let dt = (t1 - t0) * TICK_INTERVAL;
        // Always simulate with real Source 2 air acceleration so later substeps match
        // the server's actual velocity vector.
        let real_accel = physics.air_accelerate * budget.next_speed(dt) * dt;
        // The slider changes the steering solution, not the velocity we predict:
        // the server still applies its real sv_airaccelerate.  Ignoring this value
        // made the live autostrafer behave identically at every Acceleration setting
        // even though the preview/test path honoured it.
        let steering_accel = real_accel * accel_scale;
        let dir = compute_air_strafe_dir_with_side(
            velocity,
            real_yaw,
            raw.0,
            raw.1,
            physics.wish_cap,
            steering_accel,
            turn_percent,
            locked_side,
        );
        let (fwd, left) = super::forecast::movement_for_world(dir, wire_yaw);
        out.push((t0, fwd, left));
        let add = physics.wish_cap - velocity.x * dir.x - velocity.y * dir.y;
        if add > 0.0 {
            let accel = real_accel.min(add);
            velocity.x += dir.x * accel;
            velocity.y += dir.y * accel;
        }
        t0 = t1;
        if t0 >= 1.0 - 1e-6 {
            break;
        }
    }
    out
}

/// Captures raw WASD + real view before AA and publishes the 1/64-quantized air-strafe
/// trajectory explicitly in the post-AA wire frame after angle ownership is decided.
pub struct QuantizedStrafe {
    cmd: UserCmd,
    pawn: usize,
    active: bool,
    strafe: bool,
    original_yaw: f32,
    native: Option<yandere_core::usercmd::NativeMovement>,
    real_angles: [f32; 3],
    raw_fwd: f32,
    raw_left: f32,
    velocity: Vec3,
    impulses: Option<(f32, f32)>,
    physics: super::forecast::Physics,
    budget: AirBudget,
    digital: bool,
    subtick_view: bool,
    fix: bool,
    avoid: bool,
    accel_scale: f32,
    turn_percent: f32,
}

impl QuantizedStrafe {
    pub fn begin(cmd: UserCmd, state: &GameState) -> Self {
        Self::begin_with_tick(cmd, state, None)
    }

    pub fn begin_with_tick(cmd: UserCmd, state: &GameState, before: Option<MovementTick>) -> Self {
        let inactive = Self {
            cmd,
            pawn: 0,
            active: false,
            strafe: false,
            original_yaw: 0.0,
            native: None,
            real_angles: [0.0; 3],
            raw_fwd: 0.0,
            raw_left: 0.0,
            velocity: Vec3::default(),
            impulses: None,
            physics: super::forecast::Physics::default(),
            budget: AirBudget::unmodified(0.0),
            digital: false,
            subtick_view: false,
            fix: false,
            avoid: false,
            accel_scale: 1.0,
            turn_percent: TURN_SPEED_PERCENT,
        };
        let Some(settings) = state.try_settings() else {
            return inactive;
        };
        let extra = &settings.misc.movement;
        let (raw_fwd, raw_left) = PEDALS
            .lock()
            .resolve(cmd.buttons(), extra.last_input_priority);
        let strafe = if !settings.misc.autostrafe {
            false
        } else if !extra.strafe_assist {
            true
        } else {
            raw_fwd != 0.0 || raw_left != 0.0
        };
        // Command-angle owners (AA, silent shots, record playback) always need
        // world-space movement preservation.  Keeping this behind a UI toggle
        // allowed sideways/backwards movement whenever command yaw changed.
        let fix = true;
        let enabled = settings.misc.allow_writes && (strafe || fix);
        let avoid = extra.obstacle_avoidance;
        let accel_scale = acceleration_scale(extra.acceleration);
        let turn_percent = turn_percent_for(extra.turn_boost);
        drop(settings);
        if !enabled || cmd.base() == 0 {
            return inactive;
        }
        let Some(pawn) = live_pawn() else {
            return inactive;
        };
        let Some(tick) = strafe_tick(pawn.address, capture_tick(), before) else {
            return inactive;
        };
        let pre_grounded = super::bhop::pre_original_grounded() == Some(true);
        if (tick.grounded || pre_grounded) && !fix {
            return inactive;
        }
        let velocity = tick.velocity;
        if ![velocity.x, velocity.y, velocity.z]
            .iter()
            .all(|v| v.is_finite())
        {
            return inactive;
        }
        let real_angles = crate::misc::camera::real_view()
            .map(|(_, v)| [v.pitch, v.yaw, v.roll])
            .or_else(|| cmd.view_angles().map(|v| [v.pitch, v.yaw, v.roll]));
        let Some(real_angles) = real_angles.filter(|a| a.iter().all(|v| v.is_finite())) else {
            return inactive;
        };
        let Some(original_yaw) = cmd.view_angles().map(|v| v.yaw).filter(|v| v.is_finite()) else {
            return inactive;
        };
        let physics = limit_pawn_speed(pawn, super::forecast::Physics::live_or_default());
        let digital = crate::cvar::read_command_number("sv_quantize_movement_input")
            .filter(|v| v.is_finite())
            .is_some_and(|v| v >= 0.5);
        let subtick_view = crate::cvar::read_command_number("sv_subtick_movement_view_angles")
            .filter(|v| v.is_finite())
            .is_some_and(|v| v >= 0.5);
        let budget = AirBudget::live(pawn, physics.max_speed);
        STRAFE_MAX_SPEED.store(physics.max_speed.to_bits(), Ordering::Relaxed);
        Self {
            cmd,
            pawn: pawn.address,
            active: true,
            strafe: strafe && !tick.grounded,
            original_yaw,
            native: if fix {
                cmd.capture_native_movement()
            } else {
                None
            },
            real_angles,
            raw_fwd,
            raw_left,
            velocity,
            impulses: tick.impulses,
            physics,
            budget,
            digital,
            subtick_view,
            fix,
            avoid,
            accel_scale,
            turn_percent,
        }
    }

    pub fn cancel(&mut self) {
        self.active = false;
    }

    pub fn publish(self) {
        if !self.active || !mutation::is_allowed() || self.cmd.base() == 0 {
            return;
        }
        let Some(pawn) = live_pawn().filter(|pawn| pawn.address == self.pawn) else {
            return;
        };
        if self.cmd.buttons() & (IN_ATTACK | IN_ATTACK2) != 0 {
            return;
        }
        let Some(wire_yaw) = self.cmd.view_angles().map(|v| v.yaw) else {
            return;
        };
        if !wire_yaw.is_finite() {
            return;
        }

        let Some(flags) = pawn.flags() else {
            return;
        };
        let pre_grounded = super::bhop::pre_original_grounded() == Some(true);
        if !self.strafe || flags & FL_ONGROUND != 0 || pre_grounded {
            if self.strafe {
                STRAFE_GROUND_GUARDS.fetch_add(1, Ordering::Relaxed);
            }
            if self.fix
                && movement_fix(
                    self.cmd,
                    self.native,
                    self.original_yaw,
                    wire_yaw,
                    self.impulses,
                )
            {
                STRAFE_FIX.fetch_add(1, Ordering::Relaxed);
            }
            return;
        }

        let mut real_yaw = self.real_angles[1];
        // Dump `0x2cdde0` line 331: flip view heading when pitch is inverted (`cos(pitch) < 0`).
        if self.raw_fwd.abs() + self.raw_left.abs() <= 0.01
            && self.real_angles[0].to_radians().cos() < 0.0
        {
            real_yaw += 180.0;
        }
        if self.avoid {
            if let Some(origin) = pawn.origin() {
                let wish_yaw = wish_heading_deg(real_yaw, self.raw_fwd, self.raw_left);
                let avoided = avoid_collisions(
                    wish_yaw,
                    origin,
                    self.velocity,
                    flags & FL_DUCKING != 0,
                    self.physics.gravity,
                    pawn,
                );
                if (avoided - wish_yaw).abs() > 1e-3 {
                    real_yaw += avoided - wish_yaw;
                }
            }
        }

        // Dump `0x2cd860` / `0x2d21f0`: if jumpbug fired this tick, fill post-event
        // air-strafe subticks starting after the jumpbug transition fraction.
        let start_when = super::jumpbug::last_event_when().unwrap_or(0.0);
        let existing_subticks = self.cmd.subtick_count().max(0) as usize;
        let max_steps = 32usize.saturating_sub(existing_subticks);
        let timed_steps = timed_strafe_substeps(
            self.velocity,
            real_yaw,
            (self.raw_fwd, self.raw_left),
            self.physics,
            wire_yaw,
            self.budget,
            self.accel_scale,
            self.turn_percent,
            start_when,
            max_steps,
        );
        let Some(&(_, final_fwd, final_left)) = timed_steps.last() else {
            return;
        };

        if self.digital {
            let initial = self.impulses.unwrap_or((0.0, 0.0));
            // Dump `0x2cdde0` / `0x2cd860`: on `sv_quantize_movement_input 1` +
            // `sv_subtick_movement_view_angles 1` servers, keep digital forward=1.0
            // and encode every 1/64-quantized strafe step in `SUBTICK_YAW_DELTA`.
            if self.subtick_view {
                let yaw_cap = max_steps.saturating_sub(1);
                let yaw_steps: Vec<(f32, f32)> = timed_steps
                    .iter()
                    .take(yaw_cap)
                    .map(|&(when, fwd, left)| (when, left.atan2(fwd).to_degrees()))
                    .collect();
                if !yaw_steps.is_empty()
                    && self
                        .cmd
                        .timed_quantized_strafe_trajectory(&yaw_steps, (1.0, 0.0), initial)
                {
                    STRAFE_ANALOG.fetch_add(1, Ordering::Relaxed);
                    return;
                }
            }
            let (forward, side) = super::forecast::quantized_movement(final_fwd, final_left);
            if self.cmd.movement_trajectory(&[(forward, side)], initial) {
                self.cmd.set_forward_move(forward);
                self.cmd.set_side_move(side);
                self.cmd.sync_movement_buttons();
                STRAFE_DIGITAL_EDGES.fetch_add(1, Ordering::Relaxed);
            } else {
                // A full subtick arena is common while jumping and shooting.  The
                // old path returned here without publishing anything, producing a
                // dead/random strafe tick.  Base axes are still a valid digital
                // command, so make the fallback deterministic and remove stale
                // movement-only events that could overwrite it later.
                self.cmd
                    .clear_button_events(IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT);
                self.cmd.clear_analog_movement_events();
                self.cmd.set_forward_move(forward);
                self.cmd.set_side_move(side);
                self.cmd.sync_movement_buttons();
                STRAFE_FALLBACKS.fetch_add(1, Ordering::Relaxed);
            }
            return;
        }

        self.cmd.set_forward_move(final_fwd);
        self.cmd.set_side_move(final_left);
        self.cmd.sync_movement_buttons();

        let initial = self.impulses.unwrap_or((0.0, 0.0));
        let analog_steps = &timed_steps[..timed_steps.len().min(STRAFE_SUBSTEPS)];
        let published = self.cmd.timed_movement_trajectory(analog_steps, initial);
        if published {
            STRAFE_ANALOG.fetch_add(1, Ordering::Relaxed);
        } else {
            STRAFE_FALLBACKS.fetch_add(1, Ordering::Relaxed);
            self.cmd
                .clear_button_events(IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT);
            self.cmd.clear_analog_movement_events();
            self.cmd.sync_movement_buttons();
        }
    }
}

/// `sv_standable_normal` (build default 0.7).
fn standable_normal() -> f32 {
    crate::cvar::read_command_number("sv_standable_normal")
        .filter(|v| v.is_finite())
        .unwrap_or(0.7) as f32
}

/// Player hull bounds + interaction mask shared by the edge features.
fn edge_hull(pawn: Pawn) -> Option<((Vec3, Vec3), Option<u64>)> {
    let raw = pawn.collision_bounds()?;
    Some((
        super::bhop::engine_hull_bounds(pawn.address, raw),
        super::bhop::pawn_interact_mask(pawn.address),
    ))
}

/// True when the player hull moved `ticks_ahead` along the current XY velocity
/// no longer rests on standable floor (`TracePlayerBBox`).
fn edge_check(
    pawn: Pawn,
    origin: Vec3,
    velocity: Vec3,
    ticks_ahead: f32,
    mins: Vec3,
    maxs: Vec3,
    mask: Option<u64>,
    standable: f32,
) -> bool {
    let x = origin.x + velocity.x * TICK_INTERVAL * ticks_ahead;
    let y = origin.y + velocity.y * TICK_INTERVAL * ticks_ahead;
    let start = Vec3::new(x, y, origin.z + 2.0);
    match trace::player_bbox_trace_with_mask(
        start,
        Vec3::new(0.0, 0.0, -6.0),
        mins,
        maxs,
        pawn.address,
        mask,
    ) {
        Some(hit) => hit.fraction >= 1.0 || hit.normal.z < standable,
        None => false,
    }
}

/// Dump `0x103c60` lines 1194-1356: Predictive Edge Jump.
/// While grounded and not already pressing `IN_JUMP`, predicts 1 tick ahead with
/// the player hull; if the next tick leaves standable ground, inserts `IN_JUMP` at `when = 0.0`.
fn run_edge_jump(cmd: UserCmd, enabled: bool) -> bool {
    if !enabled || !trace::available() {
        return false;
    }
    let Some(pawn) = live_pawn() else {
        return false;
    };
    let grounded = super::bhop::pre_original_grounded().unwrap_or_else(|| on_ground(pawn));
    if !grounded {
        return false;
    }
    if (cmd.buttons() | cmd.base_buttons()) & IN_JUMP != 0 {
        return false;
    }
    let (Some(origin), Some(velocity)) = (pawn.origin(), pawn.velocity()) else {
        return false;
    };
    if velocity.x.hypot(velocity.y) < 1.0 {
        return false;
    }
    let Some(((mins, maxs), mask)) = edge_hull(pawn) else {
        return false;
    };
    let standable = standable_normal();
    if !edge_check(pawn, origin, velocity, 1.0, mins, maxs, mask, standable) {
        return false;
    }
    cmd.set_button_transition(IN_JUMP, true, false)
}

/// Mini jump: crouch on ground jump takeoff for lower/faster jumps.
fn run_mini_jump(cmd: UserCmd, enabled: bool) -> bool {
    if !enabled {
        return false;
    }
    let Some(pawn) = live_pawn() else {
        return false;
    };
    let grounded = super::bhop::pre_original_grounded().unwrap_or_else(|| on_ground(pawn));
    if !grounded || (cmd.buttons() | cmd.base_buttons()) & IN_JUMP == 0 {
        return false;
    }
    cmd.set_button(IN_DUCK, true)
}

/// Applies a `StopPlan` (`0x2d0840` / `0x2d0e80`) to `cmd`, using timed subticks
/// when `TimedStop` and falling back to full-tick base axes cleanly.
fn apply_stop_plan(cmd: UserCmd, plan: StopPlan, initial: (f32, f32)) -> bool {
    match plan {
        StopPlan::TimedStop {
            start_when,
            stop_when,
            forward,
            left,
        } => {
            let steps = [(start_when, forward, left), (stop_when, 0.0, 0.0)];
            if cmd.timed_movement_trajectory(&steps, initial) {
                cmd.set_forward_move(0.0);
                cmd.set_side_move(0.0);
                cmd.sync_movement_buttons();
                return true;
            }
            cmd.set_forward_move(forward);
            cmd.set_side_move(left);
            cmd.sync_movement_buttons();
            true
        }
        StopPlan::FullTick { forward, left, .. } => {
            cmd.clear_button_events(IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT);
            cmd.clear_analog_movement_events();
            cmd.set_forward_move(forward);
            cmd.set_side_move(left);
            cmd.sync_movement_buttons();
            true
        }
    }
}

/// Dump `0x103c60` lines 691-934 -> `0x2d0840`: Edge Stop.
/// When approaching an edge on the ground (and not jumping or edge-jumping), brakes
/// using the exact `0x2d0840` subtick-timed counter-strafe.
fn run_edge_stop(cmd: UserCmd, enabled: bool, edgejump_on: bool, initial: (f32, f32)) -> bool {
    if !enabled || edgejump_on || !trace::available() {
        return false;
    }
    let Some(pawn) = live_pawn() else {
        return false;
    };
    let grounded = super::bhop::pre_original_grounded().unwrap_or_else(|| on_ground(pawn));
    if !grounded || (cmd.buttons() | cmd.base_buttons()) & IN_JUMP != 0 {
        return false;
    }
    let (Some(origin), Some(vel), Some(angles)) =
        (pawn.origin(), pawn.velocity(), cmd.view_angles())
    else {
        return false;
    };
    let speed = vel.x.hypot(vel.y);
    if speed < 1.0 {
        return false;
    }
    let Some(((mins, maxs), mask)) = edge_hull(pawn) else {
        return false;
    };
    let standable = standable_normal();
    let friction = read_cvar_f32("sv_friction", DEFAULT_FRICTION);
    let stop_speed = read_cvar_f32("sv_stopspeed", DEFAULT_STOP_SPEED);
    let accel = read_cvar_f32("sv_accelerate", DEFAULT_ACCELERATE);
    let at_edge = edge_check(pawn, origin, vel, 1.0, mins, maxs, mask, standable);
    let mut approaching = false;
    if !at_edge {
        let ticks_needed = (speed / (friction * speed.max(stop_speed) * TICK_INTERVAL))
            .ceil()
            .max(2.0) as i32;
        for tick in 2..=(ticks_needed + 2) {
            if edge_check(pawn, origin, vel, tick as f32, mins, maxs, mask, standable) {
                approaching = true;
                break;
            }
        }
    }
    if !at_edge && !approaching {
        return false;
    }
    let physics = strafe_physics(pawn);
    let wish_speed = AirBudget::live(pawn, physics.max_speed).next_speed(TICK_INTERVAL);
    let Some(plan) = quick_stop_plan(
        vel, angles.yaw, accel, friction, wish_speed, stop_speed, 0.0,
    ) else {
        return false;
    };
    apply_stop_plan(cmd, plan, initial)
}

/// Resolves `m_vecLadderNormal` from live schema without guessing offsets.
fn read_ladder_normal(pawn: Pawn) -> Option<Vec3> {
    if let Some(off) = crate::combat::weapon::field("C_BasePlayerPawn", "m_vecLadderNormal")
        .or_else(|| crate::combat::weapon::field("C_CSPlayerPawn", "m_vecLadderNormal"))
    {
        if let Some(n) = unsafe { yandere_core::memory::read::<Vec3>(pawn.address + off) } {
            if n.x.is_finite() && n.y.is_finite() && n.z.is_finite() && n.x.hypot(n.y) > 0.1 {
                return Some(n);
            }
        }
    }
    let services =
        unsafe { yandere_core::memory::read_ptr(pawn.address + PAWN_MOVEMENT_SERVICES) }?;
    let off = crate::combat::weapon::field("CPlayer_MovementServices", "m_vecLadderNormal")
        .or_else(|| {
            crate::combat::weapon::field("CCSPlayer_MovementServices", "m_vecLadderNormal")
        })?;
    unsafe { yandere_core::memory::read::<Vec3>(services + off) }
        .filter(|n| n.x.is_finite() && n.y.is_finite() && n.z.is_finite() && n.x.hypot(n.y) > 0.1)
}

/// Dump `0x2cff40`: Fast Ladder. Uses `m_vecLadderNormal` when available from live schema,
/// falling back to view-relative 90-deg diagonal climb otherwise.
fn run_fast_ladder(cmd: UserCmd, enabled: bool) -> bool {
    if !enabled {
        return false;
    }
    let Some(pawn) = (unsafe { Pawn::local() }) else {
        return false;
    };
    if !pawn.alive() || pawn.move_type() != Some(MOVETYPE_LADDER) {
        return false;
    }
    let fwd = cmd.forward_move();
    let side = cmd.side_move();
    if fwd == 0.0 && side == 0.0 {
        return false;
    }
    let Some(view) = crate::misc::camera::real_view()
        .map(|(_, a)| a)
        .or_else(|| cmd.view_angles())
    else {
        return false;
    };
    let sol = read_ladder_normal(pawn)
        .and_then(|normal| fast_ladder_solve(view, fwd, side, normal))
        .unwrap_or_else(|| {
            let going_up = if fwd.abs() > 0.01 {
                fwd > 0.0
            } else {
                view.pitch < 0.0
            };
            let mut yaw = view.yaw + if going_up { -90.0 } else { 90.0 };
            while yaw > 180.0 {
                yaw -= 360.0;
            }
            while yaw < -180.0 {
                yaw += 360.0;
            }
            FastLadderSolution {
                pitch: 89.0,
                yaw,
                forward: -1.0,
                left: if going_up { 1.0 } else { -1.0 },
            }
        });

    cmd.clear_analog_movement_events();
    cmd.set_forward_move(sol.forward);
    cmd.set_side_move(sol.left);
    cmd.clear_button_events(IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT);
    cmd.set_button(IN_FORWARD, sol.forward > 0.0);
    cmd.set_button(IN_BACK, sol.forward < 0.0);
    cmd.set_button(IN_MOVELEFT, sol.left > 0.0);
    cmd.set_button(IN_MOVERIGHT, sol.left < 0.0);
    cmd.mark_base_movement_owner();
    crate::misc::camera::request_silent_view();
    let _ = cmd.write_base_view_angles_only(QAngle::new(sol.pitch, sol.yaw, 0.0));
    true
}

/// Dump `0x2d1490` (`autoStopFull` / subtick-accurate Slow Walk):
/// caps ground velocity to `max_speed * speed.clamp(0.10, 0.80)` using 1/64-quantized
/// subtick counter-strafe transitions instead of naive axis scaling.
fn run_slow_walk(cmd: UserCmd, enabled: bool, speed: f32, initial: (f32, f32)) -> bool {
    if !enabled || !speed.is_finite() {
        return false;
    }
    let Some(pawn) = live_pawn() else {
        return false;
    };
    let grounded = super::bhop::pre_original_grounded().unwrap_or_else(|| on_ground(pawn));
    if !grounded || (cmd.buttons() | cmd.base_buttons()) & (IN_DUCK | IN_JUMP) != 0 {
        return false;
    }
    let (Some(vel), Some(angles)) = (pawn.velocity(), cmd.view_angles()) else {
        return false;
    };
    let physics = strafe_physics(pawn);
    let wish_speed = AirBudget::live(pawn, physics.max_speed).next_speed(TICK_INTERVAL);
    let target_speed = physics.max_speed * speed.clamp(0.10, 0.80) * 0.99;
    let accel = read_cvar_f32("sv_accelerate", DEFAULT_ACCELERATE);
    let friction = read_cvar_f32("sv_friction", DEFAULT_FRICTION);
    let stop_speed = read_cvar_f32("sv_stopspeed", DEFAULT_STOP_SPEED);
    let (raw_fwd, raw_left) = command_wish_axes(cmd.buttons());

    // Strip IN_SPEED so the engine uses full walk acceleration budget for precise subtick braking.
    cmd.clear_button_events(IN_SPEED);
    let _ = cmd.set_button(IN_SPEED, false);

    match slow_walk_plan(
        vel,
        raw_fwd,
        raw_left,
        angles.yaw,
        target_speed,
        accel,
        friction,
        wish_speed,
        stop_speed,
    ) {
        Some(SlowWalkPlan::TimedFlip {
            flip_when,
            accel_move,
            brake_move,
        }) => {
            let steps = [
                (0.0, accel_move.0, accel_move.1),
                (flip_when, brake_move.0, brake_move.1),
            ];
            if cmd.timed_movement_trajectory(&steps, initial) {
                cmd.set_forward_move(brake_move.0);
                cmd.set_side_move(brake_move.1);
                cmd.sync_movement_buttons();
                return true;
            }
            cmd.set_forward_move(brake_move.0);
            cmd.set_side_move(brake_move.1);
            cmd.sync_movement_buttons();
            true
        }
        Some(SlowWalkPlan::FullBrake { brake_move }) => {
            cmd.clear_button_events(IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT);
            cmd.clear_analog_movement_events();
            cmd.set_forward_move(brake_move.0);
            cmd.set_side_move(brake_move.1);
            cmd.sync_movement_buttons();
            true
        }
        None => {
            // Below target speed: cap analog magnitude smoothly so we don't overshoot.
            let limit = speed.clamp(0.10, 0.80);
            let fwd = cmd.forward_move();
            let side = cmd.side_move();
            let mag = fwd.hypot(side);
            if mag > limit && mag > 1e-4 {
                let factor = limit / mag;
                cmd.set_forward_move(fwd * factor);
                cmd.set_side_move(side * factor);
            }
            false
        }
    }
}

pub fn on_create_move(cmd: UserCmd, state: &GameState) -> bool {
    on_create_move_with_tick(cmd, state, None)
}

/// True when an exclusive movement controller owns this command (cancels `QuantizedStrafe`).
pub fn on_create_move_with_tick(
    cmd: UserCmd,
    state: &GameState,
    before: Option<MovementTick>,
) -> bool {
    if yandere_render::menu::is_menu_open() || !game_has_input_focus() {
        reset_bhop_cycle();
        yandere_core::state::set_movement_activity(false, false, false);
        return false;
    }
    let Some((allow_writes, bhop_cfg, autostrafe_cfg, extra)) = state.try_settings().map(|s| {
        (
            s.misc.allow_writes,
            s.misc.bhop,
            s.misc.autostrafe || s.misc.movement.strafe_assist,
            s.misc.movement.clone(),
        )
    }) else {
        return false;
    };
    if !allow_writes || !mutation::is_allowed() || cmd.base() == 0 {
        reset_bhop_cycle();
        yandere_core::state::set_movement_activity(false, false, false);
        return false;
    }

    let (bhop_on, edgejump_on, jumpbug_on, edge_guide, surf_guide, slow_walk_on) = {
        let mut binds = BINDS.lock();
        (
            binds.active(0, extra.bhop_bind, bhop_cfg),
            binds.active(1, extra.edgejump_bind, extra.edgejump),
            binds.active(2, extra.jumpbug_bind, extra.jumpbug),
            binds.active(3, extra.edge_guide_bind, extra.edgebug),
            binds.active(4, extra.surf_bind, extra.pixel_surf),
            binds.active(5, extra.slow_walk_bind, extra.slow_walk),
        )
    };
    let initial = before.and_then(|t| t.impulses()).unwrap_or((0.0, 0.0));

    // 1. Fast Ladder : exclusive while on ladder.
    if run_fast_ladder(cmd, extra.fast_ladder) {
        yandere_core::state::set_movement_activity(false, false, false);
        return true;
    }

    // 2. Pixel Surf: exclusive when locked to a surfable wall.
    if let Some(guard) = mutation::acquire() {
        if super::pixelsurf::on_create_move(cmd, surf_guide, extra.pixel_surf_silent, &guard) {
            yandere_core::state::set_movement_activity(false, false, true);
            return true;
        }
    }

    // 3. Edge Guide / Edgebug: exclusive when steering onto a ledge.
    if edge_guide {
        let previous = EDGE_KEY.load(Ordering::Relaxed);
        EDGE_KEY.store(-1, Ordering::Relaxed);
        if let Some(pawn) = live_pawn() {
            let camera = crate::misc::camera::real_view()
                .map(|(_, a)| a)
                .or_else(|| cmd.view_angles());
            if let (Some(origin), Some(vel), Some(camera), Some(physics)) = (
                pawn.origin(),
                pawn.velocity(),
                camera,
                super::forecast::Physics::live(),
            ) {
                if let Some(guide) = super::forecast::edge(
                    origin,
                    vel,
                    camera.yaw,
                    extra.edge_fov,
                    pawn.address,
                    physics,
                ) {
                    if let Some(key) = super::forecast::encode_world_direction(
                        guide.direction,
                        camera.yaw,
                        previous,
                    ) {
                        EDGE_KEY.store(key.index, Ordering::Relaxed);
                        let command = QAngle::new(camera.pitch, camera.yaw + key.yaw_delta, 0.0);
                        crate::misc::camera::request_silent_view();
                        if cmd.write_base_view_angles_only(command) {
                            cmd.clear_analog_movement_events();
                            cmd.set_forward_move(key.forward);
                            cmd.set_side_move(key.left);
                            cmd.clear_button_events(IN_DUCK);
                            cmd.set_button(IN_DUCK, guide.duck);
                            cmd.clear_button_events(IN_JUMP);
                            cmd.set_button(IN_JUMP, false);
                            yandere_core::state::set_movement_activity(false, true, false);
                            cmd.sync_movement_buttons();
                            cmd.mark_base_movement_owner();
                            return true;
                        }
                    }
                    let (f, l) = super::forecast::movement_for_world(guide.direction, camera.yaw);
                    cmd.set_forward_move(f);
                    cmd.set_side_move(l);
                    cmd.clear_button_events(IN_DUCK);
                    cmd.set_button(IN_DUCK, guide.duck);
                    cmd.clear_button_events(IN_JUMP);
                    cmd.set_button(IN_JUMP, false);
                    yandere_core::state::set_movement_activity(false, true, false);
                    cmd.clear_analog_movement_events();
                    cmd.sync_movement_buttons();
                    cmd.mark_base_movement_owner();
                    return true;
                }
            }
        }
    }

    // 4. Slow Walk : exclusive on ground when actively subtick-braking.
    if run_slow_walk(cmd, slow_walk_on, extra.slow_walk_speed, initial) {
        yandere_core::state::set_movement_activity(false, false, false);
        return true;
    }

    // 5. Edge Stop : exclusive on ground when braking before an edge.
    if run_edge_stop(cmd, extra.edgestop, extra.edgejump, initial) {
        yandere_core::state::set_movement_activity(false, false, false);
        return true;
    }

    // 6. Cooperative movement controllers :
    // bhop -> mini_jump -> edge_jump -> jumpbug. None of these cancel `QuantizedStrafe`
    // so post-AA 1/64-quantized autostrafe (0x2cdde0 / 0x2cd860) runs on the same tick.
    let _ = super::bhop::run(cmd, bhop_on, extra.prediction_bhop);
    let _ = run_mini_jump(cmd, extra.mini_jump);
    let _ = run_edge_jump(cmd, edgejump_on);
    let jumpbug_ready = jumpbug_on
        && (extra.jumpbug_bind.key != 0 || jump_input_held(cmd.buttons() | cmd.base_buttons()));
    let _ = super::jumpbug::run(cmd, jumpbug_ready);

    yandere_core::state::set_movement_activity(bhop_on || autostrafe_cfg, edge_guide, surf_guide);
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantize_and_ceil_match_dump_1_64_grid() {
        assert_eq!(quantize_1_64(0.0), 0.0);
        assert_eq!(quantize_1_64(0.5), 0.5);
        assert!((quantize_1_64(0.1) - 6.0 / 64.0).abs() < 1e-6);
        assert!((ceil_1_64(0.1) - 7.0 / 64.0).abs() < 1e-6);
        assert!((ceil_1_64(0.5) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn quick_stop_plan_emits_timed_release_when_within_budget_and_full_tick_above() {
        // Low speed (20 u/s -> 13.5 u/s after friction <= 21.48 u/s budget) -> timed release on 1/64 grid.
        let low =
            quick_stop_plan(Vec3::new(20.0, 0.0, 0.0), 0.0, 5.5, 5.2, 250.0, 80.0, 0.0).unwrap();
        match low {
            StopPlan::TimedStop {
                start_when,
                stop_when,
                forward,
                left,
            } => {
                assert_eq!(start_when, 0.0);
                assert!(stop_when > 0.0 && stop_when <= 1.0);
                assert!((forward + 1.0).abs() < 1e-4 && left.abs() < 1e-4);
            }
            _ => panic!("expected TimedStop"),
        }

        // High speed (250 u/s) -> full tick counter-strafe.
        let high =
            quick_stop_plan(Vec3::new(250.0, 0.0, 0.0), 0.0, 5.5, 5.2, 250.0, 80.0, 0.0).unwrap();
        assert!(matches!(high, StopPlan::FullTick { .. }));
    }

    #[test]
    fn slow_walk_plan_finds_subtick_flip_near_target_speed() {
        // Moving at 85 u/s with target 84 u/s and holding W -> subtick flip < 1.0 u/s error.
        let plan = slow_walk_plan(
            Vec3::new(85.0, 0.0, 0.0),
            1.0,
            0.0,
            0.0,
            84.0,
            5.5,
            5.2,
            250.0,
            80.0,
        )
        .unwrap();
        match plan {
            SlowWalkPlan::TimedFlip {
                flip_when,
                accel_move,
                brake_move,
            } => {
                assert!(flip_when > 0.0 && flip_when < 1.0);
                assert!((accel_move.0 - 1.0).abs() < 1e-4);
                assert!((brake_move.0 + 1.0).abs() < 1e-4);
            }
            _ => panic!("expected TimedFlip near target speed"),
        }
    }

    #[test]
    fn fast_ladder_solves_diagonal_climb_from_ladder_normal() {
        let sol = fast_ladder_solve(
            QAngle::new(-45.0, 0.0, 0.0),
            1.0,
            0.0,
            Vec3::new(-1.0, 0.0, 0.0),
        )
        .unwrap();
        assert_eq!(sol.pitch, 89.0);
        assert_eq!(sol.forward, -1.0);
        assert_eq!(sol.left, 1.0);
    }

    #[test]
    fn timed_strafe_substeps_quantizes_timestamps_and_supports_post_event_start() {
        let physics = super::super::forecast::Physics::default();
        let steps = timed_strafe_substeps(
            Vec3::new(250.0, 0.0, 0.0),
            0.0,
            (1.0, 0.0),
            physics,
            0.0,
            AirBudget::unmodified(physics.max_speed),
            1.0,
            TURN_SPEED_PERCENT,
            0.5,
            16,
        );
        assert!(!steps.is_empty() && steps.len() <= 16);
        assert!((steps[0].0 - 0.5).abs() < 1e-6);
        for w in steps.windows(2) {
            assert!(w[1].0 > w[0].0);
            // Every timestamp is on the 1/64 grid.
            assert!(((w[0].0 * 64.0).round() - w[0].0 * 64.0).abs() < 1e-4);
        }
    }

    #[test]
    fn assist_uses_command_keys_and_auto_can_follow_view_without_keys() {
        assert!(!wants_air_strafe(false, false, IN_FORWARD));
        assert!(!wants_air_strafe(false, true, 0));
        assert!(!wants_air_strafe(false, true, IN_FORWARD));
        assert!(wants_air_strafe(true, false, 0));
        assert!(!wants_air_strafe(true, true, 0));
        for key in [IN_FORWARD, IN_BACK, IN_MOVELEFT, IN_MOVERIGHT] {
            assert!(wants_air_strafe(true, true, key));
        }
        assert_eq!(command_wish_axes(IN_BACK | IN_MOVELEFT), (-1.0, 1.0));
        assert_eq!(
            command_wish_axes(IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT),
            (0.0, 0.0)
        );
        assert!(!wants_air_strafe(true, true, IN_FORWARD | IN_BACK));
    }

    #[test]
    fn small_mouse_turn_is_not_overridden_by_alternating_strafe_side() {
        let direction = compute_air_strafe_dir(
            Vec3::new(250.0, 0.0, 0.0),
            0.5,
            1.0,
            0.0,
            30.0,
            1.5,
            TURN_SPEED_PERCENT,
        );
        assert!(direction.y > 0.0);
        let direction = compute_air_strafe_dir(
            Vec3::new(250.0, 0.0, 0.0),
            -0.5,
            1.0,
            0.0,
            30.0,
            1.5,
            TURN_SPEED_PERCENT,
        );
        assert!(direction.y < 0.0);
    }

    #[test]
    fn strafe_uses_current_landing_and_takeoff_instead_of_previous_tick() {
        let before = MovementTick {
            pawn: 0x1000,
            grounded: false,
            velocity: Vec3::new(300.0, 0.0, -200.0),
            impulses: Some((0.0, 1.0)),
        };
        let landed = MovementTick {
            grounded: true,
            velocity: Vec3::new(280.0, 0.0, 0.0),
            impulses: Some((1.0, 0.0)),
            ..before
        };
        let selected = strafe_tick(before.pawn, Some(landed), Some(before)).unwrap();
        assert!(selected.grounded);
        assert_eq!(selected.velocity.x, 280.0);
        assert_eq!(selected.impulses, Some((1.0, 0.0)));

        let takeoff = MovementTick {
            grounded: false,
            velocity: Vec3::new(280.0, 0.0, 300.0),
            ..landed
        };
        let selected = strafe_tick(before.pawn, Some(takeoff), Some(landed)).unwrap();
        assert!(!selected.grounded);
        assert_eq!(selected.velocity.z, 300.0);
        assert!(strafe_tick(0x2000, Some(takeoff), Some(landed)).is_none());
    }

    #[test]
    fn subtick_trajectory_recomputes_each_step_and_preserves_world_motion_under_aa() {
        let physics = super::super::forecast::Physics {
            gravity: 800.0,
            air_accelerate: 12.0,
            wish_cap: 30.0,
            max_speed: 250.0,
        };
        for raw in [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)] {
            let initial = Vec3::new(250.0, 0.0, 180.0);
            let reference = strafe_substeps(initial, 0.0, raw, physics, 0.0);
            assert_eq!(reference.len(), STRAFE_SUBSTEPS);
            assert!(reference
                .windows(2)
                .any(|p| (p[0].0 - p[1].0).abs() > 0.0001));
            for yaw in [-180.0f32, -37.0, 0.0, 92.0, 180.0] {
                let steps = strafe_substeps(initial, 0.0, raw, physics, yaw);
                let mut velocity = initial;
                let (s, c) = yaw.to_radians().sin_cos();
                for (i, (forward, left)) in steps.into_iter().enumerate() {
                    let dir = Vec3::new(c * forward - s * left, s * forward + c * left, 0.0);
                    assert!((dir.x - reference[i].0).abs() < 0.0001);
                    assert!((dir.y - reference[i].1).abs() < 0.0001);
                    let speed = velocity.x.hypot(velocity.y);
                    let add = physics.wish_cap - velocity.x * dir.x - velocity.y * dir.y;
                    let accel = (physics.air_accelerate * physics.max_speed * TICK_INTERVAL
                        / STRAFE_SUBSTEPS as f32)
                        .min(add.max(0.0));
                    velocity.x += dir.x * accel;
                    velocity.y += dir.y * accel;
                    assert!(velocity.x.hypot(velocity.y) >= speed);
                    assert_eq!(velocity.z, initial.z);
                }
            }
        }
    }

    #[test]
    fn high_server_acceleration_and_speed_keep_finite_world_space_strafe() {
        for max_speed in [250.0, 1_000.0, 10_000.0, 100_000.0] {
            for air_accelerate in [12.0, 1_000.0, 10_000.0, 100_000.0] {
                let physics = super::super::forecast::Physics {
                    gravity: 800.0,
                    air_accelerate,
                    wish_cap: 30.0,
                    max_speed,
                };
                for speed in [10.0, 250.0, 10_000.0, 100_000.0] {
                    let initial = Vec3::new(speed, 0.0, -200.0);
                    let reference = strafe_substeps(initial, 0.5, (1.0, 0.0), physics, 0.0);
                    for yaw in [-179.0f32, -37.0, 92.0, 180.0] {
                        let steps = strafe_substeps(initial, 0.5, (1.0, 0.0), physics, yaw);
                        let (sin, cos) = yaw.to_radians().sin_cos();
                        for (step, expected) in steps.iter().zip(reference) {
                            assert!(step.0.is_finite() && step.1.is_finite());
                            assert!(step.0.abs() <= 1.0001 && step.1.abs() <= 1.0001);
                            let world = (cos * step.0 - sin * step.1, sin * step.0 + cos * step.1);
                            assert!((world.0 - expected.0).abs() < 0.0001);
                            assert!((world.1 - expected.1).abs() < 0.0001);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn omnidirectional_strafe_steers_toward_wish_direction() {
        let dir = compute_air_strafe_dir(
            Vec3::new(250.0, 0.0, 0.0),
            0.0,
            0.0,
            1.0,
            30.0,
            5.859375,
            TURN_SPEED_PERCENT,
        );
        assert!(dir.x > 0.05 && dir.x < 0.25 && dir.y > 0.95);
        assert!(30.0 - 250.0 * dir.x > 5.8);
    }

    #[test]
    fn acceleration_and_turn_boost_preserve_defaults_and_scale_the_strafe() {
        use super::super::forecast::Physics;
        let physics = Physics {
            gravity: 800.0,
            air_accelerate: 12.0,
            wish_cap: 30.0,
            max_speed: 250.0,
        };
        let initial = Vec3::new(250.0, 0.0, 0.0);
        let reference = strafe_substeps(initial, 0.0, (0.0, 1.0), physics, 0.0);
        assert_eq!(acceleration_scale(1.0), 1.0);
        assert_eq!(turn_percent_for(1.0), TURN_SPEED_PERCENT);
        let default = strafe_substeps_with_budget(
            initial,
            0.0,
            (0.0, 1.0),
            physics,
            0.0,
            AirBudget::unmodified(physics.max_speed),
            acceleration_scale(1.0),
            turn_percent_for(1.0),
        );
        assert_eq!(default, reference);
        let boosted = strafe_substeps_with_budget(
            initial,
            0.0,
            (0.0, 1.0),
            physics,
            0.0,
            AirBudget::unmodified(physics.max_speed),
            acceleration_scale(3.0),
            turn_percent_for(1.0),
        );
        assert_ne!(boosted, reference);
        assert_eq!(turn_percent_for(2.0), 0.0);
        assert_eq!(turn_percent_for(0.0), TURN_SPEED_PERCENT);
        assert_eq!(turn_percent_for(f32::NAN), TURN_SPEED_PERCENT);
        assert_eq!(acceleration_scale(f32::NAN), 1.0);
        assert_eq!(acceleration_scale(100.0), ACCELERATION_MAX);
    }

    #[test]
    fn toggle_bind_flips_only_on_rising_edge() {
        let mut binds = BindTracker::default();
        let cfg = MovementBind { key: 0, mode: 2 };
        assert!(binds.active(0, cfg, true));
        assert!(!binds.active(0, cfg, false));
    }

    #[test]
    fn air_budget_scales_stamina_and_duck() {
        let mut budget = AirBudget {
            speed: 250.0,
            stamina: 50.0,
            duck_amount: 1.0,
            ducking: true,
            recovery: 100.0,
        };
        assert!((budget.next_speed(0.25) - 21.25).abs() < 0.0001);
        assert_eq!(budget.stamina, 25.0);
        assert!((budget.next_speed(0.25) - 47.8125).abs() < 0.0001);
        assert_eq!(budget.stamina, 0.0);
        assert!((budget.next_speed(0.25) - 85.0).abs() < 0.0001);
        let mut exhausted = AirBudget {
            stamina: 150.0,
            ..AirBudget::unmodified(250.0)
        };
        assert_eq!(exhausted.next_speed(1.0 / 64.0), 0.0);
    }

    #[test]
    fn air_budget_subdivision_does_not_multiply_recovery() {
        let mut budget = AirBudget {
            stamina: 25.0,
            recovery: 64.0,
            ..AirBudget::unmodified(250.0)
        };
        for _ in 0..32 {
            budget.next_speed(1.0 / 64.0 / 32.0);
        }
        assert!((budget.stamina - 24.0).abs() < 0.00001);
    }

    #[test]
    fn strafe_direction_uses_acceleration_budget_and_turn_direction() {
        for wanted in [-0.5_f32, 0.5] {
            let wish =
                strafe_direction(Vec3::new(250.0, 0.0, 0.0), wanted, 30.0, 1.5, 100.0).unwrap();
            assert!((wish.x * 250.0 - 28.5).abs() < 0.001);
            assert_eq!(wish.y.signum(), wanted.signum());
            assert!((wish.length_sqr() - 1.0).abs() < 0.00001);
        }
        let v = Vec3::new(250.0, 0.0, 0.0);
        assert!(strafe_direction(v, f32::NAN, 30.0, 1.5, 100.0).is_none());
        let stopped = strafe_direction(Vec3::default(), 90.0, 30.0, 1.5, 100.0).unwrap();
        assert!(stopped.x.abs() < 0.00001 && stopped.y > 0.999);
    }

    #[test]
    fn avoid_collisions_is_inert_without_a_probe() {
        let yaw = avoid_collisions(
            137.0,
            Vec3::default(),
            Vec3::new(200.0, 0.0, 0.0),
            false,
            800.0,
            Pawn::new(0),
        );
        assert_eq!(yaw, 137.0);
    }

    #[test]
    fn timed_strafe_does_not_oscillate_or_brake_under_max_sliders() {
        let physics = super::super::forecast::Physics::default();
        // Straight flight: every substep within one tick stays on the same side (no ±170° flip)
        // and real Source 2 air acceleration strictly gains speed over the tick.
        let straight = timed_strafe_substeps(
            Vec3::new(260.0, 0.0, 0.0),
            0.0,
            (1.0, 0.0),
            physics,
            0.0,
            AirBudget::unmodified(260.0),
            3.0,
            0.0,
            0.0,
            27,
        );
        assert!(straight.len() >= 16);
        let first_side = straight[0].2.signum();
        let mut vel = Vec3::new(260.0, 0.0, 0.0);
        for i in 0..straight.len() {
            let (t0, fwd, left) = straight[i];
            let t1 = straight.get(i + 1).map_or(1.0, |s| s.0);
            assert_eq!(left.signum(), first_side);
            let dir = Vec3::new(fwd, left, 0.0).normalized();
            assert!(
                vel.x * dir.x + vel.y * dir.y >= -1e-3,
                "substep {i} must not brake against current velocity"
            );
            let dt = (t1 - t0) * TICK_INTERVAL;
            let add = physics.wish_cap - (vel.x * dir.x + vel.y * dir.y);
            if add > 0.0 {
                let gain = (physics.air_accelerate * 260.0 * dt).min(add);
                vel.x += dir.x * gain;
                vel.y += dir.y * gain;
            }
        }
        assert!(
            vel.x.hypot(vel.y) > 263.0,
            "expected >3 u/s gain over 1 tick, got {}",
            vel.x.hypot(vel.y)
        );
        // Sharp turn with turn_percent = 0.0 (turn_boost = 2.0): never points behind velocity.
        let wish = strafe_direction(Vec3::new(260.0, 0.0, 0.0), 60.0, 30.0, 1.8, 0.0).unwrap();
        assert!(wish.x >= -1e-4, "must not brake on sharp turn: {wish:?}");
        assert!(wish.y > 0.99);
    }

    #[test]
    fn timed_strafe_honours_live_acceleration_setting() {
        let physics = super::super::forecast::Physics::default();
        let build = |accel_scale| {
            timed_strafe_substeps(
                Vec3::new(250.0, 0.0, 0.0),
                45.0,
                (1.0, 0.0),
                physics,
                45.0,
                AirBudget::unmodified(250.0),
                accel_scale,
                TURN_SPEED_PERCENT,
                0.0,
                16,
            )
        };
        let soft = build(ACCELERATION_MIN);
        let normal = build(1.0);
        let strong = build(ACCELERATION_MAX);
        assert_eq!(soft.len(), normal.len());
        assert_eq!(normal.len(), strong.len());
        assert_ne!(soft, normal);
        assert_ne!(normal, strong);
        assert!(soft.iter().chain(&normal).chain(&strong).all(|step| {
            step.0.is_finite()
                && step.1.is_finite()
                && step.2.is_finite()
                && step.1.abs() <= 1.001
                && step.2.abs() <= 1.001
        }));
    }

    #[test]
    fn pedal_tracker_resolves_overlapping_ws_and_ad_with_last_input_priority() {
        let mut pedals = PedalTracker::default();
        assert_eq!(pedals.resolve(IN_FORWARD, true), (1.0, 0.0));
        // Pressing S while W is still held -> S wins (-1.0) instead of cancelling to 0.0.
        assert_eq!(pedals.resolve(IN_FORWARD | IN_BACK, true), (-1.0, 0.0));
        // Releasing S while W is still held -> W immediately resumes (+1.0).
        assert_eq!(pedals.resolve(IN_FORWARD, true), (1.0, 0.0));
        // Same for A -> A+D -> D wins (-1.0).
        assert_eq!(pedals.resolve(IN_MOVELEFT, true), (0.0, 1.0));
        assert_eq!(
            pedals.resolve(IN_MOVELEFT | IN_MOVERIGHT, true),
            (0.0, -1.0)
        );
        // With last_input_priority disabled, opposing keys cancel.
        assert_eq!(pedals.resolve(IN_FORWARD | IN_BACK, false), (0.0, 0.0));
    }
}
