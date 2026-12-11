// Config: bounded trace forecast, not an engine prediction/rollback implementation.
// No game offsets; native trace ABI is supplied by yandere_core::trace.
use yandere_core::{math::Vec3, trace};
const DT: f32 = 1.0 / 64.0;
const HULL_RADIUS: f32 = 16.0;
const EDGE_SCAN_DIRECTIONS: usize = 16;
const EDGE_SCAN_STEPS: usize = 8;
const MAX_FORECAST_MS: u128 = 2;
const FLOOR_NORMAL: f32 = 0.7;
const SUPPORT_DEPTH: f32 = 3.0;
pub const STRAFE_SUBSTEPS: usize = yandere_core::usercmd::MAX_MOVEMENT_TRAJECTORY_STEPS;
pub fn strafe_trajectory(
    mut velocity: Vec3,
    desired: Vec3,
    side: f32,
    mut physics: Physics,
    yaw: f32,
) -> [(f32, f32); STRAFE_SUBSTEPS] {
    physics.air_accelerate /= STRAFE_SUBSTEPS as f32;
    std::array::from_fn(|_| {
        let wish = strafe(velocity, desired, side, physics);
        velocity = accelerate(velocity, wish, physics);
        movement_for_world(wish, yaw)
    })
}

/// Nearest of the eight digital wish directions. Diagonals are compared after
/// normalization, matching the direction of equal forward/side button input.
pub fn quantized_movement(forward: f32, side: f32) -> (f32, f32) {
    yandere_core::usercmd::digital_movement_axes(forward, side)
}

#[derive(Clone, Copy)]
pub struct Physics {
    pub gravity: f32,
    pub air_accelerate: f32,
    pub wish_cap: f32,
    pub max_speed: f32,
}
impl Default for Physics {
    fn default() -> Self {
        Self {
            gravity: 800.0,
            air_accelerate: 12.0,
            wish_cap: 30.0,
            max_speed: 250.0,
        }
    }
}
impl Physics {
    pub fn live() -> Option<Self> {
        let read = |name| {
            crate::cvar::read_command_number(name)
                .filter(|v| v.is_finite() && *v >= 0.0 && *v <= f32::MAX as f64)
                .map(|v| v as f32)
        };
        Some(Self {
            gravity: read("sv_gravity")?,
            air_accelerate: read("sv_airaccelerate")?,
            wish_cap: read("sv_air_max_wishspeed")?,
            max_speed: read("sv_maxspeed").filter(|v| *v > 0.0)?,
        })
    }

    pub fn live_or_default() -> Self {
        let read = |name, fallback: f32| {
            crate::cvar::read_command_number(name)
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| v as f32)
                .unwrap_or(fallback)
        };
        Self {
            gravity: read("sv_gravity", 800.0),
            air_accelerate: read("sv_airaccelerate", 12.0),
            wish_cap: read("sv_air_max_wishspeed", 30.0),
            max_speed: read("sv_maxspeed", 250.0),
        }
    }
}
#[derive(Clone, Copy, Default)]
pub struct Guide {
    pub direction: Vec3,
    pub duck: bool,
    pub score: f32,
}

pub fn movement_for_world(direction: Vec3, yaw: f32) -> (f32, f32) {
    let angle = yaw.to_radians();
    let (sin, cos) = angle.sin_cos();
    let forward = direction.x * cos + direction.y * sin;
    let side = -direction.x * sin + direction.y * cos;
    let scale = forward.abs().max(side.abs()).max(1.0);
    (forward / scale, side / scale)
}

/// `std::remainder(a, 360)` in degrees: signed value in `[-180, 180]`.
fn wrap360(a: f32) -> f32 {
    a - 360.0 * (a / 360.0).round()
}

/// `movement_wish_keys.hpp` (shared by Pixel Surf and Edge Bug): map a world
/// wish heading onto the nearest of the eight digital W/A/S/D combinations and
/// carry the residual heading as a subtick yaw delta, so the command yaw stays
/// within 22.5 degrees of the camera and the body/legs never swing. `previous`
/// (index -1 = none) keeps the key sticky while it stays within 35 degrees.
#[derive(Clone, Copy, Debug, Default)]
pub struct WishEncoding {
    pub forward: f32,
    pub left: f32,
    pub yaw_delta: f32,
    pub index: i32,
}

