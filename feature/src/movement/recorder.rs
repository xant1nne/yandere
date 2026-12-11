// Config: movement-only routes, no attack/use/reload recording or teleportation.
// Offsets: command/subtick layout is aliased by yandere_core::usercmd.
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        LazyLock,
    },
    time::Instant,
};
use yandere_core::{
    math::{angle_diff, Vec3},
    pawn::Pawn,
    state::GameState,
    usercmd::{UserCmd, IN_BACK, IN_DUCK, IN_FORWARD, IN_JUMP, IN_MOVELEFT, IN_MOVERIGHT},
};
const FORMAT_VERSION: u32 = 2;
const MAX_FRAMES: usize = 64 * 60 * 20;
const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;
const MAX_START_ERROR: f32 = 16.0;
const MAX_DRIFT: f32 = 48.0;
const MOVEMENT_MASK: u64 = IN_JUMP | IN_DUCK | IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT;
const MAX_GHOST_SEGMENTS: usize = 256;
#[derive(Clone, Serialize, Deserialize)]
pub struct Frame {
    tick: i32,
    position: [f32; 3],
    angles: [f32; 2],
    movement: [f32; 3],
    buttons: u64,
    camera: [f32; 2],
    events: Vec<yandere_core::usercmd::MovementEvent>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Route {
    version: u32,
    map: String,
    frames: Vec<Frame>,
}
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Idle,
    ArmRecord,
    Record,
    ArmPlay,
    Play,
    Paused,
}
struct Recorder {
    route: Route,
    mode: Mode,
    cursor: usize,
    last_command: i64,
    last_tick: i32,
    status: String,
    map_check: Instant,
    step_once: bool,
}
static ACTIVE: AtomicBool = AtomicBool::new(false);
static FILE_BUSY: AtomicBool = AtomicBool::new(false);
static RECORDER: LazyLock<Mutex<Recorder>> = LazyLock::new(|| {
    Mutex::new(Recorder {
        route: Route {
            version: FORMAT_VERSION,
            map: String::new(),
            frames: Vec::new(),
        },
        mode: Mode::Idle,
        cursor: 0,
        last_command: -1,
        last_tick: -1,
        status: "Idle".into(),
        map_check: Instant::now(),
        step_once: false,
    })
});
pub fn needs_commands() -> bool {
    ACTIVE.load(Ordering::Acquire)
}
fn set_mode(r: &mut Recorder, mode: Mode, status: &str) {
    r.mode = mode;
    r.status = status.into();
    ACTIVE.store(
        !matches!(mode, Mode::Idle | Mode::Paused),
        Ordering::Release,
    );
}
pub fn record() {
    let mut r = RECORDER.lock();
    r.route.frames.clear();
    r.route.map.clear();
    r.cursor = 0;
    r.last_command = -1;
    r.last_tick = -1;
    r.step_once = false;
    set_mode(&mut r, Mode::ArmRecord, "Waiting for first command");
}
pub fn play() {
    let mut r = RECORDER.lock();
    r.step_once = false;
    if r.route.frames.is_empty() {
        r.status = "No route loaded".into();
        return;
    }
    if r.cursor >= r.route.frames.len() {
        r.cursor = 0;
    }
    r.last_command = -1;
    r.last_tick = -1;
    set_mode(&mut r, Mode::ArmPlay, "Checking start position");
}
pub fn pause() {
    let mut r = RECORDER.lock();
    if matches!(r.mode, Mode::ArmPlay | Mode::Play) {
        set_mode(&mut r, Mode::Paused, "Paused");
    }
}
pub fn stop() {
    let mut r = RECORDER.lock();
    r.step_once = false;
    set_mode(&mut r, Mode::Idle, "Stopped");
}
pub fn clear() {
    stop();
    let mut r = RECORDER.lock();
    r.route.frames.clear();
    r.cursor = 0;
}
pub fn seek(frame: usize) -> bool {
    let mut r = RECORDER.lock();
    if !matches!(r.mode, Mode::Idle | Mode::Paused) || frame >= r.route.frames.len() {
        return false;
    }
    r.cursor = frame;
    true
}
pub fn step() {
    let mut r = RECORDER.lock();
    if matches!(r.mode, Mode::Idle | Mode::Paused) && r.cursor < r.route.frames.len() {
        r.step_once = true;
        r.last_command = -1;
        set_mode(&mut r, Mode::ArmPlay, "Checking step position");
    }
}
pub fn info() -> yandere_render::movement_ui::Info {
    let r = RECORDER.lock();
    yandere_render::movement_ui::Info {
        status: r.status.clone(),
        cursor: r.cursor,
        total: r.route.frames.len(),
        recording: r.mode == Mode::Record,
        record_active: matches!(r.mode, Mode::ArmRecord | Mode::Record),
        play_active: matches!(r.mode, Mode::ArmPlay | Mode::Play),
        playing: r.mode == Mode::Play,
        map: r.route.map.clone(),
    }
}
fn path(name: &str) -> Result<std::path::PathBuf, String> {
    if !yandere_config::storage::Storage::validate_name(name) {
        return Err("Invalid route name".into());
    }
    let dir = yandere_config::storage::default_dir()
        .parent()
        .ok_or("missing profile directory")?
        .join("movement");
    Ok(dir.join(format!("{name}.json")))
}
pub fn save(name: &str) -> Result<(), String> {
    let route = RECORDER.lock().route.clone();
    if route.frames.is_empty() {
        return Err("Nothing recorded".into());
    }
    validate(&route)?;
    let path = path(name)?;
    std::fs::create_dir_all(path.parent().ok_or("missing directory")?)
        .map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(&route).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err("Route file is too large".into());
    }
    yandere_config::storage::atomic_write(&path, &bytes).map_err(|e| e.to_string())
}
pub fn load(name: &str) -> Result<(), String> {
    let bytes = yandere_config::storage::read_bounded(&path(name)?, MAX_FILE_BYTES)
        .map_err(|e| e.to_string())?;
    let route: Route = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    validate(&route)?;
    let mut r = RECORDER.lock();
    r.route = route;
    r.cursor = 0;
    r.last_command = -1;
    set_mode(&mut r, Mode::Idle, "Route loaded");
    Ok(())
}
/// File IO runs outside the menu/render lock; only one operation may be pending.
pub fn file_action(name: String, loading: bool) {
    if FILE_BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let result = std::thread::Builder::new()
        .name("yandere-route-io".into())
        .spawn(move || {
            let result = if loading { load(&name) } else { save(&name) };
            let mut r = RECORDER.lock();
            r.status = match result {
                Ok(()) => {
                    if loading {
                        "Route loaded".into()
                    } else {
                        "Route saved".into()
                    }
                }
                Err(error) => format!("Route IO: {error}"),
            };
            FILE_BUSY.store(false, Ordering::Release);
        });
    if let Err(error) = result {
        FILE_BUSY.store(false, Ordering::Release);
        RECORDER.lock().status = format!("Route worker: {error}");
    }
}

