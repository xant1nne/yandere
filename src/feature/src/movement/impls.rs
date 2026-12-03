// Config block: 1:1 порт Celerity `src/features/movement/movement.cpp`.
// INTERVAL_PER_TICK / STANDABLE_NORMAL / edge-look clamp / trace distance — те же
// значения, что в оригинале. Вся запись в команду идёт только под MutationGuard
// (вызывается из `combat::cmd::on_create_move` после проверки allow_writes).
//
// Keybinds: пустой bind = always-on; hold/toggle доступны в popup настроек.
use parking_lot::Mutex;
#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcessId() -> u32;
}
#[link(name = "user32")]
extern "system" {
    fn GetForegroundWindow() -> *mut core::ffi::c_void;
    fn GetWindowThreadProcessId(hwnd: *mut core::ffi::c_void, pid: *mut u32) -> u32;
}
pub fn game_has_input_focus() -> bool {
    unsafe {
        let window = GetForegroundWindow();
        if window.is_null() {
            return false;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(window, &mut pid);
        pid != 0 && pid == GetCurrentProcessId()
    }
}
use yandere_core::math::Vec3;
use yandere_core::modules;
use yandere_core::mutation;
use yandere_core::pawn::Pawn;
use yandere_core::state::GameState;
use yandere_core::trace;
use yandere_core::usercmd::{UserCmd, FL_ONGROUND, IN_DUCK, IN_JUMP};

const INTERVAL_PER_TICK: f32 = 0.015625;
static STRAFE_ANALOG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static STRAFE_YAW_FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static STRAFE_FALLBACKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn strafe_diagnostics() -> String {
    use std::sync::atomic::Ordering;
    format!(
        "strafe_analog={} yaw_frames={} fallbacks={}",
        STRAFE_ANALOG.swap(0, Ordering::Relaxed),
        STRAFE_YAW_FRAMES.swap(0, Ordering::Relaxed),
        STRAFE_FALLBACKS.swap(0, Ordering::Relaxed)
    )
}
const STANDABLE_NORMAL: f32 = 0.7;
const MOVETYPE_NOCLIP: u8 = 7;
const MOVETYPE_OBSERVER: u8 = 8;
const MOVETYPE_LADDER: u8 = 9;
const EDGE_MIN_HORIZ_SPEED: f32 = 5.0;
const EDGE_LOOK_MIN: f32 = 8.0;
const EDGE_LOOK_MAX: f32 = 24.0;
const EDGE_TRACE_DIST: f32 = 128.0;
/// Точность трассы, при которой считаем, что впереди/снизу пусто.
const EDGE_CLEAR_FRACTION: f32 = 0.999;

#[derive(Default)]
struct MovementState {
    /// c_jumpbug::m_ducked
    jumpbug_ducked: bool,
    bind_was_down: [bool; 5],
    bind_toggled: [bool; 5],
    bind_config: [(u16, usize); 5],
}

static STATE: Mutex<MovementState> = Mutex::new(MovementState {
    jumpbug_ducked: false,
    bind_was_down: [false; 5],
    bind_toggled: [false; 5],
    bind_config: [(0, 0); 5],
});
type GuideKey = (usize, i32, bool, bool);
static GUIDE_CACHE: Mutex<Option<(GuideKey, Option<super::forecast::Guide>)>> = Mutex::new(None);

fn cached_guide(
    pawn: Pawn,
    cmd: UserCmd,
    origin: Vec3,
    velocity: Vec3,
    edge: bool,
    surf: bool,
    physics: Option<super::forecast::Physics>,
) -> Option<super::forecast::Guide> {
    let key = (pawn.address, cmd.client_tick(), edge, surf);
    if let Some((previous, guide)) = *GUIDE_CACHE.lock() {
        if previous == key {
            return guide;
        }
    }
    let guide = if edge {
        physics.and_then(|p| super::forecast::edge(origin, velocity, pawn.address, p))
    } else {
        None
    }
    .or_else(|| {
        if surf {
            super::forecast::pixel_surf(origin, velocity, pawn.address)
        } else {
            None
        }
    });
    *GUIDE_CACHE.lock() = Some((key, guide));
    guide
}
impl MovementState {
    fn bind(
        &mut self,
        index: usize,
        cfg: yandere_config::settings::MovementBind,
        enabled: bool,
    ) -> bool {
        if !enabled || self.bind_config[index] != (cfg.key, cfg.mode) {
            self.bind_was_down[index] = false;
            self.bind_toggled[index] = false;
            self.bind_config[index] = (cfg.key, cfg.mode);
        }
        if !enabled {
            return false;
        }
        let down = cfg.key != 0 && cfg.key <= 0xFF && yandere_core::input::key_down(cfg.key);
        binding_active(
            cfg,
            down,
            &mut self.bind_was_down[index],
            &mut self.bind_toggled[index],
        )
    }
}

fn binding_active(
    cfg: yandere_config::settings::MovementBind,
    down: bool,
    was_down: &mut bool,
    toggled: &mut bool,
) -> bool {
    if cfg.key == 0 {
        return true;
    }
    if cfg.mode == 2 && down && !*was_down {
        *toggled = !*toggled;
    }
    *was_down = down;
    match cfg.mode {
        0 => true,
        2 => *toggled,
        _ => down,
    }
}

/// `movement::local_player()`: живой пехотинец не на ladder/noclip.
fn local_player() -> Option<Pawn> {
    let pawn = unsafe { Pawn::local() }?;
    if pawn.health().unwrap_or(0) <= 0 {
        return None;
    }
    match pawn.move_type() {
        Some(MOVETYPE_LADDER) | Some(MOVETYPE_NOCLIP) | Some(MOVETYPE_OBSERVER) => None,
        _ => Some(pawn),
    }
}

#[inline]
fn on_ground(pawn: Pawn) -> bool {
    pawn.flags()
        .map(|flags| flags & FL_ONGROUND != 0)
        .unwrap_or(false)
}

#[derive(Default)]
struct BhopCycle {
    output_down: bool,
    seen_airborne: bool,
    last_cmd: i64,
}
static BHOP_CYCLE: Mutex<BhopCycle> = Mutex::new(BhopCycle {
    output_down: false,
    seen_airborne: false,
    last_cmd: 0,
});

/// Subtick bhop with clean launch/descent cycle: holds jump while rising,
/// releases on descent for a clean UP-edge before landing, never double-presses.
fn run_bhop(cmd: UserCmd, bhop: bool) {
    if !bhop {
        *BHOP_CYCLE.lock() = BhopCycle::default();
        return;
    }
    let held = (cmd.buttons() | cmd.base_buttons()) & IN_JUMP != 0;
    let Some(pawn) = local_player() else {
        *BHOP_CYCLE.lock() = BhopCycle::default();
        return;
    };
    if !pawn.alive() || matches!(pawn.move_type(), None | Some(7 | 8 | 9)) {
        *BHOP_CYCLE.lock() = BhopCycle::default();
        return;
    }
    let mut cycle = BHOP_CYCLE.lock();
    if !held && !cycle.output_down {
        return;
    }
    let grounded = on_ground(pawn);
    let vz = pawn.abs_velocity().map(|v| v.z).unwrap_or(0.0);
    let cmd_num = cmd.command_number();
    if cmd_num != 0 && cmd_num == cycle.last_cmd {
        // Same command rebuilt within one tick: reapply without advancing cycle.
        if cycle.output_down {
            cmd.set_button(IN_JUMP, true);
        } else {
            cmd.set_button(IN_JUMP, false);
            cmd.clear_button_events(IN_JUMP);
        }
        return;
    }
    cycle.last_cmd = cmd_num;

    if cycle.output_down && !grounded && vz > 0.0 {
        cycle.seen_airborne = true;
    }

    if grounded {
        if held && !cycle.output_down {
            cmd.clear_button_events(IN_JUMP);
            cmd.press_button(IN_JUMP);
            cmd.push_subtick_button(IN_JUMP, 0.0, true);
            cycle.output_down = true;
            cycle.seen_airborne = false;
        } else if !held {
            cmd.set_button(IN_JUMP, false);
            cmd.clear_button_events(IN_JUMP);
            cycle.output_down = false;
            cycle.seen_airborne = false;
        }
        return;
    }

    // Airborne: keep jump held only while actively ascending (> 50 u/s);
    // release near apex/descent so landing always has a clean UP-edge even on stairs/slopes.
    if cycle.output_down && held && vz > 50.0 {
        cmd.set_button(IN_JUMP, true);
        cmd.clear_button_events(IN_JUMP);
    } else {
        cmd.set_button(IN_JUMP, false);
        cmd.clear_button_events(IN_JUMP);
        cycle.output_down = false;
        cycle.seen_airborne = false;
    }
}

/// c_autostrafe::run: в воздухе с зажатым прыжком подставляет side-move и
/// соответствующий MOVE-бит. Направление берётся из mouse delta, при нуле —
/// чередуется по чётности тика (в оригинале — m_command_number).
fn run_autostrafe(cmd: UserCmd, autostrafe: bool) {
    if !autostrafe {
        return;
    }
    let Some(pawn) = local_player() else {
        return;
    };
    if on_ground(pawn) {
        return;
    }
    if cmd.base() == 0 {
        return;
    }
    let physics = super::forecast::Physics::live_or_default();
    let Some(velocity) = pawn.abs_velocity() else {
        return;
    };
    let Some(angles) = cmd.view_angles() else {
        return;
    };
    if yandere_core::input::key_down(0x10) {
        return;
    }
    let (sin, cos) = angles.yaw.to_radians().sin_cos();
    let forward = cmd.forward_move();
    let side = cmd.side_move();
    let desired = if forward.abs() + side.abs() > 0.01 {
        Vec3::new(cos * forward - sin * side, sin * forward + cos * side, 0.0)
    } else {
        Vec3::new(cos, sin, 0.0)
    };
    let sign = strafe_side(cmd.mouse_dx(), cmd.command_number());
    let wish = super::forecast::strafe(velocity, desired, sign, physics);
    let (forward, side) = super::forecast::movement_for_world(wish, angles.yaw);
    cmd.set_forward_move(forward);
    cmd.set_side_move(side);
    cmd.sync_movement_buttons();
    STRAFE_ANALOG.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Publishes 8-step subtick strafe trajectory on Drop (after AA/shot angle writes).
pub struct QuantizedStrafe(Option<(UserCmd, Vec3)>);
impl QuantizedStrafe {
    pub fn begin(cmd: UserCmd, state: &GameState) -> Self {
        let enabled = state.try_settings().is_some_and(|s| s.misc.autostrafe);
        let active = enabled
            && !yandere_core::input::key_down(0x10)
            && local_player().is_some_and(|pawn| !on_ground(pawn));
        if !active {
            return Self(None);
        }
        let Some(view) = crate::misc::camera::real_view()
            .map(|(_, a)| a)
            .or_else(|| cmd.view_angles())
        else {
            return Self(None);
        };
        let (sin, cos) = view.yaw.to_radians().sin_cos();
        let fwd = cmd.forward_move();
        let side = cmd.side_move();
        let desired = if fwd.abs() + side.abs() > 0.01 {
            Vec3::new(cos * fwd - sin * side, sin * fwd + cos * side, 0.0)
        } else {
            Vec3::new(cos, sin, 0.0)
        };
        Self(Some((cmd, desired)))
    }
}
impl Drop for QuantizedStrafe {
    fn drop(&mut self) {
        if let Some((cmd, desired)) = self.0 {
            let digital = crate::cvar::read_number("sv_quantize_movement_input")
                .is_some_and(|v| v.is_finite() && v != 0.0);
            let view_steps = crate::cvar::read_number("sv_subtick_movement_view_angles")
                .is_some_and(|v| v.is_finite() && v != 0.0);
            let Some(view) = cmd.view_angles() else {
                return;
            };
            let plan = super::forecast::strafe_trajectory(
                UserCmd::local_velocity(),
                desired,
                strafe_side(cmd.mouse_dx(), cmd.command_number()),
                super::forecast::Physics::live_or_default(),
                view.yaw,
            );
            let initial = unsafe {
                use yandere_config::offsets::{MOVEMENT_LAST_IMPULSES, PAWN_MOVEMENT_SERVICES};
                local_player()
                    .and_then(|p| {
                        yandere_core::memory::read_ptr(p.address + PAWN_MOVEMENT_SERVICES)
                    })
                    .and_then(|p| {
                        yandere_core::memory::read::<[f32; 3]>(p + MOVEMENT_LAST_IMPULSES)
                    })
                    .map(|v| (v[0], v[1]))
            };
            if (digital && view_steps || !digital && initial.is_some())
                && cmd.movement_trajectory(&plan, initial.unwrap_or((0.0, 0.0)), digital)
            {
                STRAFE_YAW_FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return;
            }
            STRAFE_FALLBACKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if !digital {
                return;
            }
            let (forward, side) =
                super::forecast::quantized_movement(cmd.forward_move(), cmd.side_move());
            cmd.set_forward_move(forward);
            cmd.set_side_move(side);
            cmd.sync_movement_buttons();
        }
    }
}

/// c_autostrafe::run direction rule, isolated for the unit test.
#[inline]
fn strafe_side(mouse_delta: i32, command_number: i64) -> f32 {
    if mouse_delta > 1 {
        -1.0
    } else if mouse_delta < -1 {
        1.0
    } else if command_number % 2 == 0 {
        1.0
    } else {
        -1.0
    }
}

/// c_mini_jump::run: на земле с зажатым прыжком добавляет IN_DUCK.
fn run_mini_jump(cmd: UserCmd, mini_jump: bool) {
    if !mini_jump {
        return;
    }
    let Some(pawn) = local_player() else {
        return;
    };
    if !on_ground(pawn) {
        return;
    }
    let held = cmd.buttons() | cmd.base_buttons();
    if held & IN_JUMP == 0 {
        return;
    }
    cmd.add_buttons(IN_DUCK);
}

/// c_edge_jump::run: на земле, при движении к краю (трасса вперёд-вниз пустая)
/// ставит subtick jump step `when = 0` через игровой protobuf arena.
fn run_edge_jump(cmd: UserCmd, edge_jump: bool) {
    if !edge_jump || !trace::available() {
        return;
    }
    let Some(pawn) = local_player() else {
        return;
    };
    if !on_ground(pawn) {
        return;
    }
    let Some(velocity) = pawn.abs_velocity() else {
        return;
    };
    let speed = (velocity.x * velocity.x + velocity.y * velocity.y).sqrt();
    if speed < EDGE_MIN_HORIZ_SPEED {
        return;
    }
    let Some(origin) = pawn.origin() else {
        return;
    };
    let view_offset = pawn
        .view_offset_value()
        .unwrap_or(Vec3::new(0.0, 0.0, 64.0));
    let eye = origin.add(view_offset);
    let forward = Vec3::new(velocity.x, velocity.y, 0.0).normalized();
    let look = (speed * (1.0 / 64.0) * 2.0).clamp(EDGE_LOOK_MIN, EDGE_LOOK_MAX);
    let ahead = eye.add(forward.scale(look));
    let fraction = trace::trace_fraction(
        ahead,
        Vec3::new(0.0, 0.0, -EDGE_TRACE_DIST),
        pawn.address,
        trace::MASK_SOLID,
    );
    if fraction >= EDGE_CLEAR_FRACTION {
        cmd.push_subtick_button(IN_JUMP, 0.0, true);
    }
}

/// c_jumpbug::run: за тик до приземления ставит IN_DUCK, на земле — IN_JUMP.
fn run_jumpbug(cmd: UserCmd, jumpbug: bool) {
    let mut state = STATE.lock();
    if !jumpbug {
        state.jumpbug_ducked = false;
        return;
    }
    let Some(pawn) = local_player() else {
        state.jumpbug_ducked = false;
        return;
    };
    if on_ground(pawn) {
        if state.jumpbug_ducked {
            cmd.clear_button_events(IN_DUCK | IN_JUMP);
            cmd.set_button(IN_DUCK, false);
            cmd.press_button(IN_JUMP);
            cmd.push_subtick_button(IN_JUMP, 0.0, true);
            state.jumpbug_ducked = false;
        }
        return;
    }
    if state.jumpbug_ducked || !trace::available() {
        return;
    }
    let (Some(origin), Some(velocity)) = (pawn.origin(), pawn.abs_velocity()) else {
        return;
    };
    if velocity.z >= 0.0 {
        return;
    }
    let mut end = origin.add(velocity.scale(INTERVAL_PER_TICK));
    end.z -= 2.0;
    let result = trace::trace(origin, end.sub(origin), pawn.address, trace::MASK_SOLID);
    if result.fraction >= 1.0 {
        return;
    }
    if result.normal.z < STANDABLE_NORMAL {
        return;
    }
    cmd.clear_button_events(IN_JUMP);
    cmd.add_buttons(IN_DUCK);
    state.jumpbug_ducked = true;
}

pub fn shutdown() {
    yandere_core::state::set_movement_activity(false, false, false);
    super::recorder::stop();
    *GUIDE_CACHE.lock() = None;
}

/// Порядок вызовов как в Celerity dispatcher: autostrafe → bhop → mini jump →
/// edge jump → jumpbug.
pub fn on_create_move(cmd: UserCmd, state: &GameState) {
    let (
        allow_writes,
        bhop_on,
        autostrafe,
        mini_jump,
        edgejump_on,
        jumpbug_on,
        bhop_bind,
        edgejump_bind,
        jumpbug_bind,
        extra,
        menu_open,
    ) = {
        let Some(s) = state.try_settings() else {
            yandere_core::state::set_movement_activity(false, false, false);
            return;
        };
        let m = &s.misc;
        (
            m.allow_writes,
            m.bhop,
            m.autostrafe,
            m.movement.mini_jump,
            m.movement.edgejump,
            m.movement.jumpbug,
            m.movement.bhop_bind,
            m.movement.edgejump_bind,
            m.movement.jumpbug_bind,
            m.movement.clone(),
            yandere_render::menu::is_menu_open(),
        )
    };
    if !allow_writes
        || !mutation::is_allowed()
        || modules::build_supported() != Some(true)
        || menu_open
        || !game_has_input_focus()
    {
        yandere_core::state::set_movement_activity(false, false, false);
        *STATE.lock() = MovementState::default();
        *GUIDE_CACHE.lock() = None;
        super::pixelsurf::reset_detection();
        return;
    }
    if !bhop_on
        && !autostrafe
        && !mini_jump
        && !edgejump_on
        && !jumpbug_on
        && !extra.edgebug
        && !extra.pixel_surf
        && !extra.edgestop
    {
        yandere_core::state::set_movement_activity(false, false, false);
        return;
    }
    let Some(guard) = mutation::acquire() else {
        yandere_core::state::set_movement_activity(false, false, false);
        return;
    };
    let (bhop, edgejump, jumpbug) = {
        let mut runtime = STATE.lock();
        (
            runtime.bind(0, bhop_bind, bhop_on),
            runtime.bind(1, edgejump_bind, edgejump_on),
            runtime.bind(2, jumpbug_bind, jumpbug_on),
        )
    };
    yandere_core::state::set_movement_activity(bhop, edgejump, jumpbug);
    let (edge_guide, surf_guide) = {
        let mut runtime = STATE.lock();
        (
            runtime.bind(3, extra.edge_guide_bind, extra.edgebug),
            runtime.bind(4, extra.surf_bind, extra.pixel_surf),
        )
    };
    if super::pixelsurf::on_create_move(cmd, surf_guide, extra.pixel_surf_silent, &guard) {
        return;
    }
    // Landing prediction may return early; strafe must run on that command too.
    // Read held input before bhop clears airborne jump events.
    run_autostrafe(cmd, autostrafe);
    if let Some(pawn) = (edge_guide || extra.edgestop || (extra.prediction_bhop && bhop))
        .then(local_player)
        .flatten()
    {
        if let (Some(origin), Some(velocity), Some(angles)) =
            (pawn.origin(), pawn.abs_velocity(), cmd.view_angles())
        {
            let physics = if edge_guide || (extra.prediction_bhop && bhop) {
                super::forecast::Physics::live()
            } else {
                None
            };
            let guide = if edge_guide {
                cached_guide(pawn, cmd, origin, velocity, edge_guide, false, physics)
            } else {
                None
            };
            if let Some(guide) = guide {
                let (forward, side) =
                    super::forecast::movement_for_world(guide.direction, angles.yaw);
                cmd.set_forward_move(forward);
                cmd.set_side_move(side);
                cmd.clear_button_events(IN_DUCK);
                cmd.set_button(IN_DUCK, guide.duck);
                cmd.clear_button_events(IN_JUMP);
                cmd.set_button(IN_JUMP, false);
                return;
            }
            if extra.edgestop && on_ground(pawn) && trace::available() {
                let ahead = origin
                    .add(Vec3::new(velocity.x, velocity.y, 0.0).scale(INTERVAL_PER_TICK * 2.0));
                if trace::trace_fraction(
                    ahead.add(Vec3::new(0.0, 0.0, 2.0)),
                    Vec3::new(0.0, 0.0, -8.0),
                    pawn.address,
                    trace::MASK_SOLID,
                ) >= EDGE_CLEAR_FRACTION
                {
                    let (forward, side) = super::forecast::movement_for_world(
                        Vec3::new(-velocity.x, -velocity.y, 0.0).normalized(),
                        angles.yaw,
                    );
                    cmd.set_forward_move(forward);
                    cmd.set_side_move(side);
                    return;
                }
            }
            if extra.prediction_bhop
                && bhop
                && !on_ground(pawn)
                && (cmd.buttons() | cmd.base_buttons()) & IN_JUMP != 0
            {
                if let Some(fraction) = physics.and_then(|p| {
                    super::forecast::landing_fraction(origin, velocity, pawn.address, p)
                }) {
                    cmd.clear_button_events(IN_JUMP);
                    let when = (fraction + 0.001).clamp(0.0, f32::from_bits(1.0f32.to_bits() - 1));
                    if cmd.push_subtick_button(IN_JUMP, when, true) {
                        return;
                    }
                }
            }
        }
    }
    run_bhop(cmd, bhop);
    run_mini_jump(cmd, mini_jump);
    run_edge_jump(cmd, edgejump);
    run_jumpbug(cmd, jumpbug);
}

#[cfg(test)]
mod tests {
    use super::strafe_side;

    #[test]
    fn toggle_binding_changes_only_on_rising_edges() {
        use yandere_config::settings::MovementBind;
        let mut previous = false;
        let mut toggled = false;
        let cfg = MovementBind { key: 0x56, mode: 2 };
        for (down, expected) in [
            (false, false),
            (true, true),
            (true, true),
            (false, true),
            (true, false),
        ] {
            assert_eq!(
                super::binding_active(cfg, down, &mut previous, &mut toggled),
                expected
            );
        }
        assert!(super::binding_active(
            MovementBind::default(),
            false,
            &mut previous,
            &mut toggled
        ));
    }

    #[test]
    fn strafe_side_matches_celerity_rules() {
        // Mouse moving right/left overrides the parity fallback.
        assert_eq!(strafe_side(2, 0), -1.0);
        assert_eq!(strafe_side(-2, 0), 1.0);
        // Inside the dead zone the direction alternates per tick.
        assert_eq!(strafe_side(0, 0), 1.0);
        assert_eq!(strafe_side(0, 1), -1.0);
        assert_eq!(strafe_side(1, 2), 1.0);
        assert_eq!(strafe_side(-1, 3), -1.0);
    }
}
