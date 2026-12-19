// Config: bounded kinematic forecast, two substeps/tick, two collision planes.
// Offsets: native TraceShape hull layout is owned by yandere_core::trace.
use yandere_core::{math::Vec3, trace::TraceResult};

const SUBSTEPS: usize = 2;
const MAX_BUMPS: usize = 3;
const MAX_DISTANCE: f32 = 256.0;
const MAX_TRACES: usize = 160;
const MAX_HULL_SIZE: f32 = 256.0;
const FLOOR_NORMAL: f32 = 0.7;
const SUPPORT_LIFT: f32 = 0.25;
const SUPPORT_DEPTH: f32 = 0.5;
const ACCELERATION_WINDOW: f32 = 0.125;
const TURN_WINDOW: f32 = 0.1875;
const MAX_YAW_RATE: f32 = 4.5;
const DEFAULT_STEP_SIZE: f32 = 18.0;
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
    /// Observed horizontal turn rate (rad/s) for curved air-strafe & swing arcs.
    pub yaw_rate: f32,
    /// Source 2 step height (typically 18.0u) for climbing stairs/curbs when grounded.
    pub step_size: f32,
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
    motion: Motion,
    ticks: usize,
    physics: Physics,
    sweep: impl FnMut(Vec3, Vec3, Vec3, Vec3) -> Option<TraceResult>,
) -> Option<Vec3> {
    predict_motion(motion, ticks, physics, sweep).map(|out| out.origin)
}