fn validate(route: &Route) -> Result<(), String> {
    if route.version != FORMAT_VERSION
        || route.map.is_empty()
        || route.map.len() > 256
        || route.frames.is_empty()
        || route.frames.len() > MAX_FRAMES
    {
        return Err("Unsupported route format or size".into());
    }
    let mut last: Option<i32> = None;
    for frame in &route.frames {
        if frame.tick < 0
            || last.is_some_and(|t| t.checked_add(1) != Some(frame.tick))
            || frame
                .position
                .iter()
                .chain(frame.angles.iter())
                .chain(frame.movement.iter())
                .any(|v| !v.is_finite())
            || frame.movement.iter().any(|v| v.abs() > 1.0)
            || frame.buttons & !MOVEMENT_MASK != 0
            || frame.camera.iter().any(|v| !v.is_finite())
            || frame.events.len() > 64
            || frame
                .events
                .iter()
                .any(|&(flags, button, _, when, f, side, yaw)| {
                    flags & !0x5f != 0
                        || button & !MOVEMENT_MASK != 0
                        || ![when, f, side, yaw].iter().all(|v| v.is_finite())
                        || !(0.0..1.0).contains(&when)
                        || f.abs() > 2.0
                        || side.abs() > 2.0
                        || yaw.abs() > 180.0
                })
        {
            return Err("Invalid movement frame".into());
        }
        last = Some(frame.tick);
    }
    Ok(())
}

