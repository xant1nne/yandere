// 1:1 port of the supplied C++ pixelsurf logic.
// Native sweeps use the verified TraceShape Ray kind-2 box layout.
use parking_lot::Mutex;
use std::f32::consts::PI;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use yandere_core::math::{QAngle, Vec3};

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
    // Grace reach: a surf wall can sit well beyond the 5-unit hold scan while
    // the hull drifts between contacts (bumpy ramps, hitbox edges). Requiring
    // contact within 8 units handed the tick back on every transient miss and
    // dropped low-skill holds instantly.
    let Some(hit) = trace::player_bbox_trace_with_mask(
        origin,
        normal.normalized().scale(-HOLD_GRACE_REACH),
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
        && hit.normal.normalized().dot(normal.normalized()) > HOLD_GRACE_NORMAL_DOT
}

/// Anti-climb edge probe for the hold. While the hull rises, its top corner
/// climbs `rise = vz^2 / 2g` above the current top. The probe runs a
/// horizontal ray at that corner-apex height, from just behind the hull's
/// front face across the locked wall's face plane. A hit on the face means the
/// edge is above the corner's apex (the corner crosses the edge level only on
/// the way down) and the hold is safe; anything else (top face, another
/// surface, or no hit) means the edge sits at or under the corner's apex, and
/// the probe returns the "away from the wall" yaw so the caller publishes a
/// separating wish instead of being ridden up onto the top.
#[allow(clippy::too_many_arguments)]
fn edge_escape_probe<F: Fn(Vec3, Vec3) -> Option<EntryHit>>(
    origin: Vec3,
    velocity: Vec3,
    normal: Vec3,
    current_yaw: f32,
    gravity: f32,
    mins: Vec3,
    maxs: Vec3,
    probe: &F,
) -> Option<f32> {
    if velocity.z <= 0.0 {
        return None;
    }
    let flat = normal.x.hypot(normal.y);
    if flat < 0.5 || !gravity.is_finite() || gravity <= 0.0 {
        return None;
    }
    let n = Vec3::new(normal.x / flat, normal.y / flat, 0.0);
    let rise = velocity.z * velocity.z / (2.0 * gravity);
    let theta = current_yaw.to_radians();
    // The yaw-aligned hull box projected on the wall direction (-n): distance
    // from the hull centre to the front face.
    let lfw = -(n.x * theta.cos() + n.y * theta.sin());
    let lrf = n.x * theta.sin() - n.y * theta.cos();
    let extent = lfw.abs() * ((maxs.x - mins.x) * 0.5) + lrf.abs() * ((maxs.y - mins.y) * 0.5);
    // The ray starts 4u behind the front face (above the hull top, in the air)
    // and spans across the face plane with margin beyond the hold grace reach.
    let back = extent.max(4.0) - 4.0;
    let from = Vec3::new(
        origin.x - n.x * back,
        origin.y - n.y * back,
        origin.z + maxs.z + rise + 0.125,
    );
    let face_reaches_apex = probe(from, n.scale(-EDGE_PROBE_SPAN))
        .is_some_and(|hit| hit.fraction < 1.0 && !hit.all_solid && hit.normal.dot(n) > 0.99);
    (!face_reaches_apex).then(|| n.y.atan2(n.x) * RAD_TO_DEG)
}