/// Same integrator, but also returns the final velocity and grounded flag so
/// callers can gate ground-sensitive logic on the forecast state.
pub(super) fn predict_motion(
    mut motion: Motion,
    ticks: usize,
    physics: Physics,
    mut sweep: impl FnMut(Vec3, Vec3, Vec3, Vec3) -> Option<TraceResult>,
) -> Option<Motion> {
    if !finite(motion.origin)
        || !finite(motion.velocity)
        || !finite(motion.mins)
        || !finite(motion.maxs)
        || !finite(physics.acceleration)
        || !physics.interval.is_finite()
        || !(1.0 / 256.0..=1.0 / 16.0).contains(&physics.interval)
        || !physics.gravity.is_finite()
        || !(0.0..=4000.0).contains(&physics.gravity)
        || !physics.yaw_rate.is_finite()
        || !physics.step_size.is_finite()
        || !(0.0..=36.0).contains(&physics.step_size)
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
    let yaw_rate = physics.yaw_rate.clamp(-MAX_YAW_RATE, MAX_YAW_RATE);
    let step_size = physics.step_size.min(DEFAULT_STEP_SIZE);
    for step in 0..ticks * SUBSTEPS {
        let elapsed = step as f32 * dt;
        // Rotate horizontal velocity by observed turn rate to follow curved air-strafes/peeks.
        if yaw_rate.abs() > 0.02 {
            let turn_gain = (1.0 - elapsed / TURN_WINDOW).clamp(0.0, 1.0);
            let (s, c) = (yaw_rate * dt * turn_gain).sin_cos();
            let vx = motion.velocity.x * c - motion.velocity.y * s;
            let vy = motion.velocity.x * s + motion.velocity.y * c;
            motion.velocity.x = vx;
            motion.velocity.y = vy;
        }
        let gain = (1.0 - elapsed / ACCELERATION_WINDOW).clamp(0.0, 1.0);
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
            let flat_pos = motion.origin.add(delta.scale(hit.fraction));
            if hit.fraction >= 1.0 {
                motion.origin = flat_pos;
                break;
            }
            // Source 2 step-up: when grounded and blocked by a steep face (stairs/curb),
            // attempt tracing up +step_size, forward, and back down onto the step.
            if motion.grounded && step_size > 0.0 && hit.normal.z < FLOOR_NORMAL {
                if let Some(up) = trace(motion.origin, Vec3::new(0.0, 0.0, step_size)) {
                    let lifted = motion
                        .origin
                        .add(Vec3::new(0.0, 0.0, step_size * up.fraction));
                    if let Some(fwd) = trace(lifted, Vec3::new(delta.x, delta.y, 0.0)) {
                        let advanced = lifted.add(Vec3::new(
                            delta.x * fwd.fraction,
                            delta.y * fwd.fraction,
                            0.0,
                        ));
                        let drop = step_size * up.fraction + SUPPORT_DEPTH;
                        if let Some(down) = trace(advanced, Vec3::new(0.0, 0.0, -drop)) {
                            if down.fraction < 1.0 && down.normal.z >= FLOOR_NORMAL {
                                let stepped =
                                    advanced.add(Vec3::new(0.0, 0.0, -drop * down.fraction));
                                let flat_dist_sq = (flat_pos.x - motion.origin.x).powi(2)
                                    + (flat_pos.y - motion.origin.y).powi(2);
                                let step_dist_sq = (stepped.x - motion.origin.x).powi(2)
                                    + (stepped.y - motion.origin.y).powi(2);
                                if step_dist_sq > flat_dist_sq + EPSILON {
                                    motion.origin = stepped;
                                    remaining *= 1.0 - fwd.fraction;
                                    if remaining <= EPSILON {
                                        break;
                                    }
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
            motion.origin = flat_pos;
            let normal = hit.normal.normalized();
            let into = motion.velocity.dot(normal);
            if into < 0.0 {
                motion.velocity = motion.velocity.sub(normal.scale(into));
            }
            remaining *= 1.0 - hit.fraction;
            if remaining <= EPSILON {
                break;
            }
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
    Some(motion)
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
            yaw_rate: 0.0,
            step_size: 18.0,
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

    #[test]
    fn curved_airstrafe_and_high_speed_16_tick_bhop_extrapolate_cleanly() {
        let mut b = body(false);
        b.velocity = Vec3::new(350.0, 0.0, 0.0);
        let out = predict(
            b,
            16,
            Physics {
                gravity: 0.0,
                yaw_rate: 2.0,
                ..physics()
            },
            |_, _, _, _| Some(TraceResult::default()),
        )
        .unwrap();
        // Travels > 64u (350 * 0.25 = 87.5u) without aborting and curves into +Y.
        assert!(out.x > 70.0 && out.y > 10.0, "out={out:?}");
    }

    #[test]
    fn grounded_step_up_climbs_16u_stair_instead_of_stopping() {
        let mut b = body(true);
        b.origin = Vec3::new(0.0, 0.0, 0.0);
        b.velocity = Vec3::new(200.0, 0.0, 0.0);
        // A 16u step begins at x = 2.0: flat sweeps below z=16 hit the vertical riser,
        // sweeps at z>=16 pass over it, and downward sweeps land on z=16.
        let out = predict(
            b,
            4,
            Physics {
                gravity: 800.0,
                step_size: 18.0,
                ..physics()
            },
            |origin, delta, _, _| {
                if delta.z < 0.0 {
                    let floor_z = if origin.x >= 2.0 { 16.0 } else { 0.0 };
                    let end_z = origin.z + delta.z;
                    if end_z <= floor_z && origin.z >= floor_z {
                        let frac = ((origin.z - floor_z) / (-delta.z)).clamp(0.0, 1.0);
                        return Some(TraceResult {
                            fraction: frac,
                            normal: Vec3::new(0.0, 0.0, 1.0),
                            ..Default::default()
                        });
                    }
                    return Some(TraceResult::default());
                }
                if delta.x > 0.0 && origin.z < 16.0 && origin.x + delta.x > 2.0 {
                    return Some(TraceResult {
                        fraction: ((2.0 - origin.x) / delta.x).clamp(0.0, 1.0),
                        normal: Vec3::new(-1.0, 0.0, 0.0),
                        ..Default::default()
                    });
                }
                Some(TraceResult::default())
            },
        )
        .unwrap();
        assert!(out.x > 8.0 && (out.z - 16.0).abs() < 0.5, "out={out:?}");
    }
}
