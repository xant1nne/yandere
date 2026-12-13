//! Grenade trajectory prediction and tracer.
//!
//! While the local player holds a live grenade (pin pulled, not yet released) the
//! module prefires the throw in `CreateMove` using the same integrator as the
//! reference `projectile.trajectory` feature: gravity is scaled, the grenade is a
//! 2-unit hull, collisions reflect with a fixed elasticity and the landing point
//! is predicted with the weapon's own detonation rules. The resulting polyline is
//! stored and drawn on the overlay; no simulation state is written.

use parking_lot::Mutex;
use std::time::{Duration, Instant};

use yandere_config::offsets::{
    PAWN_HEALTH, PAWN_WEAPON_SERVICES, VDATA_WEAPON_NAME, WEAPON_SERVICE_ACTIVE, WEAPON_VDATA,
};
use yandere_core::math::{QAngle, Vec3};
use yandere_core::state::GameState;
use yandere_core::trace::{self, TraceResult};
use yandere_core::usercmd::UserCmd;
use yandere_core::{entity::EntityList, memory, pawn::Pawn};
use yandere_render::{Color, DrawList};

/// Fixed server tick interval (64 tick).
const TICK: f32 = 0.015625;
/// Gravity applied to grenades is a fraction of `sv_gravity`.
const GRAVITY_SCALE: f32 = 0.4;
/// Bounce energy retained after every collision.
const ELASTICITY: f32 = 0.45;
/// Half-extent of the grenade collision hull.
const HULL: f32 = 2.0;
/// Spawn probe distance in front of the eye.
const FORWARD_OFFSET: f32 = 22.0;
/// How far the spawn point is pulled back from the probe hit.
const PULL_BACK: f32 = 6.0;
/// Fraction of the player's velocity inherited by the throw.
const VELOCITY_INHERIT: f32 = 1.25;
/// Below this squared speed the grenade is considered stopped.
const STOP_SPEED_SQ: f32 = 400.0;
/// Steep-surface contact that gets additional damping.
const STEEP_BOUNCE_SPEED_SQ: f32 = 96000.0;
const STEEP_BOUNCE_NORMAL_Z: f32 = 0.7;
const PLAYER_HIT_FRACTION: f32 = 0.7;
const PLAYER_DAMPEN_DOT: f32 = 0.5;
/// Hard cap on simulated ticks (~24 s) to bound worst-case cost.
const MAX_TICKS: usize = 1536;
const MAX_BOUNCES: usize = 20;
/// Points are emitted every other tick, exactly like the reference.
const TICKS_PER_POINT: usize = 2;
/// Thrower collision is skipped for the first few ticks so it clears the hand.
const THROWER_SKIP_TICKS: i32 = 18;
/// Fallback throw velocity if `m_flThrowVelocity` cannot be resolved.
const FALLBACK_THROW_VELOCITY: f32 = 750.0;
/// The collision mask a grenade uses (walkable | world | hitboxes).
const MASK_GRENADE: u64 = 0x201C_F003;
/// A preview is discarded this long after the last update.
const STALE: Duration = Duration::from_millis(300);

/// One prefired throw, ready for the overlay.
struct Preview {
    points: Vec<Vec3>,
    end: Vec3,
    color: Color,
    glow: bool,
    width: f32,
    when: Instant,
}

static PREVIEW: Mutex<Option<Preview>> = Mutex::new(None);

fn clear() {
    *PREVIEW.lock() = None;
}

/// Per-weapon simulation parameters.
struct Sim<'a> {
    name: &'a str,
    gravity: f32,
}

fn gravity() -> f32 {
    crate::cvar::read_number("sv_gravity").unwrap_or(800.0) as f32
}

fn is_grenade(name: &str) -> bool {
    matches!(
        name,
        "weapon_hegrenade"
            | "weapon_flashbang"
            | "weapon_smokegrenade"
            | "weapon_molotov"
            | "weapon_incgrenade"
            | "weapon_decoy"
    )
}

