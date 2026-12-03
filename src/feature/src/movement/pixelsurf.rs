// 1:1 port of the supplied C++ pixelsurf logic.
// Native `trace_player_bbox` / `InitPlayerMovementTraceFilter` signatures are in
// `yandere_config::signatures`, but their x64 ABI/layout is still unverified;
// until verified, wall scans use `yandere_core::trace::trace_checked` + `all_solid`.
use parking_lot::Mutex;
use std::f32::consts::PI;
use yandere_config::offsets::{CSGO_INPUT_VIEW_ANGLES, DW_CSGO_INPUT};
use yandere_core::math::{QAngle, Vec3};
use yandere_core::modules;
use yandere_core::mutation::MutationGuard;
use yandere_core::pawn::Pawn;
use yandere_core::trace;
use yandere_core::usercmd::{UserCmd, FL_ONGROUND, IN_BACK, IN_FORWARD, IN_MOVELEFT, IN_MOVERIGHT};

const RAD_TO_DEG: f32 = 180.0 / PI;
const DEG_TO_RAD: f32 = PI / 180.0;
const SCAN_STEP: f32 = 1.0;
const MAX_SURFACE_NORMAL_Z: f32 = 0.7;
const PLAYER_RADIUS: f32 = 24.0;
const GROUND_TRACE_LENGTH: f32 = 2048.0;
const GROUND_OFFSET: f32 = 8.0;
const RETRY_OFFSET: f32 = 32.0;
const TRACE_MASK: u64 = 0x1c3003;

const SLIP_MIN_Z: f32 = -8.293333;
const SLIP_MAX_Z: f32 = -5.628950;

const NOTIFY_FALL_SPEED: f32 = 7.0;
const NOTIFY_REARM_SPEED: f32 = 20.0;
const NOTIFY_HORIZONTAL_Z: f32 = 0.5;
const NOTIFY_SURF_TICKS: i32 = 2;

const MOVETYPE_NOCLIP: u8 = 7;
const MOVETYPE_OBSERVER: u8 = 8;
const MOVETYPE_LADDER: u8 = 9;

#[derive(Clone, Copy, Debug)]
struct SurfaceCandidate {
    target_yaw: f32,
    distance: f32,
    surface_side: bool,
    found: bool,
}

impl Default for SurfaceCandidate {
    fn default() -> Self {
        Self {
            target_yaw: 0.0,
            distance: f32::MAX,
            surface_side: false,
            found: false,
        }
    }
}

#[derive(Default)]
struct PixelSurfState {
    surf_ticks: i32,
    notified: bool,
    last_z: f32,
    active_this_tick: bool,
}

impl PixelSurfState {
    fn reset_detection(&mut self) {
        self.surf_ticks = 0;
        self.notified = false;
        self.last_z = 0.0;
        self.active_this_tick = false;
    }
}

static STATE: Mutex<PixelSurfState> = Mutex::new(PixelSurfState {
    surf_ticks: 0,
    notified: false,
    last_z: 0.0,
    active_this_tick: false,
});

#[inline]
pub fn normalize_angle(mut angle: f32) -> f32 {
    while angle > 180.0 {
        angle -= 360.0;
    }
    while angle < -180.0 {
        angle += 360.0;
    }
    angle
}

#[inline]
pub fn turn_angle_for_speed(speed: f32, slipping: bool) -> f32 {
    if speed < 60.0 {
        return 10.0;
    }
    let ratio = (if slipping { 30.006001 } else { 29.933001 }) / speed;
    ratio.clamp(-1.0, 1.0).asin() * RAD_TO_DEG
}

pub fn reset_detection() {
    STATE.lock().reset_detection();
}

pub fn active_this_tick() -> bool {
    STATE.lock().active_this_tick
}