pub fn playback(cmd: UserCmd, state: &GameState) -> bool {
    let Some(settings) = state.try_settings().map(|s| s.clone()) else {
        return false;
    };
    let mut r = RECORDER.lock();
    if !matches!(r.mode, Mode::ArmPlay | Mode::Play) {
        return false;
    }
    let menu_open = yandere_render::menu::is_menu_open();
    if menu_open && r.mode == Mode::ArmPlay {
        return false;
    }
    if !settings.misc.allow_writes
        || menu_open
        || !yandere_core::mutation::is_allowed()
        || yandere_core::modules::build_supported() != Some(true)
        || !super::impls::game_has_input_focus()
    {
        set_mode(
            &mut r,
            Mode::Paused,
            "Playback paused: writes, menu or focus",
        );
        return false;
    }
    drop(settings);
    if yandere_core::input::key_down(0x1b) {
        set_mode(&mut r, Mode::Idle, "Aborted by Escape");
        return false;
    }
    let Some(pawn) = (unsafe { Pawn::local() }) else {
        set_mode(&mut r, Mode::Paused, "Local pawn unavailable");
        return false;
    };
    if pawn.health().unwrap_or(0) <= 0 {
        set_mode(&mut r, Mode::Paused, "Playback paused: dead");
        return false;
    }
    let Some(position) = pawn.origin() else {
        set_mode(&mut r, Mode::Paused, "Position unavailable");
        return false;
    };
    if r.cursor >= r.route.frames.len() {
        set_mode(&mut r, Mode::Idle, "Playback complete");
        return false;
    }
    if r.mode == Mode::ArmPlay || r.map_check.elapsed().as_millis() >= 500 {
        if yandere_core::engine::map_name().as_deref() != Some(r.route.map.as_str()) {
            set_mode(&mut r, Mode::Paused, "Map does not match route");
            return false;
        }
        r.map_check = Instant::now();
    }
    let replay = cmd.command_number() == r.last_command;
    if !replay && r.mode == Mode::Play && r.last_tick.checked_add(1) != Some(cmd.client_tick()) {
        set_mode(&mut r, Mode::Paused, "Playback paused: tick discontinuity");
        return false;
    }
    let frame = r.route.frames[if replay {
        r.cursor.saturating_sub(1)
    } else {
        r.cursor
    }]
    .clone();
    let expected = Vec3::new(frame.position[0], frame.position[1], frame.position[2]);
    let tolerance = if r.mode == Mode::ArmPlay {
        MAX_START_ERROR
    } else {
        MAX_DRIFT
    };
    if position.distance_to(expected) > tolerance {
        set_mode(
            &mut r,
            Mode::Paused,
            "Position differs from route; realign or seek",
        );
        return false;
    }
    let Some(_current) = cmd.view_angles() else {
        set_mode(&mut r, Mode::Paused, "View angles unavailable");
        return false;
    };
    let Some((_, camera)) = crate::misc::camera::real_view() else {
        set_mode(&mut r, Mode::Paused, "Camera unavailable");
        return false;
    };
    let yaw_delta = angle_diff(frame.camera[1], camera.yaw);
    let pitch_delta = angle_diff(frame.camera[0], camera.pitch);
    if !replay && (yaw_delta.abs() > 0.01 || pitch_delta.abs() > 0.01) {
        let parameters = (
            crate::cvar::read_command_number("sensitivity"),
            crate::cvar::read_command_number("m_yaw"),
            crate::cvar::read_command_number("m_pitch"),
        );
        let (Some(sensitivity), Some(yaw), Some(pitch)) = parameters else {
            set_mode(&mut r, Mode::Paused, "Mouse sensitivity cvars unavailable");
            return false;
        };
        if !sensitivity.is_finite()
            || sensitivity <= 0.0
            || !yaw.is_finite()
            || yaw.abs() < 1e-6
            || !pitch.is_finite()
            || pitch.abs() < 1e-6
        {
            set_mode(&mut r, Mode::Paused, "Invalid mouse sensitivity");
            return false;
        }
        if yandere_core::input::try_send_mouse_delta(
            (-yaw_delta as f64 / (sensitivity * yaw)).clamp(-2048.0, 2048.0) as f32,
            (pitch_delta as f64 / (sensitivity * pitch)).clamp(-2048.0, 2048.0) as f32,
        )
        .is_none()
        {
            set_mode(&mut r, Mode::Paused, "Mouse input failed");
            return false;
        }
    }
    // Reproduce the recorded command frame exactly; visible camera follows mouse input.
    let mut ok = cmd.set_base_view_angles(yandere_core::math::QAngle::new(
        frame.angles[0],
        frame.angles[1],
        0.0,
    )) && cmd.set_forward_move(frame.movement[0])
        && cmd.set_side_move(frame.movement[1])
        && cmd.set_up_move(frame.movement[2]);
    for bit in [
        IN_JUMP,
        IN_DUCK,
        IN_FORWARD,
        IN_BACK,
        IN_MOVELEFT,
        IN_MOVERIGHT,
    ] {
        cmd.clear_button_events(bit);
        ok &= cmd.set_button(bit, frame.buttons & bit != 0);
    }
    ok &= cmd.replace_movement_events(&frame.events, MOVEMENT_MASK);
    crate::misc::camera::request_silent_view();
    if !ok {
        set_mode(&mut r, Mode::Paused, "Command write failed");
        return true;
    }
    if replay {
        return true;
    }
    r.last_command = cmd.command_number();
    r.last_tick = cmd.client_tick();
    r.cursor += 1;
    if r.step_once {
        r.step_once = false;
        set_mode(&mut r, Mode::Paused, "Step complete");
    } else {
        r.mode = Mode::Play;
        r.status = format!("Playing {} / {}", r.cursor, r.route.frames.len());
    }
    if r.cursor >= r.route.frames.len() {
        set_mode(&mut r, Mode::Idle, "Playback complete");
    }
    true
}

