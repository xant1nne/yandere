// Movement subsystem controllers:
// - Orchestrator order (0x103c60): Fast Ladder (0x2cff40) -> Pixel Surf / Edge Guide ->
//   Slow Walk (0x2d1490) -> Quick/Edge Stop (0x2d0840 / 0x2d0e80) -> Bhop / Mini Jump /
//   Predictive Edge Jump / Subtick Jumpbug (0x2d21f0) -> Post-AA 1/64-quantized Autostrafe
//   (0x2cd420, 0x2cd4c0, 0x2cd860, 0x2cdde0) & Movement Fix.
// All command writes run under MutationGuard from `combat::cmd::on_create_move`.
use super::forecast::STRAFE_SUBSTEPS;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering};
use yandere_config::offsets::{MOVEMENT_LAST_IMPULSES, PAWN_MOVEMENT_SERVICES};
use yandere_config::settings::MovementBind;
use yandere_core::{
    math::{QAngle, Vec3},
    mutation,
    pawn::Pawn,
    state::GameState,
    trace,
    usercmd::{
        UserCmd, FL_ONGROUND, IN_ATTACK, IN_BACK, IN_DUCK, IN_FORWARD, IN_JUMP, IN_MOVELEFT,
        IN_MOVERIGHT, IN_SPEED,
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
static EDGE_TICKS: AtomicU64 = AtomicU64::new(0);
static EDGE_FRESH: AtomicU64 = AtomicU64::new(0);
static EDGE_HELD: AtomicU64 = AtomicU64::new(0);
static EDGE_FALLBACK: AtomicU64 = AtomicU64::new(0);
static EDGE_WRITES: AtomicU64 = AtomicU64::new(0);
static EDGE_GROUNDED: AtomicU64 = AtomicU64::new(0);
static EDGE_NO_STATE: AtomicU64 = AtomicU64::new(0);
static EDGE_DUCK_TIMED: AtomicU64 = AtomicU64::new(0);
static EDGE_DUCK_FALLBACK: AtomicU64 = AtomicU64::new(0);

/// Keeps edgebug in exclusive control while the incremental edge scan misses
/// one or two frames. A fresh scan replaces the lock; grounded/dead states clear it.
#[derive(Clone, Copy)]
struct EdgeGuideLock {
    direction: Vec3,
    duck: bool,
    misses: u8,
}

static EDGE_GUIDE_LOCK: Mutex<Option<EdgeGuideLock>> = Mutex::new(None);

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
const MAX_EDGE_LOOKAHEAD_TICKS: u32 = 32;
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
    let friction = unsafe {
        yandere_core::memory::read_ptr(pawn.address + PAWN_MOVEMENT_SERVICES).and_then(|services| {
            let offset = crate::combat::weapon::field(
                "CPlayer_MovementServices_Humanoid",
                "m_flSurfaceFriction",
            )?;
            yandere_core::memory::read::<f32>(services + offset)
        })
    };
    if let Some(friction) = friction.filter(|v| v.is_finite() && (0.0..=10.0).contains(v)) {
        physics.air_accelerate *= friction;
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

    fn current_speed(&self) -> f32 {
        let factor = (1.0 - self.stamina / STAMINA_SCALE).max(0.0);
        let mut speed = self.speed * factor * factor;
        if self.ducking {
            speed *= 1.0 - DUCK_SPEED_REDUCTION * self.duck_amount;
        }
        speed
    }

    pub fn next_speed(&mut self, dt: f32) -> f32 {
        let speed = self.current_speed();
        self.stamina = (self.stamina - dt * self.recovery).max(0.0);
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
    // Dump `2cd4c0.c`: blend between max-speed-gain angle (`gain >= 0`) and
    // zero-loss max-turn angle (`turn <= 0`) so A/D/S directional changes carve
    // sharply without losing air speed.
    let gain = asin_or_zero((wish_cap - acceleration).max(0.0) / speed);
    let turn = asin_or_zero(-acceleration.min(2.0 * wish_cap) / (2.0 * speed));
    let window = 2.0 * gain.abs().max(turn.abs());
    let mut ideal = gain;
    if window < delta.abs() {
        let blend = turn_percent.clamp(0.0, 100.0) / 100.0;
        ideal = (gain - turn) * blend + turn;
    }
    let side = locked_side.unwrap_or_else(|| {
        if delta.abs() <= REVERSE_WINDOW_DEG && delta <= window && (delta <= 0.0 || delta < -window)
        {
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
    digital: bool,
    grounded: bool,
) -> bool {
    if native.is_none()
        || cmd.capture_native_movement() != native
        || yandere_core::math::angle_diff(wire_yaw, old_yaw).abs() < 0.001
        || (cmd.forward_move().abs() < 1e-4 && cmd.side_move().abs() < 1e-4)
    {
        return false;
    }
    let Some((forward, side)) = yandere_core::math::correct_movement(
        cmd.forward_move(),
        cmd.side_move(),
        old_yaw,
        wire_yaw,
    ) else {
        return false;
    };
    let (f, s) = if digital {
        super::forecast::quantized_movement(forward, side)
    } else {
        let limit = forward.abs().max(side.abs()).max(1.0);
        (forward / limit, side / limit)
    };
    if let Some(initial) = initial {
        if cmd.movement_trajectory(&[(f, s)], initial) {
            cmd.set_forward_move(f);
            cmd.set_side_move(s);
            if grounded {
                cmd.sync_movement_buttons();
            }
            return true;
        }
    }
    if grounded {
        cmd.clear_button_events(IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT);
    }
    cmd.clear_analog_movement_events();
    cmd.set_forward_move(f);
    cmd.set_side_move(s);
    if grounded {
        cmd.sync_movement_buttons();
    }
    true
}

static STRAFE_ANALOG: AtomicU64 = AtomicU64::new(0);
static STRAFE_DIGITAL_EDGES: AtomicU64 = AtomicU64::new(0);
static STRAFE_FALLBACKS: AtomicU64 = AtomicU64::new(0);
static STRAFE_GROUND_GUARDS: AtomicU64 = AtomicU64::new(0);
static STRAFE_LANDING_GUARDS: AtomicU64 = AtomicU64::new(0);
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
    let wanted = yandere_core::state().try_settings().is_some_and(|s| {
        s.misc.movement.pixel_surf || s.misc.movement.edgebug || s.misc.movement.fast_ladder
    });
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
    let (autostrafe_on, assist, fix, surf_bind, edge_bind, edgebug_on, ladder) =
        yandere_core::state()
            .try_settings()
            .map(|s| {
                (
                    s.misc.autostrafe,
                    s.misc.movement.strafe_assist,
                    s.misc.movement.movement_fix,
                    s.misc.movement.surf_bind,
                    s.misc.movement.edge_guide_bind,
                    s.misc.movement.edgebug,
                    s.misc.movement.fast_ladder,
                )
            })
            .unwrap_or_default();
    format!(
        "autostrafe={autostrafe_on} strafe_assist={assist} movement_fix={fix} surf_bind={surf_bind:?} edge_bind={edge_bind:?} edgebug={edgebug_on} fast_ladder={ladder} mutation={} focus={} menu={} prestate_source=networked strafe_analog={} digital_edges={} fallbacks={} ground_guards={} landing_guards={} fix={} quantize={:?} subtick_view={:?} sv_gravity={:?} sv_maxspeed={:?} sv_airaccelerate={:?} sv_air_max_wishspeed={:?} strafe_maxspeed={} edge=[ticks:{} fresh:{} held:{} fallback:{} writes:{} grounded:{} no_state:{} duck_timed:{} duck_fallback:{}] {} | legacy_native_{} | {} {} {} | {}",
        mutation::is_allowed(),
        game_has_input_focus(),
        yandere_render::menu::is_menu_open(),
        STRAFE_ANALOG.swap(0, Ordering::Relaxed),
        STRAFE_DIGITAL_EDGES.swap(0, Ordering::Relaxed),
        STRAFE_FALLBACKS.swap(0, Ordering::Relaxed),
        STRAFE_GROUND_GUARDS.swap(0, Ordering::Relaxed),
        STRAFE_LANDING_GUARDS.swap(0, Ordering::Relaxed),
        STRAFE_FIX.swap(0, Ordering::Relaxed),
        crate::cvar::read_command_number("sv_quantize_movement_input"),
        crate::cvar::read_command_number("sv_subtick_movement_view_angles"),
        crate::cvar::read_command_number("sv_gravity"),
        crate::cvar::read_command_number("sv_maxspeed"),
        crate::cvar::read_command_number("sv_airaccelerate"),
        crate::cvar::read_command_number("sv_air_max_wishspeed"),
        f32::from_bits(STRAFE_MAX_SPEED.load(Ordering::Relaxed)),
        EDGE_TICKS.swap(0, Ordering::Relaxed),
        EDGE_FRESH.swap(0, Ordering::Relaxed),
        EDGE_HELD.swap(0, Ordering::Relaxed),
        EDGE_FALLBACK.swap(0, Ordering::Relaxed),
        EDGE_WRITES.swap(0, Ordering::Relaxed),
        EDGE_GROUNDED.swap(0, Ordering::Relaxed),
        EDGE_NO_STATE.swap(0, Ordering::Relaxed),
        EDGE_DUCK_TIMED.swap(0, Ordering::Relaxed),
        EDGE_DUCK_FALLBACK.swap(0, Ordering::Relaxed),
        impulse_probe(),
        yandere_core::prediction::diagnostics(),
        super::bhop::diagnostics(),
        crate::combat::autostop::diagnostics(),
        super::pixelsurf::diagnostics(),
        {
            let input = yandere_core::input_system::input();
            let (writes, fails) = input.mirror_stats();
            let counts = input.publication_counters();
            let mut text = format!("csgo_input_mirror=[wrote:{writes} fail:{fails}] analog_publish=[");
            let mut first = true;
            for (index, count) in counts.iter().enumerate() {
                if *count == 0 {
                    continue;
                }
                let Some(outcome) =
                    yandere_core::usercmd::PublishOutcome::from_index(index as u8)
                else {
                    continue;
                };
                if !first {
                    text.push(' ');
                }
                first = false;
                text.push_str(&format!("{}:{}", outcome.label(), count));
            }
            text.push(']');
            text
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
const WALLBANG_MAX_SUBTICKS: usize = 16;
const WALLBANG_MIN_STRAFE_SPEED: f32 = 5.0;
const WALLBANG_TARGET_DEADBAND_DEG: f32 = 2.0;

fn ref_ideal_angle(
    speed: f32,
    dt: f32,
    wishspeed: f32,
    air_accel: f32,
    air_max_wishspeed: f32,
) -> f32 {
    if speed < 1.0 {
        return 15.0;
    }
    let accel_speed = wishspeed * air_accel * dt;
    let cos_theta = if accel_speed >= air_max_wishspeed {
        air_max_wishspeed / (2.0 * speed)
    } else {
        (air_max_wishspeed - accel_speed) / speed
    }
    .clamp(-1.0, 1.0);
    cos_theta.acos().to_degrees().max(1.0)
}

#[allow(clippy::too_many_arguments)]
fn ref_air_strafer(
    vel_x: f32,
    vel_y: f32,
    target_yaw: f32,
    dt: f32,
    side_switch: bool,
    wishspeed: f32,
    air_accel: f32,
    air_max_wishspeed: f32,
) -> f32 {
    let speed = vel_x.hypot(vel_y);
    let theta = ref_ideal_angle(speed, dt, wishspeed, air_accel, air_max_wishspeed);
    if speed < 15.0 {
        return target_yaw;
    }
    let vel_angle = vel_y.atan2(vel_x).to_degrees();
    let delta = yandere_core::math::angle_diff(target_yaw, vel_angle);
    if delta.abs() > WALLBANG_TARGET_DEADBAND_DEG {
        return yandere_core::math::normalize_angle(vel_angle + theta.copysign(delta));
    }
    if side_switch {
        yandere_core::math::normalize_angle(vel_angle + theta)
    } else {
        yandere_core::math::normalize_angle(vel_angle - theta)
    }
}

#[allow(clippy::too_many_arguments)]
fn ref_air_accel_sim(
    vel_x: &mut f32,
    vel_y: &mut f32,
    wishdir_yaw: f32,
    frame_time: f32,
    friction: f32,
    wishspeed: f32,
    air_accel: f32,
    air_max_wishspeed: f32,
) {
    let (wish_dir_y, wish_dir_x) = wishdir_yaw.to_radians().sin_cos();
    let capped = wishspeed.min(air_max_wishspeed);
    let dot = *vel_x * wish_dir_x + *vel_y * wish_dir_y;
    let add_speed = capped - dot;
    if add_speed <= 0.0 {
        return;
    }
    let accel_speed = wishspeed * air_accel * friction * frame_time;
    let step = accel_speed.min(add_speed);
    *vel_x += wish_dir_x * step;
    *vel_y += wish_dir_y * step;
}

/// Exact 8-way digital air-strafe solver for `sv_quantize_movement_input = 1`.
/// Evaluates every quantized key in `wire_yaw` through Source 2 `AirAccelerate`,
/// strictly rejects any key that would brake (`speed_next < speed`), and picks
/// the best non-braking key aligned with `target_yaw` (or `(0, 0)` if none).
fn quantized_non_braking_strafe(
    velocity: Vec3,
    target_yaw: f32,
    wire_yaw: f32,
    physics: super::forecast::Physics,
) -> (f32, f32) {
    const KEYS: [(f32, f32); 8] = [
        (1.0, 0.0),
        (1.0, 1.0),
        (0.0, 1.0),
        (-1.0, 1.0),
        (-1.0, 0.0),
        (-1.0, -1.0),
        (0.0, -1.0),
        (1.0, -1.0),
    ];
    let speed = velocity.x.hypot(velocity.y);
    let (ty_sin, ty_cos) = target_yaw.to_radians().sin_cos();
    let (wy_sin, wy_cos) = wire_yaw.to_radians().sin_cos();
    let max_gain = physics.air_accelerate * physics.max_speed * TICK_INTERVAL;
    let wish_cap = physics.wish_cap.min(physics.max_speed);

    if !speed.is_finite() || speed < WALLBANG_MIN_STRAFE_SPEED {
        let dir = Vec3::new(ty_cos, ty_sin, 0.0);
        let (f, l) = super::forecast::movement_for_world(dir, wire_yaw);
        return super::forecast::quantized_movement(f, l);
    }

    let mut best_gain_key: Option<((f32, f32), f32)> = None;
    let mut best_coast_key: Option<((f32, f32), f32)> = None;

    for &(kf, kl) in &KEYS {
        let klen = kf.hypot(kl);
        let nf = kf / klen;
        let nl = kl / klen;
        let wx = nf * wy_cos - nl * wy_sin;
        let wy = nf * wy_sin + nl * wy_cos;
        let dot = velocity.x * wx + velocity.y * wy;
        let add = (wish_cap - dot).max(0.0);
        let gain = max_gain.min(add);
        let nx = velocity.x + wx * gain;
        let ny = velocity.y + wy * gain;
        let next_speed = nx.hypot(ny);

        // Hard invariant: never pick a key that brakes against current velocity.
        if next_speed + 0.01 < speed {
            continue;
        }
        let align = nx * ty_cos + ny * ty_sin;
        if next_speed > speed + 0.01 {
            // Reward both real speed gain and steering toward target_yaw.
            let score = align + (next_speed - speed) * 4.0;
            if best_gain_key.is_none_or(|(_, best)| score > best) {
                best_gain_key = Some(((kf, kl), score));
            }
        } else {
            // Zero-loss coasting: prefer the key closest to desired heading.
            let dir_align = wx * ty_cos + wy * ty_sin;
            if best_coast_key.is_none_or(|(_, best)| dir_align > best) {
                best_coast_key = Some(((kf, kl), dir_align));
            }
        }
    }

    best_gain_key
        .or(best_coast_key)
        .map_or((0.0, 0.0), |(key, _)| key)
}

/// 16-substep air-strafe solver (`wallbang-main/test_strafer.cpp` math):
/// emits `count` optimal analog movement subticks in `wire_yaw` space starting
/// directly at `when = 0.0` (no wasted anchor slice on raw WASD).
#[allow(clippy::too_many_arguments)]
fn wallbang_strafe_steps(
    seq: i64,
    velocity: Vec3,
    real_yaw: f32,
    raw: (f32, f32),
    physics: super::forecast::Physics,
    wire_yaw: f32,
    max_subticks: usize,
) -> Vec<(f32, f32, f32)> {
    wallbang_strafe_steps_from(
        seq,
        velocity,
        real_yaw,
        raw,
        physics,
        wire_yaw,
        max_subticks,
        -1.0,
    )
}

#[allow(clippy::too_many_arguments)]
fn wallbang_strafe_steps_from(
    seq: i64,
    velocity: Vec3,
    real_yaw: f32,
    raw: (f32, f32),
    physics: super::forecast::Physics,
    wire_yaw: f32,
    max_subticks: usize,
    start_when: f32,
) -> Vec<(f32, f32, f32)> {
    let speed_2d = velocity.x.hypot(velocity.y);
    if !speed_2d.is_finite()
        || speed_2d < WALLBANG_MIN_STRAFE_SPEED
        || max_subticks == 0
        || !start_when.is_finite()
        || start_when >= 1.0
    {
        return Vec::new();
    }
    let start_tick = if start_when < 0.0 {
        0
    } else {
        ((start_when * 64.0).floor() as usize + 1).min(63)
    };
    let remaining_ticks = 64usize.saturating_sub(start_tick);
    let count = max_subticks.min(WALLBANG_MAX_SUBTICKS).min(remaining_ticks);
    if count == 0 {
        return Vec::new();
    }
    let player_move = if raw.0 == 0.0 && raw.1 == 0.0 {
        (1.0f32, 0.0f32)
    } else {
        raw
    };
    let base_yaw_offset = player_move.1.atan2(player_move.0).to_degrees();
    let target_yaw = yandere_core::math::normalize_angle(real_yaw + base_yaw_offset);
    // Prediction may revisit an older command after newer ones. Command parity
    // reproduces the same timeline regardless of callback order or batch size.
    let side_switch = seq <= 0 || seq % 2 == 0;
    let mut out = Vec::with_capacity(count);
    let mut sim_vx = velocity.x;
    let mut sim_vy = velocity.y;
    for i in 0..count {
        let when_tick = start_tick + i * remaining_ticks / count;
        let end_tick = start_tick + (i + 1) * remaining_ticks / count;
        if end_tick <= when_tick {
            continue;
        }
        let when_frac = when_tick as f32 / 64.0;
        let end_when = end_tick as f32 / 64.0;
        let sub_frame = TICK_INTERVAL * (end_when - when_frac);
        let wishdir_yaw = ref_air_strafer(
            sim_vx,
            sim_vy,
            target_yaw,
            sub_frame,
            if i % 2 == 0 {
                side_switch
            } else {
                !side_switch
            },
            physics.max_speed,
            physics.air_accelerate,
            physics.wish_cap.min(physics.max_speed),
        );
        let Some((fwd, left)) =
            yandere_core::math::correct_movement(1.0, 0.0, wishdir_yaw, wire_yaw)
        else {
            break;
        };
        out.push((when_frac, fwd.clamp(-1.0, 1.0), left.clamp(-1.0, 1.0)));
        ref_air_accel_sim(
            &mut sim_vx,
            &mut sim_vy,
            wishdir_yaw,
            sub_frame,
            1.0,
            physics.max_speed,
            physics.air_accelerate,
            physics.wish_cap,
        );
    }
    out
}

/// Previous command sequence, yaw, and strafe side so overwrite `CreateMove`
/// replays of the same tick never wipe `mouse_delta` or flip side mid-tick.
#[cfg(test)]
static LAST_STRAFE_STATE: Mutex<(i64, f32, f32)> = Mutex::new((-1, f32::NAN, 1.0));

/// Pure side selector with `2cd4c0.c` `window`-based hysteresis:
/// - Follows deliberate mouse turns (`|mouse_delta| > 0.12°`) immediately.
/// - Holds `prev_side` inside `±hysteresis` so straight-line bhop carves smooth
///   arcs instead of snapping left/right at 64 Hz.
#[cfg(test)]
fn pick_strafe_side(delta: f32, hysteresis: f32, mouse_delta: f32, prev_side: f32) -> f32 {
    if delta.abs() <= REVERSE_WINDOW_DEG {
        if delta < -hysteresis {
            return -1.0;
        }
        if delta > hysteresis {
            return 1.0;
        }
    }
    if mouse_delta.is_finite() && mouse_delta.abs() > 0.12 {
        return if mouse_delta < 0.0 { -1.0 } else { 1.0 };
    }
    prev_side
}

pub fn reset_bhop_cycle() {
    super::bhop::reset();
}

pub fn shutdown() {
    reset_bhop_cycle();
    super::jumpbug::reset();
    *BINDS.lock() = BindTracker::default();
    *PEDALS.lock() = PedalTracker::default();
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

fn wants_air_strafe(autostrafe: bool, assist: bool, raw: (f32, f32)) -> bool {
    if assist {
        raw.0 != 0.0 || raw.1 != 0.0
    } else {
        autostrafe
    }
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
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn timed_strafe_substeps(
    velocity: Vec3,
    real_yaw: f32,
    raw: (f32, f32),
    physics: super::forecast::Physics,
    wire_yaw: f32,
    budget: AirBudget,
    accel_scale: f32,
    turn_percent: f32,
    start_when: f32,
    max_steps: usize,
) -> Vec<(f32, f32, f32)> {
    timed_strafe_substeps_for_seq(
        -1,
        velocity,
        real_yaw,
        raw,
        physics,
        wire_yaw,
        budget,
        accel_scale,
        turn_percent,
        start_when,
        max_steps,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn timed_strafe_substeps_for_seq(
    seq: i64,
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
    // Pick strafe side ONCE per unique command sequence with `2cd4c0.c` hysteresis
    // so overwrite CreateMove replays never wipe `mouse_delta` or flip side mid-tick.
    let locked_side = {
        let speed = velocity.x.hypot(velocity.y);
        if speed >= MIN_STRAFE_SPEED {
            let mut st = LAST_STRAFE_STATE.lock();
            if seq > 0 && st.0 == seq {
                Some(st.2)
            } else {
                let mouse_delta = if st.1.is_finite() {
                    yandere_core::math::angle_diff(real_yaw, st.1)
                } else {
                    0.0
                };
                let wish_yaw = wish_heading_deg(real_yaw, raw.0, raw.1);
                let vel_yaw = velocity.y.atan2(velocity.x).to_degrees();
                let mut delta = (wish_yaw - vel_yaw) % FULL_TURN_DEG;
                if wish_yaw <= vel_yaw && delta <= -HALF_TURN_DEG {
                    delta += FULL_TURN_DEG;
                } else if wish_yaw > vel_yaw && delta >= HALF_TURN_DEG {
                    delta -= FULL_TURN_DEG;
                }
                let tick_accel = physics.air_accelerate * budget.current_speed() * TICK_INTERVAL;
                let gain = asin_or_zero((physics.wish_cap - tick_accel).max(0.0) / speed);
                let turn = asin_or_zero(-tick_accel.min(2.0 * physics.wish_cap) / (2.0 * speed));
                let hysteresis = (2.0 * gain.abs().max(turn.abs())).clamp(4.0, 14.0);
                let side = pick_strafe_side(delta, hysteresis, mouse_delta, st.2);
                *st = (seq, real_yaw, side);
                Some(side)
            }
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
/// Encodes timed `(when, fwd, left)` local strafe steps onto pure digital `A (0, +1)`
/// or `D (0, -1)` base pedals (matching `2cd4c0.c` / `2cd860.c`) so every subtick
/// Targets are expressed relative to the base yaw; the command writer converts
/// them to cumulative increments at segment END points (amphs subtick schedule).
#[cfg(test)]
fn encode_ad_subtick_steps(steps: &[(f32, f32, f32)]) -> ((f32, f32), Vec<(f32, f32)>) {
    let Some(&(_, _, first_left)) = steps.first() else {
        return ((0.0, 1.0), Vec::new());
    };
    let use_left = first_left >= 0.0;
    let base_axes = if use_left { (0.0, 1.0) } else { (0.0, -1.0) };
    encode_pedal_subtick_steps(steps, base_axes)
}

fn encode_pedal_subtick_steps(
    steps: &[(f32, f32, f32)],
    base_axes: (f32, f32),
) -> ((f32, f32), Vec<(f32, f32)>) {
    let pedal_yaw = base_axes.1.atan2(base_axes.0).to_degrees();
    let yaw_steps = steps
        .iter()
        .enumerate()
        .map(|(i, &(_, fwd, left))| {
            let theta = left.atan2(fwd).to_degrees();
            let delta = yandere_core::math::angle_diff(theta, pedal_yaw);
            let end_when = steps.get(i + 1).map_or(1.0, |step| step.0);
            (end_when, delta)
        })
        .collect();
    (base_axes, yaw_steps)
}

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
        let strafe = wants_air_strafe(
            settings.misc.autostrafe,
            extra.strafe_assist,
            (raw_fwd, raw_left),
        );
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
        if !self.active
            || !mutation::is_allowed()
            || self.cmd.base() == 0
            || self.cmd.is_base_movement_owner()
        {
            return;
        }
        let Some(pawn) = live_pawn().filter(|pawn| pawn.address == self.pawn) else {
            return;
        };
        let primary_firing =
            self.cmd.buttons() & IN_ATTACK != 0 && !crate::combat::rage::is_revolver_cocking();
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
        let grounded = flags & FL_ONGROUND != 0 || pre_grounded;
        // Yield the whole contact command to native ground/jump handling. Air
        // wish angles are invalid after touchdown, even before FL_ONGROUND flips.
        let landing = self.strafe
            && !grounded
            && self.velocity.z < 0.0
            && pawn
                .origin()
                .and_then(|origin| {
                    super::forecast::landing_fraction(
                        origin,
                        self.velocity,
                        pawn.address,
                        self.physics,
                    )
                })
                .is_some();
        if landing {
            STRAFE_LANDING_GUARDS.fetch_add(1, Ordering::Relaxed);
        }
        if primary_firing || !self.strafe || grounded || landing {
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
                    self.digital,
                    grounded,
                )
            {
                STRAFE_FIX.fetch_add(1, Ordering::Relaxed);
            } else if self.fix
                && self.digital
                && yandere_core::math::angle_diff(wire_yaw, self.original_yaw).abs() >= 0.001
            {
                // AntiAim already rotated base axes to `wire_yaw`, so `movement_fix`
                // skipped to avoid double-rotation. Quantize oblique axes on digital servers.
                let fwd = self.cmd.forward_move();
                let side = self.cmd.side_move();
                if fwd.abs() >= 1e-4 || side.abs() >= 1e-4 {
                    let (qf, qs) = super::forecast::quantized_movement(fwd, side);
                    if (qf - fwd).abs() > 1e-3 || (qs - side).abs() > 1e-3 {
                        self.cmd.set_forward_move(qf);
                        self.cmd.set_side_move(qs);
                        if grounded {
                            self.cmd.sync_movement_buttons();
                        }
                        STRAFE_FIX.fetch_add(1, Ordering::Relaxed);
                    }
                }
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

        let existing_subticks = self.cmd.subtick_count().max(0) as usize;
        let initial = self.impulses.unwrap_or((0.0, 0.0));
        let mut physics = self.physics;
        physics.max_speed = self.budget.current_speed();

        // The movement-view cvar, not quantization, selects the yaw timeline.
        // Both analog and digital servers replay this full-strength pedal path.
        let subtick_view = crate::cvar::read_command_number("sv_subtick_movement_view_angles")
            .filter(|v| v.is_finite())
            .is_some_and(|v| v >= 0.5);
        if subtick_view {
            let max_steps = WALLBANG_MAX_SUBTICKS
                .min(yandere_core::usercmd::MAX_MOVEMENT_TRAJECTORY_STEPS.saturating_sub(1))
                .min(23usize.saturating_sub(existing_subticks));
            let start_when = self
                .cmd
                .max_non_movement_subtick_when()
                .map(|when| when.min(63.0 / 64.0))
                .unwrap_or(-1.0);
            let steps = wallbang_strafe_steps_from(
                self.cmd.command_number(),
                self.velocity,
                real_yaw,
                (self.raw_fwd, self.raw_left),
                physics,
                wire_yaw,
                max_steps,
                start_when,
            );
            if !steps.is_empty() {
                let base_axes = if self.raw_fwd == 0.0 && self.raw_left == 0.0 {
                    (1.0, 0.0)
                } else {
                    (self.raw_fwd, self.raw_left)
                };
                let (base_axes, yaw_steps) = encode_pedal_subtick_steps(&steps, base_axes);
                if self
                    .cmd
                    .timed_quantized_strafe_trajectory(&yaw_steps, base_axes, initial)
                {
                    STRAFE_DIGITAL_EDGES.fetch_add(1, Ordering::Relaxed);
                    return;
                }
            }
        }
        if self.digital {
            let player_move = if self.raw_fwd == 0.0 && self.raw_left == 0.0 {
                (1.0f32, 0.0f32)
            } else {
                (self.raw_fwd, self.raw_left)
            };
            let target_yaw = yandere_core::math::normalize_angle(
                real_yaw + player_move.1.atan2(player_move.0).to_degrees(),
            );
            let (fwd, left) =
                quantized_non_braking_strafe(self.velocity, target_yaw, wire_yaw, physics);
            if self.cmd.movement_trajectory(&[(fwd, left)], initial) {
                STRAFE_DIGITAL_EDGES.fetch_add(1, Ordering::Relaxed);
            } else {
                self.cmd.clear_analog_movement_events();
                self.cmd.set_forward_move(fwd);
                self.cmd.set_side_move(left);
                STRAFE_FALLBACKS.fetch_add(1, Ordering::Relaxed);
            }
            return;
        }

        // Full 16-substep continuous analog air-strafe in `wire_yaw` space starting at `when = 0.0`.
        // Keep `terminal` (`steps.last()`) in base axes (written by `timed_movement_trajectory`)
        // and never rewrite directional buttons while airborne.
        let max_steps = WALLBANG_MAX_SUBTICKS
            .min(yandere_core::usercmd::MAX_MOVEMENT_TRAJECTORY_STEPS)
            .min(24usize.saturating_sub(existing_subticks));
        let start_when = self
            .cmd
            .max_non_movement_subtick_when()
            .map(|when| when.min(63.0 / 64.0))
            .unwrap_or(-1.0);
        let steps = wallbang_strafe_steps_from(
            self.cmd.command_number(),
            self.velocity,
            real_yaw,
            (self.raw_fwd, self.raw_left),
            physics,
            wire_yaw,
            max_steps,
            start_when,
        );
        if steps.is_empty() {
            return;
        }

        if self.cmd.timed_movement_trajectory(&steps, initial) {
            STRAFE_ANALOG.fetch_add(1, Ordering::Relaxed);
        } else {
            STRAFE_FALLBACKS.fetch_add(1, Ordering::Relaxed);
            self.cmd.clear_analog_movement_events();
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

/// Bound trace work even on servers with zero or very small ground friction.
fn edge_stop_lookahead_ticks(speed: f32, friction: f32, stop_speed: f32) -> u32 {
    if ![speed, friction, stop_speed].iter().all(|v| v.is_finite())
        || speed < 1.0
        || friction < 0.0
        || stop_speed < 0.0
    {
        return 0;
    }
    let loss_per_tick = friction * speed.max(stop_speed) * TICK_INTERVAL;
    if loss_per_tick <= 0.0 {
        return MAX_EDGE_LOOKAHEAD_TICKS;
    }
    let ticks_needed = (speed / loss_per_tick).ceil().max(2.0);
    (ticks_needed + 2.0).min(MAX_EDGE_LOOKAHEAD_TICKS as f32) as u32
}

/// Dump `0x103c60` lines 691-934 -> `0x2d0840`: Edge Stop.
/// When approaching an edge on the ground (and not jumping or edge-jumping), brakes
/// using the exact `0x2d0840` subtick-timed counter-strafe.
fn run_edge_stop(
    cmd: UserCmd,
    enabled: bool,
    edgejump_on: bool,
    initial: (f32, f32),
    lag: Option<crate::combat::lagcomp::SelfForecast>,
) -> bool {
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
    let (Some(raw_origin), Some(raw_vel), Some(angles)) =
        (pawn.origin(), pawn.velocity(), cmd.view_angles())
    else {
        return false;
    };
    // Plan the brake where the server will process this command, not where the
    // networked snapshot (one-way delay behind) shows the player.
    let (origin, vel) = lag.map_or((raw_origin, raw_vel), |f| (f.origin, f.velocity));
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
        for tick in 2..=edge_stop_lookahead_ticks(speed, friction, stop_speed) {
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
    let previous_angles = cmd.view_angles();
    let previous_forward = cmd.forward_move();
    let previous_side = cmd.side_move();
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

    if !cmd.write_base_view_angles_only(QAngle::new(sol.pitch, sol.yaw, 0.0)) {
        return false;
    }
    let mut movement_ok = cmd.clear_analog_movement_events();
    movement_ok &= cmd.set_forward_move(sol.forward);
    movement_ok &= cmd.set_side_move(sol.left);
    cmd.clear_button_events(IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT);
    movement_ok &= cmd.set_button(IN_FORWARD, sol.forward > 0.0);
    movement_ok &= cmd.set_button(IN_BACK, sol.forward < 0.0);
    movement_ok &= cmd.set_button(IN_MOVELEFT, sol.left > 0.0);
    movement_ok &= cmd.set_button(IN_MOVERIGHT, sol.left < 0.0);
    if !movement_ok {
        let _ = cmd.set_forward_move(previous_forward);
        let _ = cmd.set_side_move(previous_side);
        if let Some(angles) = previous_angles {
            let _ = cmd.write_base_view_angles_only(angles);
        }
        return false;
    }
    cmd.mark_base_movement_owner();
    crate::misc::camera::request_silent_view();
    true
}

/// Dump `0x2d1490` (`autoStopFull` / subtick-accurate Slow Walk):
/// caps ground velocity to `max_speed * speed.clamp(0.10, 0.80)` using 1/64-quantized
/// subtick counter-strafe transitions (or base-axis brake/cap when AntiAim is active
/// so AA rotates the slowed movement cleanly instead of being disabled).
fn run_slow_walk(
    cmd: UserCmd,
    enabled: bool,
    speed: f32,
    initial: (f32, f32),
    antiaim_active: bool,
) -> bool {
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
        }) if !antiaim_active => {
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
        Some(SlowWalkPlan::TimedFlip { brake_move, .. })
        | Some(SlowWalkPlan::FullBrake { brake_move }) => {
            cmd.clear_button_events(IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT);
            cmd.clear_analog_movement_events();
            cmd.set_forward_move(brake_move.0);
            cmd.set_side_move(brake_move.1);
            cmd.sync_movement_buttons();
            !antiaim_active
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
        yandere_core::state::set_movement_bind_activity([false; 6]);
        yandere_core::state::set_nade_aim_bind_activity(false);
        reset_bhop_cycle();
        super::pixelsurf::reset_for_skipped_tick();
        yandere_core::state::set_movement_activity(false, false, false);
        return false;
    }
    let Some((allow_writes, bhop_cfg, autostrafe_cfg, antiaim_cfg, extra)) =
        state.try_settings().map(|s| {
            (
                s.misc.allow_writes,
                s.misc.bhop,
                s.misc.autostrafe || s.misc.movement.strafe_assist,
                s.combat.antiaim.enabled,
                s.misc.movement.clone(),
            )
        })
    else {
        super::pixelsurf::reset_for_skipped_tick();
        return false;
    };
    if !allow_writes || !mutation::is_allowed() || cmd.base() == 0 {
        yandere_core::state::set_movement_bind_activity([false; 6]);
        reset_bhop_cycle();
        super::pixelsurf::reset_for_skipped_tick();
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
    if !edge_guide {
        EDGE_GUIDE_LOCK.lock().take();
        EDGE_KEY.store(-1, Ordering::Relaxed);
    }
    yandere_core::state::set_movement_bind_activity([
        bhop_on,
        edgejump_on,
        jumpbug_on,
        edge_guide,
        surf_guide,
        slow_walk_on,
    ]);
    // Ping compensation (lagcomp::SelfForecast): the networked pawn state
    // trails the server by the one-way delay, so ground/edge gates read the
    // state the server will have when this command executes. Only computed
    // when a ping-sensitive controller is active; `None` on negligible ping.
    let lag = if bhop_on || extra.edgestop {
        crate::combat::lagcomp::self_forecast(state)
    } else {
        None
    };
    let initial = before.and_then(|t| t.impulses()).unwrap_or((0.0, 0.0));

    // 1. Fast Ladder : exclusive while on ladder.
    if run_fast_ladder(cmd, extra.fast_ladder) {
        super::pixelsurf::reset_for_skipped_tick();
        yandere_core::state::set_movement_activity(false, false, false);
        return true;
    }

    // 2. Pixel Surf: exclusive when locked to a surfable wall. Edgebug has
    // priority: a surf hit must not consume the command before the edge
    // controller gets a chance to steer and time the lip contact.
    if !edge_guide {
        if let Some(guard) = mutation::acquire() {
            if super::pixelsurf::on_create_move(cmd, surf_guide, extra.pixel_surf_silent, &guard) {
                yandere_core::state::set_movement_activity(false, false, true);
                return true;
            }
        } else {
            super::pixelsurf::reset_for_skipped_tick();
        }
    } else {
        super::pixelsurf::reset_for_skipped_tick();
    }

    // 3. Edge Guide / Edgebug: exclusive when steering onto a ledge.
    if edge_guide {
        EDGE_TICKS.fetch_add(1, Ordering::Relaxed);
        let previous = EDGE_KEY.load(Ordering::Relaxed);
        EDGE_KEY.store(-1, Ordering::Relaxed);
        if let Some(pawn) = live_pawn() {
            let camera = crate::misc::camera::real_view()
                .map(|(_, a)| a)
                .or_else(|| cmd.view_angles());
            if let (Some(origin), Some(vel), Some(camera)) =
                (pawn.origin(), pawn.velocity(), camera)
            {
                let grounded = pawn.flags().is_some_and(|flags| flags & FL_ONGROUND != 0);
                let physics = strafe_physics(pawn);
                let guide = if grounded || pawn.health().unwrap_or(0) <= 0 {
                    if grounded {
                        EDGE_GROUNDED.fetch_add(1, Ordering::Relaxed);
                    }
                    EDGE_GUIDE_LOCK.lock().take();
                    None
                } else {
                    let fresh = super::forecast::edge(
                        origin,
                        vel,
                        camera.yaw,
                        // Edgebug owns target selection; the menu FOV is not a
                        // hidden limiter on the approach planner.
                        360.0,
                        pawn.address,
                        physics,
                    );
                    let mut lock = EDGE_GUIDE_LOCK.lock();
                    if let Some(found) = fresh {
                        EDGE_FRESH.fetch_add(1, Ordering::Relaxed);
                        *lock = Some(EdgeGuideLock {
                            direction: found.direction,
                            duck: found.duck,
                            misses: 0,
                        });
                        Some(found)
                    } else if let Some(mut held) = *lock {
                        EDGE_HELD.fetch_add(1, Ordering::Relaxed);
                        // No wall-clock cutoff: keep the plan while airborne and
                        // let the next live forecast replace it or the state gate
                        // (ground/death) clear it.
                        held.misses = held.misses.saturating_add(1);
                        *lock = Some(held);
                        Some(super::forecast::Guide {
                            direction: held.direction,
                            duck: held.duck,
                            score: f32::NEG_INFINITY,
                        })
                    } else {
                        EDGE_FALLBACK.fetch_add(1, Ordering::Relaxed);
                        // Do not leave the enabled edge controller idle while
                        // the incremental world scan is still warming up.
                        // Preserve the current air direction and duck so a
                        // later scan can replace this provisional guide.
                        let horizontal = Vec3::new(vel.x, vel.y, 0.0);
                        let direction = if horizontal.length_sqr() > 1.0 {
                            horizontal.normalized()
                        } else {
                            let yaw = camera.yaw.to_radians();
                            Vec3::new(yaw.cos(), yaw.sin(), 0.0)
                        };
                        Some(super::forecast::Guide {
                            direction,
                            duck: true,
                            score: f32::NEG_INFINITY,
                        })
                    }
                };
                if let Some(guide) = guide {
                    EDGE_WRITES.fetch_add(1, Ordering::Relaxed);
                    if let Some(key) = super::forecast::encode_world_direction(
                        guide.direction,
                        camera.yaw,
                        previous,
                    ) {
                        EDGE_KEY.store(key.index, Ordering::Relaxed);
                    }
                    let (f, l) = super::forecast::movement_for_world(guide.direction, camera.yaw);
                    cmd.set_forward_move(f);
                    cmd.set_side_move(l);
                    cmd.clear_button_events(IN_DUCK);
                    let duck_timed = if guide.duck {
                        super::forecast::landing_fraction(origin, vel, pawn.address, physics).map(
                            |fraction| {
                                let when = ceil_1_64(fraction).clamp(1.0 / 64.0, 63.0 / 64.0);
                                let release = (when + 1.0 / 64.0).min(0.999);
                                cmd.set_button(IN_DUCK, false)
                                    && cmd.append_subtick_button(IN_DUCK, when, true)
                                    && cmd.append_subtick_button(IN_DUCK, release, false)
                            },
                        ) == Some(true)
                    } else {
                        false
                    };
                    if duck_timed {
                        EDGE_DUCK_TIMED.fetch_add(1, Ordering::Relaxed);
                    } else if guide.duck {
                        EDGE_DUCK_FALLBACK.fetch_add(1, Ordering::Relaxed);
                    }
                    if !duck_timed {
                        cmd.set_button(IN_DUCK, guide.duck);
                    }
                    cmd.clear_button_events(IN_JUMP);
                    cmd.set_button(IN_JUMP, false);
                    yandere_core::state::set_movement_activity(false, true, false);
                    cmd.clear_analog_movement_events();
                    cmd.sync_movement_buttons();
                    cmd.mark_base_movement_owner();
                    return true;
                }
            } else {
                EDGE_NO_STATE.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            EDGE_NO_STATE.fetch_add(1, Ordering::Relaxed);
        }
    }

    // 4. Slow Walk : exclusive on ground only when subtick-flipping without AA.
    if run_slow_walk(
        cmd,
        slow_walk_on,
        extra.slow_walk_speed,
        initial,
        antiaim_cfg,
    ) {
        yandere_core::state::set_movement_activity(false, false, false);
        return true;
    }

    // 5. Edge Stop : exclusive on ground when braking before an edge.
    if run_edge_stop(cmd, extra.edgestop, edgejump_on, initial, lag) {
        yandere_core::state::set_movement_activity(false, false, false);
        return true;
    }

    // 6. Cooperative movement controllers :
    // bhop -> mini_jump -> edge_jump -> jumpbug. None of these cancel `QuantizedStrafe`
    // so post-AA 1/64-quantized autostrafe (0x2cdde0 / 0x2cd860) runs on the same tick.
    let _ = super::bhop::run(cmd, bhop_on, lag);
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
    fn strafe_side_hysteresis_prevents_64hz_flipping_and_follows_mouse_turns() {
        // Inside ±6° hysteresis band with no mouse turn -> holds previous side cleanly.
        assert_eq!(pick_strafe_side(-2.5, 6.0, 0.0, 1.0), 1.0);
        assert_eq!(pick_strafe_side(2.5, 6.0, 0.0, -1.0), -1.0);
        // Past hysteresis band -> flips smoothly toward wish heading.
        assert_eq!(pick_strafe_side(-8.0, 6.0, 0.0, 1.0), -1.0);
        assert_eq!(pick_strafe_side(8.0, 6.0, 0.0, -1.0), 1.0);
        // Deliberate mouse turn overrides hysteresis immediately.
        assert_eq!(pick_strafe_side(2.0, 6.0, -0.5, 1.0), -1.0);
        assert_eq!(pick_strafe_side(-2.0, 6.0, 0.5, -1.0), 1.0);
        // Strong directional input (e.g. A/D) is not hijacked by a small opposite mouse twitch.
        assert_eq!(pick_strafe_side(90.0, 6.0, -0.25, -1.0), 1.0);
        assert_eq!(pick_strafe_side(-90.0, 6.0, 0.25, 1.0), -1.0);
    }

    #[test]
    fn strafe_reprediction_preserves_side_after_newer_commands() {
        let solve = |seq| {
            wallbang_strafe_steps(
                seq,
                Vec3::new(260.0, 0.0, 0.0),
                0.0,
                (1.0, 0.0),
                super::super::forecast::Physics::default(),
                0.0,
                16,
            )
        };
        let first = solve(101);
        let _ = solve(102);
        let _ = solve(103);
        assert_eq!(first, solve(101));
        assert_ne!(first, solve(102));
    }

    #[test]
    fn amphs_solver_steers_toward_target_independently_of_alternating_side() {
        for side in [false, true] {
            let positive = ref_air_strafer(
                260.0,
                0.0,
                30.0,
                TICK_INTERVAL / 16.0,
                side,
                260.0,
                12.0,
                30.0,
            );
            let negative = ref_air_strafer(
                260.0,
                0.0,
                -30.0,
                TICK_INTERVAL / 16.0,
                side,
                260.0,
                12.0,
                30.0,
            );
            assert!(positive > 0.0 && negative < 0.0);
        }
        for base in [
            (1.0f32, 0.0f32),
            (-1.0, 0.0),
            (0.0, 1.0),
            (0.0, -1.0),
            (1.0, -1.0),
        ] {
            let (_, steps) = encode_pedal_subtick_steps(&[(0.0, 0.6, 0.8)], base);
            let yaw = (base.1.atan2(base.0).to_degrees() + steps[0].1).to_radians();
            assert!((yaw.cos() - 0.6).abs() < 1e-5);
            assert!((yaw.sin() - 0.8).abs() < 1e-5);
        }
    }

    #[test]
    fn ad_subtick_encoding_preserves_exact_direction_within_90_deg_for_all_quadrants() {
        for deg in (-180..=180).step_by(15) {
            let rad = (deg as f32).to_radians();
            let (fwd, left) = (rad.cos(), rad.sin());
            let (base, steps) = encode_ad_subtick_steps(&[(0.0, fwd, left)]);
            assert!(base == (0.0, 1.0) || base == (0.0, -1.0));
            let delta = steps[0].1;
            assert!(
                delta.abs() <= 90.01,
                "deg={deg} produced delta={delta} outside [-90, 90]"
            );
            let pedal_deg = if base.1 > 0.0 { 90.0 } else { -90.0 };
            let reconstructed = (pedal_deg + delta).to_radians();
            assert!((reconstructed.cos() - fwd).abs() < 1e-4);
            assert!((reconstructed.sin() - left).abs() < 1e-4);
        }
    }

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
        let wants =
            |auto, assist, buttons| wants_air_strafe(auto, assist, command_wish_axes(buttons));
        assert!(!wants(false, false, IN_FORWARD));
        assert!(!wants(false, true, 0));
        assert!(wants(true, false, 0));
        assert!(!wants(true, true, 0));
        for key in [IN_FORWARD, IN_BACK, IN_MOVELEFT, IN_MOVERIGHT] {
            assert!(wants(false, true, key));
            assert!(wants(true, true, key));
        }
        assert_eq!(command_wish_axes(IN_BACK | IN_MOVELEFT), (-1.0, 1.0));
        assert_eq!(
            command_wish_axes(IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT),
            (0.0, 0.0)
        );
        assert!(!wants(true, true, IN_FORWARD | IN_BACK));
        assert!(!wants(false, true, IN_FORWARD | IN_BACK));
        let mut pedals = PedalTracker::default();
        pedals.resolve(IN_FORWARD, true);
        let raw = pedals.resolve(IN_FORWARD | IN_BACK, true);
        assert!(wants_air_strafe(false, true, raw));
    }

    #[test]
    fn edge_stop_lookahead_is_bounded_for_zero_and_tiny_friction() {
        assert_eq!(edge_stop_lookahead_ticks(250.0, 5.2, 80.0), 15);
        for friction in [0.0, f32::MIN_POSITIVE, 1e-6] {
            assert_eq!(
                edge_stop_lookahead_ticks(250.0, friction, 80.0),
                MAX_EDGE_LOOKAHEAD_TICKS
            );
        }
        for invalid in [f32::NAN, f32::INFINITY, -1.0] {
            assert_eq!(edge_stop_lookahead_ticks(250.0, invalid, 80.0), 0);
            assert_eq!(edge_stop_lookahead_ticks(invalid, 5.2, 80.0), 0);
            assert_eq!(edge_stop_lookahead_ticks(250.0, 5.2, invalid), 0);
        }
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
        let initial_speed = budget.current_speed();
        assert_eq!(initial_speed, 140.625);
        assert_eq!(budget.current_speed(), initial_speed);
        assert_eq!(budget.stamina, 25.0);
        for _ in 0..32 {
            // Side selection may observe this budget on a new command but skip
            // the observation on replay; neither path may advance recovery.
            let speed = budget.current_speed();
            assert_eq!(budget.current_speed(), speed);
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
        // Sharp turn with turn_percent = 0.0 (turn_boost = 2.0): exact `2cd4c0.c` zero-loss turn angle.
        let wish = strafe_direction(Vec3::new(260.0, 0.0, 0.0), 60.0, 30.0, 1.8, 0.0).unwrap();
        let next_speed = (260.0 + wish.x * 1.8).hypot(wish.y * 1.8);
        assert!(
            next_speed >= 260.0 - 1e-3,
            "must not lose speed on sharp turn: wish={wish:?} next_speed={next_speed}"
        );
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
    fn quantized_non_braking_strafe_never_loses_speed_across_all_aa_yaws() {
        let physics = super::super::forecast::Physics::default();
        let vel = Vec3::new(250.0, 0.0, 0.0);
        let max_gain = physics.air_accelerate * physics.max_speed * TICK_INTERVAL;
        for wire_deg in (-180..=180).step_by(5) {
            for target_deg in [-90.0f32, -30.0, 0.0, 30.0, 90.0, 180.0] {
                let (kf, kl) =
                    quantized_non_braking_strafe(vel, target_deg, wire_deg as f32, physics);
                assert!(kf.abs() <= 1.0 && kl.abs() <= 1.0);
                if kf == 0.0 && kl == 0.0 {
                    continue;
                }
                let klen = kf.hypot(kl);
                let (wy_sin, wy_cos) = (wire_deg as f32).to_radians().sin_cos();
                let wx = (kf / klen) * wy_cos - (kl / klen) * wy_sin;
                let wy = (kf / klen) * wy_sin + (kl / klen) * wy_cos;
                let add = (physics.wish_cap - (vel.x * wx + vel.y * wy)).max(0.0);
                let gain = max_gain.min(add);
                let next_speed = (vel.x + wx * gain).hypot(vel.y + wy * gain);
                assert!(
                    next_speed + 0.01 >= 250.0,
                    "wire_deg={wire_deg} target={target_deg} picked ({kf},{kl}) -> next_speed={next_speed}"
                );
            }
        }
        // Under backward AA (180 deg) with +15 deg left target, must pick D (0, -1) and gain speed.
        let (kf, kl) = quantized_non_braking_strafe(vel, 15.0, 180.0, physics);
        assert_eq!((kf, kl), (0.0, -1.0));
    }

    #[test]
    fn wallbang_strafe_steps_starts_at_zero_and_gains_speed_under_all_aa_yaws() {
        let physics = super::super::forecast::Physics {
            gravity: 800.0,
            air_accelerate: 90.0,
            wish_cap: 30.0,
            max_speed: 260.0,
        };
        let vel = Vec3::new(260.0, 0.0, 0.0);
        for wire_deg in (-180..=180).step_by(30) {
            let steps = wallbang_strafe_steps(
                100 + wire_deg as i64,
                vel,
                0.0,
                (1.0, 0.0),
                physics,
                wire_deg as f32,
                16,
            );
            assert_eq!(steps.len(), 16);
            assert_eq!(steps[0].0, 0.0);
            for w in steps.windows(2) {
                assert!(w[1].0 > w[0].0 && w[1].0 < 1.0);
            }
            let (wy_sin, wy_cos) = (wire_deg as f32).to_radians().sin_cos();
            let dt = TICK_INTERVAL / steps.len() as f32;
            let mut vx = vel.x;
            let mut vy = vel.y;
            for &(_, f, l) in &steps {
                assert!(f.is_finite() && l.is_finite() && f.abs() <= 1.001 && l.abs() <= 1.001);
                let len = f.hypot(l);
                assert!(len > 0.5);
                let wx = (f / len) * wy_cos - (l / len) * wy_sin;
                let wy = (f / len) * wy_sin + (l / len) * wy_cos;
                let add = (physics.wish_cap - (vx * wx + vy * wy)).max(0.0);
                let gain = (physics.air_accelerate * physics.max_speed * dt).min(add);
                vx += wx * gain;
                vy += wy * gain;
            }
            let final_speed = vx.hypot(vy);
            assert!(
                final_speed > 270.0,
                "wire_deg={wire_deg} failed to accelerate: {final_speed}"
            );
            // Also verify A/D subtick yaw-delta encoding reconstructs every step's exact direction.
            let (base_axes, yaw_steps) = encode_ad_subtick_steps(&steps);
            assert!(base_axes == (0.0, 1.0) || base_axes == (0.0, -1.0));
            assert_eq!(yaw_steps.len(), 16);
            let pedal_deg = if base_axes.1 > 0.0 { 90.0f32 } else { -90.0f32 };
            for (&(_, f, l), &(w, d)) in steps.iter().zip(yaw_steps.iter()) {
                assert!(w > 0.0 && w <= 1.0 && d.is_finite() && d.abs() <= 180.01);
                let len = f.hypot(l);
                let rec = (pedal_deg + d).to_radians();
                assert!((rec.cos() - f / len).abs() < 1e-3);
                assert!((rec.sin() - l / len).abs() < 1e-3);
            }
            assert_eq!(yaw_steps.last().unwrap().0, 1.0);
        }
    }

    #[test]
    fn strafe_yaw_segments_preserve_world_wish_and_speed_on_irregular_schedules() {
        for air_accelerate in [12.0, 90.0] {
            let physics = super::super::forecast::Physics {
                air_accelerate,
                max_speed: 260.0,
                ..Default::default()
            };
            for count in [1, 3, 7, 16] {
                for wire_yaw in [-179.0f32, -90.0, 0.0, 137.0, 180.0] {
                    let initial = Vec3::new(260.0, 0.0, -100.0);
                    let steps = wallbang_strafe_steps(
                        -1,
                        initial,
                        0.0,
                        (1.0, 0.0),
                        physics,
                        wire_yaw,
                        count,
                    );
                    let (base, ends) = encode_ad_subtick_steps(&steps);
                    let pedal = base.1.atan2(base.0).to_degrees();
                    let mut velocity = initial;
                    let mut accumulated = wire_yaw;
                    let mut last_offset = 0.0;
                    let mut begin = 0.0;
                    for (&(_, forward, left), &(end, target_offset)) in steps.iter().zip(&ends) {
                        accumulated = yandere_core::math::normalize_angle(
                            accumulated
                                + yandere_core::math::angle_diff(target_offset, last_offset),
                        );
                        last_offset = target_offset;
                        let yaw = (accumulated + pedal).to_radians();
                        let direction = Vec3::new(yaw.cos(), yaw.sin(), 0.0);
                        let (sin, cos) = wire_yaw.to_radians().sin_cos();
                        let expected =
                            Vec3::new(forward * cos - left * sin, forward * sin + left * cos, 0.0)
                                .normalized();
                        assert!(direction.dot(expected) > 0.99999);
                        assert_eq!(end * 64.0, (end * 64.0).round());
                        let speed = velocity.x.hypot(velocity.y);
                        let add = (physics.wish_cap - velocity.dot(direction)).max(0.0);
                        let acceleration = (physics.air_accelerate
                            * physics.max_speed
                            * (end - begin)
                            * TICK_INTERVAL)
                            .min(add);
                        velocity = velocity.add(direction.scale(acceleration));
                        assert!(velocity.x.hypot(velocity.y) + 0.001 >= speed);
                        begin = end;
                    }
                    assert_eq!(begin, 1.0);
                    assert!(velocity.x.hypot(velocity.y) > 260.01);
                }
            }
        }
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
