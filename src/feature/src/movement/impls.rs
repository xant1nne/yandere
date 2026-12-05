// Clean from-scratch movement engine for CS2:
// Subtick bhop, omnidirectional post-AA autostrafe, mini jump, edge jump, jumpbug, edge stop.
// All command writes run under MutationGuard from `combat::cmd::on_create_move`.
use super::forecast::STRAFE_SUBSTEPS;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use yandere_config::offsets::{MOVEMENT_LAST_IMPULSES, PAWN_MOVEMENT_SERVICES};
use yandere_config::settings::MovementBind;
use yandere_core::{
    math::{angle_diff, Vec3},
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
const VK_SHIFT: u16 = 0x10;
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

fn movement_impulses(pawn: Pawn) -> Option<(f32, f32)> {
    let services =
        unsafe { yandere_core::memory::read_ptr(pawn.address + PAWN_MOVEMENT_SERVICES) }?;
    let impulses =
        unsafe { yandere_core::memory::read::<[f32; 3]>(services + MOVEMENT_LAST_IMPULSES) }?;
    impulses[..2]
        .iter()
        .all(|v| v.is_finite() && v.abs() <= 1.001)
        .then_some((impulses[0], impulses[1]))
}

static STRAFE_ANALOG: AtomicU64 = AtomicU64::new(0);
static STRAFE_YAW_FRAMES: AtomicU64 = AtomicU64::new(0);
static STRAFE_FALLBACKS: AtomicU64 = AtomicU64::new(0);
static STRAFE_GROUND_GUARDS: AtomicU64 = AtomicU64::new(0);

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
    format!(
        "strafe_analog={} yaw_frames={} fallbacks={} ground_guards={} | {} | {}",
        STRAFE_ANALOG.swap(0, Ordering::Relaxed),
        STRAFE_YAW_FRAMES.swap(0, Ordering::Relaxed),
        STRAFE_FALLBACKS.swap(0, Ordering::Relaxed),
        STRAFE_GROUND_GUARDS.swap(0, Ordering::Relaxed),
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

/// Computes optimal omnidirectional air-strafe wish direction in world space (XY).
fn compute_air_strafe_dir(
    velocity: Vec3,
    real_yaw: f32,
    raw_fwd: f32,
    raw_left: f32,
    turn_sign: f32,
    wish_cap: f32,
    acceleration: f32,
) -> Vec3 {
    let (sy, cy) = real_yaw.to_radians().sin_cos();
    let wish_yaw = if raw_fwd.abs() + raw_left.abs() > 0.01 {
        let wx = cy * raw_fwd - sy * raw_left;
        let wy = sy * raw_fwd + cy * raw_left;
        wy.atan2(wx).to_degrees()
    } else {
        real_yaw
    };

    let speed = velocity.x.hypot(velocity.y);
    if !speed.is_finite() || speed < 15.0 {
        let (s, c) = wish_yaw.to_radians().sin_cos();
        return Vec3::new(c, s, 0.0);
    }

    let vel_yaw = velocity.y.atan2(velocity.x).to_degrees();
    let delta = angle_diff(wish_yaw, vel_yaw);
    // Leave room for this substep's acceleration. dot == cap adds ZERO speed.
    let projection = (wish_cap - acceleration).clamp(0.0, speed);
    let optimal_offset = (projection / speed).acos().to_degrees();

    let strafe_yaw = if delta.abs() < 2.0 {
        vel_yaw + turn_sign * optimal_offset
    } else if delta > 0.0 {
        vel_yaw + optimal_offset
    } else {
        vel_yaw - optimal_offset
    };

    let (s, c) = strafe_yaw.to_radians().sin_cos();
    Vec3::new(c, s, 0.0)
}

fn strafe_substeps(
    mut velocity: Vec3,
    real_yaw: f32,
    raw: (f32, f32),
    turn_sign: f32,
    physics: super::forecast::Physics,
    wire_yaw: f32,
) -> [(f32, f32); STRAFE_SUBSTEPS] {
    let acceleration =
        physics.air_accelerate * physics.max_speed * TICK_INTERVAL / STRAFE_SUBSTEPS as f32;
    std::array::from_fn(|_| {
        let dir = compute_air_strafe_dir(
            velocity,
            real_yaw,
            raw.0,
            raw.1,
            turn_sign,
            physics.wish_cap,
            acceleration,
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
/// trajectory in the post-AA wire frame when dropped (after `antiaim::apply`).
pub struct QuantizedStrafe {
    cmd: UserCmd,
    pawn: usize,
    active: bool,
    real_yaw: f32,
    raw_fwd: f32,
    raw_left: f32,
    velocity: Vec3,
    impulses: Option<(f32, f32)>,
    physics: super::forecast::Physics,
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
            real_yaw: 0.0,
            raw_fwd: 0.0,
            raw_left: 0.0,
            velocity: Vec3::default(),
            impulses: None,
            physics: super::forecast::Physics::default(),
        };
        let enabled = state
            .try_settings()
            .is_some_and(|s| s.misc.allow_writes && s.misc.autostrafe);
        if !enabled || cmd.base() == 0 || yandere_core::input::key_down(VK_SHIFT) {
            return inactive;
        }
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
        let real_yaw = crate::misc::camera::real_view()
            .map(|(_, v)| v.yaw)
            .or_else(|| cmd.view_angles().map(|v| v.yaw));
        let Some(real_yaw) = real_yaw.filter(|v| v.is_finite()) else {
            return inactive;
        };
        let (raw_fwd, raw_left) = physical_wish_axes();
        Self {
            cmd,
            pawn: pawn.address,
            active: true,
            real_yaw,
            raw_fwd,
            raw_left,
            velocity,
            impulses: tick.impulses,
            physics: super::forecast::Physics::live_or_default(),
        }
    }

    pub fn cancel(&mut self) {
        self.active = false;
    }
}

impl Drop for QuantizedStrafe {
    fn drop(&mut self) {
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

        // Plan timed air-strafe steps in world space, then project to post-AA wire_yaw.
        let turn_sign = if self.cmd.mouse_dx() < 0 {
            1.0
        } else if self.cmd.mouse_dx() > 0 {
            -1.0
        } else if self.cmd.command_number() & 1 == 0 {
            1.0
        } else {
            -1.0
        };
        let steps = strafe_substeps(
            self.velocity,
            self.real_yaw,
            (self.raw_fwd, self.raw_left),
            turn_sign,
            self.physics,
            wire_yaw,
        );

        let (final_fwd, final_left) = steps[STRAFE_SUBSTEPS - 1];
        self.cmd.set_forward_move(final_fwd);
        self.cmd.set_side_move(final_left);
        self.cmd.sync_movement_buttons();

        let digital = crate::cvar::read_command_number("sv_quantize_movement_input")
            .is_some_and(|v| v >= 0.5);
        let view_steps = crate::cvar::read_command_number("sv_subtick_movement_view_angles")
            .is_some_and(|v| v >= 0.5);
        // Preserve both subtick backends. Analog deltas start from the engine's
        // previous impulses, while quantized input uses timed movement frames.
        if ((!digital && self.impulses.is_some()) || (digital && view_steps))
            && self
                .cmd
                .movement_trajectory(&steps, self.impulses.unwrap_or_default(), digital)
        {
            if digital {
                STRAFE_YAW_FRAMES.fetch_add(1, Ordering::Relaxed);
            } else {
                STRAFE_ANALOG.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            STRAFE_FALLBACKS.fetch_add(1, Ordering::Relaxed);
            if digital {
                let (forward, side) = super::forecast::quantized_movement(final_fwd, final_left);
                self.cmd.set_forward_move(forward);
                self.cmd.set_side_move(side);
                self.cmd.sync_movement_buttons();
            }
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

    if let Some(guard) = mutation::acquire() {
        if super::pixelsurf::on_create_move(cmd, surf_guide, extra.pixel_surf_silent, &guard) {
            yandere_core::state::set_movement_activity(false, false, true);
            return true;
        }
    }

    if edge_guide {
        if let Some(pawn) = live_pawn() {
            if let (Some(origin), Some(vel), Some(angles), Some(physics)) = (
                pawn.origin(),
                pawn.abs_velocity(),
                cmd.view_angles(),
                super::forecast::Physics::live(),
            ) {
                if let Some(guide) = super::forecast::edge(origin, vel, pawn.address, physics) {
                    let (f, l) = super::forecast::movement_for_world(guide.direction, angles.yaw);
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

    // Celerity dispatcher order: bhop -> mini jump -> edge jump -> jumpbug.
    // Clear airborne jump before jumpbug adds duck; retain its grounded jump.
    let jumped = super::bhop::run(cmd, bhop_on);
    if extra.mini_jump && jumped {
        cmd.set_button(IN_DUCK, true);
    }
    run_edge_jump(cmd, edgejump_on);
    super::jumpbug::run(cmd, jumpbug_on);
    run_slow_walk(cmd, slow_walk_on, extra.slow_walk_speed);

    yandere_core::state::set_movement_activity(bhop_on || autostrafe_cfg, edge_guide, surf_guide);
    false
}

#[cfg(test)]
mod tests {
    use super::*;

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
            let reference = strafe_substeps(initial, 0.0, raw, 1.0, physics, 0.0);
            assert_eq!(reference.len(), 24);
            assert!(reference
                .windows(2)
                .any(|p| (p[0].0 - p[1].0).abs() > 0.0001));
            for yaw in [-180.0f32, -37.0, 0.0, 92.0, 180.0] {
                let steps = strafe_substeps(initial, 0.0, raw, 1.0, physics, yaw);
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
    fn omnidirectional_strafe_steers_toward_wish_direction() {
        // Moving along +X (yaw 0) at 250 u/s, wanting to turn left (+Y, yaw 90):
        let dir = compute_air_strafe_dir(
            Vec3::new(250.0, 0.0, 0.0),
            0.0,
            0.0,
            1.0,
            1.0,
            30.0,
            5.859375,
        );
        assert!(dir.x > 0.05 && dir.x < 0.25 && dir.y > 0.95);
        assert!(30.0 - 250.0 * dir.x > 5.8);
    }

    #[test]
    fn toggle_bind_flips_only_on_rising_edge() {
        let mut binds = BindTracker::default();
        let cfg = MovementBind { key: 0, mode: 2 };
        assert!(binds.active(0, cfg, true));
        assert!(!binds.active(0, cfg, false));
    }
}
