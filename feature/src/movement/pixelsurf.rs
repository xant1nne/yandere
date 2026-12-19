// 1:1 port of the supplied C++ pixelsurf logic.
// Native sweeps use the verified TraceShape Ray kind-2 box layout.
use parking_lot::Mutex;
use std::f32::consts::PI;
use std::sync::atomic::{AtomicU64, Ordering};
use yandere_core::math::Vec3;

use yandere_core::mutation::MutationGuard;
use yandere_core::pawn::Pawn;
use yandere_core::trace;
use yandere_core::usercmd::{
    UserCmd, FL_ONGROUND, IN_BACK, IN_DUCK, IN_FORWARD, IN_MOVELEFT, IN_MOVERIGHT,
};

const RAD_TO_DEG: f32 = 180.0 / PI;
const DEG_TO_RAD: f32 = PI / 180.0;
// `find_texture_slide` scan reach (`scan_distance = 5.f`, clamped to >= 5).
const SCAN_STEP: f32 = 5.0;
const MAX_SURFACE_NORMAL_Z: f32 = 0.7;

const GROUND_TRACE_LENGTH: f32 = 2048.0;
const GROUND_OFFSET: f32 = 8.0;
const FORECAST_TICKS: usize = 2;
const FORECAST_PLANE_TOLERANCE: f32 = SCAN_STEP + 0.25;
const FORECAST_PENETRATION_SLOP: f32 = 0.01;
const SAME_SURFACE_PLANE_TOLERANCE: f32 = 0.5;
const MAX_COMMAND_YAW_DELTA: f32 = 22.5;
const TICK_INTERVAL: f32 = 1.0 / 64.0;
const TRACE_MASK: u64 = 0x1c3003;
const MIN_FORECAST_TANGENT_SPEED: f32 = 30.0;

// `pixel_hold` slip window (amphs pixel_surf_entry.hpp:54): the wall-slide
// hover band where the lean side, magic selection and encoding apply.
const SLIP_MIN_Z: f32 = -7.0;
const SLIP_MAX_Z: f32 = -6.0;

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
struct SolidBox {
    min: Vec3,
    max: Vec3,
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
        || classify_normal(normal) != NormalClass::Wall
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

/// Normal classification used by the pure geometry layer and the native scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NormalClass {
    Wall,
    Floor,
    Ceiling,
    Degenerate,
}

fn classify_normal(normal: Vec3) -> NormalClass {
    if !finite_vec3(normal) || normal.length() < 1e-4 {
        return NormalClass::Degenerate;
    }
    // Thresholds are defined on a unit normal; do not trust callers' length.
    let normal = normal.normalized();
    if normal.z >= MAX_SURFACE_NORMAL_Z {
        return NormalClass::Floor;
    }
    if normal.z <= -MAX_SURFACE_NORMAL_Z {
        return NormalClass::Ceiling;
    }
    if normal.x.hypot(normal.y) < 0.1 {
        return NormalClass::Degenerate;
    }
    NormalClass::Wall
}