/// Maps the chosen world heading onto the nearest W/A/S/D key and returns the
/// command yaw so `command_yaw + key_angle == target_yaw`. The sticky
/// `previous` key is kept while it stays within `encode_world_wish`'s 35 degree
/// window, matching amphs `pixel_hold` (`encode_world_wish(..., same_wall ?
/// previous->key : -1)`): the full-strength key plus command view yaw is what
/// `sv_quantize_movement_input=1` honours.
fn command_wish(
    target_yaw: f32,
    view_yaw: f32,
    previous: i32,
) -> Option<(super::forecast::WishEncoding, f32)> {
    let key = super::forecast::encode_world_wish(target_yaw, view_yaw, previous)?;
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

// ---------------------------------------------------------------------------
// amphs `pixel_surf_entry.hpp` / `pixel_surf_spots.hpp` port (entry and wall
// acquisition). Plain values only: no engine pointers survive a command.
// ---------------------------------------------------------------------------
const PIXEL_ENTRY_TRACE_LIMIT: i32 = 256;
const PIXEL_ENTRY_HORIZON: i32 = 64;
const PIXEL_ENTRY_SCAN: f32 = 16.0;
const PIXEL_ENTRY_REACH: f32 = 128.0;
const PIXEL_ENTRY_TARGET_REACH: f32 = 256.0;
const PIXEL_ENTRY_MIN_VZ: f32 = -800.0;
const PIXEL_ENTRY_MAX_VZ: f32 = 350.0;
const PIXEL_ENTRY_MAX_WALLS: usize = 16;
const PIXEL_ENTRY_ROUTED_WALLS: i32 = 4;
const PIXEL_ENTRY_CHUNK: i32 = 4;
const PIXEL_ENTRY_SLOW_KEEP: i32 = 40;
// v21 hold-mode entry (amphs pixel_hold_gap / arrive_max_vz / below_check,
// pixel_entry_v21_walls / v21_chunk): fallback entry for a hold that lost the
// wall or is already past the apex — the route ends `PIXEL_HOLD_GAP` off the
// face instead of demanding an apex-window contact.
const PIXEL_HOLD_GAP: f32 = 2.5;
const PIXEL_ARRIVE_MAX_VZ: f32 = 64.0;
const PIXEL_BELOW_CHECK: f32 = 8.0;
const PIXEL_ENTRY_V21_TRACES: i32 = 64;
const PIXEL_ENTRY_V21_WALLS: i32 = 3;
const PIXEL_ENTRY_V21_CHUNK: i32 = 6;
// Hold grace cap: consecutive ticks the hold lock is kept while the live hull
// scan misses the wall. Bounds the grace so a stale wall cannot steer forever
// (~0.4 s at 64 tick), while transient one-frame misses stay invisible.
const HOLD_MISS_CAP: u8 = 24;
const HOLD_GRACE_REACH: f32 = 24.0;
const HOLD_GRACE_NORMAL_DOT: f32 = 0.90;
// Anti-climb edge probe span: from just behind the hull's front face across
// the locked wall's face plane, with margin beyond the hold grace reach.
const EDGE_PROBE_SPAN: f32 = 32.0;
const PIXEL_APEX_LEAD_TICKS: i32 = 2;
#[allow(dead_code)]
const PIXEL_ENTRY_EDGE_FACES: usize = 12;
const PIXEL_CONTACT_MAX_IN: f32 = 10.0;
const PIXEL_CONTACT_IN_TOLERANCE: f32 = 6.0;
const PIXEL_CONTACT_BELOW: f32 = 32.0;
const PIXEL_CONTACT_GAP: f32 = 0.03125;
const PIXEL_ENTRY_V22_TRACES: i32 = 64;
const PIXEL_ENTRY_V22_WALLS: i32 = 4;
const PIXEL_ENTRY_V22_CHUNK: i32 = 8;
#[allow(dead_code)]
const PIXEL_ENTRY_FACE_TARGETS: usize = 24;
const PIXEL_ENTRY_MIN_CONTACT_VZ: f32 = 200.0;
const PIXEL_ENTRY_DEADLINE_US: f32 = 300.0;
const PIXEL_ENTRY_FAIL_COUNT: usize = 14;
const PIXEL_ENTRY_PATH_LEN: usize = PIXEL_ENTRY_HORIZON as usize + 1;
const PIXEL_ENTRY_MARGIN: f32 = 0.0625;

const PIXEL_ENTRY_FAIL_NAMES: [&str; PIXEL_ENTRY_FAIL_COUNT] = [
    "none",
    "no_wall",
    "filtered",
    "reach",
    "past_apex",
    "late",
    "blocked",
    "lands",
    "below",
    "above",
    "hidden",
    "brake",
    "budget",
    "low_vz",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
enum PixelEntryFail {
    #[default]
    None = 0,
    NoWall = 1,
    Filtered = 2,
    OutOfReach = 3,
    PastApex = 4,
    LateApex = 5,
    Blocked = 6,
    Lands = 7,
    ShortBelow = 8,
    ShortAbove = 9,
    Hidden = 10,
    Brake = 11,
    Budget = 12,
    LowVz = 13,
}

impl PixelEntryFail {
    fn from_index(index: usize) -> Self {
        match index {
            1 => Self::NoWall,
            2 => Self::Filtered,
            3 => Self::OutOfReach,
            4 => Self::PastApex,
            5 => Self::LateApex,
            6 => Self::Blocked,
            7 => Self::Lands,
            8 => Self::ShortBelow,
            9 => Self::ShortAbove,
            10 => Self::Hidden,
            11 => Self::Brake,
            12 => Self::Budget,
            13 => Self::LowVz,
            _ => Self::None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct SurfPhysics {
    gravity: f32,
    acceleration: f32,
    max_speed: f32,
    air_wish: f32,
    friction: f32,
    standable: f32,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default)]
struct PixelEntry {
    forward: f32,
    left: f32,
    distance: f32,
    normal: Vec3,
    ticks: i32,
    yaw_delta: f32,
    encoding: i32,
    coasting: bool,
    wish: Vec3,
    contact: Vec3,
    plane: f32,
    tangent_gain: f32,
    candidates: i32,
    horizon: i32,
    turning: bool,
    from_spot: bool,
    from_edge: bool,
    arrival: bool,
    from_face: bool,
    cached: bool,
    contact_vz: f32,
    contact_in: f32,
}

#[derive(Clone, Copy, Debug, Default)]
struct PixelEntryLock {
    pawn: usize,
    command: i64,
    normal: Vec3,
    plane: f32,
    encoding: i32,
    valid: bool,
    wish: Vec3,
}

impl PixelEntryLock {
    const EMPTY: Self = Self {
        pawn: 0,
        command: 0,
        normal: Vec3::new(0.0, 0.0, 0.0),
        plane: 0.0,
        encoding: -1,
        valid: false,
        wish: Vec3::new(0.0, 0.0, 0.0),
    };
}

#[derive(Clone, Copy, Debug, Default)]
struct PixelEntryTarget {
    normal: Vec3,
    plane: f32,
    anchor: Vec3,
    edge: bool,
    face: bool,
}

#[derive(Clone, Copy, Debug)]
struct PixelEntryCache {
    valid: bool,
    normal: Vec3,
    plane: f32,
    contact_command: i64,
    fraction: f32,
    turning: bool,
    resume: bool,
    resume_normal: Vec3,
    resume_plane: f32,
    resume_aim: i32,
}

impl Default for PixelEntryCache {
    fn default() -> Self {
        Self {
            valid: false,
            normal: Vec3::new(0.0, 0.0, 0.0),
            plane: 0.0,
            contact_command: 0,
            fraction: 0.5,
            turning: false,
            resume: false,
            resume_normal: Vec3::new(0.0, 0.0, 0.0),
            resume_plane: 0.0,
            resume_aim: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PixelEntryMemoryEntry {
    normal: Vec3,
    plane: f32,
    ttl: i32,
}

impl Default for PixelEntryMemoryEntry {
    fn default() -> Self {
        Self {
            normal: Vec3::new(0.0, 0.0, 0.0),
            plane: 0.0,
            ttl: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct PixelEntryMemory {
    failed: [PixelEntryMemoryEntry; 8],
    next: usize,
}

impl PixelEntryMemory {
    fn age(&mut self) {
        for entry in &mut self.failed {
            if entry.ttl > 0 {
                entry.ttl -= 1;
            }
        }
    }

    fn blocked(&self, normal: Vec3, plane: f32) -> bool {
        self.failed.iter().any(|entry| {
            entry.ttl > 0 && entry.normal.dot(normal) > 0.99 && (entry.plane - plane).abs() < 2.0
        })
    }

    fn fail(&mut self, normal: Vec3, plane: f32, ttl: i32) {
        self.failed[self.next] = PixelEntryMemoryEntry { normal, plane, ttl };
        self.next = (self.next + 1) % self.failed.len();
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct PixelEntryStats {
    candidates: i32,
    routed: i32,
    traces: i32,
    exhausted: bool,
    fail: PixelEntryFail,
    filtered: i32,
    cached: bool,
}

#[derive(Clone, Copy, Debug)]
struct PixelEntryOptions {
    speed_gain: bool,
    lock: Option<PixelEntryLock>,
    horizon: i32,
    hold_gap: f32,
    arrive_max_vz: f32,
    below_check: f32,
    trace_limit: i32,
    routed_walls: i32,
    chunk: i32,
    deadline_us: f32,
    apex: bool,
    min_contact_vz: f32,
    command: i64,
}

impl Default for PixelEntryOptions {
    fn default() -> Self {
        Self {
            speed_gain: false,
            lock: None,
            horizon: PIXEL_ENTRY_HORIZON,
            hold_gap: 0.0,
            arrive_max_vz: PIXEL_ENTRY_MAX_VZ,
            below_check: 0.0,
            trace_limit: PIXEL_ENTRY_TRACE_LIMIT,
            routed_walls: PIXEL_ENTRY_ROUTED_WALLS,
            chunk: PIXEL_ENTRY_CHUNK,
            deadline_us: 0.0,
            apex: false,
            min_contact_vz: 0.0,
            command: 0,
        }
    }
}

/// Earliest command the plane can be crossed holding a plain inward wish.
fn entry_keep_estimate(mut inward: f32, gap: f32, accel_tick: f32, cap: f32, horizon: i32) -> i32 {
    const DT: f32 = 1.0 / 64.0;
    let mut covered = 0.0f32;
    for tick in 1..=horizon {
        inward = inward.max((inward + accel_tick).min(cap));
        covered += inward * DT;
        if covered >= gap {
            return tick;
        }
    }
    0
}

/// Earliest command when the velocity itself is turned toward the wall (air strafing).
fn entry_turn_estimate(
    velocity: Vec3,
    normal: Vec3,
    gap: f32,
    accel_tick: f32,
    cap: f32,
    horizon: i32,
) -> i32 {
    const DT: f32 = 1.0 / 64.0;
    const COUNT: usize = 32;
    let step = 2.0 * PI / COUNT as f32;
    let (sn, cs) = step.sin_cos();
    let mut v = Vec3::new(velocity.x, velocity.y, 0.0);
    let mut covered = 0.0f32;
    for tick in 1..=horizon {
        let mut best = v;
        let mut best_in = -v.dot(normal);
        let mut wx = 1.0f32;
        let mut wy = 0.0f32;
        for _ in 0..COUNT {
            let add = cap - (v.x * wx + v.y * wy);
            if add > 0.0 {
                let gain = add.min(accel_tick);
                let r = Vec3::new(v.x + wx * gain, v.y + wy * gain, 0.0);
                let inward = -r.dot(normal);
                if inward > best_in {
                    best_in = inward;
                    best = r;
                }
            }
            let nx = wx * cs - wy * sn;
            wy = wx * sn + wy * cs;
            wx = nx;
        }
        v = best;
        covered += best_in * DT;
        if covered >= gap {
            return tick;
        }
    }
    0
}

/// One pixel-entry hull trace result.
#[derive(Clone, Copy, Debug, Default)]
struct EntryHit {
    fraction: f32,
    normal: Vec3,
    all_solid: bool,
}

/// Shared trace budget/deadline for one entry search (`spent()` + `trace()`).
struct EntryTracer<'a, F: Fn(Vec3, Vec3) -> Option<EntryHit>> {
    probe: &'a F,
    used: i32,
    limit: i32,
    deadline_us: f32,
    started: Instant,
    late: bool,
}

impl<'a, F: Fn(Vec3, Vec3) -> Option<EntryHit>> EntryTracer<'a, F> {
    fn new(probe: &'a F, limit: i32, deadline_us: f32) -> Self {
        Self {
            probe,
            used: 0,
            limit,
            deadline_us,
            started: Instant::now(),
            late: false,
        }
    }

    fn spent(&mut self) -> bool {
        if self.used >= self.limit {
            return true;
        }
        if self.deadline_us > 0.0 && !self.late {
            let elapsed_us = self.started.elapsed().as_secs_f64() * 1_000_000.0;
            self.late = elapsed_us > self.deadline_us as f64;
        }
        self.late
    }

    fn trace(&mut self, from: Vec3, to: Vec3) -> Option<EntryHit> {
        if self.spent() {
            return None;
        }
        self.used += 1;
        let hit = (self.probe)(from, to)?;
        if hit.all_solid
            || !hit.fraction.is_finite()
            || !(0.0..=1.0).contains(&hit.fraction)
            || (hit.fraction < 1.0 && !finite_vec3(hit.normal))
        {
            return None;
        }
        Some(hit)
    }
}

fn entry_accelerate(vel: &mut Vec3, wish: Vec3, cap: f32, accel_tick: f32) {
    let add = cap - (vel.x * wish.x + vel.y * wish.y);
    if add <= 0.0 {
        return;
    }
    let gain = add.min(accel_tick);
    vel.x += wish.x * gain;
    vel.y += wish.y * gain;
}

fn entry_brake_cap(distance: f32, max_in: f32, brake_decel: f32) -> f32 {
    const DT: f32 = 1.0 / 64.0;
    let last = max_in * DT;
    if distance <= last {
        return max_in;
    }
    (max_in * max_in + 2.0 * brake_decel * (distance - last))
        .sqrt()
        .min((distance - 0.5 * last) / DT)
        .max(max_in)
}

fn entry_clip(velocity: Vec3, normal: Vec3) -> Vec3 {
    let into = velocity.dot(normal).min(0.0);
    velocity.sub(normal.scale(into))
}

#[derive(Clone, Copy, Debug)]
struct EntryWall {
    normal: Vec3,
    anchor: Vec3,
    plane: f32,
    gap: f32,
    score: f32,
    keep: i32,
    turn: i32,
    spot: bool,
    locked: bool,
    edge: bool,
    face: bool,
    cached: bool,
    resume: bool,
}

impl Default for EntryWall {
    fn default() -> Self {
        Self {
            normal: Vec3::new(0.0, 0.0, 0.0),
            anchor: Vec3::new(0.0, 0.0, 0.0),
            plane: 0.0,
            gap: 0.0,
            score: 0.0,
            keep: 0,
            turn: 0,
            spot: false,
            locked: false,
            edge: false,
            face: false,
            cached: false,
            resume: false,
        }
    }
}

#[derive(Clone, Copy)]
struct EntryCandidates {
    walls: [EntryWall; PIXEL_ENTRY_MAX_WALLS],
    wall_count: usize,
    filtered: i32,
    origin: Vec3,
    velocity: Vec3,
    heading: Vec3,
    view_dir: Vec3,
    apex: bool,
    hold_gap: f32,
    lock: Option<PixelEntryLock>,
}

impl EntryCandidates {
    fn add_wall(&mut self, n: Vec3, plane: f32, anchor: Vec3, spot: bool, edge: bool, face: bool) {
        let gap = self.origin.dot(n) - plane - self.hold_gap;
        if !gap.is_finite() || gap <= 0.0 {
            return;
        }
        if -self.velocity.dot(n) < -30.0 {
            return;
        }
        let ahead = if self.apex { 0.0 } else { 0.2 };
        let looked = if self.apex { 0.25 } else { 0.5 };
        if gap > PIXEL_ENTRY_SCAN && -self.heading.dot(n) < ahead && -self.view_dir.dot(n) < looked
        {
            self.filtered += 1;
            return;
        }
        for i in 0..self.wall_count {
            let other = &mut self.walls[i];
            if other.normal.dot(n) > 0.99 && (other.plane - plane).abs() < 2.0 {
                other.spot = other.spot && spot;
                other.edge = other.edge && edge;
                other.face = other.face && face;
                return;
            }
        }
        if self.wall_count >= PIXEL_ENTRY_MAX_WALLS {
            return;
        }
        let locked = self.lock.is_some_and(|lock| {
            lock.valid && n.dot(lock.normal) > 0.99 && (plane - lock.plane).abs() < 2.0
        });
        self.walls[self.wall_count] = EntryWall {
            normal: n,
            anchor,
            plane,
            gap,
            score: 0.0,
            keep: 0,
            turn: 0,
            spot,
            locked,
            edge,
            face,
            cached: false,
            resume: false,
        };
        self.wall_count += 1;
    }

    fn consider<F: Fn(Vec3, Vec3) -> Option<EntryHit>>(
        &mut self,
        tracer: &mut EntryTracer<F>,
        direction: Vec3,
        range: f32,
    ) -> bool {
        let Some(hit) = tracer.trace(self.origin, self.origin.add(direction.scale(range))) else {
            return false;
        };
        if hit.fraction >= 1.0 || hit.normal.z.abs() > 0.05 {
            return true;
        }
        let length = hit.normal.x.hypot(hit.normal.y);
        if !(0.95..=1.05).contains(&length) {
            return true;
        }
        let n = Vec3::new(hit.normal.x / length, hit.normal.y / length, 0.0);
        let g = -direction.scale(hit.fraction * range).dot(n);
        if g <= 0.0 {
            return true;
        }
        self.add_wall(
            n,
            self.origin.dot(n) - g,
            self.origin.add(direction.scale(hit.fraction * range)),
            false,
            false,
            false,
        );
        true
    }
}

#[derive(Clone, Copy, Debug)]
struct EntryPlan {
    physics: SurfPhysics,
    cap: f32,
    accel_tick: f32,
    max_in: f32,
    brake_decel: f32,
    chunk: i32,
    overrun: i32,
    slide_keep: f32,
    horizon: i32,
    apex: bool,
    hold_mode: bool,
    hold_gap: f32,
    arrive_max_vz: f32,
    speed_gain: bool,
    below_check: f32,
    min_vz: f32,
    late_fail: PixelEntryFail,
    origin: Vec3,
    velocity: Vec3,
    coarse_dirs: [Vec3; 32],
    normal: Vec3,
    contact_plane: f32,
    plane: f32,
    tangent: Vec3,
    along: f32,
    lean: f32,
    w_gap: f32,
    w_spot: bool,
    w_edge: bool,
    w_face: bool,
}

#[derive(Clone, Copy)]
struct EntryPath {
    crossing: i32,
    cross_at: Vec3,
    cross_vel: Vec3,
    at: [Vec3; PIXEL_ENTRY_PATH_LEN],
    vel: [Vec3; PIXEL_ENTRY_PATH_LEN],
}

impl Default for EntryPath {
    fn default() -> Self {
        Self {
            crossing: 0,
            cross_at: Vec3::new(0.0, 0.0, 0.0),
            cross_vel: Vec3::new(0.0, 0.0, 0.0),
            at: [Vec3::new(0.0, 0.0, 0.0); PIXEL_ENTRY_PATH_LEN],
            vel: [Vec3::new(0.0, 0.0, 0.0); PIXEL_ENTRY_PATH_LEN],
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct EntryAim {
    contact_tick: i32,
    fraction: f32,
}

/// Full-strength heading whose air-accel result best matches the planned
/// inward speed (32 coarse seeds + fine refinement; apex brake band).
fn entry_steer(
    plan: &EntryPlan,
    at: Vec3,
    vel: Vec3,
    tick: i32,
    crossing: f32,
    turning: bool,
    lock: Option<&PixelEntryLock>,
) -> Vec3 {
    const DT: f32 = 1.0 / 64.0;
    let remaining = (DT * 0.125).max(crossing - (tick - 1) as f32 * DT);
    let to_wall = at.dot(plan.normal) - plan.plane;
    let mut desired_in = (to_wall + PIXEL_ENTRY_MARGIN) / remaining;
    if plan.apex {
        desired_in = desired_in.min(entry_brake_cap(to_wall, plan.max_in, plan.brake_decel));
    }
    let now_along = vel.dot(plan.tangent);
    let desired_along = if !turning && plan.speed_gain {
        now_along + plan.lean * plan.cap
    } else {
        now_along
    };
    let weight = if turning {
        0.0005
    } else if plan.speed_gain {
        0.002
    } else {
        0.01
    };
    let flat = Vec3::new(vel.x, vel.y, 0.0);
    let cost = |result: Vec3| {
        let n_err = -desired_in - result.dot(plan.normal);
        let t_err = desired_along - result.dot(plan.tangent);
        n_err * n_err + weight * t_err * t_err
    };
    let mut best = cost(flat);
    let mut wish = Vec3::new(0.0, 0.0, 0.0);
    let continuity =
        tick == 1 && lock.is_some_and(|lock| lock.valid && lock.wish.dot(lock.wish) > 0.5);
    let mut consider_result = |direction: Vec3, mut error: f32, best: &mut f32, wish: &mut Vec3| {
        if continuity {
            if let Some(lock) = lock {
                error += 0.5 * (1.0 - direction.dot(lock.wish));
            }
        }
        if error + 0.0001 < *best {
            *best = error;
            *wish = direction;
        }
    };
    const STEP: f32 = PI / 16.0;
    let mut coarse = [0.0f32; 32];
    for i in 0..32 {
        let mut result = flat;
        entry_accelerate(&mut result, plan.coarse_dirs[i], plan.cap, plan.accel_tick);
        coarse[i] = cost(result);
        consider_result(plan.coarse_dirs[i], coarse[i], &mut best, &mut wish);
    }
    let mut seeds = [-1i32; 3];
    for i in 0..32 {
        for slot in 0..3 {
            if seeds[slot] < 0 || coarse[i] < coarse[seeds[slot] as usize] {
                for later in (slot + 1..3).rev() {
                    seeds[later] = seeds[later - 1];
                }
                seeds[slot] = i as i32;
                break;
            }
        }
    }
    let seed_count = if tick == 1 { 3usize } else { 1usize };
    for &seed in seeds.iter().take(seed_count) {
        if seed < 0 {
            continue;
        }
        let mut local = seed as f32 * STEP;
        let mut local_best = coarse[seed as usize];
        let refine =
            |center: f32,
             width: f32,
             count: i32,
             local: &mut f32,
             local_best: &mut f32,
             best: &mut f32,
             wish: &mut Vec3,
             consider_result: &mut dyn FnMut(Vec3, f32, &mut f32, &mut Vec3)| {
                for i in -count..=count {
                    let angle = center + i as f32 * width;
                    let direction = Vec3::new(angle.cos(), angle.sin(), 0.0);
                    let mut result = flat;
                    entry_accelerate(&mut result, direction, plan.cap, plan.accel_tick);
                    let error = cost(result);
                    if error < *local_best {
                        *local_best = error;
                        *local = angle;
                    }
                    consider_result(direction, error, best, wish);
                }
            };
        refine(
            local,
            STEP / 16.0,
            if tick == 1 { 16 } else { 4 },
            &mut local,
            &mut local_best,
            &mut best,
            &mut wish,
            &mut consider_result,
        );
        if tick == 1 {
            refine(
                local,
                STEP / 128.0,
                8,
                &mut local,
                &mut local_best,
                &mut best,
                &mut wish,
                &mut consider_result,
            );
        }
    }
    if plan.apex && desired_in < -flat.dot(plan.normal) - 1.0 {
        let speed = flat.x.hypot(flat.y);
        if speed > plan.cap + 1.0 {
            let heading_angle = flat.y.atan2(flat.x);
            let edge = (plan.cap / speed).clamp(-1.0, 1.0).acos();
            for side in [-1.0f32, 1.0] {
                for i in 0..=27 {
                    let past = if i <= 12 {
                        i as f32 * 0.5
                    } else {
                        6.0 + (i - 12) as f32 * 2.0
                    };
                    let angle = heading_angle + side * (edge + past / RAD_TO_DEG);
                    let direction = Vec3::new(angle.cos(), angle.sin(), 0.0);
                    let mut result = flat;
                    entry_accelerate(&mut result, direction, plan.cap, plan.accel_tick);
                    consider_result(direction, cost(result), &mut best, &mut wish);
                }
            }
        }
    }
    wish
}

fn entry_fly(
    plan: &EntryPlan,
    contact_tick: i32,
    fraction: f32,
    turning: bool,
    lock: Option<&PixelEntryLock>,
    path: &mut EntryPath,
) -> PixelEntryFail {
    const DT: f32 = 1.0 / 64.0;
    let crossing = (contact_tick as f32 - 1.0 + fraction) * DT;
    let mut at = plan.origin;
    let mut vel = plan.velocity;
    path.at[0] = at;
    path.vel[0] = vel;
    let limit = plan.horizon.min(contact_tick + plan.overrun);
    for tick in 1..=limit {
        let wish = entry_steer(plan, at, vel, tick, crossing, turning, lock);
        vel.z -= plan.physics.gravity * DT * 0.5;
        if wish.dot(wish) > 0.5 {
            entry_accelerate(&mut vel, wish, plan.cap, plan.accel_tick);
        }
        if !turning && (vel.dot(plan.tangent) - plan.along) * plan.lean < -plan.slide_keep {
            return PixelEntryFail::OutOfReach;
        }
        let next = at.add(vel.scale(DT));
        let before = at.dot(plan.normal) - plan.plane;
        let after = next.dot(plan.normal) - plan.plane;
        if after <= 0.0 {
            path.crossing = tick;
            let t = if before > 0.0 && before - after > 1.0e-6 {
                before / (before - after)
            } else {
                0.0
            };
            path.cross_at = at.add(vel.scale(DT * t));
            path.cross_vel = vel;
            if plan.apex {
                if vel.z - plan.physics.gravity * DT * 0.5 < plan.min_vz {
                    return plan.late_fail;
                }
                if -vel.dot(plan.normal) > plan.max_in + PIXEL_CONTACT_IN_TOLERANCE {
                    return PixelEntryFail::Brake;
                }
            }
            return PixelEntryFail::None;
        }
        vel.z -= plan.physics.gravity * DT * 0.5;
        at = next;
        let index = tick as usize;
        if index < PIXEL_ENTRY_PATH_LEN {
            path.at[index] = at;
            path.vel[index] = vel;
        }
    }
    if plan.apex && plan.horizon < PIXEL_ENTRY_HORIZON {
        plan.late_fail
    } else {
        PixelEntryFail::OutOfReach
    }
}

fn entry_check_faces<F: Fn(Vec3, Vec3) -> Option<EntryHit>>(
    tracer: &mut EntryTracer<F>,
    plan: &EntryPlan,
    path: &EntryPath,
    faces_state: &mut i32,
    faces_fail: &mut PixelEntryFail,
) -> PixelEntryFail {
    if *faces_state == 1 {
        return PixelEntryFail::None;
    }
    if *faces_state == 2 {
        return *faces_fail;
    }
    let vz = path.cross_vel.z;
    let rise = if vz > 0.0 {
        vz * vz / (2.0 * plan.physics.gravity)
    } else {
        0.0
    };
    let mut face_at = |dz: f32| -> i32 {
        let from = path.cross_at.add(plan.normal).add(Vec3::new(0.0, 0.0, dz));
        let hit = tracer.trace(from, from.add(plan.normal.scale(-3.0)));
        let Some(hit) = hit else {
            return if tracer.spent() { -1 } else { 0 };
        };
        if hit.fraction < 1.0 && hit.normal.dot(plan.normal) > 0.99 {
            1
        } else {
            0
        }
    };
    let above = face_at(rise);
    if above < 0 {
        return PixelEntryFail::Budget;
    }
    if above == 0 {
        *faces_state = 2;
        *faces_fail = PixelEntryFail::ShortAbove;
        return *faces_fail;
    }
    let below_depth = if plan.below_check > 0.0 && plan.below_check.is_finite() {
        plan.below_check.min(64.0)
    } else {
        PIXEL_CONTACT_BELOW
    };
    let below = face_at(-below_depth);
    if below < 0 {
        return PixelEntryFail::Budget;
    }
    if below == 0 {
        *faces_state = 2;
        *faces_fail = PixelEntryFail::ShortBelow;
        return *faces_fail;
    }
    *faces_state = 1;
    PixelEntryFail::None
}

fn entry_route_fail<F: Fn(Vec3, Vec3) -> Option<EntryHit>>(
    tracer: &mut EntryTracer<F>,
    fail: PixelEntryFail,
) -> PixelEntryFail {
    if tracer.spent() {
        PixelEntryFail::Budget
    } else {
        fail
    }
}

fn entry_sweep_fail(hit: Option<&EntryHit>, standable: f32) -> PixelEntryFail {
    if hit.is_some_and(|hit| hit.fraction < 1.0 && hit.normal.z >= standable) {
        PixelEntryFail::Lands
    } else {
        PixelEntryFail::Blocked
    }
}

#[allow(clippy::too_many_arguments)]
fn entry_route<F: Fn(Vec3, Vec3) -> Option<EntryHit>>(
    tracer: &mut EntryTracer<F>,
    plan: &EntryPlan,
    path: &EntryPath,
    contact_tick: i32,
    fraction: f32,
    turning: bool,
    lock: Option<&PixelEntryLock>,
    directions: &[Vec3; 8],
) -> Result<PixelEntry, PixelEntryFail> {
    const DT: f32 = 1.0 / 64.0;
    let crossing = (contact_tick as f32 - 1.0 + fraction) * DT;
    let start = (path.crossing - 3).max(0);
    let chunk = plan.chunk;
    let mut a = 0;
    while a < start {
        let b = (a + chunk).min(start);
        let hit = tracer.trace(path.at[a as usize], path.at[b as usize]);
        if hit.is_none() || hit.is_some_and(|hit| hit.fraction < 1.0) {
            return Err(entry_route_fail(
                tracer,
                entry_sweep_fail(hit.as_ref(), plan.physics.standable),
            ));
        }
        if !plan.hold_mode && !plan.apex {
            let support_from = path.at[b as usize];
            let support = tracer.trace(support_from, support_from.add(Vec3::new(0.0, 0.0, -2.0)));
            if support.is_none()
                || support
                    .is_some_and(|hit| hit.fraction < 1.0 && hit.normal.z >= plan.physics.standable)
            {
                return Err(entry_route_fail(tracer, PixelEntryFail::Lands));
            }
        }
        a = b;
    }
    let mut first_wish = Vec3::new(0.0, 0.0, 0.0);
    let mut at = path.at[start as usize];
    let mut vel = path.vel[start as usize];
    let last_tick = plan.horizon.min(contact_tick + plan.overrun);
    for tick in (start + 1)..=last_tick {
        let wish = entry_steer(plan, at, vel, tick, crossing, turning, lock);
        if tick == 1 {
            first_wish = wish;
        }
        vel.z -= plan.physics.gravity * DT * 0.5;
        if wish.dot(wish) > 0.5 {
            entry_accelerate(&mut vel, wish, plan.cap, plan.accel_tick);
        }
        if !turning && (vel.dot(plan.tangent) - plan.along) * plan.lean < -plan.slide_keep {
            return Err(entry_route_fail(tracer, PixelEntryFail::OutOfReach));
        }
        let mut left_time = DT;
        let mut contact = false;
        let mut failed = false;
        let mut entering_in = 0.0f32;
        let mut why = PixelEntryFail::Blocked;
        for _bump in 0..4 {
            if left_time <= 1.0e-7 {
                break;
            }
            let hit = tracer.trace(at, at.add(vel.scale(left_time)));
            let Some(hit) = hit else {
                failed = true;
                break;
            };
            at = at.add(vel.scale(left_time * hit.fraction));
            if hit.fraction >= 1.0 {
                left_time = 0.0;
                break;
            }
            if hit.normal.dot(plan.normal) < 0.99 {
                failed = true;
                why = if hit.normal.z >= plan.physics.standable {
                    PixelEntryFail::Lands
                } else {
                    PixelEntryFail::Blocked
                };
                break;
            }
            if hit.fraction == 0.0 && vel.dot(hit.normal) >= -0.00001 {
                failed = true;
                break;
            }
            left_time *= 1.0 - hit.fraction;
            if !contact {
                entering_in = -vel.dot(plan.normal);
            }
            vel = entry_clip(vel, hit.normal);
            contact = true;
        }
        if failed || left_time > 1.0e-7 {
            return Err(entry_route_fail(tracer, why));
        }
        vel.z -= plan.physics.gravity * DT * 0.5;
        let arrived = contact || (plan.hold_mode && at.dot(plan.normal) - plan.plane <= 0.0);
        if plan.hold_mode && !arrived {
            continue;
        }
        let support = tracer.trace(at, at.add(Vec3::new(0.0, 0.0, -2.0)));
        if support.is_none()
            || support
                .is_some_and(|hit| hit.fraction < 1.0 && hit.normal.z >= plan.physics.standable)
        {
            return Err(entry_route_fail(tracer, PixelEntryFail::Lands));
        }
        if !arrived {
            continue;
        }
        if plan.hold_mode && vel.z > plan.arrive_max_vz {
            return Err(entry_route_fail(tracer, PixelEntryFail::LateApex));
        }
        if plan.apex {
            if vel.z < plan.min_vz {
                return Err(entry_route_fail(tracer, plan.late_fail));
            }
            if entering_in > plan.max_in + PIXEL_CONTACT_IN_TOLERANCE {
                return Err(entry_route_fail(tracer, PixelEntryFail::Brake));
            }
        }
        let mut visible = false;
        for direction in directions.iter().take(4) {
            let wall = tracer.trace(at, at.add(direction.scale(5.0)));
            let Some(wall) = wall else {
                break;
            };
            visible = wall.fraction < 1.0 && wall.normal.dot(plan.normal) > 0.99;
            if visible {
                break;
            }
        }
        if !visible {
            return Err(entry_route_fail(tracer, PixelEntryFail::Hidden));
        }
        if plan.hold_mode && plan.below_check > 0.0 && plan.below_check.is_finite() {
            let low = at.add(Vec3::new(0.0, 0.0, -plan.below_check.min(32.0)));
            let below = tracer.trace(low, low.add(plan.normal.scale(-(plan.hold_gap + 2.0))));
            if below.is_none()
                || below
                    .is_some_and(|hit| hit.fraction >= 1.0 || hit.normal.dot(plan.normal) < 0.99)
            {
                return Err(entry_route_fail(tracer, PixelEntryFail::ShortBelow));
            }
        }
        if start > 0 {
            first_wish = entry_steer(plan, plan.origin, plan.velocity, 1, crossing, turning, lock);
        }
        return Ok(PixelEntry {
            forward: 0.0,
            left: 0.0,
            distance: plan.w_gap,
            normal: plan.normal,
            ticks: tick,
            yaw_delta: 0.0,
            encoding: -1,
            coasting: false,
            wish: first_wish,
            contact: at,
            plane: plan.contact_plane,
            tangent_gain: vel.dot(plan.tangent) * plan.lean - plan.along * plan.lean,
            candidates: 0,
            horizon: 0,
            turning,
            from_spot: plan.w_spot && !plan.w_edge && !plan.w_face,
            from_edge: plan.w_edge,
            arrival: plan.hold_mode && !contact,
            from_face: plan.w_face && !plan.w_edge,
            cached: false,
            contact_vz: vel.z,
            contact_in: entering_in,
        });
    }
    Err(entry_route_fail(
        tracer,
        if plan.apex && plan.horizon < PIXEL_ENTRY_HORIZON {
            plan.late_fail
        } else {
            PixelEntryFail::OutOfReach
        },
    ))
}

#[allow(clippy::too_many_arguments)]
fn entry_attempt<F: Fn(Vec3, Vec3) -> Option<EntryHit>>(
    tracer: &mut EntryTracer<F>,
    plan: &EntryPlan,
    path: &mut EntryPath,
    aims: &[EntryAim],
    turning: bool,
    first: usize,
    lock: Option<&PixelEntryLock>,
    directions: &[Vec3; 8],
    faces_state: &mut i32,
    faces_fail: &mut PixelEntryFail,
    fails: &mut [i32; PIXEL_ENTRY_FAIL_COUNT],
    cut: &mut bool,
    aim_used: &mut i32,
) -> Option<PixelEntry> {
    for (i, aim) in aims.iter().enumerate().skip(first) {
        if tracer.spent() {
            *cut = true;
            *aim_used = i as i32;
            return None;
        }
        if aim.contact_tick < 1 || aim.contact_tick > plan.horizon {
            continue;
        }
        let flown = entry_fly(plan, aim.contact_tick, aim.fraction, turning, lock, path);
        if flown != PixelEntryFail::None {
            fails[flown as usize] += 1;
            continue;
        }
        if plan.apex {
            let faces = entry_check_faces(tracer, plan, path, faces_state, faces_fail);
            if faces == PixelEntryFail::Budget {
                *cut = true;
                *aim_used = i as i32;
                return None;
            }
            if faces != PixelEntryFail::None {
                fails[faces as usize] += 1;
                return None;
            }
        }
        match entry_route(
            tracer,
            plan,
            path,
            aim.contact_tick,
            aim.fraction,
            turning,
            lock,
            directions,
        ) {
            Ok(found) => {
                *aim_used = i as i32;
                return Some(found);
            }
            Err(route_fail) => {
                if route_fail == PixelEntryFail::Budget {
                    *cut = true;
                    *aim_used = i as i32;
                    return None;
                }
                fails[route_fail as usize] += 1;
            }
        }
    }
    None
}

const ENTRY_DIRECTIONS: [Vec3; 8] = {
    const D: f32 = std::f32::consts::FRAC_1_SQRT_2;
    [
        Vec3::new(1.0, 0.0, 0.0),
        Vec3::new(0.0, 1.0, 0.0),
        Vec3::new(-1.0, 0.0, 0.0),
        Vec3::new(0.0, -1.0, 0.0),
        Vec3::new(D, D, 0.0),
        Vec3::new(-D, D, 0.0),
        Vec3::new(D, -D, 0.0),
        Vec3::new(-D, -D, 0.0),
    ]
};

#[allow(clippy::too_many_arguments)]
fn search_pixel_entry<F: Fn(Vec3, Vec3) -> Option<EntryHit>>(
    tracer: &mut EntryTracer<F>,
    origin: Vec3,
    velocity: Vec3,
    yaw: f32,
    physics: &SurfPhysics,
    options: &PixelEntryOptions,
    targets: &[PixelEntryTarget],
    stats: &mut PixelEntryStats,
    mut memory: Option<&mut PixelEntryMemory>,
    mut cache: Option<&mut PixelEntryCache>,
    fails: &mut [i32; PIXEL_ENTRY_FAIL_COUNT],
) -> Option<PixelEntry> {
    const DT: f32 = 1.0 / 64.0;
    let apex = options.apex;
    let mut horizon = options.horizon.clamp(1, PIXEL_ENTRY_HORIZON);
    let hold_mode = !apex && options.hold_gap.is_finite() && options.hold_gap > 0.0;
    let hold_gap = if hold_mode {
        options.hold_gap.min(4.0)
    } else {
        0.0
    };
    let gravity_tick = physics.gravity * DT;
    let lead_vz = if apex {
        PIXEL_APEX_LEAD_TICKS as f32 * gravity_tick
    } else {
        -1.0e9
    };
    let high_contact =
        apex && options.min_contact_vz.is_finite() && options.min_contact_vz > lead_vz;
    let min_vz = if high_contact {
        options.min_contact_vz
    } else {
        lead_vz
    };
    let late_fail = if high_contact {
        PixelEntryFail::LowVz
    } else {
        PixelEntryFail::LateApex
    };
    let mut window = horizon;
    if apex {
        if ((velocity.z - lead_vz) / gravity_tick).floor() < 1.0 {
            fails[PixelEntryFail::PastApex as usize] += 1;
            return None;
        }
        window = ((velocity.z - min_vz) / gravity_tick).floor() as i32;
        if window < 1 {
            fails[PixelEntryFail::LowVz as usize] += 1;
            return None;
        }
        horizon = horizon.min(window);
    }
    let accel_tick = physics.acceleration * physics.max_speed * physics.friction * DT;
    let cap = physics.max_speed.min(physics.air_wish);
    let flat_speed = velocity.x.hypot(velocity.y);
    let view_dir = Vec3::new((yaw / RAD_TO_DEG).cos(), (yaw / RAD_TO_DEG).sin(), 0.0);
    let heading = if flat_speed > 30.0 {
        Vec3::new(velocity.x / flat_speed, velocity.y / flat_speed, 0.0)
    } else {
        view_dir
    };
    let lock_ref = options.lock.as_ref().filter(|lock| lock.valid);

    let mut cand = EntryCandidates {
        walls: [EntryWall::default(); PIXEL_ENTRY_MAX_WALLS],
        wall_count: 0,
        filtered: 0,
        origin,
        velocity,
        heading,
        view_dir,
        apex,
        hold_gap,
        lock: options.lock,
    };
    if apex {
        if let Some(entry_cache) = cache.as_deref() {
            if entry_cache.valid && finite_vec3(entry_cache.normal) && entry_cache.plane.is_finite()
            {
                let anchor = origin.sub(
                    entry_cache
                        .normal
                        .scale(origin.dot(entry_cache.normal) - entry_cache.plane),
                );
                cand.add_wall(
                    entry_cache.normal,
                    entry_cache.plane,
                    anchor,
                    false,
                    false,
                    false,
                );
            }
        }
    }
    for direction in ENTRY_DIRECTIONS {
        if !cand.consider(tracer, direction, PIXEL_ENTRY_SCAN) {
            fails[PixelEntryFail::Blocked as usize] += 1;
            return None;
        }
    }
    if flat_speed > 30.0 {
        let reach = (flat_speed * (48.0 / 64.0)).clamp(PIXEL_ENTRY_SCAN, PIXEL_ENTRY_REACH);
        if !cand.consider(tracer, heading, reach) {
            fails[PixelEntryFail::Blocked as usize] += 1;
            return None;
        }
    }
    for target in targets.iter().take(64) {
        if !finite_vec3(target.normal)
            || !finite_vec3(target.anchor)
            || !target.plane.is_finite()
            || target.normal.z.abs() > 0.05
        {
            continue;
        }
        let length = target.normal.x.hypot(target.normal.y);
        if !(0.95..=1.05).contains(&length) {
            continue;
        }
        let n = Vec3::new(target.normal.x / length, target.normal.y / length, 0.0);
        let plane = target.plane / length;
        let gap = origin.dot(n) - plane;
        if gap > PIXEL_ENTRY_TARGET_REACH
            || (target.anchor.z - origin.z).abs() > 160.0
            || (target.anchor.x - origin.x).hypot(target.anchor.y - origin.y)
                > PIXEL_ENTRY_TARGET_REACH * 1.5
        {
            continue;
        }
        cand.add_wall(n, plane, target.anchor, true, target.edge, target.face);
    }
    stats.filtered = cand.filtered;

    let mut reachable = 0;
    for i in 0..cand.wall_count {
        let wall = &mut cand.walls[i];
        if let Some(entry_cache) = cache.as_deref() {
            if entry_cache.valid
                && wall.normal.dot(entry_cache.normal) > 0.99
                && (wall.plane - entry_cache.plane).abs() < 2.0
            {
                wall.cached = true;
            }
            if entry_cache.resume
                && wall.normal.dot(entry_cache.resume_normal) > 0.99
                && (wall.plane - entry_cache.resume_plane).abs() < 2.0
            {
                wall.resume = true;
            }
        }
        let estimate_horizon = if apex { PIXEL_ENTRY_HORIZON } else { horizon };
        wall.keep = entry_keep_estimate(
            -velocity.dot(wall.normal),
            wall.gap,
            accel_tick,
            cap,
            estimate_horizon,
        );
        if wall.keep == 0 || wall.keep > 6 {
            wall.turn = entry_turn_estimate(
                velocity,
                wall.normal,
                wall.gap,
                accel_tick,
                cap,
                estimate_horizon,
            );
        }
        let any = wall.keep != 0 || wall.turn != 0;
        if apex {
            if wall.keep > window {
                wall.keep = 0;
            }
            if wall.turn > window {
                wall.turn = 0;
            }
        }
        let best = if wall.keep != 0 && (wall.turn == 0 || wall.keep <= wall.turn + 2) {
            wall.keep
        } else {
            wall.turn
        };
        if best == 0 {
            wall.score = 1.0e9;
            if apex {
                fails[if any {
                    late_fail
                } else {
                    PixelEntryFail::OutOfReach
                } as usize] += 1;
            }
            continue;
        }
        reachable += 1;
        wall.score = best as f32 + (1.0 + heading.dot(wall.normal)) * 4.0;
        if wall.spot {
            let tangent = Vec3::new(-wall.normal.y, wall.normal.x, 0.0);
            let predicted =
                origin.add(Vec3::new(velocity.x, velocity.y, 0.0).scale(best as f32 * DT));
            let off = predicted.sub(wall.anchor).dot(tangent).abs();
            wall.score += (off - 48.0).max(0.0) / 16.0;
        }
        if wall.locked {
            wall.score -= 1000.0;
        }
        if wall.resume {
            wall.score -= 1500.0;
        }
        if wall.cached {
            wall.score -= 2000.0;
        }
    }
    stats.candidates = reachable;
    if reachable == 0 {
        if cand.wall_count == 0 {
            fails[if cand.filtered != 0 {
                PixelEntryFail::Filtered
            } else {
                PixelEntryFail::NoWall
            } as usize] += 1;
        } else if !apex {
            fails[PixelEntryFail::OutOfReach as usize] += 1;
        }
        if let Some(entry_cache) = cache.as_deref_mut() {
            entry_cache.valid = false;
        }
        return None;
    }
    cand.walls[..cand.wall_count].sort_by(|a, b| {
        a.score
            .partial_cmp(&b.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let routed_limit = options.routed_walls.clamp(1, PIXEL_ENTRY_MAX_WALLS as i32);
    let overrun = if apex { 8 } else { 4 };
    let slide_keep = if apex { 20.0 } else { 5.0 };
    let max_in = PIXEL_CONTACT_MAX_IN;
    let brake_decel = accel_tick * 0.5 / DT;
    let mut coarse_dirs = [Vec3::new(0.0, 0.0, 0.0); 32];
    for (i, direction) in coarse_dirs.iter_mut().enumerate() {
        let angle = i as f32 * (PI / 16.0);
        *direction = Vec3::new(angle.cos(), angle.sin(), 0.0);
    }
    let mut routed = 0;
    let wall_count = cand.wall_count;
    for wall in cand.walls.iter().take(wall_count).copied() {
        if routed >= routed_limit || tracer.spent() {
            break;
        }
        if wall.score >= 1.0e8 {
            break;
        }
        if !wall.locked
            && !wall.cached
            && memory
                .as_deref()
                .is_some_and(|memory| memory.blocked(wall.normal, wall.plane))
        {
            continue;
        }
        routed += 1;
        stats.routed = routed;
        let normal = wall.normal;
        let contact_plane = wall.plane;
        let plane = wall.plane + hold_gap;
        let tangent = Vec3::new(-normal.y, normal.x, 0.0);
        let along = velocity.dot(tangent);
        let mut lean = if along >= 0.0 { 1.0 } else { -1.0 };
        if along.abs() < 5.0 {
            lean = if view_dir.dot(tangent) >= 0.0 {
                1.0
            } else {
                -1.0
            };
        }
        let plan = EntryPlan {
            physics: *physics,
            cap,
            accel_tick,
            max_in,
            brake_decel,
            chunk: options.chunk.clamp(1, 16),
            overrun,
            slide_keep,
            horizon,
            apex,
            hold_mode,
            hold_gap,
            arrive_max_vz: options.arrive_max_vz,
            speed_gain: options.speed_gain,
            below_check: options.below_check,
            min_vz,
            late_fail,
            origin,
            velocity,
            coarse_dirs,
            normal,
            contact_plane,
            plane,
            tangent,
            along,
            lean,
            w_gap: wall.gap,
            w_spot: wall.spot,
            w_edge: wall.edge,
            w_face: wall.face,
        };
        let mut path = EntryPath::default();
        let mut faces_state = 0;
        let mut faces_fail = PixelEntryFail::None;
        let mut aim_used = -1;
        let mut cut = false;
        let mut found: Option<PixelEntry> = None;
        let mut from_cache = false;
        if wall.cached && options.command > 0 {
            if let Some(entry_cache) = cache.as_deref() {
                let tick = (entry_cache.contact_command - options.command + 1) as i32;
                let aims = [
                    EntryAim {
                        contact_tick: tick,
                        fraction: entry_cache.fraction,
                    },
                    EntryAim {
                        contact_tick: tick + 1,
                        fraction: 0.5,
                    },
                ];
                found = entry_attempt(
                    tracer,
                    &plan,
                    &mut path,
                    &aims,
                    entry_cache.turning,
                    0,
                    lock_ref,
                    &ENTRY_DIRECTIONS,
                    &mut faces_state,
                    &mut faces_fail,
                    fails,
                    &mut cut,
                    &mut aim_used,
                );
                from_cache = found.is_some();
            }
        }
        let turn_first = wall.turn != 0
            && if apex {
                wall.keep == 0 || wall.keep + 3 > window
            } else {
                wall.keep > PIXEL_ENTRY_SLOW_KEEP && wall.turn + 8 < wall.keep
            };
        let resume_at = if wall.resume {
            cache
                .as_deref()
                .map(|entry_cache| entry_cache.resume_aim.clamp(0, 4))
                .unwrap_or(0)
        } else {
            0
        };
        if found.is_none() && !cut && turn_first {
            let earliest = wall.turn;
            let aims = [
                EntryAim {
                    contact_tick: earliest,
                    fraction: 0.5,
                },
                EntryAim {
                    contact_tick: earliest,
                    fraction: 0.9,
                },
                EntryAim {
                    contact_tick: earliest + 1,
                    fraction: 0.5,
                },
                EntryAim {
                    contact_tick: earliest + 2,
                    fraction: 0.5,
                },
                EntryAim {
                    contact_tick: earliest + 4,
                    fraction: 0.5,
                },
            ];
            found = entry_attempt(
                tracer,
                &plan,
                &mut path,
                &aims,
                true,
                resume_at.max(0) as usize,
                lock_ref,
                &ENTRY_DIRECTIONS,
                &mut faces_state,
                &mut faces_fail,
                fails,
                &mut cut,
                &mut aim_used,
            );
        }
        if found.is_none() && !cut && wall.keep != 0 {
            let earliest = wall.keep;
            let slack = (earliest / 3).clamp(2, 8);
            let aims = if options.speed_gain && !apex {
                [
                    EntryAim {
                        contact_tick: earliest + slack,
                        fraction: 0.5,
                    },
                    EntryAim {
                        contact_tick: earliest + slack / 2,
                        fraction: 0.5,
                    },
                    EntryAim {
                        contact_tick: earliest,
                        fraction: 0.5,
                    },
                    EntryAim {
                        contact_tick: earliest,
                        fraction: 0.9,
                    },
                    EntryAim {
                        contact_tick: earliest + 1,
                        fraction: 0.5,
                    },
                ]
            } else {
                [
                    EntryAim {
                        contact_tick: earliest,
                        fraction: 0.5,
                    },
                    EntryAim {
                        contact_tick: earliest,
                        fraction: 0.9,
                    },
                    EntryAim {
                        contact_tick: earliest + 1,
                        fraction: 0.5,
                    },
                    EntryAim {
                        contact_tick: earliest + 2,
                        fraction: 0.5,
                    },
                    EntryAim {
                        contact_tick: earliest + 4,
                        fraction: 0.5,
                    },
                ]
            };
            found = entry_attempt(
                tracer,
                &plan,
                &mut path,
                &aims,
                false,
                if turn_first {
                    0
                } else {
                    resume_at.max(0) as usize
                },
                lock_ref,
                &ENTRY_DIRECTIONS,
                &mut faces_state,
                &mut faces_fail,
                fails,
                &mut cut,
                &mut aim_used,
            );
        }
        if found.is_none() && !cut && wall.turn != 0 && !turn_first {
            let earliest = wall.turn;
            let aims = [
                EntryAim {
                    contact_tick: earliest,
                    fraction: 0.5,
                },
                EntryAim {
                    contact_tick: earliest,
                    fraction: 0.9,
                },
                EntryAim {
                    contact_tick: earliest + 1,
                    fraction: 0.5,
                },
                EntryAim {
                    contact_tick: earliest + 2,
                    fraction: 0.5,
                },
                EntryAim {
                    contact_tick: earliest + 4,
                    fraction: 0.5,
                },
            ];
            found = entry_attempt(
                tracer,
                &plan,
                &mut path,
                &aims,
                true,
                0,
                lock_ref,
                &ENTRY_DIRECTIONS,
                &mut faces_state,
                &mut faces_fail,
                fails,
                &mut cut,
                &mut aim_used,
            );
        }
        let Some(mut out) = found else {
            if cut {
                if let Some(entry_cache) = cache.as_deref_mut() {
                    entry_cache.resume = true;
                    entry_cache.resume_normal = wall.normal;
                    entry_cache.resume_plane = wall.plane;
                    entry_cache.resume_aim = aim_used.max(0);
                }
                break;
            }
            if let Some(entry_cache) = cache.as_deref_mut() {
                if wall.cached {
                    entry_cache.valid = false;
                }
                if wall.resume {
                    entry_cache.resume = false;
                }
            }
            if let Some(entry_memory) = memory.as_deref_mut() {
                if !tracer.spent() {
                    entry_memory.fail(wall.normal, wall.plane, 6);
                }
            }
            continue;
        };
        out.candidates = reachable;
        out.horizon = horizon;
        out.cached = from_cache;
        stats.cached = from_cache;
        if let Some(entry_cache) = cache.as_deref_mut() {
            entry_cache.valid = true;
            entry_cache.normal = out.normal;
            entry_cache.plane = out.plane;
            entry_cache.contact_command = options.command + out.ticks as i64 - 1;
            entry_cache.fraction = 0.5;
            entry_cache.turning = out.turning;
            entry_cache.resume = false;
        }
        let previous = options
            .lock
            .filter(|lock| lock.valid)
            .map(|lock| lock.encoding)
            .unwrap_or(-1);
        let key = if out.wish.dot(out.wish) > 0.5 {
            super::forecast::encode_world_direction(out.wish, yaw, previous)
        } else {
            let encoded = super::forecast::encode_coast(velocity, yaw, cap, previous);
            out.coasting = encoded.is_some_and(|key| key.index >= 0);
            encoded
        }
        .unwrap_or(super::forecast::WishEncoding {
            index: -1,
            ..Default::default()
        });
        out.forward = key.forward;
        out.left = key.left;
        out.yaw_delta = key.yaw_delta;
        out.encoding = key.index;
        return Some(out);
    }
    if let Some(entry_cache) = cache {
        if !tracer.spent() {
            entry_cache.valid = false;
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn find_pixel_entry<F: Fn(Vec3, Vec3) -> Option<EntryHit>>(
    probe: &F,
    origin: Vec3,
    velocity: Vec3,
    yaw: f32,
    physics: &SurfPhysics,
    options: &PixelEntryOptions,
    targets: &[PixelEntryTarget],
    stats: &mut PixelEntryStats,
    memory: Option<&mut PixelEntryMemory>,
    cache: Option<&mut PixelEntryCache>,
) -> Option<PixelEntry> {
    *stats = PixelEntryStats::default();
    if !finite_vec3(origin)
        || !finite_vec3(velocity)
        || velocity.z > PIXEL_ENTRY_MAX_VZ
        || velocity.z < PIXEL_ENTRY_MIN_VZ
        || !yaw.is_finite()
        || !physics.gravity.is_finite()
        || physics.gravity <= 0.0
        || !physics.acceleration.is_finite()
        || physics.acceleration <= 0.0
        || !physics.max_speed.is_finite()
        || physics.max_speed <= 0.0
        || physics.max_speed > 1000.0
        || !physics.air_wish.is_finite()
        || physics.air_wish <= 0.0
        || !physics.friction.is_finite()
        || physics.friction <= 0.0
        || !physics.standable.is_finite()
        || physics.standable <= 0.0
        || physics.standable > 1.0
    {
        return None;
    }
    let trace_limit = options.trace_limit.clamp(1, PIXEL_ENTRY_TRACE_LIMIT);
    let mut tracer = EntryTracer::new(probe, trace_limit, options.deadline_us);
    let mut fails = [0i32; PIXEL_ENTRY_FAIL_COUNT];
    let result = search_pixel_entry(
        &mut tracer,
        origin,
        velocity,
        yaw,
        physics,
        options,
        targets,
        stats,
        memory,
        cache,
        &mut fails,
    );
    stats.traces = tracer.used;
    stats.exhausted = stats.exhausted || tracer.used >= trace_limit || tracer.late;
    if result.is_some() {
        stats.fail = PixelEntryFail::None;
    } else {
        let mut best = 0usize;
        for i in 1..PIXEL_ENTRY_FAIL_COUNT {
            if fails[i] > fails[best] {
                best = i;
            }
        }
        stats.fail = if fails[best] > 0 {
            PixelEntryFail::from_index(best)
        } else {
            PixelEntryFail::NoWall
        };
        if stats.exhausted
            && stats.fail != PixelEntryFail::PastApex
            && stats.fail != PixelEntryFail::LowVz
        {
            stats.fail = PixelEntryFail::Budget;
        }
    }
    result
}

// ---------------------------------------------------------------------------
// amphs `pixel_surf_spots.hpp`: incremental nearby-wall scanner (plain
// values, create-move thread only). Feeds the entry target list.
// ---------------------------------------------------------------------------
const SURF_SCAN_DIRECTIONS: usize = 36;
const SURF_SCAN_LEVELS: usize = 2;
const SURF_SCAN_RAYS: usize = SURF_SCAN_DIRECTIONS * SURF_SCAN_LEVELS;
const SURF_SCAN_CELL_XY: f32 = 64.0;
const SURF_SCAN_CELL_Z: f32 = 32.0;
const SURF_SCAN_LIFT: [f32; SURF_SCAN_LEVELS] = [24.0, 64.0];
const SURF_SCAN_MAX_NORMAL_Z: f32 = 0.05;
const SURF_SCAN_MIN_AIR_BELOW: f32 = 8.0;
const SURF_SCAN_MERGE_DISTANCE: f32 = 56.0;
const SURF_SPOT_CAPACITY: usize = 16;
const SURF_FACE_CAPACITY: usize = 24;
const SURF_SCAN_FOUND_CAPACITY: usize = 48;
const SURF_SCAN_CACHE_CAPACITY: usize = 8;
const PIXEL_SURF_SPOTS_RADIUS: f32 = 300.0;

#[derive(Clone, Copy, Debug, Default)]
struct SurfSpot {
    contact: Vec3,
    face: Vec3,
    normal: Vec3,
    distance: f32,
}

impl SurfSpot {
    const ZERO: Self = Self {
        contact: Vec3::new(0.0, 0.0, 0.0),
        face: Vec3::new(0.0, 0.0, 0.0),
        normal: Vec3::new(0.0, 0.0, 0.0),
        distance: 0.0,
    };
}

#[derive(Clone, Copy)]
struct SurfSpotList {
    items: [SurfSpot; SURF_SPOT_CAPACITY],
    count: usize,
    faces: [SurfSpot; SURF_FACE_CAPACITY],
    face_count: usize,
}

impl Default for SurfSpotList {
    fn default() -> Self {
        Self {
            items: [SurfSpot::ZERO; SURF_SPOT_CAPACITY],
            count: 0,
            faces: [SurfSpot::ZERO; SURF_FACE_CAPACITY],
            face_count: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct SurfSpotCell {
    key: u64,
    spots: SurfSpotList,
    valid: bool,
}

impl SurfSpotCell {
    const ZERO: Self = Self {
        key: 0,
        spots: SurfSpotList {
            items: [SurfSpot::ZERO; SURF_SPOT_CAPACITY],
            count: 0,
            faces: [SurfSpot::ZERO; SURF_FACE_CAPACITY],
            face_count: 0,
        },
        valid: false,
    };
}

struct SurfSpotScan {
    result: SurfSpotList,
    last_traces: i32,
    cache: [SurfSpotCell; SURF_SCAN_CACHE_CAPACITY],
    cache_next: usize,
    found: [SurfSpot; SURF_SCAN_FOUND_CAPACITY],
    found_count: usize,
    faces: [SurfSpot; SURF_FACE_CAPACITY],
    face_count: usize,
    candidate: SurfSpot,
    origin: Vec3,
    pawn: usize,
    key: u64,
    radius: f32,
    hull_height: f32,
    base_z: f32,
    air_below: f32,
    ray: usize,
    step: u8,
    scanning: bool,
    done: bool,
}

impl SurfSpotScan {
    const fn new_const() -> Self {
        Self {
            result: SurfSpotList {
                items: [SurfSpot::ZERO; SURF_SPOT_CAPACITY],
                count: 0,
                faces: [SurfSpot::ZERO; SURF_FACE_CAPACITY],
                face_count: 0,
            },
            last_traces: 0,
            cache: [SurfSpotCell::ZERO; SURF_SCAN_CACHE_CAPACITY],
            cache_next: 0,
            found: [SurfSpot::ZERO; SURF_SCAN_FOUND_CAPACITY],
            found_count: 0,
            faces: [SurfSpot::ZERO; SURF_FACE_CAPACITY],
            face_count: 0,
            candidate: SurfSpot::ZERO,
            origin: Vec3::new(0.0, 0.0, 0.0),
            pawn: 0,
            key: 0,
            radius: 0.0,
            hull_height: 0.0,
            base_z: 0.0,
            air_below: 0.0,
            ray: 0,
            step: 0,
            scanning: false,
            done: false,
        }
    }

    fn clear(&mut self) {
        *self = Self::new_const();
    }

    fn usable(hit: &EntryHit) -> bool {
        !hit.all_solid
            && hit.fraction.is_finite()
            && (0.0..=1.0).contains(&hit.fraction)
            && (hit.fraction >= 1.0 || finite_vec3(hit.normal))
    }

    fn cell_key(origin: Vec3) -> u64 {
        let q = |v: f32, size: f32| -> u64 { (((v / size).floor() as i64) as u64) & 0x1f_ffff };
        q(origin.x, SURF_SCAN_CELL_XY)
            | (q(origin.y, SURF_SCAN_CELL_XY) << 21)
            | (q(origin.z, SURF_SCAN_CELL_Z) << 42)
    }

    fn find_duplicate(&self, spot: &SurfSpot) -> i32 {
        for (i, other) in self.found[..self.found_count].iter().enumerate() {
            let d = spot.contact.sub(other.contact);
            if d.x * d.x + d.y * d.y + d.z * d.z
                < SURF_SCAN_MERGE_DISTANCE * SURF_SCAN_MERGE_DISTANCE
                && spot.normal.x * other.normal.x + spot.normal.y * other.normal.y > 0.95
            {
                return i as i32;
            }
        }
        -1
    }

    fn add_face(&mut self, face: SurfSpot) {
        let plane = face.contact.x * face.normal.x + face.contact.y * face.normal.y;
        let mut farthest: Option<usize> = None;
        for i in 0..self.face_count {
            let other = self.faces[i];
            let other_plane = other.contact.x * other.normal.x + other.contact.y * other.normal.y;
            if face.normal.x * other.normal.x + face.normal.y * other.normal.y > 0.99
                && (plane - other_plane).abs() < 2.0
            {
                if face.distance < other.distance {
                    self.faces[i] = face;
                }
                return;
            }
            if farthest.is_none_or(|index| other.distance > self.faces[index].distance) {
                farthest = Some(i);
            }
        }
        if self.face_count < SURF_FACE_CAPACITY {
            self.faces[self.face_count] = face;
            self.face_count += 1;
        } else if let Some(index) = farthest {
            if self.faces[index].distance > face.distance {
                self.faces[index] = face;
            }
        }
    }

    fn begin(&mut self, key: u64, origin: Vec3) {
        self.key = key;
        self.origin = origin;
        self.base_z = (origin.z / SURF_SCAN_CELL_Z).floor() * SURF_SCAN_CELL_Z;
        self.ray = 0;
        self.step = 0;
        self.found_count = 0;
        self.face_count = 0;
        self.scanning = true;
        self.done = false;
    }

    fn next_ray(&mut self) {
        self.ray += 1;
        self.step = 0;
    }

    fn finish(&mut self) {
        self.found[..self.found_count].sort_by(|a, b| {
            a.distance
                .partial_cmp(&b.distance)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut list = SurfSpotList {
            count: self.found_count.min(SURF_SPOT_CAPACITY),
            face_count: self.face_count,
            ..SurfSpotList::default()
        };
        list.items[..list.count].copy_from_slice(&self.found[..list.count]);
        self.faces[..self.face_count].sort_by(|a, b| {
            a.distance
                .partial_cmp(&b.distance)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        list.faces[..self.face_count].copy_from_slice(&self.faces[..self.face_count]);
        self.result = list;
        self.cache[self.cache_next] = SurfSpotCell {
            key: self.key,
            spots: list,
            valid: true,
        };
        self.cache_next = (self.cache_next + 1) % SURF_SCAN_CACHE_CAPACITY;
        self.done = true;
    }

    #[allow(clippy::too_many_arguments)]
    fn advance<F: Fn(Vec3, Vec3) -> Option<EntryHit>>(
        &mut self,
        pawn: usize,
        origin: Vec3,
        mins: Vec3,
        maxs: Vec3,
        radius: f32,
        trace: &F,
        budget: i32,
    ) -> bool {
        self.last_traces = 0;
        if pawn == 0
            || !finite_vec3(origin)
            || !finite_vec3(mins)
            || !finite_vec3(maxs)
            || !radius.is_finite()
        {
            self.clear();
            return true;
        }
        let radius = radius.clamp(64.0, 1024.0);
        if pawn != self.pawn
            || (radius - self.radius).abs() > 0.5
            || (maxs.z - self.hull_height).abs() > 0.5
        {
            self.clear();
            self.pawn = pawn;
            self.radius = radius;
            self.hull_height = maxs.z;
        }
        let key = Self::cell_key(origin);
        let mut changed = false;
        if !self.scanning || key != self.key {
            let dx = origin.x - self.origin.x;
            let dy = origin.y - self.origin.y;
            if self.result.count > 0 && dx * dx + dy * dy > radius * radius {
                self.result = SurfSpotList::default();
                changed = true;
            }
            let mut cached: Option<SurfSpotCell> = None;
            for cell in &self.cache {
                if cell.valid && cell.key == key {
                    cached = Some(*cell);
                    break;
                }
            }
            if let Some(cell) = cached {
                self.result = cell.spots;
                self.origin = origin;
                self.scanning = true;
                self.done = true;
                self.key = key;
                return true;
            }
            self.begin(key, origin);
        }
        if self.done {
            return changed;
        }
        let budget = budget.clamp(0, 96);
        let hx = (maxs.x - mins.x) * 0.5;
        let hy = (maxs.y - mins.y) * 0.5;
        let mid = mins.z + (maxs.z - mins.z) * 0.5;
        while self.last_traces < budget {
            if self.ray == SURF_SCAN_RAYS {
                self.finish();
                return true;
            }
            if self.step == 0 {
                let level = self.ray / SURF_SCAN_DIRECTIONS;
                let index = self.ray % SURF_SCAN_DIRECTIONS;
                let angle = (index as f32 + if level != 0 { 0.5 } else { 0.0 }) * 2.0 * PI
                    / SURF_SCAN_DIRECTIONS as f32;
                let direction = Vec3::new(angle.cos(), angle.sin(), 0.0);
                let from = Vec3::new(
                    self.origin.x,
                    self.origin.y,
                    self.base_z + SURF_SCAN_LIFT[level],
                );
                let hit = trace(from, from.add(direction.scale(radius)));
                self.last_traces += 1;
                let Some(hit) = hit else {
                    self.next_ray();
                    continue;
                };
                if !Self::usable(&hit)
                    || hit.fraction >= 1.0
                    || hit.normal.z.abs() > SURF_SCAN_MAX_NORMAL_Z
                {
                    self.next_ray();
                    continue;
                }
                let flat = hit.normal.x.hypot(hit.normal.y);
                if !(0.95..=1.05).contains(&flat) {
                    self.next_ray();
                    continue;
                }
                self.candidate = SurfSpot {
                    contact: from.add(direction.scale(radius * hit.fraction)),
                    face: Vec3::default(),
                    normal: Vec3::new(hit.normal.x / flat, hit.normal.y / flat, 0.0),
                    distance: radius * hit.fraction,
                };
                self.add_face(self.candidate);
                let duplicate = self.find_duplicate(&self.candidate);
                if duplicate >= 0
                    && self.found[duplicate as usize].distance <= self.candidate.distance
                {
                    self.next_ray();
                    continue;
                }
                self.step = 1;
            } else if self.step == 1 {
                let contact = self.candidate.contact;
                let hit = trace(contact, contact.add(Vec3::new(0.0, 0.0, -64.0)));
                self.last_traces += 1;
                let Some(hit) = hit.filter(Self::usable) else {
                    self.next_ray();
                    continue;
                };
                self.air_below = hit.fraction * 64.0;
                if self.air_below < SURF_SCAN_MIN_AIR_BELOW {
                    self.next_ray();
                    continue;
                }
                self.step = 2;
            } else {
                let n = self.candidate.normal;
                let drop = 16.0f32.min(self.air_below - 1.0);
                let from = self
                    .candidate
                    .contact
                    .add(Vec3::new(0.0, 0.0, -drop))
                    .add(n.scale(0.125));
                let hit = trace(from, from.add(n.scale(-5.0)));
                self.last_traces += 1;
                let accepted = hit.filter(|hit| {
                    Self::usable(hit)
                        && hit.fraction < 1.0
                        && finite_vec3(hit.normal)
                        && hit.normal.x * n.x + hit.normal.y * n.y + hit.normal.z * n.z > 0.99
                });
                if let Some(hit) = accepted {
                    let _ = hit;
                    let mut spot = self.candidate;
                    let support = n.x.abs() * hx + n.y.abs() * hy;
                    spot.face = spot
                        .contact
                        .add(n.scale(-support))
                        .add(Vec3::new(0.0, 0.0, mid));
                    let duplicate = self.find_duplicate(&spot);
                    if duplicate >= 0 {
                        self.found[duplicate as usize] = spot;
                    } else if self.found_count < SURF_SCAN_FOUND_CAPACITY {
                        self.found[self.found_count] = spot;
                        self.found_count += 1;
                    }
                }
                self.next_ray();
            }
        }
        changed
    }

    #[allow(dead_code)]
    fn scanning(&self) -> bool {
        self.scanning && !self.done
    }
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
    pawn: usize,
    command: i64,
}

struct SpotState {
    scan: SurfSpotScan,
    ground_pawn: usize,
    ground_z: f32,
    have_ground: bool,
}

impl Default for SpotState {
    fn default() -> Self {
        Self::new_const()
    }
}

impl SpotState {
    const fn new_const() -> Self {
        Self {
            scan: SurfSpotScan::new_const(),
            ground_pawn: 0,
            ground_z: 0.0,
            have_ground: false,
        }
    }

    fn reset(&mut self) {
        self.scan.clear();
        self.ground_pawn = 0;
        self.ground_z = 0.0;
        self.have_ground = false;
    }
}

impl PixelEntryMemory {
    const fn new_const() -> Self {
        Self {
            failed: [PixelEntryMemoryEntry {
                normal: Vec3::new(0.0, 0.0, 0.0),
                plane: 0.0,
                ttl: 0,
            }; 8],
            next: 0,
        }
    }
}

impl PixelEntryCache {
    const fn new_const() -> Self {
        Self {
            valid: false,
            normal: Vec3::new(0.0, 0.0, 0.0),
            plane: 0.0,
            contact_command: 0,
            fraction: 0.5,
            turning: false,
            resume: false,
            resume_normal: Vec3::new(0.0, 0.0, 0.0),
            resume_plane: 0.0,
            resume_aim: 0,
        }
    }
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
    entry_lock: PixelEntryLock,
    entry_memory: PixelEntryMemory,
    entry_memory_pawn: usize,
    entry_memory_command: i64,
    entry_cache: PixelEntryCache,
    entry_cache_pawn: usize,
    entry_cache_command: i64,
    spots: SpotState,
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

    fn reset_all(&mut self) {
        self.reset_detection();
        self.entry_lock = PixelEntryLock::EMPTY;
        self.entry_memory = PixelEntryMemory::new_const();
        self.entry_memory_pawn = 0;
        self.entry_memory_command = 0;
        self.entry_cache = PixelEntryCache::new_const();
        self.entry_cache_pawn = 0;
        self.entry_cache_command = 0;
        self.spots.reset();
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
        pawn: 0,
        command: 0,
    },
    key: -1,
    hold_miss_ticks: 0,
    entry_lock: PixelEntryLock::EMPTY,
    entry_memory: PixelEntryMemory::new_const(),
    entry_memory_pawn: 0,
    entry_memory_command: 0,
    entry_cache: PixelEntryCache::new_const(),
    entry_cache_pawn: 0,
    entry_cache_command: 0,
    spots: SpotState::new_const(),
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
static PS_EDGE_ESCAPE: AtomicU64 = AtomicU64::new(0);
static PS_ENTRY_SEARCH: AtomicU64 = AtomicU64::new(0);
static PS_ENTRY_FOUND: AtomicU64 = AtomicU64::new(0);
static PS_ENTRY_CACHED: AtomicU64 = AtomicU64::new(0);
static PS_ENTRY_TRACES: AtomicU64 = AtomicU64::new(0);
static PS_ENTRY_CANDIDATES: AtomicU64 = AtomicU64::new(0);
static PS_ENTRY_ROUTED: AtomicU64 = AtomicU64::new(0);
static PS_ENTRY_EXHAUSTED: AtomicU64 = AtomicU64::new(0);
static PS_SCAN_TRACES: AtomicU64 = AtomicU64::new(0);
static PS_ENTRY_FAILS: Mutex<[u64; PIXEL_ENTRY_FAIL_COUNT]> =
    Mutex::new([0; PIXEL_ENTRY_FAIL_COUNT]);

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
        state.reset_all();
        was_active
    };
    note_handback(was_active);
}

pub fn active_this_tick() -> bool {
    STATE.lock().active_this_tick
}

pub(super) fn diagnostics() -> String {
    let entry_fail = {
        let mut counts = PS_ENTRY_FAILS.lock();
        let mut text = String::new();
        for (index, count) in counts.iter_mut().enumerate() {
            if *count == 0 {
                continue;
            }
            if !text.is_empty() {
                text.push(',');
            }
            text.push_str(PIXEL_ENTRY_FAIL_NAMES[index]);
            text.push('=');
            text.push_str(&count.to_string());
            *count = 0;
        }
        text
    };
    format!(
        "pixel_surf=[ticks:{} probes:{} candidate:{} found:{} forecast_ok:{} forecast_reject:{} wrote:{} fail:{} silent:{} handback:{} edge_escape:{} entry_searches:{} entry_found:{} entry_cached:{} entry_traces:{} entry_candidates:{} entry_routed:{} entry_exhausted:{} entry_fail:[{}] scan_traces:{}]",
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
        PS_EDGE_ESCAPE.swap(0, Ordering::Relaxed),
        PS_ENTRY_SEARCH.swap(0, Ordering::Relaxed),
        PS_ENTRY_FOUND.swap(0, Ordering::Relaxed),
        PS_ENTRY_CACHED.swap(0, Ordering::Relaxed),
        PS_ENTRY_TRACES.swap(0, Ordering::Relaxed),
        PS_ENTRY_CANDIDATES.swap(0, Ordering::Relaxed),
        PS_ENTRY_ROUTED.swap(0, Ordering::Relaxed),
        PS_ENTRY_EXHAUSTED.swap(0, Ordering::Relaxed),
        entry_fail,
        PS_SCAN_TRACES.swap(0, Ordering::Relaxed),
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
            // `hold_heading` returns the reference A/D pedal heading; the world
            // wish is that heading rotated by the pedal (pixel_hold in amphs
            // pixel_surf_entry.hpp), i.e. mostly into the wall with the magic
            // turn lean along the slide.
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

/// Live `surf_physics` for the amphs entry solver (`load_physics` in
/// pixel_surf.cpp): gravity with the entity scale, air accel/wish cap and the
/// movement-services max speed / surface friction.
fn load_surf_physics(pawn: Pawn) -> Option<SurfPhysics> {
    let cvar = |name: &str| -> Option<f32> {
        crate::cvar::read_command_number(name)
            .filter(|v| v.is_finite() && *v >= 0.0 && *v <= f32::MAX as f64)
            .map(|v| v as f32)
    };
    let gravity_base = cvar("sv_gravity")?;
    let acceleration = cvar("sv_airaccelerate")?;
    let air_wish = cvar("sv_air_max_wishspeed")?;
    let standable = cvar("sv_standable_normal")?;
    let gravity_scale_offset = crate::combat::weapon::field("C_BaseEntity", "m_flGravityScale")?;
    let gravity_scale =
        unsafe { yandere_core::memory::read::<f32>(pawn.address + gravity_scale_offset)? };
    let services = unsafe {
        yandere_core::memory::read_ptr(
            pawn.address + yandere_config::offsets::PAWN_MOVEMENT_SERVICES,
        )
    }?;
    let max_speed_offset =
        crate::combat::weapon::field("CPlayer_MovementServices", "m_flMaxspeed")?;
    let max_speed = unsafe { yandere_core::memory::read::<f32>(services + max_speed_offset)? };
    let friction_offset =
        crate::combat::weapon::field("CPlayer_MovementServices_Humanoid", "m_flSurfaceFriction")?;
    let friction = unsafe { yandere_core::memory::read::<f32>(services + friction_offset)? };
    Some(SurfPhysics {
        gravity: gravity_base * gravity_scale,
        acceleration,
        max_speed,
        air_wish,
        friction,
        standable,
    })
}

/// `pixel_surf_spots::on_create_move` ground reference and scan advance.
#[allow(clippy::too_many_arguments)]
fn advance_surf_spots<F: Fn(Vec3, Vec3) -> Option<EntryHit>>(
    pawn: usize,
    origin: Vec3,
    mins: Vec3,
    maxs: Vec3,
    grounded: bool,
    probe: &F,
) -> i64 {
    let mut state = STATE.lock();
    let spots = &mut state.spots;
    if pawn != spots.ground_pawn {
        spots.ground_pawn = pawn;
        spots.have_ground = false;
    }
    if grounded || !spots.have_ground || (origin.z - spots.ground_z).abs() > 96.0 {
        spots.ground_z = origin.z;
        spots.have_ground = true;
    }
    let reference = Vec3::new(origin.x, origin.y, spots.ground_z);
    spots.scan.advance(
        pawn,
        reference,
        mins,
        maxs,
        PIXEL_SURF_SPOTS_RADIUS,
        probe,
        32,
    );
    spots.scan.last_traces as i64
}

/// Carries entry memory/cache across commands (reset on pawn change or a
/// command gap), as at the top of the amphs Pixel Surf controller.
fn age_entry_state(pawn: usize, command: i64) {
    let mut state = STATE.lock();
    if state.entry_memory_pawn != pawn {
        state.entry_memory = PixelEntryMemory::new_const();
        state.entry_memory_pawn = pawn;
    } else if command != state.entry_memory_command && command - state.entry_memory_command != 1 {
        state.entry_memory = PixelEntryMemory::new_const();
    }
    if state.entry_memory_command != command {
        state.entry_memory.age();
        state.entry_memory_command = command;
    }
    if state.entry_cache_pawn != pawn
        || (command != state.entry_cache_command && command - state.entry_cache_command != 1)
    {
        state.entry_cache = PixelEntryCache::new_const();
    }
    state.entry_cache_pawn = pawn;
    state.entry_cache_command = command;
}

/// Full command publication used by both entry and hold: base axes + command
/// view yaw + directional buttons + duck, mirrored into movement buttons.
fn publish_movement_key(
    cmd: UserCmd,
    angles: &QAngle,
    command_yaw: f32,
    forward: f32,
    left: f32,
) -> bool {
    let previous_forward = cmd.forward_move();
    let previous_side = cmd.side_move();
    let previous_angles = cmd.view_angles();
    let mut movement_ok = cmd.write_base_view_angles_only(QAngle::new(
        angles.pitch.clamp(-89.0, 89.0),
        command_yaw,
        0.0,
    ));
    movement_ok &= cmd.clear_analog_movement_events();
    movement_ok &= cmd.set_forward_move(forward);
    movement_ok &= cmd.set_side_move(left);
    let movement_buttons = IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT;
    // Replace only directional bits/events; jump, crouch and other user input
    // edges stay untouched.
    cmd.clear_button_events(movement_buttons);
    for (bit, active) in [
        (IN_FORWARD, forward > 0.0),
        (IN_BACK, forward < 0.0),
        (IN_MOVELEFT, left > 0.0),
        (IN_MOVERIGHT, left < 0.0),
    ] {
        movement_ok &= cmd.set_button(bit, active);
    }
    // Pixel surf enters the crouched hull window; leave the user's jump and
    // other buttons alone, but own duck for every active surf tick.
    cmd.clear_button_events(IN_DUCK);
    movement_ok &= cmd.set_button(IN_DUCK, true);
    if movement_ok {
        // Publish both the base button words and their protobuf mirror before
        // the command is handed back to the engine.
        movement_ok &= cmd.sync_movement_buttons();
    }
    if !movement_ok {
        let _ = cmd.set_forward_move(previous_forward);
        let _ = cmd.set_side_move(previous_side);
        if let Some(previous) = previous_angles {
            let _ = cmd.write_base_view_angles_only(previous);
        }
        return false;
    }
    cmd.mark_base_movement_owner();
    crate::misc::camera::request_silent_view();
    true
}

/// Runs the amphs v22 apex entry against the live hull: scanner spots/faces
/// become targets, persistent lock/memory/cache live in `STATE`. With
/// `hold_fallback` the v21 hold-mode route is used instead: it succeeds when
/// the hull can be steered `PIXEL_HOLD_GAP` off the face while falling (no
/// apex-window requirement), so a dropped hold can reacquire mid-fall.
#[allow(clippy::too_many_arguments)]
fn run_pixel_entry<F: Fn(Vec3, Vec3) -> Option<EntryHit>>(
    pawn: usize,
    origin: Vec3,
    velocity: Vec3,
    yaw: f32,
    physics: &SurfPhysics,
    command: i64,
    probe: &F,
    hold_fallback: bool,
) -> Option<PixelEntry> {
    let (lock, lock_live, mut memory, mut cache, spots) = {
        let state = STATE.lock();
        let since_lock = command - state.entry_lock.command;
        let lock_live = state.entry_lock.valid
            && state.entry_lock.pawn == pawn
            && (since_lock == 0 || since_lock == 1);
        (
            state.entry_lock,
            lock_live,
            state.entry_memory,
            state.entry_cache,
            state.spots.scan.result,
        )
    };
    let mut targets = [PixelEntryTarget::default(); SURF_SPOT_CAPACITY + SURF_FACE_CAPACITY];
    let mut target_count = 0usize;
    for spot in spots.items.iter().take(spots.count.min(SURF_SPOT_CAPACITY)) {
        targets[target_count] = PixelEntryTarget {
            normal: spot.normal,
            plane: spot.contact.dot(spot.normal),
            anchor: spot.contact,
            edge: false,
            face: false,
        };
        target_count += 1;
    }
    for face in spots
        .faces
        .iter()
        .take(spots.face_count.min(SURF_FACE_CAPACITY))
    {
        targets[target_count] = PixelEntryTarget {
            normal: face.normal,
            plane: face.contact.dot(face.normal),
            anchor: face.contact,
            edge: false,
            face: true,
        };
        target_count += 1;
    }
    let options = if hold_fallback {
        PixelEntryOptions {
            speed_gain: true,
            lock: lock_live.then_some(lock),
            horizon: PIXEL_ENTRY_HORIZON,
            hold_gap: PIXEL_HOLD_GAP,
            arrive_max_vz: PIXEL_ARRIVE_MAX_VZ,
            below_check: PIXEL_BELOW_CHECK,
            trace_limit: PIXEL_ENTRY_V21_TRACES,
            routed_walls: PIXEL_ENTRY_V21_WALLS,
            chunk: PIXEL_ENTRY_V21_CHUNK,
            deadline_us: PIXEL_ENTRY_DEADLINE_US,
            apex: false,
            min_contact_vz: 0.0,
            command,
        }
    } else {
        PixelEntryOptions {
            speed_gain: true,
            lock: lock_live.then_some(lock),
            horizon: PIXEL_ENTRY_HORIZON,
            hold_gap: 0.0,
            arrive_max_vz: PIXEL_ENTRY_MAX_VZ,
            below_check: PIXEL_CONTACT_BELOW,
            trace_limit: PIXEL_ENTRY_V22_TRACES,
            routed_walls: PIXEL_ENTRY_V22_WALLS,
            chunk: PIXEL_ENTRY_V22_CHUNK,
            deadline_us: PIXEL_ENTRY_DEADLINE_US,
            apex: true,
            min_contact_vz: PIXEL_ENTRY_MIN_CONTACT_VZ,
            command,
        }
    };
    let mut stats = PixelEntryStats::default();
    let found = find_pixel_entry(
        probe,
        origin,
        velocity,
        yaw,
        physics,
        &options,
        &targets[..target_count],
        &mut stats,
        Some(&mut memory),
        Some(&mut cache),
    );
    PS_ENTRY_SEARCH.fetch_add(1, Ordering::Relaxed);
    PS_ENTRY_TRACES.fetch_add(stats.traces.max(0) as u64, Ordering::Relaxed);
    PS_ENTRY_CANDIDATES.fetch_add(stats.candidates.max(0) as u64, Ordering::Relaxed);
    PS_ENTRY_ROUTED.fetch_add(stats.routed.max(0) as u64, Ordering::Relaxed);
    if stats.exhausted {
        PS_ENTRY_EXHAUSTED.fetch_add(1, Ordering::Relaxed);
    }
    if found.is_some() {
        PS_ENTRY_FOUND.fetch_add(1, Ordering::Relaxed);
    } else {
        let index = (stats.fail as usize).min(PIXEL_ENTRY_FAIL_COUNT - 1);
        PS_ENTRY_FAILS.lock()[index] += 1;
    }
    if found.is_some() && stats.cached {
        PS_ENTRY_CACHED.fetch_add(1, Ordering::Relaxed);
    }
    let mut state = STATE.lock();
    state.entry_memory = memory;
    state.entry_cache = cache;
    if let Some(entry) = found {
        state.entry_lock = PixelEntryLock {
            pawn,
            command,
            normal: entry.normal,
            plane: entry.plane,
            encoding: if entry.encoding >= 0 {
                entry.encoding
            } else if lock_live {
                lock.encoding
            } else {
                -1
            },
            valid: true,
            wish: if entry.wish.dot(entry.wish) > 0.5 {
                entry.wish
            } else if lock_live {
                lock.wish
            } else {
                Vec3::new(0.0, 0.0, 0.0)
            },
        };
        state.active_this_tick = true;
    }
    found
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
        STATE.lock().reset_all();
        note_handback(was_active);
        return false;
    };
    let health = pawn.health().unwrap_or(0);
    if health <= 0 {
        STATE.lock().reset_all();
        note_handback(was_active);
        return false;
    }
    let command_number = cmd.command_number();
    age_entry_state(pawn.address, command_number);
    let flags = pawn.flags().unwrap_or(0);
    let grounded = super::bhop::pre_original_grounded().unwrap_or(flags & FL_ONGROUND != 0);
    let Some(origin) = pawn.origin() else {
        reset_detection();
        note_handback(was_active);
        return false;
    };
    if !finite_vec3(origin) {
        reset_detection();
        note_handback(was_active);
        return false;
    }
    let hull = pawn.collision_bounds().map(|raw| {
        let (mins, maxs) = super::bhop::engine_hull_bounds(pawn.address, raw);
        (mins, maxs, super::bhop::pawn_interact_mask(pawn.address))
    });
    // The surf-spot scanner runs for every alive pawn, grounded included, so
    // its floor reference and incremental ring survive hops.
    if let Some((mins, maxs, mask)) = hull {
        let probe = |from: Vec3, to: Vec3| -> Option<EntryHit> {
            trace::player_bbox_trace_with_mask(from, to.sub(from), mins, maxs, pawn.address, mask)
                .map(|hit| EntryHit {
                    fraction: hit.fraction,
                    normal: hit.normal,
                    all_solid: hit.all_solid,
                })
        };
        let scan_traces = advance_surf_spots(pawn.address, origin, mins, maxs, grounded, &probe);
        PS_SCAN_TRACES.fetch_add(scan_traces.max(0) as u64, Ordering::Relaxed);
    }
    if grounded {
        reset_detection();
        note_handback(was_active);
        return false;
    }
    if blocked_move_type(pawn.move_type()) {
        reset_detection();
        note_handback(was_active);
        return false;
    }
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
    // ---------------------------------------------------- Pixel Surf v22 entry
    // Hold runs whenever the 5-unit scan at the pawn sees a wall; everywhere
    // else - and for a NEW hold whose wall is still pixel_contact_gap off the
    // face (finishing) - the apex entry drives the hull into contact.
    let hold_live = previous.is_some_and(|hold| {
        hold.valid && hold.pawn == pawn.address && {
            let since_hold = command_number - hold.command;
            since_hold == 0 || since_hold == 1
        }
    });
    let entry_physics = load_surf_physics(pawn);
    let mut finishing = false;
    if best.found && !hold_live {
        if let Some(physics) = entry_physics.as_ref() {
            let gravity_tick = physics.gravity / 64.0;
            if velocity.z >= (PIXEL_APEX_LEAD_TICKS + 1) as f32 * gravity_tick {
                let flat = best.normal.x.hypot(best.normal.y);
                if flat > 0.5 {
                    let n = Vec3::new(best.normal.x / flat, best.normal.y / flat, 0.0);
                    if let Some((mins, maxs, mask)) = hull {
                        let from = origin.add(n.scale(0.125));
                        let to = origin.sub(n.scale(5.0));
                        if let Some(hit) = trace::player_bbox_trace_with_mask(
                            from,
                            to.sub(from),
                            mins,
                            maxs,
                            pawn.address,
                            mask,
                        ) {
                            let seen = !hit.all_solid
                                && hit.fraction.is_finite()
                                && (0.0..1.0).contains(&hit.fraction)
                                && finite_vec3(hit.normal)
                                && hit.normal.dot(n) > 0.99;
                            finishing = seen && hit.fraction * 5.125 - 0.125 > PIXEL_CONTACT_GAP;
                        }
                    }
                }
            }
        }
    }
    let try_entry = !best.found || finishing;
    if try_entry {
        if let (Some(physics), Some((mins, maxs, mask))) = (entry_physics.as_ref(), hull) {
            let probe = |from: Vec3, to: Vec3| -> Option<EntryHit> {
                trace::player_bbox_trace_with_mask(
                    from,
                    to.sub(from),
                    mins,
                    maxs,
                    pawn.address,
                    mask,
                )
                .map(|hit| EntryHit {
                    fraction: hit.fraction,
                    normal: hit.normal,
                    all_solid: hit.all_solid,
                })
            };
            let mut entry = run_pixel_entry(
                pawn.address,
                origin,
                velocity,
                current_yaw,
                physics,
                command_number,
                &probe,
                false,
            );
            // Apex entry is dead once the rise is spent (`past_apex`/`low_vz`)
            // or while falling. The v21 hold-mode route still closes: it only
            // needs the hull steerable `PIXEL_HOLD_GAP` off the face, so a
            // dropped hold reacquires instead of handing back mid-air.
            if entry.is_none() && !grounded {
                entry = run_pixel_entry(
                    pawn.address,
                    origin,
                    velocity,
                    current_yaw,
                    physics,
                    command_number,
                    &probe,
                    true,
                );
            }
            if let Some(entry) = entry {
                let command_yaw = if entry.encoding >= 0 {
                    normalize_angle(current_yaw + entry.yaw_delta)
                } else {
                    current_yaw
                };
                if publish_movement_key(cmd, &angles, command_yaw, entry.forward, entry.left) {
                    // Lock the hold on the entry wall right after the command
                    // write succeeded: the next tick is `hold_live` and the
                    // hold controller (not a repeated entry) owns the contact.
                    // Without this the finishing entry re-fired every tick and
                    // rammed the hull onto the wall/hitbox.
                    let mut state = STATE.lock();
                    state.hold = HoldLock {
                        normal: entry.normal,
                        point: entry.contact,
                        side: false,
                        valid: true,
                        pawn: pawn.address,
                        command: command_number,
                    };
                    state.key = if entry.encoding >= 0 {
                        entry.encoding
                    } else {
                        -1
                    };
                    state.hold_miss_ticks = 0;
                    drop(state);
                    if silent {
                        PS_SILENT.fetch_add(1, Ordering::Relaxed);
                    }
                    PS_WRITES.fetch_add(1, Ordering::Relaxed);
                    return true;
                }
                let mut state = STATE.lock();
                state.active_this_tick = false;
                drop(state);
                PS_FAILS.fetch_add(1, Ordering::Relaxed);
                note_handback(was_active);
                return false;
            }
        }
    }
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
            let delta = guide.direction.normalized().scale(24.0);
            let hit = trace::trace(
                origin.add(Vec3::new(0.0, 0.0, 20.0)),
                delta,
                pawn.address,
                TRACE_MASK,
            );
            let point = origin
                .add(Vec3::new(0.0, 0.0, 20.0))
                .add(delta.scale(hit.fraction));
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
            if state.hold_miss_ticks >= HOLD_MISS_CAP {
                // The grace never re-contacted the locked wall for a full cap
                // window: geometry/death/landing ended the hold for real.
                state.hold_miss_ticks = 0;
                state.hold = HoldLock::default();
                state.key = -1;
            }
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
    // Anti-climb guard (rising hull only; see `edge_escape_probe`). When the
    // wall's top edge sits at or under the rising hull's corner apex, publish
    // a wish away from the wall instead of holding: the hull separates from
    // the edge and the surf episode is sacrificed, but it can never be ridden
    // up onto the top ("залез на край хитбокса"). A face that reaches the
    // corner's apex keeps the hold exactly as amphs runs it: the corner then
    // crosses the edge level only on the way down, where the tangential magic
    // wish has no inward push.
    let mut escape_yaw: Option<f32> = None;
    if let (Some((mins, maxs, _)), Some(physics)) = (hull, entry_physics.as_ref()) {
        let edge_probe = |from: Vec3, delta: Vec3| {
            trace::trace_checked(from, delta, pawn.address, TRACE_MASK).map(|hit| EntryHit {
                fraction: hit.fraction,
                normal: hit.normal,
                all_solid: hit.all_solid,
            })
        };
        escape_yaw = edge_escape_probe(
            origin,
            velocity,
            best.normal,
            current_yaw,
            physics.gravity,
            mins,
            maxs,
            &edge_probe,
        );
    }
    let Some((encoding, command_yaw)) = command_wish(
        escape_yaw.unwrap_or(best.target_yaw),
        current_yaw,
        sticky_key,
    ) else {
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
    // advanced after every command write succeeds. An edge escape ends the
    // episode: no surf notification, the tick counter restarts with the next
    // real hold.
    let (next_surf_ticks, next_notified) = if escape_yaw.is_some() {
        (0, false)
    } else {
        let state = STATE.lock();
        let surf_ticks = state.surf_ticks + 1;
        let horizontal = velocity.z.abs() <= NOTIFY_HORIZONTAL_Z;
        let entered_from_fall = state.last_z <= -NOTIFY_FALL_SPEED;
        let notified =
            state.notified || entered_from_fall || horizontal || surf_ticks >= NOTIFY_SURF_TICKS;
        (surf_ticks, notified)
    };

    // Exact amphs `pixel_hold` publication: full-strength W/A/S/D keys plus
    // base axes, with the movement heading carried by the command view yaw
    // (`angles->set_y(base->viewangles()->y() + yaw_delta)`). The camera stays
    // put through the silent-view request below; writing analog axes projected
    // on the camera yaw is ignored by quantized movement servers.
    if !publish_movement_key(cmd, &angles, command_yaw, encoding.forward, encoding.left) {
        // Best-effort rollback of the fields we can restore; never report
        // exclusive ownership after a partial command write.
        PS_FAILS.fetch_add(1, Ordering::Relaxed);
        let mut state = STATE.lock();
        state.active_this_tick = false;
        state.hold = HoldLock::default();
        state.key = -1;
        drop(state);
        note_handback(was_active);
        return false;
    }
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
            pawn: pawn.address,
            command: command_number,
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
    if escape_yaw.is_some() {
        PS_EDGE_ESCAPE.fetch_add(1, Ordering::Relaxed);
    }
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
    fn edge_escape_probe_separates_a_rising_hull_from_a_low_edge() {
        // Hull at the origin (32x32x54), wall face at x = -16 with normal +X
        // (pointing at the hull), yaw 0. Corner apex for vz = 200, g = 800:
        // 27 + 200^2/1600 + 0.125 = 52.125 above the origin.
        let origin = Vec3::new(0.0, 0.0, 0.0);
        let normal = Vec3::new(1.0, 0.0, 0.0);
        let mins = Vec3::new(-16.0, -16.0, -27.0);
        let maxs = Vec3::new(16.0, 16.0, 27.0);
        let rising = Vec3::new(0.0, 0.0, 200.0);
        // Ray tracer against the box wall x <= -16, z <= top, |y| <= 100.
        let face_below = |top: f32| {
            move |from: Vec3, delta: Vec3| {
                if delta.x.abs() < 1e-6 {
                    return None;
                }
                let t = (-16.0 - from.x) / delta.x;
                if !(0.0..1.0).contains(&t) {
                    return None;
                }
                let point = from.add(delta.scale(t));
                (point.z <= top && point.y.abs() <= 100.0).then(|| EntryHit {
                    fraction: t,
                    normal: Vec3::new(1.0, 0.0, 0.0),
                    all_solid: false,
                })
            }
        };
        // A face reaching the corner's apex: the hold stays (amphs 1:1).
        assert!(edge_escape_probe(
            origin,
            rising,
            normal,
            0.0,
            800.0,
            mins,
            maxs,
            &face_below(100.0)
        )
        .is_none());
        // A face stopping under the corner's apex: publish away from the wall
        // (yaw 0 = +X, away from the x = -16 face).
        assert_eq!(
            edge_escape_probe(
                origin,
                rising,
                normal,
                0.0,
                800.0,
                mins,
                maxs,
                &face_below(40.0)
            ),
            Some(0.0)
        );
        // A falling hull never escapes: the crossing happens on the way down,
        // where the tangential wish has no inward push.
        assert!(edge_escape_probe(
            origin,
            Vec3::new(0.0, 0.0, -50.0),
            normal,
            0.0,
            800.0,
            mins,
            maxs,
            &face_below(40.0)
        )
        .is_none());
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
    fn pixel_hold_world_wish_presses_into_wall_and_keeps_magic_lean() {
        // +X wall, velocity along +Y: reference wish must point mostly into the
        // wall (-X) with a small +Y lean so v.wish == magic (29.933).
        let speed = 100.0f32;
        let turn = turn_angle_for_speed(speed, false);
        let velocity = Vec3::new(0.0, speed, 0.0);
        let (target, side) =
            hold_heading(Vec3::new(1.0, 0.0, 0.0), velocity, 80.0, false, turn, None)
                .expect("heading");
        assert!(!side);
        let wish_yaw = reference_wish_yaw(target, side, false);
        let radians = wish_yaw.to_radians();
        let wish = Vec3::new(radians.cos(), radians.sin(), 0.0);
        assert!(wish.x < -0.9, "wish must press into the wall: {wish:?}");
        let along = velocity.x * wish.x + velocity.y * wish.y;
        assert!((along - 29.933).abs() < 0.05, "along={along}");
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
            ..HoldLock::default()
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
        // Sticky key 1 (45 deg) deviates -25 deg from the view; amphs keeps
        // the sticky key within its 35 degree window and reconstructs the exact
        // world wish by rotating the command yaw.
        let (sticky, command_yaw) = command_wish(100.0, 80.0, 1).expect("sticky encoding");
        assert_eq!(sticky.index, 1);
        let world = normalize_angle(command_yaw + sticky.left.atan2(sticky.forward).to_degrees());
        assert!((world - 100.0).abs() < 1e-3, "world={world}");
        assert!((normalize_angle(command_yaw - 80.0) - (-25.0)).abs() < 1e-3);
        // Outside the 35 degree window the nearest key replaces the sticky one.
        let (moved, command_yaw) = command_wish(161.0, 80.0, 1).expect("re-encoded wish");
        assert_ne!(moved.index, 1);
        let world = normalize_angle(command_yaw + moved.left.atan2(moved.forward).to_degrees());
        assert!((world - 161.0).abs() < 1e-3, "world={world}");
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
                ..HoldLock::default()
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

    fn wall_floor_probe(origin: Vec3, to: Vec3) -> Option<EntryHit> {
        // Vertical wall plane x = -4 (outward normal +x) and standable floor
        // at z = 0, infinite in the other axes.
        let delta = to.sub(origin);
        let mut hit = EntryHit {
            fraction: 1.0,
            normal: Vec3::new(0.0, 0.0, 0.0),
            all_solid: false,
        };
        if delta.x < -1.0e-6 {
            let t = (-4.0 - origin.x) / delta.x;
            if (0.0..=1.0).contains(&t) {
                hit = EntryHit {
                    fraction: t,
                    normal: Vec3::new(1.0, 0.0, 0.0),
                    all_solid: false,
                };
            }
        }
        if delta.z < -1.0e-6 {
            let t = (0.0 - origin.z) / delta.z;
            if (0.0..=1.0).contains(&t) && t < hit.fraction {
                hit = EntryHit {
                    fraction: t,
                    normal: Vec3::new(0.0, 0.0, 1.0),
                    all_solid: false,
                };
            }
        }
        Some(hit)
    }

    fn test_surf_physics() -> SurfPhysics {
        SurfPhysics {
            gravity: 800.0,
            acceleration: 12.0,
            max_speed: 250.0,
            air_wish: 30.0,
            friction: 1.0,
            standable: 0.7,
        }
    }

    fn apex_entry_options(command: i64) -> PixelEntryOptions {
        PixelEntryOptions {
            speed_gain: true,
            lock: None,
            horizon: PIXEL_ENTRY_HORIZON,
            hold_gap: 0.0,
            arrive_max_vz: PIXEL_ENTRY_MAX_VZ,
            below_check: PIXEL_CONTACT_BELOW,
            trace_limit: PIXEL_ENTRY_V22_TRACES,
            routed_walls: PIXEL_ENTRY_V22_WALLS,
            chunk: PIXEL_ENTRY_V22_CHUNK,
            deadline_us: PIXEL_ENTRY_DEADLINE_US,
            apex: true,
            min_contact_vz: PIXEL_ENTRY_MIN_CONTACT_VZ,
            command,
        }
    }

    fn hold_entry_options(command: i64) -> PixelEntryOptions {
        PixelEntryOptions {
            speed_gain: true,
            lock: None,
            horizon: PIXEL_ENTRY_HORIZON,
            hold_gap: PIXEL_HOLD_GAP,
            arrive_max_vz: PIXEL_ARRIVE_MAX_VZ,
            below_check: PIXEL_BELOW_CHECK,
            trace_limit: PIXEL_ENTRY_V21_TRACES,
            routed_walls: PIXEL_ENTRY_V21_WALLS,
            chunk: PIXEL_ENTRY_V21_CHUNK,
            deadline_us: PIXEL_ENTRY_DEADLINE_US,
            apex: false,
            min_contact_vz: 0.0,
            command,
        }
    }

    #[test]
    fn entry_estimates_match_constant_inward_accumulation() {
        // 30 u/s inward covers 30/64 = 0.46875 u per command: 10 units need 22.
        assert_eq!(entry_keep_estimate(30.0, 10.0, 10.0, 30.0, 64), 22);
        assert_eq!(entry_keep_estimate(30.0, 0.4, 10.0, 30.0, 64), 1);
        assert_eq!(entry_keep_estimate(0.0, 10.0, 10.0, 30.0, 1), 0);
        let normal = Vec3::new(1.0, 0.0, 0.0);
        let velocity = Vec3::new(0.0, 100.0, 0.0);
        let accent_tick = 12.0 * 250.0 * 1.0 / 64.0;
        let keep = entry_keep_estimate(0.0, 16.0, accent_tick, 30.0, 64);
        let turn = entry_turn_estimate(velocity, normal, 16.0, accent_tick, 30.0, 64);
        assert!(keep > 0 && turn > 0);
        assert!(turn < keep, "turn={turn} keep={keep}");
    }

    #[test]
    fn pixel_entry_finds_apex_route_to_a_wall_target() {
        let physics = test_surf_physics();
        let options = apex_entry_options(1);
        let targets = [PixelEntryTarget {
            normal: Vec3::new(1.0, 0.0, 0.0),
            plane: -4.0,
            anchor: Vec3::new(-4.0, 0.0, 100.0),
            edge: false,
            face: false,
        }];
        let mut stats = PixelEntryStats::default();
        let mut memory = PixelEntryMemory::new_const();
        let mut cache = PixelEntryCache::new_const();
        let found = find_pixel_entry(
            &wall_floor_probe,
            Vec3::new(0.0, 0.0, 100.0),
            Vec3::new(0.0, 50.0, 330.0),
            0.0,
            &physics,
            &options,
            &targets,
            &mut stats,
            Some(&mut memory),
            Some(&mut cache),
        );
        assert!(
            found.is_some(),
            "route to the wall: stats={stats:?} cache={cache:?}"
        );
        let found = found.unwrap();
        assert_eq!(stats.fail, PixelEntryFail::None);
        assert!(stats.traces > 0 && stats.traces <= PIXEL_ENTRY_V22_TRACES);
        assert!(stats.candidates >= 1 && stats.routed >= 1);
        assert!(found.normal.x > 0.99 && found.normal.z.abs() < 1.0e-4);
        assert!(found.ticks >= 1 && found.ticks <= PIXEL_ENTRY_HORIZON);
        assert!(found.contact_vz >= PIXEL_ENTRY_MIN_CONTACT_VZ);
        assert!(found.contact_in <= PIXEL_CONTACT_MAX_IN + PIXEL_CONTACT_IN_TOLERANCE);
        assert!(cache.valid);
        assert!((cache.plane - (-4.0)).abs() < 0.05);
        // The next command re-verifies the cached wall.
        let next = apex_entry_options(2);
        stats = PixelEntryStats::default();
        let again = find_pixel_entry(
            &wall_floor_probe,
            Vec3::new(0.0, 0.0, 100.0),
            Vec3::new(0.0, 50.0, 330.0),
            0.0,
            &physics,
            &next,
            &[],
            &mut stats,
            Some(&mut memory),
            Some(&mut cache),
        );
        // The cached wall is still a candidate even without targets.
        assert!(stats.candidates >= 1);
        assert!(again.is_some());
    }

    #[test]
    fn pixel_entry_reports_apex_window_failures_without_traces() {
        let physics = test_surf_physics();
        let options = apex_entry_options(1);
        let mut stats = PixelEntryStats::default();
        let past = find_pixel_entry(
            &wall_floor_probe,
            Vec3::new(0.0, 0.0, 100.0),
            Vec3::new(0.0, 50.0, 20.0),
            0.0,
            &physics,
            &options,
            &[],
            &mut stats,
            None,
            None,
        );
        assert!(past.is_none());
        assert_eq!(stats.fail, PixelEntryFail::PastApex);
        assert_eq!(stats.traces, 0);
        stats = PixelEntryStats::default();
        let low = find_pixel_entry(
            &wall_floor_probe,
            Vec3::new(0.0, 0.0, 100.0),
            Vec3::new(0.0, 50.0, 100.0),
            0.0,
            &physics,
            &options,
            &[],
            &mut stats,
            None,
            None,
        );
        assert!(low.is_none());
        assert_eq!(stats.fail, PixelEntryFail::LowVz);
        assert_eq!(stats.traces, 0);
    }

    #[test]
    fn hold_mode_entry_recovers_a_falling_hold_past_the_apex() {
        // Past the apex entry is dead (`past_apex`), but the v21 hold-mode
        // route only has to steer the hull `PIXEL_HOLD_GAP` off the face while
        // falling: this is the reacquisition path for a dropped hold.
        let physics = test_surf_physics();
        let apex = apex_entry_options(1);
        let mut stats = PixelEntryStats::default();
        let falling = Vec3::new(-30.0, 50.0, -40.0);
        let target = PixelEntryTarget {
            normal: Vec3::new(1.0, 0.0, 0.0),
            plane: -4.0,
            anchor: Vec3::new(-4.0, 0.0, 100.0),
            edge: false,
            face: false,
        };
        let past = find_pixel_entry(
            &wall_floor_probe,
            Vec3::new(0.0, 0.0, 100.0),
            falling,
            0.0,
            &physics,
            &apex,
            &[target],
            &mut stats,
            None,
            None,
        );
        assert!(past.is_none(), "apex entry must reject a falling hold");
        let hold = hold_entry_options(1);
        stats = PixelEntryStats::default();
        let recovered = find_pixel_entry(
            &wall_floor_probe,
            Vec3::new(0.0, 0.0, 100.0),
            falling,
            0.0,
            &physics,
            &hold,
            &[target],
            &mut stats,
            Some(&mut PixelEntryMemory::new_const()),
            Some(&mut PixelEntryCache::new_const()),
        );
        let recovered = recovered.expect("hold-mode entry must route while falling");
        assert_eq!(stats.fail, PixelEntryFail::None);
        assert!(recovered.arrival, "hold mode ends inside the hold range");
        assert!((recovered.normal.x - 1.0).abs() < 1.0e-4);
        // Rising above the arrival vz cap still fails with a reason.
        stats = PixelEntryStats::default();
        let rising = find_pixel_entry(
            &wall_floor_probe,
            Vec3::new(0.0, 0.0, 100.0),
            Vec3::new(-30.0, 50.0, 300.0),
            0.0,
            &physics,
            &hold,
            &[],
            &mut stats,
            None,
            None,
        );
        assert!(rising.is_none());
        assert_eq!(stats.fail, PixelEntryFail::LateApex);
    }

    #[test]
    fn entry_memory_expires_and_blocks_matching_planes() {
        let mut memory = PixelEntryMemory::new_const();
        let normal = Vec3::new(1.0, 0.0, 0.0);
        assert!(!memory.blocked(normal, -15.0));
        memory.fail(normal, -15.0, 2);
        assert!(memory.blocked(normal, -15.5));
        assert!(!memory.blocked(Vec3::new(0.0, 1.0, 0.0), -15.0));
        assert!(!memory.blocked(normal, -20.0));
        memory.age();
        assert!(memory.blocked(normal, -15.0));
        memory.age();
        assert!(!memory.blocked(normal, -15.0));
    }

    fn wall_probe(origin: Vec3, to: Vec3) -> Option<EntryHit> {
        // Vertical wall plane x = -32 (normal +x), no floor.
        let delta = to.sub(origin);
        let mut hit = EntryHit {
            fraction: 1.0,
            normal: Vec3::new(0.0, 0.0, 0.0),
            all_solid: false,
        };
        if delta.x < -1.0e-6 {
            let t = (-32.0 - origin.x) / delta.x;
            if (0.0..=1.0).contains(&t) {
                hit = EntryHit {
                    fraction: t,
                    normal: Vec3::new(1.0, 0.0, 0.0),
                    all_solid: false,
                };
            }
        }
        Some(hit)
    }

    #[test]
    fn surf_spot_scanner_finds_wall_face_and_caches_cells() {
        assert_eq!(SurfSpotScan::cell_key(Vec3::new(0.0, 0.0, 0.0)), 0);
        assert_ne!(
            SurfSpotScan::cell_key(Vec3::new(0.0, 0.0, 100.0)),
            SurfSpotScan::cell_key(Vec3::new(64.0, 0.0, 100.0))
        );
        let mut scan = SurfSpotScan::new_const();
        let mins = Vec3::new(-16.0, -16.0, 0.0);
        let maxs = Vec3::new(16.0, 16.0, 72.0);
        let origin = Vec3::new(0.0, 0.0, 100.0);
        let mut ticks = 0;
        let mut done = false;
        while !done && ticks < 20 {
            done = scan.advance(1, origin, mins, maxs, 300.0, &wall_probe, 96);
            ticks += 1;
        }
        assert!(done);
        let result = scan.result;
        assert!(result.count >= 1);
        assert_eq!(result.face_count, 1);
        assert!(result.items[0].normal.x > 0.999);
        assert!((result.items[0].contact.x + 32.0).abs() < 0.01);
        assert!((result.faces[0].distance - 32.0).abs() < 0.01);
        assert!((result.faces[0].contact.x + 32.0).abs() < 0.01);
        assert!(result.items[0].face.z > result.items[0].contact.z);
        // Same cell after completion: no change, no rescans.
        assert!(!scan.advance(1, origin, mins, maxs, 300.0, &wall_probe, 32));
        assert_eq!(scan.last_traces, 0);
        // Another cell scans; returning to the first is a cache hit.
        let other = Vec3::new(256.0, 0.0, 100.0);
        for _ in 0..20 {
            if scan.advance(1, other, mins, maxs, 300.0, &wall_probe, 96) {
                break;
            }
        }
        assert!(scan.result.count >= 1);
        assert!(scan.advance(1, origin, mins, maxs, 300.0, &wall_probe, 32));
        assert_eq!(scan.result.count, result.count);
        assert_eq!(scan.result.face_count, 1);
    }
}