/// Resolves the active weapon, returning `(name, weapon, vdata)` when it is a grenade.
fn active_grenade(pawn: &Pawn) -> Option<(String, usize, usize)> {
    unsafe {
        let services = memory::read_ptr(pawn.address + PAWN_WEAPON_SERVICES)?;
        let handle = memory::read::<u32>(services + WEAPON_SERVICE_ACTIVE)?;
        if handle == 0 || handle == u32::MAX {
            return None;
        }
        let weapon = EntityList::slot((handle & 0x7fff) as usize)?;
        let vdata = memory::read_ptr(weapon + WEAPON_VDATA)?;
        let name_ptr = memory::read_ptr(vdata + VDATA_WEAPON_NAME)?;
        let name = memory::read_cstr_unchecked(name_ptr, 64)?;
        is_grenade(&name).then_some((name, weapon, vdata))
    }
}

/// Ray trace of the grenade hull, skipping the thrower for the first few ticks.
fn raw_hull_trace(
    from: Vec3,
    to: Vec3,
    thrower: usize,
    sim_tick: i32,
) -> (Vec3, Option<TraceResult>) {
    let mins = Vec3::new(-HULL, -HULL, -HULL);
    let maxs = Vec3::new(HULL, HULL, HULL);
    let delta = to.sub(from);
    let skip = if sim_tick < THROWER_SKIP_TICKS {
        thrower
    } else {
        0
    };
    match trace::hull_trace_checked(from, delta, mins, maxs, skip, MASK_GRENADE) {
        Some(hit) if hit.fraction < 1.0 => (from.add(delta.scale(hit.fraction)), Some(hit)),
        _ => (to, None),
    }
}

fn clip_velocity(velocity: Vec3, normal: Vec3, overbounce: f32) -> Vec3 {
    let backoff = velocity.dot(normal) * overbounce;
    let mut out = velocity.sub(normal.scale(backoff));
    if out.x.abs() < 0.1 {
        out.x = 0.0;
    }
    if out.y.abs() < 0.1 {
        out.y = 0.0;
    }
    if out.z.abs() < 0.1 {
        out.z = 0.0;
    }
    out
}

fn molotov_max_slope_z() -> f32 {
    crate::cvar::read_number("weapon_molotov_maxdetonateslope")
        .map(|deg| (deg as f32).to_radians().cos())
        .unwrap_or(0.9848)
}

/// Reflects the velocity at a hit, applying the reference damping rules.
/// Returns `true` when the grenade detonates on impact.
fn resolve_collision(
    hit: &TraceResult,
    pos: &mut Vec3,
    vel: &mut Vec3,
    sim: &Sim,
    sim_tick: i32,
    thrower: usize,
) -> bool {
    if matches!(sim.name, "weapon_molotov" | "weapon_incgrenade")
        && (hit.normal.z >= molotov_max_slope_z() || vel.length_sqr() < STOP_SPEED_SQ)
    {
        *vel = Vec3::default();
        return true;
    }
    let mut new_vel = clip_velocity(*vel, hit.normal, 2.0).scale(ELASTICITY);
    if hit.hit_entity != 0 && hit.fraction > PLAYER_HIT_FRACTION {
        let health = unsafe { memory::read::<i32>(hit.hit_entity + PAWN_HEALTH) }.unwrap_or(0);
        if (1..=100).contains(&health) && new_vel.length_sqr() > STEEP_BOUNCE_SPEED_SQ {
            let dot = new_vel.normalized().dot(hit.normal);
            if dot > PLAYER_DAMPEN_DOT {
                new_vel = new_vel.scale((1.0 - dot) + 0.5);
            }
        }
    }
    if hit.normal.z > STEEP_BOUNCE_NORMAL_Z && new_vel.length_sqr() > STEEP_BOUNCE_SPEED_SQ {
        let dot = new_vel.normalized().dot(hit.normal);
        if dot > 0.5 {
            new_vel = new_vel.scale(1.5 - dot);
        }
    }
    if new_vel.length_sqr() < STOP_SPEED_SQ {
        *vel = Vec3::default();
        return false;
    }
    *vel = new_vel;
    let remaining = 1.0 - hit.fraction;
    if remaining > 0.0 {
        let (end, _) = raw_hull_trace(
            *pos,
            pos.add(new_vel.scale(remaining * TICK)),
            thrower,
            sim_tick,
        );
        *pos = end;
    }
    false
}