const WISH_ENCODING_HOLD: f32 = 35.0;
// index: 0 W, 1 W+A, 2 A, 3 S+A, 4 S, 5 S+D, 6 D, 7 W+D
const WISH_KEY_ANGLE: [f32; 8] = [0.0, 45.0, 90.0, 135.0, 180.0, -135.0, -90.0, -45.0];
const WISH_KEYS: [[f32; 2]; 8] = [
    [1.0, 0.0],
    [1.0, 1.0],
    [0.0, 1.0],
    [-1.0, 1.0],
    [-1.0, 0.0],
    [-1.0, -1.0],
    [0.0, -1.0],
    [1.0, -1.0],
];

pub fn encode_world_wish(wish_yaw: f32, view_yaw: f32, previous: i32) -> Option<WishEncoding> {
    if !wish_yaw.is_finite() || !view_yaw.is_finite() {
        return None;
    }
    let deviation = |i: usize| wrap360(wish_yaw - WISH_KEY_ANGLE[i] - view_yaw);
    let mut best = 0usize;
    for i in 1..8 {
        if deviation(i).abs() < deviation(best).abs() {
            best = i;
        }
    }
    if (0..8).contains(&previous)
        && previous as usize != best
        && deviation(previous as usize).abs() <= WISH_ENCODING_HOLD
    {
        best = previous as usize;
    }
    Some(WishEncoding {
        forward: WISH_KEYS[best][0],
        left: WISH_KEYS[best][1],
        yaw_delta: deviation(best),
        index: best as i32,
    })
}

/// World horizontal direction (any length > 0) on the eight keys.
pub fn encode_world_direction(
    direction: Vec3,
    view_yaw: f32,
    previous: i32,
) -> Option<WishEncoding> {
    if !direction.x.is_finite() || !direction.y.is_finite() || direction.x.hypot(direction.y) < 1e-4
    {
        return None;
    }
    encode_world_wish(
        direction.y.atan2(direction.x).to_degrees(),
        view_yaw,
        previous,
    )
}

/// `movement_wish_keys.hpp::encode_coast`: "no acceleration" without releasing
/// the keys. A key inside the cone around the velocity (where the air add is
/// already non-positive) is physically neutral, so holding it keeps the legs
/// still and the command yaw on the camera. Returns `None` (true neutral) when
/// the speed is too low for a cone.
pub const COAST_MARGIN: f32 = 2.0;

pub fn encode_coast(
    velocity: Vec3,
    view_yaw: f32,
    cap: f32,
    previous: i32,
) -> Option<WishEncoding> {
    let speed = velocity.x.hypot(velocity.y);
    if !velocity.x.is_finite()
        || !velocity.y.is_finite()
        || !velocity.z.is_finite()
        || !view_yaw.is_finite()
        || !cap.is_finite()
        || cap <= 0.0
        || speed <= cap + COAST_MARGIN + 1.0
    {
        return None;
    }
    // One degree inside the cone so rounding never lets the add turn positive.
    let cone = ((cap + COAST_MARGIN) / speed)
        .clamp(-1.0, 1.0)
        .acos()
        .to_degrees()
        - 1.0;
    let heading = velocity.y.atan2(velocity.x).to_degrees();
    let rotation = |i: usize| {
        let diff = wrap360(view_yaw + WISH_KEY_ANGLE[i] - heading);
        if diff.abs() <= cone {
            0.0
        } else {
            -(diff - cone.copysign(diff))
        }
    };
    // Least rotation first; among keys that need none, the one deepest in the
    // cone (largest margin under the add cap).
    let score = |i: usize| {
        rotation(i).abs() * 1000.0 + wrap360(view_yaw + WISH_KEY_ANGLE[i] - heading).abs()
    };
    let mut best = 0usize;
    for i in 1..8 {
        if score(i) < score(best) {
            best = i;
        }
    }
    if (0..8).contains(&previous)
        && previous as usize != best
        && rotation(previous as usize).abs() <= rotation(best).abs() + 10.0
    {
        best = previous as usize;
    }
    Some(WishEncoding {
        forward: WISH_KEYS[best][0],
        left: WISH_KEYS[best][1],
        yaw_delta: rotation(best),
        index: best as i32,
    })
}