fn scan_surfaces(
    scan_origin: Vec3,
    pawn_address: usize,
    view_radians: f32,
    slipping: bool,
    velocity_reversed: bool,
    turn_angle: f32,
) -> SurfaceCandidate {
    const DIRECTIONS: [Vec3; 4] = [
        Vec3 {
            x: 1.0,
            y: 0.0,
            z: 0.0,
        },
        Vec3 {
            x: 0.0,
            y: 1.0,
            z: 0.0,
        },
        Vec3 {
            x: -1.0,
            y: 0.0,
            z: 0.0,
        },
        Vec3 {
            x: 0.0,
            y: -1.0,
            z: 0.0,
        },
    ];

    let mut best = SurfaceCandidate::default();
    for direction in DIRECTIONS {
        let delta = Vec3::new(direction.x * SCAN_STEP, direction.y * SCAN_STEP, 0.0);
        // TODO(ABI): replace with native `trace_player_bbox` + `InitPlayerMovementTraceFilter`
        // once their x64 ABI and `start_solid` offset in `GameTrace` are verified.
        let Some(hit) = trace::trace_checked(scan_origin, delta, pawn_address, TRACE_MASK) else {
            continue;
        };
        if hit.fraction >= 1.0 || hit.all_solid || hit.normal.z.abs() >= MAX_SURFACE_NORMAL_Z {
            continue;
        }

        let normal_yaw = normalize_angle(hit.normal.y.atan2(hit.normal.x) * RAD_TO_DEG);
        let normal_radians = normal_yaw * DEG_TO_RAD;
        let surface_side = normal_radians.sin() * view_radians.cos()
            - normal_radians.cos() * view_radians.sin()
            > 0.0;
        let parallel_yaw = normalize_angle(normal_yaw + if surface_side { -90.0 } else { 90.0 });
        let add_turn = slipping ^ velocity_reversed ^ surface_side;
        let target_yaw =
            normalize_angle(parallel_yaw + if add_turn { turn_angle } else { -turn_angle });

        let end_pos = scan_origin.add(delta.scale(hit.fraction));
        let dx = end_pos.x - scan_origin.x;
        let dy = end_pos.y - scan_origin.y;
        let distance = (dx * dx + dy * dy).sqrt() - PLAYER_RADIUS;
        if distance >= best.distance {
            continue;
        }

        best = SurfaceCandidate {
            target_yaw,
            distance,
            surface_side,
            found: true,
        };
    }
    best
}

