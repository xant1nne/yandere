// 1:1 port of the supplied C++ pixelsurf logic.
// Native sweeps use the verified TraceShape Ray kind-2 box layout.
use parking_lot::Mutex;
use std::f32::consts::PI;
use std::sync::atomic::{AtomicU64, Ordering};
use yandere_core::math::{QAngle, Vec3};

use yandere_core::mutation::MutationGuard;
use yandere_core::pawn::Pawn;
use yandere_core::trace;
use yandere_core::usercmd::{UserCmd, FL_ONGROUND, IN_BACK, IN_FORWARD, IN_MOVELEFT, IN_MOVERIGHT};

const RAD_TO_DEG: f32 = 180.0 / PI;
const DEG_TO_RAD: f32 = PI / 180.0;
const SCAN_STEP: f32 = 4.0;
const MAX_SURFACE_NORMAL_Z: f32 = 0.7;

const GROUND_TRACE_LENGTH: f32 = 2048.0;
const GROUND_OFFSET: f32 = 8.0;
const FORECAST_TICKS: usize = 3;
const TICK_INTERVAL: f32 = 1.0 / 64.0;
const TRACE_MASK: u64 = 0x1c3003;

const SLIP_MIN_Z: f32 = -8.293333;
const SLIP_MAX_Z: f32 = -5.628950;

/// `pixel_surf_entry.hpp::pixel_hold_side_keep`: the tangent side stays sticky
/// across commands of the same wall while it is within this many degrees of the
/// camera, so the key/heading does not alternate tick to tick (leg jitter).
const PIXEL_HOLD_SIDE_KEEP: f32 = 120.0;

const NOTIFY_FALL_SPEED: f32 = 7.0;
const NOTIFY_REARM_SPEED: f32 = 20.0;
const NOTIFY_HORIZONTAL_Z: f32 = 0.5;
const NOTIFY_SURF_TICKS: i32 = 2;

const MOVETYPE_NOCLIP: u8 = 7;
const MOVETYPE_OBSERVER: u8 = 8;
const MOVETYPE_LADDER: u8 = 9;

#[inline]
fn blocked_move_type(move_type: Option<u8>) -> bool {
    matches!(
        move_type,
        Some(MOVETYPE_LADDER) | Some(MOVETYPE_NOCLIP) | Some(MOVETYPE_OBSERVER)
    )
}

