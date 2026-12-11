// Clean from-scratch movement engine for CS2:
// Subtick bhop, omnidirectional post-AA autostrafe, mini jump, edge jump, jumpbug, edge stop.
// All command writes run under MutationGuard from `combat::cmd::on_create_move`.
use super::forecast::STRAFE_SUBSTEPS;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering};
use yandere_config::offsets::{MOVEMENT_LAST_IMPULSES, PAWN_MOVEMENT_SERVICES};
use yandere_config::settings::MovementBind;
use yandere_core::{
    math::Vec3,
    mutation,
    pawn::Pawn,
    state::GameState,
    trace,
    usercmd::{UserCmd, FL_ONGROUND, IN_ATTACK, IN_ATTACK2, IN_DUCK, IN_JUMP},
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
const VK_SPACE: u16 = 0x20;
const VK_W: u16 = 0x57;
const VK_A: u16 = 0x41;
const VK_S: u16 = 0x53;
const VK_D: u16 = 0x44;

const MOVETYPE_NONE: u8 = 0;
const MOVETYPE_NOCLIP: u8 = 7;
const MOVETYPE_OBSERVER: u8 = 8;
const MOVETYPE_LADDER: u8 = 9;

const EDGE_CLEAR_FRACTION: f32 = 0.999;

/// `movement_wish_keys` key index driven last command by the edge guide (-1 =
/// none); keeps the movement key sticky so it does not alternate tick to tick.
static EDGE_KEY: AtomicI32 = AtomicI32::new(-1);

/// Air-strafe budget (dump 0x2cd420).
const STAMINA_SCALE: f32 = 100.0;
const DUCK_SPEED_REDUCTION: f32 = 0.66;
/// Normal-air strafe direction (dump 0x2cd4c0).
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
/// Movement fix (dump 0x2cff40).
const DEG2RAD: f32 = 0.017453292;
const RAD2DEG: f32 = 57.29578;
const MIN_FIX_RESIDUAL: f32 = 0.2;
/// `cstypes::entity_flags::ducking`.
const FL_DUCKING: u32 = 2;
// `airstrafe.cpp::avoid_collisions` tuning. The reference keeps both distances
// in settings (`airstrafe_corner_distance=50`, `airstrafe_wall_slide=45`); our
// menu exposes only the enable toggle, so the defaults are pinned here.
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
        velocity: pawn.abs_velocity()?,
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
    // Subtick analog deltas are local command-space values, so their base must
    // be the previous command's forward/left move. The reference writer reads
    // m_flCmdForwardMove/LeftMove; m_vecLastMovementImpulses stays as fallback.
    if let (Some(forward), Some(left)) = (
        movement_scalar(services, "m_flCmdForwardMove"),
        movement_scalar(services, "m_flCmdLeftMove"),
    ) {
        // amphs prediction.cpp:289-303: SetupMove only seeds forward/left from
        // those fields while the held CInButtonState mask (m_nButtons + 0x8) has
        // W/S (0x18) or A/D (0x600); otherwise the seed is 0. Reading the raw
        // field made every "value - seed" analog delta wrong on any tick whose
        // movement keys had just been released (predicted != real movement).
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

/// Air-strafe speed budget from the second payload (RVA 0x2cd420): wish-speed,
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
            .is_some_and(|v| v != 0);
        Self {
            speed,
            stamina: number("m_flStamina").unwrap_or(0.0),
            duck_amount: number("m_flDuckAmount").unwrap_or(0.0).clamp(0.0, 1.0),
            ducking,
            // An unknown recovery rate leaves measured stamina unchanged.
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
}

/// Normal-air strafe direction of the second payload (RVA 0x2cd4c0). Produces
/// the same world wish vector as the dump's yaw + forward/side output without
/// writing any view angles.
fn strafe_direction(
    velocity: Vec3,
    desired_yaw: f32,
    wish_cap: f32,
    acceleration: f32,
    turn_percent: f32,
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
    let mut ideal = asin_or_zero((wish_cap - acceleration).max(0.0) / speed);
    let minimum = asin_or_zero(-acceleration.min(wish_cap * 2.0) / (speed * 2.0));
    let window = 2.0 * minimum.abs().max(ideal.abs());
    if window < delta.abs() {
        ideal = minimum + (ideal - minimum) * (turn_percent.clamp(0.0, 100.0) / 100.0);
    }
    let side = if delta.abs() <= REVERSE_WINDOW_DEG && delta <= window && delta <= 0.0 {
        -1.0
    } else {
        1.0
    };
    let yaw = velocity_yaw - ideal * side;
    let (sin, cos) = yaw.to_radians().sin_cos();
    Some(Vec3::new(-sin * side, cos * side, 0.0))
}

fn asin_or_zero(ratio: f32) -> f32 {
    if ratio.abs() <= 1.0 {
        ratio.asin().to_degrees()
    } else {
        0.0
    }
}

/// Second-payload movement fix (RVA 0x2cff40): given the current view, the
/// analog wish axes and the current velocity, returns a view rotation plus the
/// 8-way buttons so the held keys produce the desired world direction. An
/// alternative to the analog-subtick writer.
struct ViewFix {
    pitch: f32,
    yaw: f32,
    forward: f32,
    side: f32,
    buttons: u64,
}

/// Below this absolute vertical residual the fix declines to touch the view.
fn movement_fix(angles: [f32; 3], fwd: f32, side: f32, velocity: Vec3) -> Option<ViewFix> {
    if !angles.iter().all(|value| value.is_finite())
        || !fwd.is_finite()
        || !side.is_finite()
        || ![velocity.x, velocity.y, velocity.z]
            .iter()
            .all(|value| value.is_finite())
    {
        return None;
    }

    // View basis from the three angles.
    let (s0, c0) = (angles[0] * DEG2RAD).sin_cos();
    let (s1, c1) = (angles[1] * DEG2RAD).sin_cos();
    let (s2, c2) = (angles[2] * DEG2RAD).sin_cos();
    let v9 = s1 * s0;
    let v10 = c1 * s0;
    let wish_x = side * (s1 * c0 * c2 - c1 * s2) + v9 * fwd;
    let wish_y = fwd * v10 + (s1 * s2 + c0 * c2 * c1) * side;
    let wish_z = side * s0 * c2 - c0 * fwd;

    // Horizontal velocity frame.
    let (vx, vy, vz) = (velocity.x, velocity.y, velocity.z);
    let neg_vy = -vy;
    let len2 = vy * vy + vx * vx;
    let len = len2.sqrt();
    let (nv8, nv5) = if len < 1e-17 || len > 1e17 {
        if len2 != 0.0 || len2.is_nan() {
            let inv = 1.0 / (neg_vy * neg_vy + vx * vx).sqrt();
            (vx * inv, neg_vy * inv)
        } else {
            (0.0, 0.0)
        }
    } else {
        let inv = 1.0 / len;
        (vx * inv, neg_vy * inv)
    };

    let dot = vz * wish_z + vx * wish_x + vy * wish_y;
    let v13 = vx * nv8 - nv5 * vy;
    let residual = (wish_z - dot * vz) - dot * v13;
    if !(residual.abs() > MIN_FIX_RESIDUAL) {
        return None;
    }
    let v15 = -nv8 * vz;
    let v6 = vz * nv5;
    let lhs = ((wish_y - vy * dot) - dot * v6).abs() + ((wish_x - vx * dot) - dot * v15).abs();
    if lhs > residual.abs() {
        return None;
    }

    let n12 = v10 * v6 + v9 * v15;
    let n7 = c0 * v13;
    let n14 = nv5 * v9 + v10 * nv8;
    let c17 = n7 < n12;
    let c18 = (0.0 < n14) != c17;
    let s_a = if c17 { 1.0 } else { -1.0 };
    let s_b = if c18 { 1.0 } else { -1.0 };

    let t1 = s_a * v15;
    let t2 = s_a * v6;
    let ll = s_a * v13;
    let ux = s_b * nv8;
    let f10 = ux * ll;
    let f19 = -nv5 * s_b * ll;

    // The dump's helper takes (x, y); our `f32::atan2` is `(y, x)`, so the
    // recovered arguments are swapped here. The literal order would give a
    // degenerate 90-degree pitch whenever the player moves flat.
    let pitch_corr = (t2 * t2 + t1 * t1).sqrt().atan2(-ll);
    let yaw_corr = f19.atan2(-f10);

    let wrap = |value: f32| value - (value * (1.0 / 360.0) + 0.5).floor() * 360.0;
    let pitch = wrap(pitch_corr * RAD2DEG + s_a);
    let yaw = wrap(yaw_corr * RAD2DEG - s_b);

    // The reference always keeps the forward+left diagonal set and lets the
    // view rotation place the diagonal along the desired direction.
    let mut bits: u64 = 0x208;
    if (0.0 < n14) != (residual > 0.0) {
        bits |= 0x200;
    }
    if c17 != (residual > 0.0) {
        bits |= 0x8;
    }
    let forward = if bits & 0x8 != 0 { 1.0 } else { -1.0 };
    let side = if bits & 0x200 != 0 { 1.0 } else { -1.0 };
    let mut buttons = 0u64;
    if bits & 0x8 != 0 {
        buttons |= yandere_core::usercmd::IN_FORWARD;
    } else if bits & 0x10 != 0 {
        buttons |= yandere_core::usercmd::IN_BACK;
    }
    if bits & 0x200 != 0 {
        buttons |= yandere_core::usercmd::IN_MOVELEFT;
    } else if bits & 0x400 != 0 {
        buttons |= yandere_core::usercmd::IN_MOVERIGHT;
    }

    Some(ViewFix {
        pitch,
        yaw,
        forward,
        side,
        buttons,
    })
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
    let autostrafe_on = yandere_core::state()
        .try_settings()
        .is_some_and(|s| s.misc.autostrafe);
    format!(
        "autostrafe={autostrafe_on} strafe_analog={} digital_edges={} fallbacks={} ground_guards={} fix={} quantize={:?} subtick_view={:?} sv_gravity={:?} sv_maxspeed={:?} sv_airaccelerate={:?} sv_air_max_wishspeed={:?} strafe_maxspeed={} {} | {} | {}",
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
        super::bhop::diagnostics()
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
pub fn reset_bhop_cycle() {
    super::bhop::reset();
}

pub fn shutdown() {
    reset_bhop_cycle();
    super::jumpbug::reset();
    *BINDS.lock() = BindTracker::default();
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

fn physical_wish_axes() -> (f32, f32) {
    let f = f32::from(yandere_core::input::key_down(VK_W))
        - f32::from(yandere_core::input::key_down(VK_S));
    let l = f32::from(yandere_core::input::key_down(VK_A))
        - f32::from(yandere_core::input::key_down(VK_D));
    (f, l)
}

/// `misc.movement.acceleration` (0.1..=3.0): multiplier on the per-step
/// air-acceleration budget. 1.0 keeps the reference value; a non-finite config
/// falls back to 1.0.
fn acceleration_scale(acceleration: f32) -> f32 {
    if acceleration.is_finite() {
        acceleration.clamp(ACCELERATION_MIN, ACCELERATION_MAX)
    } else {
        1.0
    }
}

/// `misc.movement.turn_boost` (0.0..=2.0) mapped onto the strafer's gain/turn
/// blend (`strafe_direction` turn percent): 1.0 (default) keeps the reference
/// split (highest speed gain, slowest turn); higher values turn faster up to the
/// blend's hard limit at 2.0. Non-finite falls back to the reference split.
fn turn_percent_for(turn_boost: f32) -> f32 {
    let boost = if turn_boost.is_finite() {
        turn_boost.clamp(0.0, TURN_BOOST_MAX)
    } else {
        1.0
    };
    ((TURN_BOOST_MAX - boost) * TURN_SPEED_PERCENT).clamp(0.0, TURN_SPEED_PERCENT)
}

/// Computes optimal omnidirectional air-strafe wish direction in world space (XY).
fn compute_air_strafe_dir(
    velocity: Vec3,
    real_yaw: f32,
    raw_fwd: f32,
    raw_left: f32,
    wish_cap: f32,
    acceleration: f32,
    turn_percent: f32,
) -> Vec3 {
    let (sy, cy) = real_yaw.to_radians().sin_cos();
    let wish_yaw = if raw_fwd.abs() + raw_left.abs() > 0.01 {
        let wx = cy * raw_fwd - sy * raw_left;
        let wy = sy * raw_fwd + cy * raw_left;
        wy.atan2(wx).to_degrees()
    } else {
        real_yaw
    };

    strafe_direction(velocity, wish_yaw, wish_cap, acceleration, turn_percent).unwrap_or_default()
}

/// `airstrafe.cpp::avoid_collisions` (neverwin.dll `0x1801F95C0`): when the
/// desired air-strafe heading runs into a wall that cannot be walked over,
/// probe both wall tangents for an opening within `AIR_CORNER_DISTANCE` units
/// and steer through the clear one; otherwise keep sliding along the tangent
/// closer than `AIR_WALL_SLIDE_DEG` to the current heading. Returns `target_yaw`
/// unchanged when there is nothing to avoid or a probe cannot be evaluated
/// (never steers on unknown geometry).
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
    if !speed.is_finite() {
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
    // Low-speed ledges: if the player would clear the wall at the apex of the
    // current rise and still have floor there, keep the heading.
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
    // Wall tangents: A = normal rotated +90 deg, B = -A.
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

/// Captures raw WASD + real view before AA and publishes the air-strafe
/// trajectory explicitly in the post-AA wire frame after angle ownership is decided.
pub struct QuantizedStrafe {
    cmd: UserCmd,
    pawn: usize,
    active: bool,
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
        let enabled = state
            .try_settings()
            .is_some_and(|s| s.misc.allow_writes && s.misc.autostrafe);
        if !enabled || cmd.base() == 0 {
            return inactive;
        }
        let fix = state
            .try_settings()
            .is_some_and(|s| s.misc.movement.movement_fix);
        let avoid = state
            .try_settings()
            .is_some_and(|s| s.misc.movement.obstacle_avoidance);
        let (accel_scale, turn_percent) = state
            .try_settings()
            .map(|s| {
                (
                    acceleration_scale(s.misc.movement.acceleration),
                    turn_percent_for(s.misc.movement.turn_boost),
                )
            })
            .unwrap_or((1.0, TURN_SPEED_PERCENT));
        let Some(pawn) = live_pawn() else {
            return inactive;
        };
        // Bhop also uses the post-CreateMove pawn. Do not apply an air plan
        // from the previous snapshot to a command that has already landed.
        let Some(tick) = strafe_tick(pawn.address, capture_tick(), before) else {
            return inactive;
        };
        if tick.grounded {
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
        let (raw_fwd, raw_left) = physical_wish_axes();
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
}

impl QuantizedStrafe {
    pub fn publish(self) {
        if !self.active || !mutation::is_allowed() || self.cmd.base() == 0 {
            return;
        }
        let Some(pawn) = live_pawn().filter(|pawn| pawn.address == self.pawn) else {
            return;
        };
        if pawn.flags().is_none_or(|flags| flags & FL_ONGROUND != 0) {
            STRAFE_GROUND_GUARDS.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if self.cmd.buttons() & (IN_ATTACK | IN_ATTACK2) != 0 {
            return;
        }
        let Some(wire_yaw) = self.cmd.view_angles().map(|v| v.yaw) else {
            return;
        };
        if !wire_yaw.is_finite() {
            return;
        }

        // Movement correction re-expresses world wish axes in the command
        // frame below. It must never invent pitch/yaw or redirect the camera.
        if self.fix && yandere_core::math::angle_diff(wire_yaw, self.real_angles[1]).abs() > 0.001 {
            STRAFE_FIX.fetch_add(1, Ordering::Relaxed);
        }

        // `airstrafe.cpp::avoid_collisions`: steer the planned wish heading around
        // an unclimbable wall when obstacle avoidance is enabled.
        let mut real_yaw = self.real_angles[1];
        if self.avoid {
            if let (Some(flags), Some(origin)) = (pawn.flags(), pawn.origin()) {
                real_yaw = avoid_collisions(
                    real_yaw,
                    origin,
                    self.velocity,
                    flags & FL_DUCKING != 0,
                    self.physics.gravity,
                    pawn,
                );
            }
        }

        // Plan timed air-strafe steps in world space, then project to post-AA wire_yaw.
        let steps = strafe_substeps_with_budget(
            self.velocity,
            real_yaw,
            (self.raw_fwd, self.raw_left),
            self.physics,
            wire_yaw,
            self.budget,
            self.accel_scale,
            self.turn_percent,
        );

        let (final_fwd, final_left) = steps[STRAFE_SUBSTEPS - 1];
        self.cmd.set_forward_move(final_fwd);
        self.cmd.set_side_move(final_left);
        self.cmd.sync_movement_buttons();

        // amphs airstrafe.cpp:520-578: always emit smooth analog subtick deltas
        // (capped at 28 steps <= CS2's 32-step limit), never coarse 8-way digital keys.
        let initial = self.impulses.unwrap_or((0.0, 0.0));
        let published = self.cmd.movement_trajectory(&steps, initial);
        if published {
            STRAFE_ANALOG.fetch_add(1, Ordering::Relaxed);
        } else {
            STRAFE_FALLBACKS.fetch_add(1, Ordering::Relaxed);
            self.cmd.clear_button_events(
                yandere_core::usercmd::IN_FORWARD
                    | yandere_core::usercmd::IN_BACK
                    | yandere_core::usercmd::IN_MOVELEFT
                    | yandere_core::usercmd::IN_MOVERIGHT,
            );
            self.cmd.clear_analog_movement_events();
            if self.digital {
                let (forward, side) = super::forecast::quantized_movement(final_fwd, final_left);
                self.cmd.set_forward_move(forward);
                self.cmd.set_side_move(side);
            }
            self.cmd.sync_movement_buttons();
        }
    }
}

fn run_edge_jump(cmd: UserCmd, enabled: bool) {
    if !enabled || !trace::available() {
        return;
    }
    let Some(pawn) = live_pawn() else {
        return;
    };
    if !on_ground(pawn) {
        return;
    }
    let (Some(origin), Some(vel)) = (pawn.origin(), pawn.abs_velocity()) else {
        return;
    };
    let next = Vec3::new(
        origin.x + vel.x * TICK_INTERVAL,
        origin.y + vel.y * TICK_INTERVAL,
        origin.z + 2.0,
    );
    if trace::trace_checked(
        next,
        Vec3::new(0.0, 0.0, -8.0),
        pawn.address,
        trace::MASK_SOLID,
    )
    .is_some_and(|hit| !hit.all_solid && hit.fraction >= EDGE_CLEAR_FRACTION)
    {
        cmd.clear_button_events(IN_JUMP);
        cmd.press_button(IN_JUMP);
        cmd.push_subtick_button(IN_JUMP, 0.0, true);
    }
}

fn run_edge_stop(cmd: UserCmd, enabled: bool) -> bool {
    if !enabled || !trace::available() {
        return false;
    }
    let Some(pawn) = live_pawn() else {
        return false;
    };
    if !on_ground(pawn) {
        return false;
    }
    let (Some(origin), Some(vel), Some(angles)) =
        (pawn.origin(), pawn.abs_velocity(), cmd.view_angles())
    else {
        return false;
    };
    if vel.x.hypot(vel.y) < 10.0 {
        return false;
    }
    let ahead = Vec3::new(
        origin.x + vel.x * TICK_INTERVAL * 2.0,
        origin.y + vel.y * TICK_INTERVAL * 2.0,
        origin.z + 2.0,
    );
    if trace::trace_checked(
        ahead,
        Vec3::new(0.0, 0.0, -8.0),
        pawn.address,
        trace::MASK_SOLID,
    )
    .is_some_and(|hit| !hit.all_solid && hit.fraction >= EDGE_CLEAR_FRACTION)
    {
        let (f, l) = super::forecast::movement_for_world(
            Vec3::new(-vel.x, -vel.y, 0.0).normalized(),
            angles.yaw,
        );
        cmd.set_forward_move(f);
        cmd.set_side_move(l);
        cmd.sync_movement_buttons();
        return true;
    }
    false
}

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
    let Some(view) = cmd.view_angles() else {
        return false;
    };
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
    cmd.set_forward_move(-1.0);
    cmd.set_side_move(if going_up { 1.0 } else { -1.0 });
    cmd.set_button(yandere_core::usercmd::IN_FORWARD, false);
    cmd.set_button(yandere_core::usercmd::IN_BACK, true);
    cmd.set_button(yandere_core::usercmd::IN_MOVELEFT, going_up);
    cmd.set_button(yandere_core::usercmd::IN_MOVERIGHT, !going_up);
    // Rotate only the command movement frame; keep the camera on the mouse so
    // fast ladder does not jerk the view (same silent pattern as Pixel Surf).
    crate::misc::camera::request_silent_view();
    let _ = cmd.write_base_view_angles_only(yandere_core::math::QAngle::new(89.0, yaw, 0.0));
    true
}

fn run_slow_walk(cmd: UserCmd, enabled: bool, speed: f32) {
    if !enabled || !speed.is_finite() {
        return;
    }
    let Some(pawn) = live_pawn() else {
        return;
    };
    if !on_ground(pawn) {
        return;
    }
    let limit = speed.clamp(0.10, 0.80);
    let fwd = cmd.forward_move();
    let side = cmd.side_move();
    let mag = fwd.hypot(side);
    if mag > limit && mag > 1e-4 {
        let factor = limit / mag;
        cmd.set_forward_move(fwd * factor);
        cmd.set_side_move(side * factor);
    }
}

pub fn on_create_move(cmd: UserCmd, state: &GameState) -> bool {
    on_create_move_with_tick(cmd, state, None)
}

/// True when an exclusive movement controller owns this command.
pub fn on_create_move_with_tick(
    cmd: UserCmd,
    state: &GameState,
    _before: Option<MovementTick>,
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
            s.misc.autostrafe,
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

    if run_fast_ladder(cmd, extra.fast_ladder) {
        yandere_core::state::set_movement_activity(false, false, false);
        return true;
    }

    if let Some(guard) = mutation::acquire() {
        if super::pixelsurf::on_create_move(cmd, surf_guide, extra.pixel_surf_silent, &guard) {
            yandere_core::state::set_movement_activity(false, false, true);
            return true;
        }
    }

    if edge_guide {
        // Sticky key from the previous command, then forget it until a fresh
        // guide is accepted this command.
        let previous = EDGE_KEY.load(Ordering::Relaxed);
        EDGE_KEY.store(-1, Ordering::Relaxed);
        if let Some(pawn) = live_pawn() {
            let camera = crate::misc::camera::real_view()
                .map(|(_, a)| a)
                .or_else(|| cmd.view_angles());
            if let (Some(origin), Some(vel), Some(camera), Some(physics)) = (
                pawn.origin(),
                pawn.abs_velocity(),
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
                    // `movement_wish_keys::encoding_control`: steer with full-strength
                    // W/A/S/D keys whose residual heading rides the command yaw, so the
                    // body rotates at most 22.5 degrees and the key stays sticky
                    // (`previous`) instead of alternating tick to tick.
                    if let Some(key) = super::forecast::encode_world_direction(
                        guide.direction,
                        camera.yaw,
                        previous,
                    ) {
                        EDGE_KEY.store(key.index, Ordering::Relaxed);
                        let command = yandere_core::math::QAngle::new(
                            camera.pitch,
                            camera.yaw + key.yaw_delta,
                            0.0,
                        );
                        // Keep the camera on the mouse like Pixel Surf so the view
                        // never follows the steering frame.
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
                            return true;
                        }
                    }
                    // Fallback: analog steering relative to the current frame.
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
                    return true;
                }
            }
        }
    }

    if run_edge_stop(cmd, extra.edgestop) {
        yandere_core::state::set_movement_activity(false, false, false);
        return true;
    }

    // One owner for jump/duck pulses. Jumpbug evaluates native jump intent
    // before bhop can release it; successful pulse ownership excludes strafe.
    let jumpbug_active = super::jumpbug::run(cmd, jumpbug_on);
    if !jumpbug_active {
        let jumped = super::bhop::run(cmd, bhop_on || extra.mini_jump);
        if extra.mini_jump && jumped {
            cmd.set_button(IN_DUCK, true);
        }
        if !jumped {
            run_edge_jump(cmd, edgejump_on);
        }
    }
    run_slow_walk(cmd, slow_walk_on, extra.slow_walk_speed);

    yandere_core::state::set_movement_activity(bhop_on || autostrafe_cfg, edge_guide, surf_guide);
    jumpbug_active
}

#[cfg(test)]
mod tests {
    use super::*;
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
        // Moving along +X (yaw 0) at 250 u/s, wanting to turn left (+Y, yaw 90):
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
        // 1.0 on both settings must reproduce the reference strafe exactly.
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
        // A larger acceleration factor changes the plan (reaches wish cap sooner).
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
        // Turn boost maps monotonically onto the blend and clamps to its bounds.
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
    fn movement_fix_rejects_non_finite_and_keeps_unit_moves() {
        assert!(movement_fix([f32::NAN, 0.0, 0.0], 1.0, 0.0, Vec3::new(100.0, 0.0, 0.0)).is_none());
        assert!(movement_fix([0.0; 3], 1.0, 0.0, Vec3::new(f32::INFINITY, 0.0, 0.0)).is_none());
        let mut accepted = 0;
        for yaw in [-180.0_f32, -90.0, -30.0, 0.0, 30.0, 90.0] {
            for vx in [-260.0_f32, -120.0, 0.0, 120.0, 260.0] {
                for vz in [-180.0_f32, 0.0, 180.0] {
                    if let Some(fix) =
                        movement_fix([0.0, yaw, 0.0], 1.0, 0.0, Vec3::new(vx, 40.0, vz))
                    {
                        accepted += 1;
                        assert_eq!(fix.forward.abs(), 1.0);
                        assert_eq!(fix.side.abs(), 1.0);
                        assert!(fix.pitch.is_finite() && fix.yaw.is_finite());
                        let fb = fix.buttons
                            & (yandere_core::usercmd::IN_FORWARD | yandere_core::usercmd::IN_BACK);
                        let lr = fix.buttons
                            & (yandere_core::usercmd::IN_MOVELEFT
                                | yandere_core::usercmd::IN_MOVERIGHT);
                        assert!(fb == yandere_core::usercmd::IN_FORWARD);
                        assert!(lr == yandere_core::usercmd::IN_MOVELEFT);
                    }
                }
            }
        }
        assert!(accepted > 0, "the grid should accept some commands");
    }

    #[test]
    fn avoid_collisions_is_inert_without_a_probe() {
        // No engine context: collision bounds cannot resolve, so the heading is
        // returned unchanged rather than steering on fabricated geometry.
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
}