pub fn accelerate(velocity: Vec3, wish: Vec3, physics: Physics) -> Vec3 {
    let wish = Vec3::new(wish.x, wish.y, 0.0).normalized();
    let add = (physics.wish_cap - velocity.dot(wish)).max(0.0);
    velocity.add(wish.scale((physics.air_accelerate * physics.max_speed * DT).min(add)))
}

/// Picks an acceleration direction in world space and leaves view angles untouched.
pub fn strafe(velocity: Vec3, desired: Vec3, side: f32, physics: Physics) -> Vec3 {
    let speed = (velocity.x * velocity.x + velocity.y * velocity.y).sqrt();
    if speed < 1.0 {
        return desired.normalized();
    }
    let acceleration = physics.air_accelerate * physics.max_speed * DT;
    let projection = (physics.wish_cap - acceleration).clamp(0.0, speed);
    let ideal = (projection / speed).clamp(-1.0, 1.0).acos();
    let yaw = velocity.y.atan2(velocity.x);
    let a = Vec3::new((yaw + ideal).cos(), (yaw + ideal).sin(), 0.0);
    let b = Vec3::new((yaw - ideal).cos(), (yaw - ideal).sin(), 0.0);
    let goal = desired.normalized();
    let score_a = accelerate(velocity, a, physics).dot(goal);
    let score_b = accelerate(velocity, b, physics).dot(goal);
    if (score_a - score_b).abs() < 0.01 {
        if side >= 0.0 {
            a
        } else {
            b
        }
    } else if score_a > score_b {
        a
    } else {
        b
    }
}

/// Sweep the live player hull. This is a geometric forecast, not engine rollback.
fn sweep(origin: Vec3, delta: Vec3, pawn: usize, _duck: bool) -> Option<(f32, Vec3)> {
    let (mins, maxs) = yandere_core::pawn::Pawn::new(pawn).collision_bounds()?;
    let hit = trace::hull_trace_checked(origin, delta, mins, maxs, pawn, trace::MASK_SOLID)?;
    (!hit.all_solid).then_some((hit.fraction, hit.normal))
}

fn support(origin: Vec3, pawn: usize) -> Option<usize> {
    let mut count = 0;
    for (x, y) in [
        (-HULL_RADIUS, -HULL_RADIUS),
        (-HULL_RADIUS, HULL_RADIUS),
        (HULL_RADIUS, -HULL_RADIUS),
        (HULL_RADIUS, HULL_RADIUS),
    ] {
        let hit = trace::trace_checked(
            origin.add(Vec3::new(x, y, 1.0)),
            Vec3::new(0.0, 0.0, -SUPPORT_DEPTH),
            pawn,
            trace::MASK_SOLID,
        )?;
        if hit.all_solid {
            return None;
        }
        if hit.fraction < 1.0 && hit.normal.z >= FLOOR_NORMAL {
            count += 1;
        }
    }
    Some(count)
}

pub fn landing_fraction(
    origin: Vec3,
    velocity: Vec3,
    pawn: usize,
    physics: Physics,
) -> Option<f32> {
    if !trace::available() || velocity.z >= 0.0 {
        return None;
    }
    let delta = velocity
        .scale(DT)
        .add(Vec3::new(0.0, 0.0, -0.5 * physics.gravity * DT * DT));
    let (fraction, normal) = sweep(origin, delta, pawn, false)?;
    (fraction < 1.0 && normal.z >= FLOOR_NORMAL).then_some(fraction)
}