/// Runs the pixelsurf controller for one `CreateMove` tick.
/// Returns `true` if pixelsurf took control of movement/angles this tick.
pub fn on_create_move(cmd: UserCmd, enabled: bool, silent: bool, guard: &MutationGuard) -> bool {
    {
        let mut state = STATE.lock();
        state.active_this_tick = false;
        if !enabled {
            state.reset_detection();
            return false;
        }
    }

    let Some(pawn) = (unsafe { Pawn::local() }) else {
        reset_detection();
        return false;
    };
    let health = pawn.health().unwrap_or(0);
    let flags = pawn.flags().unwrap_or(0);
    if health <= 0 || flags & FL_ONGROUND != 0 {
        reset_detection();
        return false;
    }
    if matches!(
        pawn.move_type(),
        Some(MOVETYPE_LADDER | MOVETYPE_NOCLIP | MOVETYPE_OBSERVER)
    ) {
        reset_detection();
        return false;
    }

    let Some(origin) = pawn.origin() else {
        return false;
    };
    let Some(velocity) = pawn.abs_velocity() else {
        return false;
    };
    let Some(angles) = cmd.view_angles() else {
        return false;
    };
    if !trace::available() {
        return false;
    }

    let speed = (velocity.x * velocity.x + velocity.y * velocity.y).sqrt();
    let current_pitch = angles.pitch;
    let current_yaw = normalize_angle(angles.yaw);
    let slipping = velocity.z >= SLIP_MIN_Z && velocity.z <= SLIP_MAX_Z;
    let turn_angle = turn_angle_for_speed(speed, slipping);
    let view_radians = current_yaw * DEG_TO_RAD;
    let velocity_reversed = speed >= 5.0
        && normalize_angle(velocity.y.atan2(velocity.x) * RAD_TO_DEG - current_yaw).abs() > 90.0;

    let mut best = scan_surfaces(
        origin,
        pawn.address,
        view_radians,
        slipping,
        velocity_reversed,
        turn_angle,
    );

    if !best.found {
        let ground_delta = Vec3::new(0.0, 0.0, -GROUND_TRACE_LENGTH);
        if let Some(ground_trace) =
            trace::trace_checked(origin, ground_delta, pawn.address, TRACE_MASK)
        {
            if ground_trace.fraction < 1.0 && !ground_trace.all_solid {
                let ground_distance = GROUND_TRACE_LENGTH * ground_trace.fraction;
                let offset_origin = Vec3::new(
                    origin.x - RETRY_OFFSET,
                    origin.y - RETRY_OFFSET,
                    origin.z - RETRY_OFFSET,
                );
                best = scan_surfaces(
                    offset_origin,
                    pawn.address,
                    view_radians,
                    slipping,
                    velocity_reversed,
                    turn_angle,
                );
                if !best.found {
                    let grounded_origin = Vec3::new(
                        origin.x,
                        origin.y,
                        origin.z - ground_distance + GROUND_OFFSET,
                    );
                    best = scan_surfaces(
                        grounded_origin,
                        pawn.address,
                        view_radians,
                        slipping,
                        velocity_reversed,
                        turn_angle,
                    );
                }
            }
        }
    }

    let dropping = velocity.z <= -NOTIFY_REARM_SPEED;
    if !best.found {
        let mut state = STATE.lock();
        state.surf_ticks = 0;
        if dropping {
            state.notified = false;
        }
        state.last_z = velocity.z;
        return false;
    }

    {
        let mut state = STATE.lock();
        state.surf_ticks += 1;
        let horizontal = velocity.z.abs() <= NOTIFY_HORIZONTAL_Z;
        let entered_from_fall = state.last_z <= -NOTIFY_FALL_SPEED;
        if !state.notified
            && (entered_from_fall || horizontal || state.surf_ticks >= NOTIFY_SURF_TICKS)
        {
            state.notified = true;
        }
        state.last_z = velocity.z;
        state.active_this_tick = true;
    }

    let target_angles = QAngle::new(current_pitch, best.target_yaw, 0.0);
    if !silent {
        if let Some(client) = modules::module_base("client.dll") {
            unsafe {
                guard.write(
                    client + DW_CSGO_INPUT + CSGO_INPUT_VIEW_ANGLES,
                    [target_angles.pitch, target_angles.yaw, target_angles.roll],
                );
            }
        }
    }

    cmd.set_base_view_angles(target_angles);
    let move_right = best.surface_side ^ slipping;
    cmd.set_forward_move(0.0);
    cmd.set_side_move(if move_right { -1.0 } else { 1.0 });

    let movement_buttons = IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT;
    cmd.clear_button_events(movement_buttons);
    cmd.set_button(
        if move_right {
            IN_MOVERIGHT
        } else {
            IN_MOVELEFT
        },
        true,
    );

    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_angle_wraps_into_signed_range() {
        assert!((normalize_angle(190.0) - (-170.0)).abs() < 1e-4);
        assert!((normalize_angle(-190.0) - 170.0).abs() < 1e-4);
        assert!((normalize_angle(540.0) - 180.0).abs() < 1e-4);
        assert!((normalize_angle(0.0)).abs() < 1e-4);
    }

    #[test]
    fn turn_angle_matches_low_speed_and_slip_constants() {
        assert_eq!(turn_angle_for_speed(0.0, false), 10.0);
        assert_eq!(turn_angle_for_speed(59.9, true), 10.0);
        let slip = turn_angle_for_speed(250.0, true);
        let normal = turn_angle_for_speed(250.0, false);
        assert!(slip > normal);
        assert!((slip - (30.006001_f32 / 250.0).asin() * RAD_TO_DEG).abs() < 1e-4);
        assert!((normal - (29.933001_f32 / 250.0).asin() * RAD_TO_DEG).abs() < 1e-4);
    }
}
