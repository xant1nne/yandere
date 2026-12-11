// Config: bounded kinematic forecast, two substeps/tick, two collision planes.
// Offsets: native TraceShape hull layout is owned by yandere_core::trace.
use yandere_core::{math::Vec3, trace::TraceResult};

const SUBSTEPS: usize = 2;
const MAX_BUMPS: usize = 2;
const MAX_DISTANCE: f32 = 64.0;
const MAX_TRACES: usize = 96;
const MAX_HULL_SIZE: f32 = 256.0;
const FLOOR_NORMAL: f32 = 0.7;
const SUPPORT_LIFT: f32 = 0.25;
const SUPPORT_DEPTH: f32 = 0.5;
const ACCELERATION_WINDOW: f32 = 0.0625;
const EPSILON: f32 = 0.00001;
const MAX_WORLD_COORDINATE: f32 = 1_048_576.0;

#[derive(Clone, Copy)]
pub(super) struct Motion {
    pub origin: Vec3,
    pub velocity: Vec3,
    pub mins: Vec3,
    pub maxs: Vec3,
    pub grounded: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Physics {
    pub interval: f32,
    pub gravity: f32,
    pub acceleration: Vec3,
}

fn finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

fn checked(hit: TraceResult) -> Option<TraceResult> {
    if hit.all_solid || !hit.fraction.is_finite() || !(0.0..=1.0).contains(&hit.fraction) {
        return None;
    }
    if hit.fraction < 1.0
        && (!finite(hit.normal) || !(0.5..=1.01).contains(&hit.normal.length_sqr()))
    {
        return None;
    }
    Some(hit)
}

/// Does not assume future input or authoritative engine prediction. Missing hull
/// queries abort the entire forecast, including stationary actors at a ledge.
pub(super) fn predict(
    mut motion: Motion,
    ticks: usize,
    physics: Physics,
    mut sweep: impl FnMut(Vec3, Vec3, Vec3, Vec3) -> Option<TraceResult>,
) -> Option<Vec3> {
    if !finite(motion.origin)
        || !finite(motion.velocity)
        || !finite(motion.mins)
        || !finite(motion.maxs)
        || !finite(physics.acceleration)
        || !physics.interval.is_finite()
        || !(1.0 / 256.0..=1.0 / 16.0).contains(&physics.interval)
        || !physics.gravity.is_finite()
        || !(0.0..=4000.0).contains(&physics.gravity)
        || ticks > super::lagcomp::MAX_LAG_TICKS as usize
    {
        return None;
    }
    let size = motion.maxs.sub(motion.mins);
    if [size.x, size.y, size.z]
        .iter()
        .any(|&v| v <= 0.0 || v > MAX_HULL_SIZE)
    {
        return None;
    }
    let start = motion.origin;
    let dt = physics.interval / SUBSTEPS as f32;
    let mut traces = 0usize;
    let mut acceleration = physics.acceleration;
    let mut trace = |origin: Vec3, delta: Vec3| {
        let end = origin.add(delta);
        if traces >= MAX_TRACES
            || !finite(origin)
            || !finite(delta)
            || !finite(end)
            || [origin.x, origin.y, origin.z, end.x, end.y, end.z]
                .iter()
                .any(|v| v.abs() > MAX_WORLD_COORDINATE)
            || end.sub(start).length_sqr()
                > (MAX_DISTANCE + SUPPORT_DEPTH) * (MAX_DISTANCE + SUPPORT_DEPTH)
        {
            return None;
        }
        traces += 1;
        checked(sweep(origin, delta, motion.mins, motion.maxs)?)
    };
    for step in 0..ticks * SUBSTEPS {
        let gain = (1.0 - step as f32 * dt / ACCELERATION_WINDOW).clamp(0.0, 1.0);
        let previous = Vec3::new(motion.velocity.x, motion.velocity.y, 0.0);
        let mut next = previous.add(acceleration.scale(dt * gain));
        next.z = 0.0;
        if acceleration.dot(previous) < 0.0 && next.dot(previous) <= 0.0 {
            next = Vec3::default();
            acceleration = Vec3::default();
        }
        motion.velocity.x = next.x;
        motion.velocity.y = next.y;
        if motion.grounded {
            motion.velocity.z = 0.0;
        } else {
            motion.velocity.z -= physics.gravity * dt * 0.5;
        }
        let mut remaining = dt;
        for _ in 0..MAX_BUMPS {
            let delta = motion.velocity.scale(remaining);
            if delta.length_sqr() <= EPSILON * EPSILON {
                break;
            }
            let hit = trace(motion.origin, delta)?;
            motion.origin = motion.origin.add(delta.scale(hit.fraction));
            if hit.fraction >= 1.0 {
                break;
            }
            let normal = hit.normal.normalized();
            let into = motion.velocity.dot(normal);
            if into < 0.0 {
                motion.velocity = motion.velocity.sub(normal.scale(into));
            }
            remaining *= 1.0 - hit.fraction;
            if remaining <= EPSILON {
                break;
            }
            // A second plane stops remaining motion for this substep. No
            // speculative step-up or movement through a corner is attempted.
        }
        let support = trace(
            motion.origin.add(Vec3::new(0.0, 0.0, SUPPORT_LIFT)),
            Vec3::new(0.0, 0.0, -SUPPORT_DEPTH),
        )?;
        motion.grounded = support.fraction < 1.0 && support.normal.z >= FLOOR_NORMAL;
        if motion.grounded && motion.velocity.z < 0.0 {
            motion.velocity.z = 0.0;
        }
        if !motion.grounded {
            motion.velocity.z -= physics.gravity * dt * 0.5;
        }
        if !finite(motion.origin)
            || !finite(motion.velocity)
            || motion.origin.sub(start).length_sqr() > MAX_DISTANCE * MAX_DISTANCE
        {
            return None;
        }
    }
    Some(motion.origin)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn body(grounded: bool) -> Motion {
        Motion {
            origin: Vec3::new(0.0, 0.0, 50.0),
            velocity: Vec3::new(100.0, 50.0, 0.0),
            mins: Vec3::new(-16.0, -16.0, 0.0),
            maxs: Vec3::new(16.0, 16.0, 72.0),
            grounded,
        }
    }
    fn physics() -> Physics {
        Physics {
            interval: 1.0 / 64.0,
            gravity: 800.0,
            acceleration: Vec3::default(),
        }
    }
    #[test]
    fn airborne_motion_has_analytic_gravity_and_ground_has_no_fake_gravity() {
        let b = body(false);
        let out = predict(b, 4, physics(), |_, _, _, _| Some(TraceResult::default())).unwrap();
        let dt = 4.0 / 64.0;
        assert!((out.z - (b.origin.z - 400.0 * dt * dt)).abs() < 0.0001);
        assert!((out.x - 100.0 * dt).abs() < 0.0001);
        let grounded = predict(body(true), 4, physics(), |_, delta, _, _| {
            Some(if delta.z < 0.0 {
                TraceResult {
                    fraction: 0.5,
                    normal: Vec3::new(0.0, 0.0, 1.0),
                    ..Default::default()
                }
            } else {
                TraceResult::default()
            })
        })
        .unwrap();
        assert_eq!(grounded.z, 50.0);
    }
    #[test]
    fn hull_collision_slides_instead_of_teleporting_through_wall() {
        let out = predict(
            body(false),
            4,
            Physics {
                gravity: 0.0,
                ..physics()
            },
            |origin, delta, _, _| {
                Some(if delta.x > 0.0 && origin.x + delta.x > 2.0 {
                    TraceResult {
                        fraction: ((2.0 - origin.x) / delta.x).clamp(0.0, 1.0),
                        normal: Vec3::new(-1.0, 0.0, 0.0),
                        ..Default::default()
                    }
                } else {
                    TraceResult::default()
                })
            },
        )
        .unwrap();
        assert!(out.x <= 2.0001 && out.y > 2.0);
        assert!(predict(body(false), 1, physics(), |_, _, _, _| None).is_none());
    }
    #[test]
    fn stationary_actor_can_fall_and_braking_does_not_reverse_direction() {
        let mut b = body(false);
        b.velocity = Vec3::default();
        assert!(
            predict(b, 2, physics(), |_, _, _, _| Some(TraceResult::default()))
                .unwrap()
                .z
                < 50.0
        );
        b.grounded = true;
        b.velocity = Vec3::new(1.0, 0.0, 0.0);
        let out = predict(
            b,
            4,
            Physics {
                acceleration: Vec3::new(-1000.0, 0.0, 0.0),
                ..physics()
            },
            |_, delta, _, _| {
                Some(if delta.z < 0.0 {
                    TraceResult {
                        fraction: 0.5,
                        normal: Vec3::new(0.0, 0.0, 1.0),
                        ..Default::default()
                    }
                } else {
                    TraceResult::default()
                })
            },
        )
        .unwrap();
        assert!(out.x >= 0.0);
    }

    #[test]
    fn impossible_motion_is_rejected_before_native_trace_and_zero_horizon_does_not_trace() {
        let mut b = body(false);
        b.velocity.x = f32::MAX;
        assert!(predict(b, 1, physics(), |_, _, _, _| panic!(
            "invalid motion reached native trace"
        ))
        .is_none());
        assert_eq!(
            predict(body(false), 0, physics(), |_, _, _, _| panic!(
                "zero horizon traced"
            )),
            Some(body(false).origin)
        );
    }
}