/// Searches short trajectories for partial floor support and guides toward the edge.
/// Candidate search is aborted at its time budget; no fabricated success is returned.
/// `search_fov` (degrees, centered on `view_yaw`) limits the scan to a cone in
/// front of the camera; 360 scans the full circle.
pub fn edge(
    origin: Vec3,
    velocity: Vec3,
    view_yaw: f32,
    search_fov: f32,
    pawn: usize,
    physics: Physics,
) -> Option<Guide> {
    if !trace::available() || velocity.z >= 0.0 {
        return None;
    }
    let half_cone = if search_fov.is_finite() {
        (search_fov.clamp(0.0, 360.0) * 0.5).to_radians()
    } else {
        std::f32::consts::PI
    };
    let cone_limited = half_cone < std::f32::consts::PI - 1e-3 && view_yaw.is_finite();
    let started = std::time::Instant::now();
    let mut best: Option<Guide> = None;
    for i in 0..EDGE_SCAN_DIRECTIONS {
        if started.elapsed().as_millis() >= MAX_FORECAST_MS {
            break;
        }
        let yaw = std::f32::consts::TAU * i as f32 / EDGE_SCAN_DIRECTIONS as f32;
        if cone_limited && wrap360(yaw.to_degrees() - view_yaw).to_radians().abs() > half_cone {
            continue;
        }
        let direction = Vec3::new(yaw.cos(), yaw.sin(), 0.0);
        for duck in [false, true] {
            let mut position = origin;
            let mut speed = velocity;
            for step in 0..EDGE_SCAN_STEPS {
                if started.elapsed().as_millis() >= MAX_FORECAST_MS {
                    return best;
                }
                speed = accelerate(speed, direction, physics);
                let delta =
                    speed
                        .scale(DT)
                        .add(Vec3::new(0.0, 0.0, -0.5 * physics.gravity * DT * DT));
                let (fraction, normal) = sweep(position, delta, pawn, duck)?;
                position = position.add(delta.scale(fraction));
                if fraction < 1.0 {
                    if normal.z >= FLOOR_NORMAL {
                        let count = support(position, pawn)?;
                        if count > 0 && count < 4 {
                            let score =
                                100.0 - step as f32 * 8.0 - origin.distance_to(position) * 0.05;
                            if best.is_none_or(|g| score > g.score) {
                                best = Some(Guide {
                                    direction,
                                    duck,
                                    score,
                                });
                            }
                        }
                    }
                    break;
                }
                speed.z -= physics.gravity * DT;
            }
        }
    }
    best
}