/// Advances one tick. Returns `(bounced, detonated)`.
fn step(pos: &mut Vec3, vel: &mut Vec3, sim: &Sim, thrower: usize, sim_tick: i32) -> (bool, bool) {
    let g = sim.gravity * GRAVITY_SCALE;
    let new_vel_z = vel.z - g * TICK;
    let moving = Vec3::new(vel.x * TICK, vel.y * TICK, (vel.z + new_vel_z) * 0.5 * TICK);
    vel.z = new_vel_z;
    let (end, hit) = raw_hull_trace(*pos, pos.add(moving), thrower, sim_tick);
    *pos = end;
    match hit {
        Some(trace_hit) => (
            true,
            resolve_collision(&trace_hit, pos, vel, sim, sim_tick, thrower),
        ),
        None => (false, false),
    }
}

/// Detonation rules per grenade family (identical to the reference switch).
fn should_detonate(sim: &Sim, vel: &Vec3, tick: usize) -> bool {
    let speed_2d = || (vel.x * vel.x + vel.y * vel.y).sqrt();
    let slow_check = |threshold: f32| {
        let period = ((0.2 / TICK) as usize).max(1);
        speed_2d() < threshold && tick.is_multiple_of(period)
    };
    match sim.name {
        "weapon_smokegrenade" => slow_check(0.1),
        "weapon_decoy" => slow_check(0.2),
        "weapon_molotov" | "weapon_incgrenade" => tick as f32 * TICK > 2.0,
        "weapon_flashbang" | "weapon_hegrenade" => (tick as f32 - 8.0) * TICK > 1.5,
        _ => false,
    }
}

/// Runs the fixed-step integrator, returning `(points, end, landed)`.
fn simulate(start: Vec3, velocity: Vec3, thrower: usize, sim: &Sim) -> (Vec<Vec3>, Vec3, bool) {
    let mut points = Vec::with_capacity(MAX_TICKS / TICKS_PER_POINT);
    let mut pos = start;
    let mut vel = velocity;
    let mut end = start;
    let mut landed = false;
    let mut bounces = 0usize;
    let mut timer = 0usize;
    for tick in 0..MAX_TICKS {
        if timer == 0 {
            points.push(pos);
        }
        let (hit, detonated) = step(&mut pos, &mut vel, sim, thrower, tick as i32);
        if hit {
            bounces += 1;
        }
        let stopped = vel.x.abs() < 20.0 && vel.y.abs() < 20.0 && vel.length_sqr() < STOP_SPEED_SQ;
        if detonated || should_detonate(sim, &vel, tick) || bounces > MAX_BOUNCES || stopped {
            end = pos;
            landed = true;
            break;
        }
        if hit {
            timer = 0;
        } else {
            timer += 1;
            if timer >= TICKS_PER_POINT {
                timer = 0;
            }
        }
    }
    if landed && points.last().is_none_or(|last| last.distance_to(end) > 1.0) {
        points.push(end);
    }
    (points, end, landed)
}