pub fn capture(cmd: UserCmd, _state: &GameState) {
    let menu_open = yandere_render::menu::is_menu_open();
    let mut r = RECORDER.lock();
    if !matches!(r.mode, Mode::ArmRecord | Mode::Record) {
        return;
    }
    if menu_open || !super::impls::game_has_input_focus() {
        return;
    }
    if r.route.frames.len() >= MAX_FRAMES {
        set_mode(&mut r, Mode::Idle, "Recording limit reached");
        return;
    }
    if cmd.command_number() == r.last_command || cmd.client_tick() <= r.last_tick {
        return;
    }
    if r.mode == Mode::Record && r.last_tick.checked_add(1) != Some(cmd.client_tick()) {
        set_mode(&mut r, Mode::Idle, "Recording stopped: tick discontinuity");
        return;
    }
    let Some(pawn) = (unsafe { Pawn::local() }) else {
        return;
    };
    if pawn.health().unwrap_or(0) <= 0 {
        set_mode(&mut r, Mode::Idle, "Recording stopped: dead");
        return;
    }
    let (Some(position), Some(angles)) = (pawn.origin(), cmd.view_angles()) else {
        return;
    };
    if r.mode == Mode::ArmRecord {
        let Some(map) = yandere_core::engine::map_name() else {
            return;
        };
        r.route.map = map;
        r.mode = Mode::Record;
        r.map_check = Instant::now();
    }
    if r.map_check.elapsed().as_millis() >= 500 {
        if yandere_core::engine::map_name().as_deref() != Some(r.route.map.as_str()) {
            set_mode(&mut r, Mode::Idle, "Recording stopped: map changed");
            return;
        }
        r.map_check = Instant::now();
    }
    let Some(events) = cmd.movement_events(MOVEMENT_MASK) else {
        set_mode(&mut r, Mode::Idle, "Movement timeline unavailable");
        return;
    };
    let Some((_, camera)) = crate::misc::camera::real_view() else {
        return;
    };
    let frame = Frame {
        tick: cmd.client_tick(),
        position: [position.x, position.y, position.z],
        angles: [angles.pitch, angles.yaw],
        movement: [cmd.forward_move(), cmd.side_move(), cmd.up_move()],
        buttons: (cmd.buttons() | cmd.base_buttons()) & MOVEMENT_MASK,
        camera: [camera.pitch, camera.yaw],
        events,
    };
    if frame
        .position
        .iter()
        .chain(frame.angles.iter())
        .chain(frame.movement.iter())
        .any(|v| !v.is_finite())
    {
        set_mode(&mut r, Mode::Idle, "Invalid command values");
        return;
    }
    r.last_tick = frame.tick;
    r.last_command = cmd.command_number();
    r.route.frames.push(frame);
    r.cursor = r.route.frames.len();
    r.status = format!("Recording {} frames", r.cursor);
}

pub fn draw(dl: &mut yandere_render::DrawList, state: &GameState) {
    let r = RECORDER.lock();
    if r.route.frames.len() < 2 {
        return;
    }
    let snapshot = state.snapshot();
    if !snapshot.valid {
        return;
    }
    if yandere_core::engine::map_name().as_deref() != Some(r.route.map.as_str()) {
        return;
    }
    let stride = (r.route.frames.len() / MAX_GHOST_SEGMENTS).max(1);
    let mut previous = None;
    for frame in r.route.frames.iter().step_by(stride) {
        let point = yandere_core::math::w2s(
            &snapshot.view_matrix,
            Vec3::new(
                frame.position[0],
                frame.position[1],
                frame.position[2] + 2.0,
            ),
            snapshot.screen_w,
            snapshot.screen_h,
        );
        if let (Some(a), Some(b)) = (previous, point) {
            let a: yandere_core::math::Vec2 = a;
            dl.line(a.x, a.y, b.x, b.y, 1.5, [213, 112, 157, 180]);
        }
        previous = point;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn route_rejects_attack_and_non_finite_movement() {
        let frame = Frame {
            tick: 1,
            position: [0.; 3],
            angles: [0.; 2],
            movement: [0.; 3],
            buttons: 1,
            camera: [0.0; 2],
            events: vec![],
        };
        let mut route = Route {
            version: FORMAT_VERSION,
            map: "test".into(),
            frames: vec![frame],
        };
        assert!(validate(&route).is_err());
        route.frames[0].buttons = IN_JUMP;
        assert!(validate(&route).is_ok());
        route.frames[0].movement[0] = f32::NAN;
        assert!(validate(&route).is_err());
    }
}