/// Pure swept-hull geometry: sweeps an AABB hull (`mins..maxs` at `origin`)
/// along `delta` against finite solid boxes (Minkowski expansion + slab test),
/// classifies each contact and returns the best surfable wall candidate.
/// Used by deterministic geometry fixtures; live scans use the native hull trace.
#[allow(dead_code)]
fn sweep_hull_boxes(
    origin: Vec3,
    delta: Vec3,
    mins: Vec3,
    maxs: Vec3,
    boxes: &[SolidBox],
) -> Option<SurfaceHit> {
    if !finite_vec3(origin)
        || !finite_vec3(delta)
        || !finite_vec3(mins)
        || !finite_vec3(maxs)
        || mins.x > maxs.x
        || mins.y > maxs.y
        || mins.z > maxs.z
    {
        return None;
    }
    let mut best: Option<SurfaceHit> = None;
    let o = [origin.x, origin.y, origin.z];
    let d = [delta.x, delta.y, delta.z];
    for solid in boxes {
        if !finite_vec3(solid.min)
            || !finite_vec3(solid.max)
            || solid.min.x > solid.max.x
            || solid.min.y > solid.max.y
            || solid.min.z > solid.max.z
        {
            continue;
        }
        let lo = [
            solid.min.x - maxs.x,
            solid.min.y - maxs.y,
            solid.min.z - maxs.z,
        ];
        let hi = [
            solid.max.x - mins.x,
            solid.max.y - mins.y,
            solid.max.z - mins.z,
        ];
        let mut t_min = 0.0f32;
        let mut t_max = 1.0f32;
        let mut entry: Option<(usize, bool)> = None;
        let mut valid = true;
        for axis in 0..3 {
            if d[axis].abs() < 1e-6 {
                if o[axis] < lo[axis] || o[axis] > hi[axis] {
                    valid = false;
                    break;
                }
            } else {
                let inv = 1.0 / d[axis];
                let mut t1 = (lo[axis] - o[axis]) * inv;
                let mut t2 = (hi[axis] - o[axis]) * inv;
                if t1 > t2 {
                    std::mem::swap(&mut t1, &mut t2);
                }
                // Accept an exact face contact at t=0 when the hull starts on
                // the boundary moving inward; strictly-inside origins keep
                // `entry == None` below (overlap is reported as no surf hit).
                if t1 > t_min || (t1 == t_min && t1 >= 0.0) {
                    t_min = t1;
                    entry = Some((axis, d[axis] > 0.0));
                }
                if t2 < t_max {
                    t_max = t2;
                }
                if t_min > t_max {
                    valid = false;
                    break;
                }
            }
        }
        let Some((axis, positive)) = entry else {
            continue; // started inside the expanded box
        };
        if !valid || t_min < 0.0 || t_min >= 1.0 {
            continue;
        }
        let point = origin.add(delta.scale(t_min));
        let normal = match (axis, positive) {
            (0, true) => Vec3::new(-1.0, 0.0, 0.0),
            (0, false) => Vec3::new(1.0, 0.0, 0.0),
            (1, true) => Vec3::new(0.0, -1.0, 0.0),
            (1, false) => Vec3::new(0.0, 1.0, 0.0),
            (2, true) => Vec3::new(0.0, 0.0, -1.0),
            _ => Vec3::new(0.0, 0.0, 1.0),
        };
        if classify_normal(normal) != NormalClass::Wall {
            continue;
        }
        if let Some(hit) = classify_surface_hit(origin, point, normal, t_min, false) {
            best = match best {
                Some(current) => choose_surface_hit(&[current, hit]),
                None => Some(hit),
            };
        }
    }
    best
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

#[derive(Clone, Copy, Debug)]
struct ContactPlane {
    normal: Vec3,
    point: Vec3,
}

/// Wall tangent speed at a point on the wall: the velocity component in the
/// contact plane, including vertical motion along sloped walls.
fn tangent_speed(normal: Vec3, velocity: Vec3) -> Option<f32> {
    if classify_normal(normal) != NormalClass::Wall || !finite_vec3(velocity) {
        return None;
    }
    let unit = normal.normalized();
    if unit.length_sqr() < 0.99 {
        return None;
    }
    let tangent = velocity.sub(unit.scale(velocity.dot(unit)));
    let speed = tangent.length();
    speed.is_finite().then_some(speed)
}

/// Pure forecast gate: the contact plane must still be reachable on every
/// predicted tick (rejects one-frame contacts) and the tangential speed along
/// the wall must stay above `MIN_FORECAST_TANGENT_SPEED` without falling from
/// the previous tick (rejects walls that would stall or lose surf speed).
fn forecast_ok(
    origin: Vec3,
    velocity: Vec3,
    gravity: f32,
    plane: ContactPlane,
    dt: f32,
    ticks: usize,
    tolerance: f32,
) -> bool {
    if ticks == 0 {
        return false;
    }
    let Some(initial) = tangent_speed(plane.normal, velocity) else {
        return false;
    };
    if initial < MIN_FORECAST_TANGENT_SPEED {
        return false;
    }
    let mut previous_speed = initial;
    for tick in 1..=ticks {
        let Some(point) = forecast_contact(origin, velocity, gravity, plane, dt, tick, tolerance)
        else {
            return false;
        };
        let Some(speed) = tangent_speed(plane.normal, point.velocity) else {
            return false;
        };
        if speed < MIN_FORECAST_TANGENT_SPEED || speed + 1e-3 < previous_speed {
            return false;
        }
        previous_speed = speed;
    }
    true
}

fn same_surface(a: &SurfaceCandidate, b: &SurfaceCandidate) -> bool {
    let na = a.normal.normalized();
    let nb = b.normal.normalized();
    if na.length_sqr() < 0.99 || nb.length_sqr() < 0.99 || na.dot(nb) <= 0.99 {
        return false;
    }
    // Parallel planes at different offsets are different surfaces.
    let offset = a.point.sub(b.point).dot(na).abs();
    offset.is_finite() && offset <= SAME_SURFACE_PLANE_TOLERANCE
}

fn retained_wall_is_reachable(pawn_address: usize, origin: Vec3, normal: Vec3) -> bool {
    let pawn = Pawn::new(pawn_address);
    let Some(bounds) = pawn.collision_bounds() else {
        return false;
    };
    let (mins, maxs) = super::bhop::engine_hull_bounds(pawn_address, bounds);
    let mask = super::bhop::pawn_interact_mask(pawn_address);
    let Some(hit) = trace::player_bbox_trace_with_mask(
        origin,
        normal.normalized().scale(-8.0),
        mins,
        maxs,
        pawn_address,
        mask,
    ) else {
        return false;
    };
    !hit.all_solid
        && hit.fraction.is_finite()
        && hit.fraction < 1.0
        && classify_normal(hit.normal) == NormalClass::Wall
        && hit.normal.normalized().dot(normal.normalized()) > 0.96
}

/// Maps the chosen world heading onto the nearest W/A/S/D key and returns the
/// command yaw so `command_yaw + key_angle == target_yaw` while keeping the
/// command within 22.5 degrees of the camera. A sticky `previous` key that
/// would exceed that bound (encode_world_wish holds up to 35 degrees) falls
/// back to the nearest key.
fn command_wish(
    target_yaw: f32,
    view_yaw: f32,
    previous: i32,
) -> Option<(super::forecast::WishEncoding, f32)> {
    let sticky = super::forecast::encode_world_wish(target_yaw, view_yaw, previous)?;
    let key = if sticky.yaw_delta.abs() > MAX_COMMAND_YAW_DELTA + 1e-4 {
        super::forecast::encode_world_wish(target_yaw, view_yaw, -1)?
    } else {
        sticky
    };
    Some((key, normalize_angle(view_yaw + key.yaw_delta)))
}

fn persistent_surface(
    samples: &[Option<SurfaceCandidate>; FORECAST_TICKS],
) -> Option<SurfaceCandidate> {
    match (
        samples.first().copied().flatten(),
        samples.get(1).copied().flatten(),
    ) {
        (Some(first), Some(second)) if same_surface(&first, &second) => Some(first),
        _ => None,
    }
}

/// Scans the same center point propagated along the airborne forecast arc for
/// `FORECAST_TICKS` future samples. Returns the samples, probes consumed and
/// how many of the samples found a surf wall.
fn forecast_samples(
    origin: Vec3,
    velocity: Vec3,
    gravity: f32,
    pawn_address: usize,
    view_yaw: f32,
    slipping: bool,
    turn_angle: f32,
    previous: Option<HoldLock>,
) -> ([Option<SurfaceCandidate>; FORECAST_TICKS], u64, u64) {
    let mut samples: [Option<SurfaceCandidate>; FORECAST_TICKS] = [None; FORECAST_TICKS];
    let mut probes = 0u64;
    let mut found = 0u64;
    let pawn = Pawn::new(pawn_address);
    let Some(bounds) = pawn.collision_bounds() else {
        return (samples, probes, found);
    };
    let (mins, maxs) = super::bhop::engine_hull_bounds(pawn_address, bounds);
    let mask = super::bhop::pawn_interact_mask(pawn_address);
    let mut predicted_origin = origin;
    let mut predicted_vel = velocity;
    for tick in 1..=FORECAST_TICKS {
        predicted_vel.z -= gravity * TICK_INTERVAL * 0.5;
        let mut remaining = TICK_INTERVAL;
        // Resolve contact before probing. An unconstrained arc runs inside a
        // wall on the second tick and rejects the very wall we want to hold.
        for _ in 0..2 {
            probes += 1;
            let delta = predicted_vel.scale(remaining);
            let Some(hit) = trace::player_bbox_trace_with_mask(
                predicted_origin,
                delta,
                mins,
                maxs,
                pawn_address,
                mask,
            ) else {
                return (samples, probes, found);
            };
            if hit.all_solid || !hit.fraction.is_finite() || !(0.0..=1.0).contains(&hit.fraction) {
                return (samples, probes, found);
            }
            predicted_origin = predicted_origin.add(delta.scale(hit.fraction));
            if hit.fraction >= 1.0 {
                break;
            }
            let normal = hit.normal.normalized();
            if !finite_vec3(normal) || normal.length_sqr() < 0.99 {
                return (samples, probes, found);
            }
            let into = predicted_vel.dot(normal).min(0.0);
            predicted_vel = predicted_vel.sub(normal.scale(into));
            remaining *= 1.0 - hit.fraction;
        }
        predicted_vel.z -= gravity * TICK_INTERVAL * 0.5;
        let candidate = scan_surfaces(
            predicted_origin,
            pawn_address,
            view_yaw,
            predicted_vel,
            slipping,
            turn_angle,
            previous,
        );
        probes = probes.saturating_add(candidate.probes as u64);
        if candidate.found {
            found = found.saturating_add(1);
            samples[tick - 1] = Some(candidate);
        }
    }
    (samples, probes, found)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ForecastPoint {
    origin: Vec3,
    velocity: Vec3,
    plane_distance: f32,
}

/// Bounded, deterministic kinematic forecast used by the geometry tests. It
/// deliberately models only gravity and a fixed contact plane; the live trace
/// normal points outward toward the player, so the signed outside distance
/// `(predicted - point) · normal` must stay on the approach side (`>= 0` within
/// `FORECAST_PENETRATION_SLOP`) and within the reachable scan range on every
/// predicted tick.
fn forecast_contact(
    origin: Vec3,
    velocity: Vec3,
    gravity: f32,
    plane: ContactPlane,
    dt: f32,
    ticks: usize,
    tolerance: f32,
) -> Option<ForecastPoint> {
    if ticks == 0
        || !finite_vec3(origin)
        || !finite_vec3(velocity)
        || !finite_vec3(plane.normal)
        || !finite_vec3(plane.point)
        || !gravity.is_finite()
        || !dt.is_finite()
        || dt <= 0.0
        || !tolerance.is_finite()
        || tolerance < 0.0
    {
        return None;
    }
    let unit = plane.normal.normalized();
    if unit.length_sqr() < 0.99 {
        return None;
    }
    let t = dt * ticks as f32;
    let mut predicted =
        origin
            .add(velocity.scale(t))
            .add(Vec3::new(0.0, 0.0, -0.5 * gravity * t * t));
    let mut predicted_velocity = velocity.add(Vec3::new(0.0, 0.0, -gravity * t));
    // Positive = still outside the wall on the approach side. Live trace
    // normals point outward toward the hull, so the probe direction gives
    // `normal · direction < 0` and contact geometry projects positive here.
    let initial_distance = origin.sub(plane.point).dot(unit);
    if initial_distance < -FORECAST_PENETRATION_SLOP || initial_distance > tolerance {
        return None;
    }
    let mut plane_distance = predicted.sub(plane.point).dot(unit);
    if plane_distance < 0.0 {
        predicted = predicted.sub(unit.scale(plane_distance));
        predicted_velocity =
            predicted_velocity.sub(unit.scale(predicted_velocity.dot(unit).min(0.0)));
        plane_distance = 0.0;
    }
    (plane_distance >= -FORECAST_PENETRATION_SLOP
        && plane_distance <= tolerance
        && finite_vec3(predicted)
        && finite_vec3(predicted_velocity))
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
    /// Hull contact point used by the kinematic forecast plane.
    point: Vec3,
    surface_side: bool,
    found: bool,
    /// Native probes consumed by the scan that produced this candidate.
    probes: u32,
}

impl Default for SurfaceCandidate {
    fn default() -> Self {
        Self {
            target_yaw: 0.0,
            distance: f32::MAX,
            normal: Vec3::new(0.0, 0.0, 0.0),
            point: Vec3::new(0.0, 0.0, 0.0),
            surface_side: false,
            found: false,
            probes: 0,
        }
    }
}

/// `pixel_surf_entry.hpp::pixel_hold_state` reduced to what the heading needs:
/// the wall and tangent side driven last command, for the side hysteresis.
#[derive(Clone, Copy, Default)]
struct HoldLock {
    normal: Vec3,
    point: Vec3,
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
    key: i32,
    hold_miss_ticks: u8,
}

impl PixelSurfState {
    fn reset_detection(&mut self) {
        self.surf_ticks = 0;
        self.notified = false;
        self.last_z = 0.0;
        self.active_this_tick = false;
        self.hold = HoldLock::default();
        self.key = -1;
        self.hold_miss_ticks = 0;
    }
}

static STATE: Mutex<PixelSurfState> = Mutex::new(PixelSurfState {
    surf_ticks: 0,
    notified: false,
    last_z: 0.0,
    active_this_tick: false,
    hold: HoldLock {
        normal: Vec3::new(0.0, 0.0, 0.0),
        point: Vec3::new(0.0, 0.0, 0.0),
        side: false,
        valid: false,
    },
    key: -1,
    hold_miss_ticks: 0,
});

/// Live pixelsurf counters so a surf test is measurable: how many bound ticks
/// ran, how many probes/candidates/forecasts were evaluated, how many wrote
/// angles, were refused, or handed control back to the regular pipeline.
/// Semantics are per evaluation, not strictly per tick: `candidate` counts each
/// current/forecast/ground hit, `found` counts forecast-accepted candidates
/// that produced a chosen wall, and `forecast_reject` can increment twice in a
/// tick when both the current-wall forecast and the ground fallback reject.
static PS_TICKS: AtomicU64 = AtomicU64::new(0);
static PS_PROBES: AtomicU64 = AtomicU64::new(0);
static PS_CANDIDATE: AtomicU64 = AtomicU64::new(0);
static PS_FOUND: AtomicU64 = AtomicU64::new(0);
static PS_FORECAST_OK: AtomicU64 = AtomicU64::new(0);
static PS_FORECAST_REJECT: AtomicU64 = AtomicU64::new(0);
static PS_WRITES: AtomicU64 = AtomicU64::new(0);
static PS_FAILS: AtomicU64 = AtomicU64::new(0);
static PS_SILENT: AtomicU64 = AtomicU64::new(0);
static PS_HANDBACK: AtomicU64 = AtomicU64::new(0);

#[inline]
pub fn normalize_angle(angle: f32) -> f32 {
    let mut angle = angle % 360.0;
    if angle > 180.0 {
        angle -= 360.0;
    }
    if angle < -180.0 {
        angle += 360.0;
    }
    angle
}

#[inline]
pub fn turn_angle_for_speed(speed: f32, slipping: bool) -> f32 {
    if speed < 60.0 {
        return 10.0;
    }
    let ratio = (if slipping { 30.006 } else { 29.933 }) / speed;
    ratio.clamp(-1.0, 1.0).asin() * RAD_TO_DEG
}

pub fn reset_detection() {
    STATE.lock().reset_detection();
}

/// Clears active/hold/key state when the command pipeline short-circuits before
/// `on_create_move` can run, and counts the hand-back once if we were active.
pub fn reset_for_skipped_tick() {
    crate::misc::camera::cancel_silent_view();
    let was_active = {
        let mut state = STATE.lock();
        let was_active = state.active_this_tick;
        state.reset_detection();
        was_active
    };
    note_handback(was_active);
}

pub fn active_this_tick() -> bool {
    STATE.lock().active_this_tick
}

pub(super) fn diagnostics() -> String {
    format!(
        "pixel_surf=[ticks:{} probes:{} candidate:{} found:{} forecast_ok:{} forecast_reject:{} wrote:{} fail:{} silent:{} handback:{}]",
        PS_TICKS.swap(0, Ordering::Relaxed),
        PS_PROBES.swap(0, Ordering::Relaxed),
        PS_CANDIDATE.swap(0, Ordering::Relaxed),
        PS_FOUND.swap(0, Ordering::Relaxed),
        PS_FORECAST_OK.swap(0, Ordering::Relaxed),
        PS_FORECAST_REJECT.swap(0, Ordering::Relaxed),
        PS_WRITES.swap(0, Ordering::Relaxed),
        PS_FAILS.swap(0, Ordering::Relaxed),
        PS_SILENT.swap(0, Ordering::Relaxed),
        PS_HANDBACK.swap(0, Ordering::Relaxed),
    )
}

/// `pixel_surf_entry.hpp::pixel_hold` heading (steering half; the W/A/S/D
/// encoding comes from `command_wish`). Chooses the wall tangent nearer the
/// camera, keeps the side sticky while the wall is unchanged (within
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

/// `pixel_surf_entry.hpp::pixel_hold` wish conversion: the pedal heading
/// `target` with pure A (left=+1) or D (left=-1) gives the world wish
/// `remainder(target + 90 * reference_left, 360)`.
fn reference_wish_yaw(command_yaw: f32, surface_side: bool, slipping: bool) -> f32 {
    normalize_angle(command_yaw + if surface_side ^ slipping { -90.0 } else { 90.0 })
}

/// Reference A/D pedal command (test helper): same world wish as
/// `reference_wish_yaw`, expressed as a pure side move with the command yaw at
/// the pedal heading.
#[cfg(test)]
fn reference_command(
    wish_yaw: f32,
    surface_side: bool,
    slipping: bool,
) -> (super::forecast::WishEncoding, f32) {
    let left = if surface_side ^ slipping { -1.0 } else { 1.0 };
    let yaw = normalize_angle(wish_yaw - left * 90.0);
    (
        super::forecast::WishEncoding {
            forward: 0.0,
            left,
            yaw_delta: 0.0,
            index: if left > 0.0 { 2 } else { 6 },
        },
        yaw,
    )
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
    let mut probes = 0u32;
    let mut probe_dir = |direction: Vec3| {
        probes = probes.saturating_add(1);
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
    best.probes = probes;
    let Some(nearest) = nearest else {
        return best;
    };
    let best_normal = nearest.normal;
    best.distance = nearest.distance;
    best.point = nearest.point;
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
            // Reference output combines command yaw with a pure A/D pedal.
            // Encode their resultant WORLD direction, not command yaw alone.
            best.target_yaw = reference_wish_yaw(target_yaw, side, slipping);
            best.surface_side = side;
        }
        // Degenerate normal: report a miss so no steer is produced.
        None => best.found = false,
    }
    best
}

#[inline]
fn note_handback(was_active: bool) {
    if was_active {
        PS_HANDBACK.fetch_add(1, Ordering::Relaxed);
    }
}

/// Runs the pixelsurf controller for one `CreateMove` tick.
/// Returns `true` if pixelsurf took control of movement/angles this tick.
pub fn on_create_move(cmd: UserCmd, enabled: bool, silent: bool, _guard: &MutationGuard) -> bool {
    let was_active = {
        let mut state = STATE.lock();
        let was_active = state.active_this_tick;
        state.active_this_tick = false;
        if !enabled {
            state.reset_detection();
            note_handback(was_active);
            return false;
        }
        was_active
    };
    PS_TICKS.fetch_add(1, Ordering::Relaxed);
    // Surf steering is world-space movement only; it no longer writes view
    // angles, so silent-view availability must not disable the controller.

    let Some(pawn) = (unsafe { Pawn::local() }) else {
        reset_detection();
        note_handback(was_active);
        return false;
    };
    let health = pawn.health().unwrap_or(0);
    let flags = pawn.flags().unwrap_or(0);
    let grounded = super::bhop::pre_original_grounded().unwrap_or(flags & FL_ONGROUND != 0);
    if health <= 0 || grounded {
        reset_detection();
        note_handback(was_active);
        return false;
    }
    if blocked_move_type(pawn.move_type()) {
        reset_detection();
        note_handback(was_active);
        return false;
    }

    let Some(origin) = pawn.origin() else {
        reset_detection();
        note_handback(was_active);
        return false;
    };
    let Some(velocity) = pawn.velocity() else {
        reset_detection();
        note_handback(was_active);
        return false;
    };
    if !finite_vec3(origin) || !finite_vec3(velocity) {
        reset_detection();
        note_handback(was_active);
        return false;
    }
    let Some(angles) = crate::misc::camera::real_view()
        .map(|(_, a)| a)
        .or_else(|| cmd.view_angles())
    else {
        reset_detection();
        note_handback(was_active);
        return false;
    };
    if !angles.pitch.is_finite() || !angles.yaw.is_finite() || !angles.roll.is_finite() {
        reset_detection();
        note_handback(was_active);
        return false;
    }
    if !trace::available() {
        reset_detection();
        note_handback(was_active);
        return false;
    }

    let speed = (velocity.x * velocity.x + velocity.y * velocity.y).sqrt();
    let current_yaw = normalize_angle(angles.yaw);
    let slipping = velocity.z >= SLIP_MIN_Z && velocity.z <= SLIP_MAX_Z;
    let turn_angle = turn_angle_for_speed(speed, slipping);
    let (previous, previous_key) = {
        let state = STATE.lock();
        (state.hold.valid.then_some(state.hold), state.key)
    };

    let mut probes = 0u64;
    let mut best = scan_surfaces(
        origin,
        pawn.address,
        current_yaw,
        velocity,
        slipping,
        turn_angle,
        previous,
    );
    probes += best.probes as u64;
    if best.found {
        PS_CANDIDATE.fetch_add(1, Ordering::Relaxed);
    }

    // Commit real one-unit hull contacts immediately, as in the supplied
    // controller. A free-flight arc cannot invalidate an existing wall hit.
    // Forecasting is useful only while approaching the wall.
    let gravity = super::impls::strafe_physics(pawn).gravity;
    if best.found {
        PS_FOUND.fetch_add(1, Ordering::Relaxed);
    } else {
        let (samples, sample_probes, sample_found) = forecast_samples(
            origin,
            velocity,
            gravity,
            pawn.address,
            current_yaw,
            slipping,
            turn_angle,
            previous,
        );
        probes += sample_probes;
        PS_CANDIDATE.fetch_add(sample_found, Ordering::Relaxed);
        if let Some(first) = persistent_surface(&samples) {
            let plane = ContactPlane {
                normal: first.normal,
                point: first.point,
            };
            if forecast_ok(
                origin,
                velocity,
                gravity,
                plane,
                TICK_INTERVAL,
                FORECAST_TICKS,
                FORECAST_PLANE_TOLERANCE,
            ) {
                best = first;
                PS_FORECAST_OK.fetch_add(1, Ordering::Relaxed);
                PS_FOUND.fetch_add(1, Ordering::Relaxed);
            } else {
                PS_FORECAST_REJECT.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    let mut used_hold_grace = false;
    if !best.found {
        // Amphs entry path: when the eight-way hull scan has not caught the
        // wall yet, use the point-probe entry guide to acquire it instead of
        // waiting for a lucky one-tick overlap.
        if let Some(guide) = super::forecast::pixel_surf(origin, velocity, pawn.address) {
            let bounds = pawn.collision_bounds();
            if let Some(bounds) = bounds {
                let (mins, maxs) = super::bhop::engine_hull_bounds(pawn.address, bounds);
                let mask = super::bhop::pawn_interact_mask(pawn.address);
                if let Some(hit) = trace::player_bbox_trace_with_mask(
                    origin,
                    guide.direction.normalized().scale(12.0),
                    mins,
                    maxs,
                    pawn.address,
                    mask,
                ) {
                    let point = origin.add(guide.direction.normalized().scale(12.0 * hit.fraction));
                    if let Some(surface) =
                        classify_surface_hit(origin, point, hit.normal, hit.fraction, hit.all_solid)
                    {
                        if let Some((target_yaw, side)) = hold_heading(
                            surface.normal,
                            velocity,
                            current_yaw,
                            slipping,
                            turn_angle,
                            previous,
                        ) {
                            best = SurfaceCandidate {
                                target_yaw: reference_wish_yaw(target_yaw, side, slipping),
                                distance: surface.distance,
                                normal: surface.normal,
                                point: surface.point,
                                surface_side: side,
                                found: true,
                                probes: 1,
                            };
                            PS_FOUND.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }
        }
    }

    if !best.found {
        // Continuity probe for the same tick: keep the current airborne
        // velocity/gravity forecast and prior hold lock while moving the scan
        // origin to the ground offset; this is not a grounded simulation claim.
        let ground_delta = Vec3::new(0.0, 0.0, -GROUND_TRACE_LENGTH);
        if let Some(ground_trace) =
            trace::trace_checked(origin, ground_delta, pawn.address, TRACE_MASK)
        {
            if ground_trace.fraction < 1.0
                && !ground_trace.all_solid
                && classify_normal(ground_trace.normal) == NormalClass::Floor
            {
                let ground_distance = GROUND_TRACE_LENGTH * ground_trace.fraction;
                if ground_distance
                    > GROUND_OFFSET + velocity.z.abs() * TICK_INTERVAL * FORECAST_TICKS as f32
                {
                    PS_PROBES.fetch_add(probes, Ordering::Relaxed);
                    reset_detection();
                    note_handback(was_active);
                    return false;
                }
                let grounded_origin = Vec3::new(
                    origin.x,
                    origin.y,
                    origin.z - ground_distance + GROUND_OFFSET,
                );
                let ground_candidate = scan_surfaces(
                    grounded_origin,
                    pawn.address,
                    current_yaw,
                    velocity,
                    slipping,
                    turn_angle,
                    previous,
                );
                probes += ground_candidate.probes as u64;
                if ground_candidate.found {
                    PS_CANDIDATE.fetch_add(1, Ordering::Relaxed);
                    let (ground_samples, ground_probes, ground_found) = forecast_samples(
                        grounded_origin,
                        velocity,
                        gravity,
                        pawn.address,
                        current_yaw,
                        slipping,
                        turn_angle,
                        previous,
                    );
                    probes += ground_probes;
                    PS_CANDIDATE.fetch_add(ground_found, Ordering::Relaxed);
                    let ground_persistent = persistent_surface(&ground_samples);
                    let plane = ContactPlane {
                        normal: ground_candidate.normal,
                        point: ground_candidate.point,
                    };
                    if ground_persistent.is_some_and(|first| {
                        same_surface(&ground_candidate, &first)
                            && forecast_ok(
                                grounded_origin,
                                velocity,
                                gravity,
                                plane,
                                TICK_INTERVAL,
                                FORECAST_TICKS,
                                FORECAST_PLANE_TOLERANCE,
                            )
                    }) {
                        best = ground_candidate;
                        PS_FORECAST_OK.fetch_add(1, Ordering::Relaxed);
                        PS_FOUND.fetch_add(1, Ordering::Relaxed);
                    } else {
                        PS_FORECAST_REJECT.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
    }
    PS_PROBES.fetch_add(probes, Ordering::Relaxed);

    // Keep the last confirmed wall for two ticks when a hull trace briefly
    // drops a contact at an oblique edge. Rebuild the heading from the live
    // velocity so the controller continues its angular correction instead of
    // handing the tick back and restarting from scratch.
    if !best.found {
        if let Some(previous_hold) = previous.filter(|hold| hold.valid) {
            // No timer-based surf cutoff: retain only while the live hull can
            // still re-contact the locked wall. Ground/death/geometry ends it.
            let within_grace =
                retained_wall_is_reachable(pawn.address, origin, previous_hold.normal);
            if within_grace {
                if let Some((target_yaw, side)) = hold_heading(
                    previous_hold.normal,
                    velocity,
                    current_yaw,
                    slipping,
                    turn_angle,
                    Some(previous_hold),
                ) {
                    best = SurfaceCandidate {
                        target_yaw: reference_wish_yaw(target_yaw, side, slipping),
                        normal: previous_hold.normal,
                        point: previous_hold.point,
                        surface_side: side,
                        found: true,
                        ..SurfaceCandidate::default()
                    };
                    used_hold_grace = true;
                    PS_FOUND.fetch_add(1, Ordering::Relaxed);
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
        if was_active && state.hold.valid {
            state.hold_miss_ticks = state.hold_miss_ticks.saturating_add(1);
        } else {
            state.hold_miss_ticks = 0;
            state.hold = HoldLock::default();
            state.key = -1;
        }
        drop(state);
        note_handback(was_active);
        return false;
    }

    // `pixel_hold`: the sticky key only carries over while the same wall is
    // held (`same_wall ? previous->key : -1`); a new wall re-picks the key
    // nearest the camera.
    let sticky_key = if previous.is_some_and(|p| {
        let len = best.normal.x.hypot(best.normal.y);
        let prev_len = p.normal.x.hypot(p.normal.y);
        len > 0.1
            && prev_len > 0.1
            && (best.normal.x * p.normal.x + best.normal.y * p.normal.y) > 0.99 * len * prev_len
    }) {
        previous_key
    } else {
        -1
    };
    let Some(encoding) = command_wish(best.target_yaw, current_yaw, sticky_key).map(|(key, _)| key)
    else {
        PS_FAILS.fetch_add(1, Ordering::Relaxed);
        let mut state = STATE.lock();
        state.active_this_tick = false;
        state.hold = HoldLock::default();
        state.key = -1;
        drop(state);
        note_handback(was_active);
        return false;
    };

    // Compute the notification transition without committing it; state is only
    // advanced after every command write succeeds.
    let (next_surf_ticks, next_notified) = {
        let state = STATE.lock();
        let surf_ticks = state.surf_ticks + 1;
        let horizontal = velocity.z.abs() <= NOTIFY_HORIZONTAL_Z;
        let entered_from_fall = state.last_z <= -NOTIFY_FALL_SPEED;
        let notified =
            state.notified || entered_from_fall || horizontal || surf_ticks >= NOTIFY_SURF_TICKS;
        (surf_ticks, notified)
    };

    // Never steer by writing view angles: that path moves the camera and makes
    // the surf correction climb into the target hitbox. The wish is world-space
    // and is projected onto the player's current view yaw as movement axes.
    let wish_radians = best.target_yaw.to_radians();
    let mut world_wish = Vec3::new(wish_radians.cos(), wish_radians.sin(), 0.0);
    // Keep a bounded approach component: a pure tangent never reaches the wall,
    // while the old full inward vector climbed into it. Clamp the normal part
    // to a small controlled inward bias and leave the tangent untouched.
    let normal_len = best.normal.x.hypot(best.normal.y);
    if normal_len.is_finite() && normal_len > 0.1 {
        let normal = Vec3::new(best.normal.x / normal_len, best.normal.y / normal_len, 0.0);
        let inward = world_wish.dot(normal);
        let target_inward: f32 = if best.distance > 1.5 { -0.30 } else { -0.15 };
        world_wish = world_wish
            .add(normal.scale(target_inward.clamp(-0.30, 0.0) - inward))
            .normalized();
    }
    let (forward, side) = super::forecast::movement_for_world(world_wish, current_yaw);
    let previous_forward = cmd.forward_move();
    let previous_side = cmd.side_move();
    let mut movement_ok = cmd.clear_analog_movement_events();
    movement_ok &= cmd.set_forward_move(forward);
    movement_ok &= cmd.set_side_move(side);
    let movement_buttons = IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT;
    // Replace only directional bits/events; jump, crouch and other user input
    // edges stay untouched.
    cmd.clear_button_events(movement_buttons);
    for (bit, active) in [
        (IN_FORWARD, forward > 0.0),
        (IN_BACK, forward < 0.0),
        (IN_MOVELEFT, side > 0.0),
        (IN_MOVERIGHT, side < 0.0),
    ] {
        movement_ok &= cmd.set_button(bit, active);
    }
    // Pixel surf enters the crouched hull window; leave the user's jump and
    // other buttons alone, but own duck for every active surf tick.
    cmd.clear_button_events(IN_DUCK);
    movement_ok &= cmd.set_button(IN_DUCK, true);
    if !movement_ok {
        // Best-effort rollback of the fields we can restore; never report
        // exclusive ownership after a partial command write. Rollback write
        // failures are not observable through the void/boolean usercmd API and
        // are not counted separately (the tick is already reported as failed;
        // directional button bits/subtick events cleared above are not restored
        // and button-event cleanup itself is void/best-effort).
        let _ = cmd.set_forward_move(previous_forward);
        let _ = cmd.set_side_move(previous_side);
        PS_FAILS.fetch_add(1, Ordering::Relaxed);
        let mut state = STATE.lock();
        state.active_this_tick = false;
        state.hold = HoldLock::default();
        state.key = -1;
        drop(state);
        note_handback(was_active);
        return false;
    }
    // Publish both the base button words and their protobuf mirror before the
    // command is handed back to the engine; without this, the analog axes can
    // exist while W/A/D and crouch remain stale in the consumed command.
    movement_ok &= cmd.sync_movement_buttons();
    if !movement_ok {
        PS_FAILS.fetch_add(1, Ordering::Relaxed);
        let mut state = STATE.lock();
        state.active_this_tick = false;
        state.hold = HoldLock::default();
        state.key = -1;
        drop(state);
        note_handback(was_active);
        return false;
    }
    // The base axes are the whole steer. Keep the Command pipeline: finalize from
    // zeroing them or swapping in the native analog stream this tick.
    cmd.mark_base_movement_owner();
    {
        let mut state = STATE.lock();
        state.surf_ticks = next_surf_ticks;
        state.notified = next_notified;
        state.last_z = velocity.z;
        state.active_this_tick = true;
        state.hold = HoldLock {
            normal: best.normal,
            point: best.point,
            side: best.surface_side,
            valid: true,
        };
        state.key = encoding.index;
        state.hold_miss_ticks = if used_hold_grace {
            state.hold_miss_ticks.saturating_add(1)
        } else {
            0
        };
    }
    if silent {
        PS_SILENT.fetch_add(1, Ordering::Relaxed);
    }

    PS_WRITES.fetch_add(1, Ordering::Relaxed);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_side_pedal_and_encoded_world_wish_are_equivalent() {
        for yaw in [-179.0f32, -90.0, 0.0, 90.0, 179.0] {
            for surface_side in [false, true] {
                for slipping in [false, true] {
                    let left: f32 = if surface_side ^ slipping { -1.0 } else { 1.0 };
                    let radians = yaw.to_radians();
                    let reference = Vec3::new(-radians.sin() * left, radians.cos() * left, 0.0);
                    let wish = reference_wish_yaw(yaw, surface_side, slipping);
                    let (pedal, reference_yaw) = reference_command(wish, surface_side, slipping);
                    assert_eq!(pedal.forward, 0.0);
                    assert_eq!(pedal.left, left);
                    assert!(normalize_angle(reference_yaw - yaw).abs() < 0.001);
                    for camera_yaw in [-135.0, 0.0, 63.0, 179.0] {
                        let (key, command) = command_wish(wish, camera_yaw, -1).unwrap();
                        let (sin, cos) = command.to_radians().sin_cos();
                        let encoded = Vec3::new(
                            cos * key.forward - sin * key.left,
                            sin * key.forward + cos * key.left,
                            0.0,
                        )
                        .normalized();
                        assert!(encoded.dot(reference) > 0.9999);
                    }
                }
            }
        }
        assert!(normalize_angle(f32::INFINITY).is_nan());
        assert!((-180.0..=180.0).contains(&normalize_angle(1e30)));
    }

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
        // Equal distance: prefer the surface whose unit normal has the larger
        // horizontal component (flatter wall over a more sloped one).
        let sloped = classify_surface_hit(
            Vec3::default(),
            Vec3::new(0.8, 0.0, 0.6),
            Vec3::new(0.8, 0.0, 0.6),
            0.5,
            false,
        )
        .unwrap();
        assert!((sloped.distance - 1.0).abs() < 1e-4);
        assert_eq!(choose_surface_hit(&[sloped, near]), Some(near));
    }

    #[test]
    fn forecast_keeps_tangent_contact_and_rejects_a_large_gap() {
        // Live trace convention: outward normal points toward the hull/player.
        let wall = ContactPlane {
            normal: Vec3::new(-1.0, 0.0, 0.0),
            point: Vec3::new(0.0, 0.0, 0.0),
        };
        let contact = forecast_contact(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.0, 100.0, 0.0),
            800.0,
            wall,
            1.0 / 64.0,
            2,
            0.01,
        )
        .expect("tangent contact");
        assert!(contact.origin.y > 3.0);
        assert!(contact.velocity.z < 0.0);
        assert!(contact.plane_distance.abs() <= 0.01);

        let gap = ContactPlane {
            point: Vec3::new(2.0, 0.0, 0.0),
            ..wall
        };
        assert!(forecast_contact(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.0, 100.0, 0.0),
            800.0,
            gap,
            1.0 / 64.0,
            2,
            0.01,
        )
        .is_none());
        // A wall already beyond the live scan range at the start of the
        // forecast is rejected, even when the motion would cross its plane.
        let far = ContactPlane {
            point: Vec3::new(SCAN_STEP + 2.0, 0.0, 0.0),
            ..wall
        };
        assert!(forecast_contact(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(100.0, 50.0, 0.0),
            800.0,
            far,
            1.0 / 64.0,
            2,
            FORECAST_PLANE_TOLERANCE,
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
        assert!((slip - (30.006_f32 / 250.0).asin() * RAD_TO_DEG).abs() < 1e-4);
        assert!((normal - (29.933_f32 / 250.0).asin() * RAD_TO_DEG).abs() < 1e-4);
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
            point: Vec3::default(),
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

    #[test]
    fn swept_hull_geometry_hits_corners_and_rejects_floors_ceilings_and_gaps() {
        let mins = Vec3::new(-8.0, -8.0, -8.0);
        let maxs = Vec3::new(8.0, 8.0, 8.0);
        let corner = SolidBox {
            min: Vec3::new(10.0, 5.0, 0.0),
            max: Vec3::new(20.0, 15.0, 20.0),
        };
        let origin = Vec3::new(0.0, 0.0, 10.0);
        let hit = sweep_hull_boxes(origin, Vec3::new(4.0, 0.0, 0.0), mins, maxs, &[corner])
            .expect("swept hull catches a wall corner even when a point ray misses");
        assert!((hit.distance - 2.0).abs() < 1e-4);
        assert!((hit.point.x - 2.0).abs() < 1e-4);
        assert!(hit.normal.dot(Vec3::new(-1.0, 0.0, 0.0)) > 0.999);

        // Short sweep stops before the expanded corner wall.
        assert!(
            sweep_hull_boxes(origin, Vec3::new(1.0, 0.0, 0.0), mins, maxs, &[corner]).is_none()
        );
        // Narrow hull passes through the gap beside the corner.
        let narrow_min = Vec3::new(-2.0, -2.0, -2.0);
        let narrow_max = Vec3::new(2.0, 2.0, 2.0);
        assert!(sweep_hull_boxes(
            origin,
            Vec3::new(30.0, 0.0, 0.0),
            narrow_min,
            narrow_max,
            &[corner]
        )
        .is_none());

        let floor = SolidBox {
            min: Vec3::new(-10.0, -10.0, -10.0),
            max: Vec3::new(10.0, 10.0, 0.0),
        };
        assert!(
            sweep_hull_boxes(origin, Vec3::new(0.0, 0.0, -20.0), mins, maxs, &[floor]).is_none()
        );
        let ceiling = SolidBox {
            min: Vec3::new(-10.0, -10.0, 20.0),
            max: Vec3::new(10.0, 10.0, 30.0),
        };
        assert!(
            sweep_hull_boxes(origin, Vec3::new(0.0, 0.0, 20.0), mins, maxs, &[ceiling]).is_none()
        );
    }

    #[test]
    fn forecast_gate_requires_persistent_contact_and_tangent_speed() {
        let dt = TICK_INTERVAL;
        // Live trace convention: wall on +X, outward normal -X.
        let wall = ContactPlane {
            normal: Vec3::new(-1.0, 0.0, 0.0),
            point: Vec3::new(0.0, 0.0, 0.0),
        };
        // Velocity runs along the +Y wall tangent: contact persists and keeps speed.
        assert!(forecast_ok(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.0, 100.0, 0.0),
            800.0,
            wall,
            dt,
            FORECAST_TICKS,
            0.01,
        ));
        // Low tangential speed would stall the surf and is rejected.
        assert!(!forecast_ok(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.0, 20.0, 0.0),
            800.0,
            wall,
            dt,
            FORECAST_TICKS,
            0.01,
        ));
        // Upward tangent motion loses speed under gravity over the forecast.
        assert!(!forecast_ok(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.0, 100.0, 80.0),
            800.0,
            wall,
            dt,
            FORECAST_TICKS,
            0.01,
        ));
        // Live scan geometry: hull center x=0, wall face contact at x=2 with
        // outward normal -X is 2 units outside the hull and inside live range.
        let live_wall = ContactPlane {
            normal: Vec3::new(-1.0, 0.0, 0.0),
            point: Vec3::new(0.5, 0.0, 0.0),
        };
        let live_contact = forecast_contact(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.0, 100.0, 0.0),
            800.0,
            live_wall,
            dt,
            1,
            FORECAST_PLANE_TOLERANCE,
        )
        .expect("outside approach side accepted at live tolerance");
        assert!((live_contact.plane_distance - 0.5).abs() < 1e-4);
        // Inward movement reaches the wall on tick two and slides along it;
        // the collision-constrained forecast must not simulate penetration.
        let onward = live_wall;
        assert!(forecast_ok(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(100.0, 50.0, 0.0),
            800.0,
            onward,
            dt,
            FORECAST_TICKS,
            FORECAST_PLANE_TOLERANCE,
        ));
        assert!(!forecast_ok(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(-200.0, 50.0, 0.0),
            800.0,
            onward,
            dt,
            FORECAST_TICKS,
            FORECAST_PLANE_TOLERANCE,
        ));
    }

    #[test]
    fn command_wish_keeps_command_near_view_and_world_wish_exact() {
        let (key, command_yaw) = command_wish(100.0, 80.0, -1).expect("wish encoding");
        let world = normalize_angle(command_yaw + key.left.atan2(key.forward).to_degrees());
        assert!((world - 100.0).abs() < 1e-3, "world={world}");
        assert!(normalize_angle(command_yaw - 80.0).abs() <= 22.5 + 1e-3);
        let (key, command_yaw) = command_wish(100.0, 10.0, -1).expect("wish encoding");
        assert_eq!(key.forward, 0.0);
        assert_eq!(key.left, 1.0);
        assert!((command_yaw - 10.0).abs() < 1e-3);
        // Sticky key 1 (45 deg) would deviate -25 deg from the view; the command
        // must fall back to the nearest key and still reconstruct the world wish.
        let (sticky, command_yaw) = command_wish(100.0, 80.0, 1).expect("sticky encoding");
        assert_ne!(sticky.index, 1);
        let world = normalize_angle(command_yaw + sticky.left.atan2(sticky.forward).to_degrees());
        assert!((world - 100.0).abs() < 1e-3, "world={world}");
        assert!(normalize_angle(command_yaw - 80.0).abs() <= MAX_COMMAND_YAW_DELTA + 1e-3);
    }

    #[test]
    fn surface_identity_checks_normal_and_plane_offset() {
        let base = SurfaceCandidate {
            normal: Vec3::new(1.0, 0.0, 0.0),
            point: Vec3::new(4.0, 0.0, 0.0),
            found: true,
            ..Default::default()
        };
        let same = SurfaceCandidate {
            point: Vec3::new(4.0, 3.0, -2.0),
            ..base
        };
        assert!(same_surface(&base, &same));
        let offset = SurfaceCandidate {
            normal: Vec3::new(1.0, 0.0, 0.0),
            point: Vec3::new(4.6, 0.0, 0.0),
            found: true,
            ..Default::default()
        };
        assert!(!same_surface(&base, &offset));
        let rotated = SurfaceCandidate {
            normal: Vec3::new(0.0, 1.0, 0.0),
            ..base
        };
        assert!(!same_surface(&base, &rotated));
    }

    #[test]
    fn geometry_classifies_scaled_normals_and_boundary_contacts() {
        assert_eq!(
            classify_normal(Vec3::new(0.0, 0.0, 5.0)),
            NormalClass::Floor
        );
        let hit = classify_surface_hit(
            Vec3::default(),
            Vec3::default(),
            Vec3::new(3.0, 0.0, 0.0),
            0.0,
            false,
        )
        .expect("zero-fraction face contact");
        assert_eq!(hit.distance, 0.0);
        let mins = Vec3::new(-8.0, -8.0, -8.0);
        let maxs = Vec3::new(8.0, 8.0, 8.0);
        let wall = SolidBox {
            min: Vec3::new(8.0, -16.0, -16.0),
            max: Vec3::new(20.0, 16.0, 16.0),
        };
        let face = sweep_hull_boxes(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(4.0, 0.0, 0.0),
            mins,
            maxs,
            &[wall],
        )
        .expect("contact beginning on the expanded face");
        assert!(face.distance < 1e-4);
        assert!(sweep_hull_boxes(
            Vec3::new(10.0, 0.0, 0.0),
            Vec3::new(4.0, 0.0, 0.0),
            mins,
            maxs,
            &[wall],
        )
        .is_none());
        assert!(sweep_hull_boxes(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(f32::NAN, 0.0, 0.0),
            mins,
            maxs,
            &[wall],
        )
        .is_none());
        // A low box below the hull's vertical span is an unhit ledge/step.
        let low = SolidBox {
            min: Vec3::new(10.0, -16.0, -20.0),
            max: Vec3::new(20.0, 16.0, 0.0),
        };
        assert!(sweep_hull_boxes(
            Vec3::new(0.0, 0.0, 10.0),
            Vec3::new(4.0, 0.0, 0.0),
            mins,
            maxs,
            &[low],
        )
        .is_none());
    }

    #[test]
    fn skipped_tick_resets_active_hold_key_and_counts_handback_once() {
        let handbacks_before = PS_HANDBACK.load(Ordering::Relaxed);
        crate::misc::camera::request_silent_view();
        assert!(crate::misc::camera::silent_view_requested());
        {
            let mut state = STATE.lock();
            state.active_this_tick = true;
            state.surf_ticks = 3;
            state.notified = true;
            state.key = 7;
            state.hold = HoldLock {
                normal: Vec3::new(-1.0, 0.0, 0.0),
                point: Vec3::default(),
                side: true,
                valid: true,
            };
        }
        reset_for_skipped_tick();
        {
            let state = STATE.lock();
            assert!(!state.active_this_tick);
            assert_eq!(state.surf_ticks, 0);
            assert!(!state.notified);
            assert_eq!(state.key, -1);
            assert!(!state.hold.valid);
        }
        assert!(!crate::misc::camera::silent_view_requested());
        assert_eq!(PS_HANDBACK.load(Ordering::Relaxed), handbacks_before + 1);
        // A second skipped tick without a new active tick must not double count.
        reset_for_skipped_tick();
        assert_eq!(PS_HANDBACK.load(Ordering::Relaxed), handbacks_before + 1);
    }
}