/// Steers into a nearby wall with a small tangential component while falling.
pub fn pixel_surf(origin: Vec3, velocity: Vec3, pawn: usize) -> Option<Guide> {
    if !trace::available() || velocity.z >= 0.0 {
        return None;
    }
    let mut best: Option<Guide> = None;
    for i in 0..8 {
        let yaw = std::f32::consts::TAU * i as f32 / 8.0;
        let direction = Vec3::new(yaw.cos(), yaw.sin(), 0.0);
        let hit = trace::trace(
            origin.add(Vec3::new(0.0, 0.0, 20.0)),
            direction.scale(24.0),
            pawn,
            trace::MASK_SOLID,
        );
        if hit.fraction >= 1.0 || hit.normal.z.abs() > 0.1 {
            continue;
        }
        let toward = hit.normal.scale(-1.0);
        let tangent = Vec3::new(-hit.normal.y, hit.normal.x, 0.0);
        let sign = if velocity.dot(tangent) >= 0.0 {
            1.0
        } else {
            -1.0
        };
        let guide = toward.add(tangent.scale(sign * 0.15)).normalized();
        let score = 1.0 - hit.fraction;
        if best.is_none_or(|g| score > g.score) {
            best = Some(Guide {
                direction: guide,
                duck: true,
                score,
            });
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trajectory_is_bounded_and_plans_each_air_interval() {
        let p = Physics {
            gravity: 800.0,
            air_accelerate: 12.0,
            wish_cap: 30.0,
            max_speed: 250.0,
        };
        let plan = strafe_trajectory(
            Vec3::new(250.0, 0.0, -100.0),
            Vec3::new(1.0, 0.0, 0.0),
            1.0,
            p,
            137.0,
        );
        assert!(plan
            .iter()
            .all(|(f, s)| f.is_finite() && s.is_finite() && f.abs() <= 1.0 && s.abs() <= 1.0));
        assert!(plan
            .windows(2)
            .any(|p| (p[1].0 - p[0].0).abs() + (p[1].1 - p[0].1).abs() > 0.00001));
    }
    #[test]
    fn digital_strafe_bounds_direction_error_after_yaw_correction() {
        for degrees in 0..360 {
            let wish = Vec3::new(
                (degrees as f32).to_radians().cos(),
                (degrees as f32).to_radians().sin(),
                0.0,
            );
            for yaw in [0.0, 90.0, 180.0, -137.0] {
                let (f, s) = movement_for_world(wish, yaw);
                let (f, s) = quantized_movement(f, s);
                assert!([-1.0, 0.0, 1.0].contains(&f));
                assert!([-1.0, 0.0, 1.0].contains(&s));
                let (sin, cos) = yaw.to_radians().sin_cos();
                let result = Vec3::new(cos * f - sin * s, sin * f + cos * s, 0.0).normalized();
                assert!(result.dot(wish) >= (22.5f32).to_radians().cos() - 0.00001);
            }
        }
        assert_eq!(quantized_movement(1.0, 0.1), (1.0, 0.0));
        assert_eq!(quantized_movement(0.8, -1.0), (1.0, -1.0));
        assert_eq!(quantized_movement(0.0, 0.0), (0.0, 0.0));
        assert_eq!(quantized_movement(f32::NAN, 1.0), (0.0, 0.0));
    }
    #[test]
    fn rotation_keeps_world_direction_without_writing_view() {
        let (forward, side) = movement_for_world(Vec3::new(1.0, 0.0, 0.0), 90.0);
        assert!(forward.abs() < 0.001 && (side + 1.0).abs() < 0.001);
    }
    #[test]
    fn acceleration_respects_wish_cap_and_preserves_vertical_speed() {
        let p = Physics {
            gravity: 800.0,
            air_accelerate: 12.0,
            wish_cap: 30.0,
            max_speed: 250.0,
        };
        let result = accelerate(Vec3::new(0.0, 0.0, -100.0), Vec3::new(1.0, 0.0, 0.0), p);
        assert!(result.x <= 30.0 && result.x > 0.0);
        assert_eq!(result.z, -100.0);
    }
    #[test]
    fn wish_encoding_bounds_body_rotation_and_reconstructs_wish() {
        // Every world wish is a full-strength key plus a residual command yaw;
        // the body never rotates more than 22.5 degrees from the camera.
        for degrees in 0..360 {
            let wish = wrap360(degrees as f32);
            let e = encode_world_wish(wish, 0.0, -1).expect("encoding");
            assert!(e.yaw_delta.abs() <= 22.5 + 1e-3, "wish={wish} e={e:?}");
            assert!(e.forward.abs() <= 1.0 && e.left.abs() <= 1.0);
            assert!(e.forward != 0.0 || e.left != 0.0);
            let key_angle = WISH_KEY_ANGLE[e.index as usize];
            let reconstructed = wrap360(0.0 + e.yaw_delta + key_angle);
            assert!(
                wrap360(reconstructed - wish).abs() < 1e-3,
                "wish={wish} e={e:?}"
            );
        }
    }
    #[test]
    fn wish_encoding_keeps_previous_key_within_hold_window() {
        let first = encode_world_wish(20.0, 0.0, -1).expect("encoding");
        assert_eq!(first.index, 0);
        // 33 degrees: W is no longer the nearest key (WA is), but it is within
        // the 35 degree hold, so the sticky key stays.
        let sticky = encode_world_wish(33.0, 0.0, first.index).expect("encoding");
        assert_eq!(sticky.index, 0);
        // 40 degrees is past the hold: the nearest key wins.
        let moved = encode_world_wish(40.0, 0.0, first.index).expect("encoding");
        assert_eq!(moved.index, 1);
        assert!(encode_world_wish(f32::NAN, 0.0, -1).is_none());
    }
    #[test]
    fn encode_world_direction_matches_its_angle() {
        let direction = Vec3::new(1.0, 1.0, 0.0);
        let encoded = encode_world_direction(direction, 30.0, -1).expect("encoding");
        let by_angle = encode_world_wish(45.0, 30.0, -1).expect("encoding");
        assert_eq!(encoded.index, by_angle.index);
        assert!(encode_world_direction(Vec3::new(0.0, 0.0, 0.0), 0.0, -1).is_none());
    }
    #[test]
    fn encode_coast_is_neutral_below_the_cone_and_holds_forward_in_it() {
        assert!(encode_coast(Vec3::new(10.0, 0.0, -100.0), 0.0, 30.0, -1).is_none());
        // Moving along +X with the camera on +X: W is deep inside the cone.
        let coast = encode_coast(Vec3::new(250.0, 0.0, -100.0), 0.0, 30.0, -1).expect("coast");
        assert_eq!(coast.forward, 1.0);
        assert_eq!(coast.left, 0.0);
        assert!(coast.yaw_delta.abs() < 1e-3);
    }
}