/// Called from the CreateMove pipeline (game thread) for every command.
pub fn on_create_move(cmd: UserCmd, state: &GameState) {
    let Some(settings) = state.try_settings() else {
        clear();
        return;
    };
    let grenade = settings.visual.grenade.clone();
    drop(settings);
    if !grenade.trajectory || !yandere_core::engine::is_in_map() {
        clear();
        return;
    }
    let Some(angles) = cmd.view_angles() else {
        clear();
        return;
    };
    let Some(pawn) = (unsafe { Pawn::local() }) else {
        clear();
        return;
    };
    if !pawn.alive() {
        clear();
        return;
    }
    let Some((name, weapon, vdata)) = active_grenade(&pawn) else {
        clear();
        return;
    };
    let Some(pin_offset) = crate::combat::weapon::field("C_BaseCSGrenade", "m_bPinPulled") else {
        clear();
        return;
    };
    let Some(time_offset) = crate::combat::weapon::field("C_BaseCSGrenade", "m_fThrowTime") else {
        clear();
        return;
    };
    let pin_pulled = unsafe { memory::read::<u8>(weapon + pin_offset) }.unwrap_or(0) != 0;
    let throw_time = unsafe { memory::read::<f32>(weapon + time_offset) }.unwrap_or(0.0);
    if !pin_pulled || throw_time > 0.0 {
        clear();
        return;
    }

    let strength = crate::combat::weapon::field("C_BaseCSGrenade", "m_flThrowStrength")
        .and_then(|offset| unsafe { memory::read::<f32>(weapon + offset) })
        .map(|value| {
            let value = value.clamp(0.0, 1.0);
            if (value - 0.5).abs() <= 0.1 {
                0.5
            } else {
                value
            }
        })
        .unwrap_or(1.0);
    let raw_throw = crate::combat::weapon::field("CCSWeaponBaseVData", "m_flThrowVelocity")
        .and_then(|offset| unsafe { memory::read::<f32>(vdata + offset) })
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(FALLBACK_THROW_VELOCITY);

    let mut pitch = angles.pitch;
    if pitch > 90.0 {
        pitch -= 360.0;
    } else if pitch < -90.0 {
        pitch += 360.0;
    }
    pitch -= (90.0 - pitch.abs()) * 10.0 / 90.0;
    let forward = QAngle::new(pitch, angles.yaw, 0.0).forward();

    let Some(origin) = pawn.origin() else {
        clear();
        return;
    };
    let mut eye = origin.add(
        pawn.view_offset_value()
            .unwrap_or(Vec3::new(0.0, 0.0, 64.0)),
    );
    eye.z += strength * 12.0 - 12.0;

    let probe = forward.scale(FORWARD_OFFSET);
    let hit_distance = trace::hull_trace_checked(
        eye,
        probe,
        Vec3::new(-HULL, -HULL, -HULL),
        Vec3::new(HULL, HULL, HULL),
        pawn.address,
        MASK_GRENADE,
    )
    .map(|hit| hit.fraction)
    .unwrap_or(1.0);
    let spawn = eye
        .add(forward.scale(FORWARD_OFFSET * hit_distance))
        .sub(forward.scale(PULL_BACK));

    let player_velocity = pawn.velocity().unwrap_or(Vec3::default());
    let throw_velocity = (raw_throw * 0.9).clamp(15.0, 750.0);
    let throw_speed = (strength * 0.7 + 0.3) * throw_velocity;
    let velocity = forward
        .scale(throw_speed)
        .add(player_velocity.scale(VELOCITY_INHERIT));

    let sim = Sim {
        name: &name,
        gravity: gravity(),
    };
    let (points, end, landed) = simulate(spawn, velocity, pawn.address, &sim);
    if !landed || points.len() < 2 {
        clear();
        return;
    }
    *PREVIEW.lock() = Some(Preview {
        points,
        end,
        color: grenade.trajectory_color,
        glow: grenade.trajectory_glow,
        width: grenade.trajectory_width,
        when: Instant::now(),
    });
}

fn project(matrix: &[f32; 16], point: Vec3, viewport: (f32, f32)) -> Option<(f32, f32)> {
    yandere_core::math::w2s(matrix, point, viewport.0, viewport.1)
        .map(|screen| (screen.x, screen.y))
}

/// Draws the cached prediction on the overlay (render thread).
pub fn draw(dl: &mut DrawList, state: &GameState) {
    let Some(snapshot) = state.try_snapshot() else {
        return;
    };
    if !snapshot.valid || !snapshot.local_alive {
        return;
    }
    let matrix = snapshot.view_matrix;
    let viewport = (snapshot.screen_w, snapshot.screen_h);
    drop(snapshot);

    let guard = PREVIEW.lock();
    let Some(preview) = guard.as_ref() else {
        return;
    };
    if preview.when.elapsed() > STALE || preview.points.len() < 2 {
        return;
    }
    let count = preview.points.len();
    let width = preview.width.clamp(0.5, 4.0);
    let mut previous: Option<(f32, f32)> = None;
    for (index, point) in preview.points.iter().enumerate() {
        let current = project(&matrix, *point, viewport);
        if let (Some(a), Some(b)) = (previous, current) {
            let fade = 1.0 - (index as f32 / count as f32) * 0.6;
            if preview.glow {
                dl.line(
                    a.0,
                    a.1,
                    b.0,
                    b.1,
                    width + 3.0,
                    [preview.color[0], preview.color[1], preview.color[2], 45],
                );
            }
            dl.line(
                a.0,
                a.1,
                b.0,
                b.1,
                width,
                [
                    preview.color[0],
                    preview.color[1],
                    preview.color[2],
                    (preview.color[3] as f32 * fade) as u8,
                ],
            );
        }
        previous = current;
    }
    if let Some((x, y)) = project(&matrix, preview.end, viewport) {
        dl.circle_filled(x, y, 3.5, [0, 0, 0, 200]);
        dl.circle_filled(x, y, 2.5, preview.color);
    }
}