#[inline]
fn finite_vec3(value: Vec3) -> bool {
    value.x.is_finite() && value.y.is_finite() && value.z.is_finite()
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SurfaceHit {
    point: Vec3,
    normal: Vec3,
    distance: f32,
}

/// Keep geometry policy independent from the native trace ABI. A contact is a
/// surfable wall only when its normal is finite, mostly horizontal and the
/// sweep actually hit something. The caller can feed this from a real trace or
/// from an offline fixture.
fn classify_surface_hit(
    origin: Vec3,
    point: Vec3,
    normal: Vec3,
    fraction: f32,
    all_solid: bool,
) -> Option<SurfaceHit> {
    if all_solid
        || !finite_vec3(origin)
        || !finite_vec3(point)
        || !finite_vec3(normal)
        || !fraction.is_finite()
        || !(0.0..1.0).contains(&fraction)
        || normal.x.hypot(normal.y) < 0.1
        || normal.z.abs() >= MAX_SURFACE_NORMAL_Z
    {
        return None;
    }
    let distance = point.sub(origin).length();
    distance.is_finite().then_some(SurfaceHit {
        point,
        normal,
        distance,
    })
}

fn choose_surface_hit(hits: &[SurfaceHit]) -> Option<SurfaceHit> {
    hits.iter().copied().min_by(|a, b| {
        a.distance.total_cmp(&b.distance).then_with(|| {
            b.normal
                .x
                .hypot(b.normal.y)
                .total_cmp(&a.normal.x.hypot(a.normal.y))
        })
    })
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct ForecastPoint {
    origin: Vec3,
    velocity: Vec3,
    plane_distance: f32,
}

/// Bounded, deterministic kinematic forecast used by the geometry tests. It
/// deliberately models only gravity and a fixed contact plane; acceleration,
/// clipping and command encoding belong to later layers.
fn forecast_contact(
    origin: Vec3,
    velocity: Vec3,
    gravity: f32,
    normal: Vec3,
    plane_point: Vec3,
    dt: f32,
    ticks: usize,
    tolerance: f32,
) -> Option<ForecastPoint> {
    if ticks == 0
        || !finite_vec3(origin)
        || !finite_vec3(velocity)
        || !finite_vec3(normal)
        || !finite_vec3(plane_point)
        || !gravity.is_finite()
        || !dt.is_finite()
        || dt <= 0.0
        || !tolerance.is_finite()
        || tolerance < 0.0
    {
        return None;
    }
    let unit = normal.normalized();
    if unit.length_sqr() < 0.99 {
        return None;
    }
    let t = dt * ticks as f32;
    let predicted = origin
        .add(velocity.scale(t))
        .add(Vec3::new(0.0, 0.0, -0.5 * gravity * t * t));
    let predicted_velocity = velocity.add(Vec3::new(0.0, 0.0, -gravity * t));
    let plane_distance = predicted.sub(plane_point).dot(unit).abs();
    (plane_distance <= tolerance && finite_vec3(predicted) && finite_vec3(predicted_velocity))
        .then_some(ForecastPoint {
            origin: predicted,
            velocity: predicted_velocity,
            plane_distance,
        })
}

#[derive(Clone, Copy, Debug)]
struct SurfaceCandidate {
    target_yaw: f32,
    distance: f32,
    /// World-space hit normal of the nearest scanned wall (valid when `found`).
    normal: Vec3,
    surface_side: bool,
    found: bool,
}

impl Default for SurfaceCandidate {
    fn default() -> Self {
        Self {
            target_yaw: 0.0,
            distance: f32::MAX,
            normal: Vec3::new(0.0, 0.0, 0.0),
            surface_side: false,
            found: false,
        }
    }
}

/// `pixel_surf_entry.hpp::pixel_hold_state` reduced to what the heading needs:
/// the wall and tangent side driven last command, for the side hysteresis.
#[derive(Clone, Copy, Default)]
struct HoldLock {
    normal: Vec3,
    side: bool,
    valid: bool,
}

#[derive(Default)]
struct PixelSurfState {
    surf_ticks: i32,
    notified: bool,
    last_z: f32,
    active_this_tick: bool,
    hold: HoldLock,
}

impl PixelSurfState {
    fn reset_detection(&mut self) {
        self.surf_ticks = 0;
        self.notified = false;
        self.last_z = 0.0;
        self.active_this_tick = false;
        self.hold = HoldLock::default();
    }
}

static STATE: Mutex<PixelSurfState> = Mutex::new(PixelSurfState {
    surf_ticks: 0,
    notified: false,
    last_z: 0.0,
    active_this_tick: false,
    hold: HoldLock {
        normal: Vec3::new(0.0, 0.0, 0.0),
        side: false,
        valid: false,
    },
});

/// Live pixelsurf counters so a surf test is measurable: how many bound ticks
/// ran, how many found a wall, how many wrote angles, and how many were refused.
static PS_TICKS: AtomicU64 = AtomicU64::new(0);
static PS_FOUND: AtomicU64 = AtomicU64::new(0);
static PS_WRITES: AtomicU64 = AtomicU64::new(0);
static PS_FAILS: AtomicU64 = AtomicU64::new(0);
static PS_SILENT: AtomicU64 = AtomicU64::new(0);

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

pub(super) fn diagnostics() -> String {
    format!(
        "pixel_surf=[ticks:{} found:{} wrote:{} fail:{} silent:{}]",
        PS_TICKS.swap(0, Ordering::Relaxed),
        PS_FOUND.swap(0, Ordering::Relaxed),
        PS_WRITES.swap(0, Ordering::Relaxed),
        PS_FAILS.swap(0, Ordering::Relaxed),
        PS_SILENT.swap(0, Ordering::Relaxed),
    )
}

/// `pixel_surf_entry.hpp::pixel_hold` heading (steering half only; the W/A/S/D
/// encoding is unused by our base-angle output). Chooses the wall tangent nearer
/// the camera, keeps the side sticky while the wall is unchanged (within
/// `PIXEL_HOLD_SIDE_KEEP`), leans the wish by `turn_angle` off that tangent, and
/// takes the lean from the actual tangential velocity when there is some
/// (`>= 5`), falling back to the view-relative test otherwise. Returns `None`
/// when the normal is degenerate, so no steer is produced on unknown geometry.
fn hold_heading(
    normal: Vec3,
    velocity: Vec3,
    view_yaw: f32,
    slipping: bool,
    turn_angle: f32,
    previous: Option<HoldLock>,
) -> Option<(f32, bool)> {
    let length = normal.x.hypot(normal.y);
    if !normal.x.is_finite() || !normal.y.is_finite() || !view_yaw.is_finite() || length < 0.1 {
        return None;
    }
    let normal_yaw = normal.y.atan2(normal.x) * RAD_TO_DEG;
    let speed = velocity.x.hypot(velocity.y);
    let first = normalize_angle(normal_yaw + 90.0);
    let second = normalize_angle(normal_yaw - 90.0);
    let mut side =
        normalize_angle(second - view_yaw).abs() < normalize_angle(first - view_yaw).abs();
    let same_wall = previous.is_some_and(|p| {
        p.valid && (normal.x * p.normal.x + normal.y * p.normal.y) > 0.99 * length
    });
    if same_wall {
        if let Some(p) = previous {
            if p.side != side {
                let kept = if p.side { second } else { first };
                if normalize_angle(kept - view_yaw).abs() <= PIXEL_HOLD_SIDE_KEEP {
                    side = p.side;
                }
            }
        }
    }
    let base = if side { second } else { first };
    let base_rad = base * DEG_TO_RAD;
    let along = velocity.x * base_rad.cos() + velocity.y * base_rad.sin();
    let view_reversed = speed >= 5.0
        && normalize_angle(velocity.y.atan2(velocity.x) * RAD_TO_DEG - view_yaw).abs() > 90.0;
    let reversed = if along.abs() >= 5.0 {
        along < 0.0
    } else {
        view_reversed
    };
    let target = normalize_angle(
        base + if slipping ^ reversed ^ side {
            turn_angle
        } else {
            -turn_angle
        },
    );
    Some((target, side))
}

fn scan_surfaces(
    scan_origin: Vec3,
    pawn_address: usize,
    view_yaw: f32,
    velocity: Vec3,
    slipping: bool,
    turn_angle: f32,
    previous: Option<HoldLock>,
) -> SurfaceCandidate {
    const DIAG: f32 = std::f32::consts::FRAC_1_SQRT_2;
    const DIRECTIONS: [Vec3; 8] = [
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
        Vec3 {
            x: DIAG,
            y: DIAG,
            z: 0.0,
        },
        Vec3 {
            x: -DIAG,
            y: DIAG,
            z: 0.0,
        },
        Vec3 {
            x: -DIAG,
            y: -DIAG,
            z: 0.0,
        },
        Vec3 {
            x: DIAG,
            y: -DIAG,
            z: 0.0,
        },
    ];

    let mut best = SurfaceCandidate::default();
    let Some(raw_bounds) = Pawn::new(pawn_address).collision_bounds() else {
        return best;
    };
    let (mins, maxs) = super::bhop::engine_hull_bounds(pawn_address, raw_bounds);
    let mask = super::bhop::pawn_interact_mask(pawn_address);
    let mut nearest: Option<SurfaceHit> = None;
    let mut probe_dir = |direction: Vec3| {
        let delta = Vec3::new(direction.x * SCAN_STEP, direction.y * SCAN_STEP, 0.0);
        let Some(hit) =
            trace::player_bbox_trace_with_mask(scan_origin, delta, mins, maxs, pawn_address, mask)
        else {
            return;
        };
        let end_pos = scan_origin.add(delta.scale(hit.fraction));
        if let Some(candidate) = classify_surface_hit(
            scan_origin,
            end_pos,
            hit.normal,
            hit.fraction,
            hit.all_solid,
        ) {
            nearest = match nearest {
                Some(current) => choose_surface_hit(&[current, candidate]),
                None => Some(candidate),
            };
        }
    };
    // Probe into the previously locked wall first so angled walls stay sticky.
    if let Some(prev) = previous.filter(|p| p.valid) {
        let len = prev.normal.x.hypot(prev.normal.y);
        if len > 0.1 {
            probe_dir(Vec3::new(-prev.normal.x / len, -prev.normal.y / len, 0.0));
        }
    }
    for direction in DIRECTIONS {
        probe_dir(direction);
    }
    let Some(nearest) = nearest else {
        return best;
    };
    let best_normal = nearest.normal;
    best.distance = nearest.distance;
    best.found = true;
    match hold_heading(
        best_normal,
        velocity,
        view_yaw,
        slipping,
        turn_angle,
        previous,
    ) {
        Some((target_yaw, side)) => {
            best.normal = best_normal;
            best.target_yaw = target_yaw;
            best.surface_side = side;
        }
        // Degenerate normal: report a miss so no steer is produced.
        None => best.found = false,
    }
    best
}

/// Runs the pixelsurf controller for one `CreateMove` tick.
/// Returns `true` if pixelsurf took control of movement/angles this tick.
pub fn on_create_move(cmd: UserCmd, enabled: bool, silent: bool, _guard: &MutationGuard) -> bool {
    {
        let mut state = STATE.lock();
        state.active_this_tick = false;
        if !enabled {
            state.reset_detection();
            return false;
        }
    }
    PS_TICKS.fetch_add(1, Ordering::Relaxed);

    let Some(pawn) = (unsafe { Pawn::local() }) else {
        reset_detection();
        return false;
    };
    let health = pawn.health().unwrap_or(0);
    let flags = pawn.flags().unwrap_or(0);
    let grounded = super::bhop::pre_original_grounded().unwrap_or(flags & FL_ONGROUND != 0);
    if health <= 0 || grounded {
        reset_detection();
        return false;
    }
    if blocked_move_type(pawn.move_type()) {
        reset_detection();
        return false;
    }

    let Some(origin) = pawn.origin() else {
        reset_detection();
        return false;
    };
    let Some(velocity) = pawn.velocity() else {
        reset_detection();
        return false;
    };
    if !finite_vec3(origin) || !finite_vec3(velocity) {
        reset_detection();
        return false;
    }
    let Some(angles) = crate::misc::camera::real_view()
        .map(|(_, a)| a)
        .or_else(|| cmd.view_angles())
    else {
        reset_detection();
        return false;
    };
    if !angles.pitch.is_finite() || !angles.yaw.is_finite() || !angles.roll.is_finite() {
        reset_detection();
        return false;
    }
    if !trace::available() {
        reset_detection();
        return false;
    }

    let speed = (velocity.x * velocity.x + velocity.y * velocity.y).sqrt();
    let current_pitch = angles.pitch;
    let current_yaw = normalize_angle(angles.yaw);
    let slipping = velocity.z >= SLIP_MIN_Z && velocity.z <= SLIP_MAX_Z;
    let turn_angle = turn_angle_for_speed(speed, slipping);
    let previous = {
        let state = STATE.lock();
        state.hold.valid.then_some(state.hold)
    };

    let mut best = scan_surfaces(
        origin,
        pawn.address,
        current_yaw,
        velocity,
        slipping,
        turn_angle,
        previous,
    );

    if !best.found {
        // Multi-tick kinematic lookahead along the player's actual airborne arc so
        // pixel surf locks onto an upcoming wall/ledge right before arrival.
        let gravity = super::impls::strafe_physics(pawn).gravity;
        for tick in 1..=FORECAST_TICKS {
            let t = TICK_INTERVAL * tick as f32;
            let predicted_origin = Vec3::new(
                origin.x + velocity.x * t,
                origin.y + velocity.y * t,
                origin.z + velocity.z * t - 0.5 * gravity * t * t,
            );
            let predicted_vel = Vec3::new(velocity.x, velocity.y, velocity.z - gravity * t);
            let candidate = scan_surfaces(
                predicted_origin,
                pawn.address,
                current_yaw,
                predicted_vel,
                slipping,
                turn_angle,
                previous,
            );
            if candidate.found {
                best = candidate;
                break;
            }
        }
    }

    if !best.found {
        let ground_delta = Vec3::new(0.0, 0.0, -GROUND_TRACE_LENGTH);
        if let Some(ground_trace) =
            trace::trace_checked(origin, ground_delta, pawn.address, TRACE_MASK)
        {
            if ground_trace.fraction < 1.0 && !ground_trace.all_solid {
                let ground_distance = GROUND_TRACE_LENGTH * ground_trace.fraction;
                let grounded_origin = Vec3::new(
                    origin.x,
                    origin.y,
                    origin.z - ground_distance + GROUND_OFFSET,
                );
                best = scan_surfaces(
                    grounded_origin,
                    pawn.address,
                    current_yaw,
                    velocity,
                    slipping,
                    turn_angle,
                    previous,
                );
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
        // The wall lock only survives while a wall keeps being scanned.
        state.hold = HoldLock::default();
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
        state.hold = HoldLock {
            normal: best.normal,
            side: best.surface_side,
            valid: true,
        };
    }

    let target_angles = QAngle::new(current_pitch, best.target_yaw, 0.0);
    if silent {
        crate::misc::camera::request_silent_view();
        PS_SILENT.fetch_add(1, Ordering::Relaxed);
    }
    PS_FOUND.fetch_add(1, Ordering::Relaxed);
    if !cmd.write_base_view_angles_only(target_angles) {
        PS_FAILS.fetch_add(1, Ordering::Relaxed);
        let mut state = STATE.lock();
        state.active_this_tick = false;
        state.hold = HoldLock::default();
        return false;
    }
    cmd.clear_analog_movement_events();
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
    // The base axes are the whole steer. Keep the Command pipeline: finalize from
    // zeroing them or swapping in the native analog stream this tick.
    cmd.mark_base_movement_owner();

    PS_WRITES.fetch_add(1, Ordering::Relaxed);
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
    fn blocked_move_types_are_alternatives_not_a_bitwise_mask() {
        assert!(blocked_move_type(Some(MOVETYPE_LADDER)));
        assert!(blocked_move_type(Some(MOVETYPE_NOCLIP)));
        assert!(blocked_move_type(Some(MOVETYPE_OBSERVER)));
        assert!(!blocked_move_type(Some(0)));
        assert!(!blocked_move_type(Some(15)));
        assert!(!blocked_move_type(None));
    }

    #[test]
    fn finite_vec3_rejects_partial_nan_and_infinity() {
        assert!(finite_vec3(Vec3::new(1.0, -2.0, 3.0)));
        assert!(!finite_vec3(Vec3::new(f32::NAN, 0.0, 0.0)));
        assert!(!finite_vec3(Vec3::new(0.0, f32::INFINITY, 0.0)));
    }

    #[test]
    fn surface_policy_rejects_floor_solid_and_invalid_hits() {
        let origin = Vec3::new(0.0, 0.0, 10.0);
        assert!(classify_surface_hit(
            origin,
            Vec3::new(1.0, 0.0, 10.0),
            Vec3::new(1.0, 0.0, 0.0),
            0.5,
            false
        )
        .is_some());
        assert!(classify_surface_hit(
            origin,
            Vec3::new(1.0, 0.0, 10.0),
            Vec3::new(0.0, 0.0, 1.0),
            0.5,
            false
        )
        .is_none());
        assert!(classify_surface_hit(
            origin,
            Vec3::new(1.0, 0.0, 10.0),
            Vec3::new(1.0, 0.0, 0.0),
            0.5,
            true
        )
        .is_none());
        assert!(classify_surface_hit(
            origin,
            Vec3::new(1.0, 0.0, 10.0),
            Vec3::new(1.0, 0.0, 0.0),
            f32::NAN,
            false
        )
        .is_none());
    }

    #[test]
    fn surface_choice_is_nearest_with_horizontal_tie_break() {
        let near = classify_surface_hit(
            Vec3::default(),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            0.5,
            false,
        )
        .unwrap();
        let far = classify_surface_hit(
            Vec3::default(),
            Vec3::new(2.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            0.5,
            false,
        )
        .unwrap();
        assert_eq!(choose_surface_hit(&[far, near]), Some(near));
    }

    #[test]
    fn forecast_keeps_tangent_contact_and_rejects_a_large_gap() {
        let contact = forecast_contact(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.0, 100.0, 0.0),
            800.0,
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 0.0),
            1.0 / 64.0,
            2,
            0.01,
        )
        .expect("tangent contact");
        assert!(contact.origin.y > 3.0);
        assert!(contact.velocity.z < 0.0);
        assert!(contact.plane_distance <= 0.01);

        assert!(forecast_contact(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.0, 100.0, 0.0),
            800.0,
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(2.0, 0.0, 0.0),
            1.0 / 64.0,
            2,
            0.01,
        )
        .is_none());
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

    #[test]
    fn hold_heading_picks_near_tangent_and_leans_from_velocity() {
        // +X wall: tangents are +90 (first) and -90 (second). Viewing near +90
        // selects the first tangent (side = false); velocity runs along it, so
        // the lean is negative (not reversed) and the target is base - turn.
        let (target, side) = hold_heading(
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 100.0, 0.0),
            80.0,
            false,
            10.0,
            None,
        )
        .expect("heading");
        assert!(!side);
        assert!((target - 80.0).abs() < 1e-3, "target={target}");
    }

    #[test]
    fn hold_heading_keeps_previous_side_within_keep_window() {
        // side computes to the second tangent, but the previous command drove
        // the first and it is still within pixel_hold_side_keep of the camera.
        let previous = HoldLock {
            normal: Vec3::new(1.0, 0.0, 0.0),
            side: true,
            valid: true,
        };
        let (_, side) = hold_heading(
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 100.0, 0.0),
            10.0,
            false,
            10.0,
            Some(previous),
        )
        .expect("heading");
        assert!(side);
    }

    #[test]
    fn hold_heading_is_none_on_degenerate_normal() {
        assert!(hold_heading(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.0, 100.0, 0.0),
            0.0,
            false,
            10.0,
            None,
        )
        .is_none());
    }
}
