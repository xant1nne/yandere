// Config: bounded trace forecast, not an engine prediction/rollback implementation.
// No game offsets; native trace ABI is supplied by yandere_core::trace.
use std::sync::Mutex;
use yandere_core::{math::Vec3, trace};
const DT: f32 = 1.0 / 64.0;
const FLOOR_NORMAL: f32 = 0.7;
const DUCK_HULL_HEIGHT: f32 = 54.0;
const STAND_HULL_HEIGHT: f32 = 72.0;
const FL_DUCKING: u32 = 2;
const FL_ONGROUND: u32 = 1;
const EDGE_GRID_SIDE: usize = 9;
const EDGE_GRID_SAMPLES: usize = EDGE_GRID_SIDE * EDGE_GRID_SIDE;
const EDGE_GRID_SPACING: f32 = 32.0;
const EDGE_SCAN_BUDGET: usize = 96;
const EDGE_APPROACH_HORIZON: i32 = 64;
const EDGE_MAX_CROSSINGS: usize =
    EDGE_GRID_SIDE * (EDGE_GRID_SIDE - 1) * 2 + (EDGE_GRID_SIDE - 1) * (EDGE_GRID_SIDE - 1);
const EDGE_MAX_TRIANGLES: usize = (EDGE_GRID_SIDE - 1) * (EDGE_GRID_SIDE - 1) * 2;
const EDGE_MAX_SEGMENTS: usize = EDGE_MAX_TRIANGLES * 2;
const EDGE_SCAN_RANGE: f32 = 256.0;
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
fn sweep(origin: Vec3, delta: Vec3, pawn: usize, duck: bool) -> Option<(f32, Vec3)> {
    let player = yandere_core::pawn::Pawn::new(pawn);
    let raw = player.collision_bounds()?;
    let (mins, mut maxs) = super::bhop::engine_hull_bounds(pawn, raw);
    maxs.z = if duck {
        DUCK_HULL_HEIGHT
    } else {
        STAND_HULL_HEIGHT
    };
    let hit = trace::player_bbox_trace_with_mask(
        origin,
        delta,
        mins,
        maxs,
        pawn,
        super::bhop::pawn_interact_mask(pawn),
    )?;
    (!hit.all_solid).then_some((hit.fraction, hit.normal))
}

fn vec_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

// --- World edge scan (port of amphs world_edge_indicator.hpp) -------------
// Local surface contours in world coordinates from point traces, so the
// player's hull does not expand every ledge by 16 units. Work is incremental:
// at most EDGE_SCAN_BUDGET traces per command and the result survives ticks.
#[derive(Clone, Copy, Default)]
struct EdgeSurface {
    at: Vec3,
    normal: Vec3,
    known: bool,
    floor: bool,
}

#[derive(Clone, Copy, Default)]
struct EdgeCross {
    a: usize,
    b: usize,
    iterations: u8,
    inside: Vec3,
    outside: Vec3,
    point: Vec3,
    outward: Vec3,
    plane: EdgeSurface,
    started: bool,
    valid: bool,
}

#[derive(Clone, Copy, Default)]
struct EdgeTri {
    a: usize,
    b: usize,
    c: usize,
}

#[derive(Clone, Copy, Default)]
struct EdgeSegment {
    a: Vec3,
    b: Vec3,
    outward: Vec3,
}

struct EdgeScan {
    heights: [EdgeSurface; EDGE_GRID_SAMPLES],
    crossings: [EdgeCross; EDGE_MAX_CROSSINGS],
    triangles: [EdgeTri; EDGE_MAX_TRIANGLES],
    n_cross: usize,
    n_tri: usize,
    pending: [EdgeSegment; EDGE_MAX_SEGMENTS],
    n_pending: usize,
    visible: [EdgeSegment; EDGE_MAX_SEGMENTS],
    n_visible: usize,
    segments: [EdgeSegment; EDGE_MAX_SEGMENTS],
    n_segments: usize,
    center: Vec3,
    eye: Vec3,
    sample_cursor: usize,
    edge_cursor: usize,
    visibility_cursor: usize,
    stage: u8,
    identity: usize,
    sequence: i64,
    last_command: i64,
    initialized: bool,
}

impl Default for EdgeScan {
    fn default() -> Self {
        Self {
            heights: [EdgeSurface::default(); EDGE_GRID_SAMPLES],
            crossings: [EdgeCross::default(); EDGE_MAX_CROSSINGS],
            triangles: [EdgeTri::default(); EDGE_MAX_TRIANGLES],
            n_cross: 0,
            n_tri: 0,
            pending: [EdgeSegment::default(); EDGE_MAX_SEGMENTS],
            n_pending: 0,
            visible: [EdgeSegment::default(); EDGE_MAX_SEGMENTS],
            n_visible: 0,
            segments: [EdgeSegment::default(); EDGE_MAX_SEGMENTS],
            n_segments: 0,
            center: Vec3::default(),
            eye: Vec3::default(),
            sample_cursor: 0,
            edge_cursor: 0,
            visibility_cursor: 0,
            stage: 0,
            identity: 0,
            sequence: 0,
            last_command: 0,
            initialized: false,
        }
    }
}

fn edge_plane_z(s: EdgeSurface, p: Vec3) -> f32 {
    s.at.z - (s.normal.x * (p.x - s.at.x) + s.normal.y * (p.y - s.at.y)) / s.normal.z
}

impl EdgeScan {
    fn reset(&mut self) {
        let sequence = self.sequence;
        *self = Self::default();
        self.sequence = sequence;
    }

    fn sample(&self, xy: Vec3, pawn: usize) -> EdgeSurface {
        let from = Vec3::new(xy.x, xy.y, self.center.z + 128.0);
        let delta = Vec3::new(0.0, 0.0, -640.0);
        let Some(hit) = trace::trace_checked(from, delta, pawn, trace::MASK_SOLID) else {
            return EdgeSurface::default();
        };
        let mut out = EdgeSurface {
            at: xy,
            ..EdgeSurface::default()
        };
        if hit.all_solid || !hit.fraction.is_finite() || hit.fraction < 0.0 || hit.fraction > 1.0 {
            return out;
        }
        out.known = true;
        if hit.fraction == 1.0 {
            return out;
        }
        if !vec_finite(hit.normal) || hit.normal.z < FLOOR_NORMAL {
            out.known = false;
            return out;
        }
        out.floor = true;
        out.normal = hit.normal;
        out.at = from.add(delta.scale(hit.fraction));
        out
    }

    fn start(&mut self, origin: Vec3) {
        self.center = Vec3::new(
            (origin.x / EDGE_GRID_SPACING).floor() * EDGE_GRID_SPACING,
            (origin.y / EDGE_GRID_SPACING).floor() * EDGE_GRID_SPACING,
            origin.z,
        );
        self.eye = origin.add(Vec3::new(0.0, 0.0, 64.0));
        self.sample_cursor = 0;
        self.edge_cursor = 0;
        self.visibility_cursor = 0;
        self.stage = 0;
        self.heights = [EdgeSurface::default(); EDGE_GRID_SAMPLES];
        self.crossings = [EdgeCross::default(); EDGE_MAX_CROSSINGS];
        self.triangles = [EdgeTri::default(); EDGE_MAX_TRIANGLES];
        self.n_cross = 0;
        self.n_tri = 0;
        self.n_pending = 0;
        self.n_visible = 0;
        let side = EDGE_GRID_SIDE;
        let mut horizontal = [0usize; EDGE_GRID_SIDE * (EDGE_GRID_SIDE - 1)];
        let mut vertical = [0usize; EDGE_GRID_SIDE * (EDGE_GRID_SIDE - 1)];
        let mut next = 0usize;
        for y in 0..side {
            for x in 0..side - 1 {
                horizontal[y * (side - 1) + x] = next;
                self.crossings[next] = EdgeCross {
                    a: y * side + x,
                    b: y * side + x + 1,
                    ..EdgeCross::default()
                };
                next += 1;
            }
        }
        for y in 0..side - 1 {
            for x in 0..side {
                vertical[y * side + x] = next;
                self.crossings[next] = EdgeCross {
                    a: y * side + x,
                    b: (y + 1) * side + x,
                    ..EdgeCross::default()
                };
                next += 1;
            }
        }
        for y in 0..side - 1 {
            for x in 0..side - 1 {
                let diagonal = next;
                self.crossings[next] = EdgeCross {
                    a: y * side + x,
                    b: (y + 1) * side + x + 1,
                    ..EdgeCross::default()
                };
                next += 1;
                self.triangles[self.n_tri] = EdgeTri {
                    a: horizontal[y * (side - 1) + x],
                    b: vertical[y * side + x + 1],
                    c: diagonal,
                };
                self.n_tri += 1;
                self.triangles[self.n_tri] = EdgeTri {
                    a: vertical[y * side + x],
                    b: horizontal[(y + 1) * (side - 1) + x],
                    c: diagonal,
                };
                self.n_tri += 1;
            }
        }
        self.n_cross = next;
        self.initialized = true;
    }

    fn push_pending(&mut self, p: Vec3, q: Vec3, normal: Vec3) {
        if self.n_pending >= EDGE_MAX_SEGMENTS {
            return;
        }
        let lift = Vec3::new(0.0, 0.0, 0.25);
        self.pending[self.n_pending] = EdgeSegment {
            a: p.add(lift),
            b: q.add(lift),
            outward: normal,
        };
        self.n_pending += 1;
    }

    fn connect(&mut self) {
        let crossings = self.crossings;
        let triangles = self.triangles;
        for t in &triangles[..self.n_tri] {
            let mut found = [0usize; 3];
            let mut count = 0usize;
            for index in [t.a, t.b, t.c] {
                if crossings[index].valid {
                    found[count] = index;
                    count += 1;
                }
            }
            if count != 2 {
                continue;
            }
            let a = crossings[found[0]];
            let b = crossings[found[1]];
            if a.plane.normal.dot(b.plane.normal) < 0.99 {
                continue;
            }
            if (edge_plane_z(a.plane, b.point) - b.point.z).abs() > 1.0 {
                continue;
            }
            let diff = a.point.sub(b.point);
            if diff.dot(diff) < 0.01 {
                continue;
            }
            if a.outward.dot(b.outward) > 0.99 {
                self.push_pending(a.point, b.point, a.outward);
                continue;
            }
            // At a box corner intersect the two side planes instead of
            // bridging the grid triangle's diagonal across the platform.
            let det = a.outward.x * b.outward.y - a.outward.y * b.outward.x;
            if det.abs() < 0.1 {
                continue;
            }
            let da = a.outward.dot(a.point);
            let db = b.outward.dot(b.point);
            let mut corner = Vec3::new(
                (da * b.outward.y - db * a.outward.y) / det,
                (a.outward.x * db - b.outward.x * da) / det,
                0.0,
            );
            corner.z = edge_plane_z(a.plane, corner);
            let limit = EDGE_GRID_SPACING * EDGE_GRID_SPACING * 4.0;
            if corner.sub(a.point).length_sqr() > limit || corner.sub(b.point).length_sqr() > limit
            {
                continue;
            }
            self.push_pending(a.point, corner, a.outward);
            self.push_pending(corner, b.point, b.outward);
        }
    }

    fn advance(&mut self, pawn: usize, origin: Vec3, budget: usize) -> bool {
        self.sequence = self.sequence.wrapping_add(1);
        let command = self.sequence;
        if pawn == 0 || !vec_finite(origin) {
            self.reset();
            self.identity = 0;
            self.last_command = 0;
            return false;
        }
        if self.identity == pawn && command == self.last_command {
            return false;
        }
        // Recentre on horizontal travel only: a fall must not wipe the edges
        // the next edgebug of a chain aims at.
        let moved = origin.sub(self.center);
        if self.identity != pawn
            || command != self.last_command.wrapping_add(1)
            || moved.x * moved.x + moved.y * moved.y > EDGE_SCAN_RANGE * EDGE_SCAN_RANGE
            || moved.z > 128.0
            || moved.z < -384.0
        {
            self.reset();
        }
        self.identity = pawn;
        self.last_command = command;
        if !self.initialized {
            self.start(origin);
        }
        let budget = budget.min(64);
        let mut traces = 0usize;
        while traces < budget {
            if self.stage == 0 {
                let x = self.sample_cursor % EDGE_GRID_SIDE;
                let y = self.sample_cursor / EDGE_GRID_SIDE;
                let half = (EDGE_GRID_SIDE / 2) as f32;
                let xy = self.center.add(Vec3::new(
                    (x as f32 - half) * EDGE_GRID_SPACING,
                    (y as f32 - half) * EDGE_GRID_SPACING,
                    0.0,
                ));
                let height = self.sample(xy, pawn);
                traces += 1;
                self.heights[self.sample_cursor] = height;
                self.sample_cursor += 1;
                if self.sample_cursor == EDGE_GRID_SAMPLES {
                    self.stage = 1;
                }
            } else if self.stage == 1 {
                if self.edge_cursor == self.n_cross {
                    self.connect();
                    self.stage = 2;
                    continue;
                }
                let index = self.edge_cursor;
                let mut edge = self.crossings[index];
                if !edge.started {
                    edge.started = true;
                    let mut high = self.heights[edge.a];
                    let mut low = self.heights[edge.b];
                    if !high.known || !low.known || (!high.floor && !low.floor) {
                        self.crossings[index] = edge;
                        self.edge_cursor += 1;
                        continue;
                    }
                    if !high.floor || (low.floor && low.at.z > high.at.z) {
                        std::mem::swap(&mut high, &mut low);
                    }
                    // A smooth slope is not an exposed edge: compare to its
                    // own plane, not an absolute difference in Z.
                    if low.floor && edge_plane_z(high, low.at) - low.at.z < 8.0 {
                        self.crossings[index] = edge;
                        self.edge_cursor += 1;
                        continue;
                    }
                    edge.plane = high;
                    edge.inside = high.at;
                    edge.outside = low.at;
                }
                if edge.iterations == 6 {
                    let mut from = edge.outside;
                    let mut to = edge.inside;
                    let direction = to.sub(from);
                    let length = direction.x.hypot(direction.y);
                    if length < 1e-6 {
                        self.crossings[index] = edge;
                        self.edge_cursor += 1;
                        continue;
                    }
                    // Extend slightly past the last supported sample so the
                    // side plane yields a real hit.
                    to.x += direction.x / length * 0.125;
                    to.y += direction.y / length * 0.125;
                    from.z = edge_plane_z(edge.plane, from) - 0.5;
                    to.z = edge_plane_z(edge.plane, to) - 0.5;
                    let delta = to.sub(from);
                    let hit = trace::trace_checked(from, delta, pawn, trace::MASK_SOLID);
                    traces += 1;
                    if let Some(hit) = hit {
                        if !hit.all_solid
                            && hit.fraction.is_finite()
                            && (0.0..1.0).contains(&hit.fraction)
                            && vec_finite(hit.normal)
                            && hit.normal.z.abs() < 0.1
                            && hit.normal.x.hypot(hit.normal.y) > 0.9
                        {
                            edge.point = from.add(delta.scale(hit.fraction));
                            edge.point.z = edge_plane_z(edge.plane, edge.point);
                            edge.outward = Vec3::new(hit.normal.x, hit.normal.y, 0.0);
                            edge.valid = true;
                        }
                    }
                    self.crossings[index] = edge;
                    self.edge_cursor += 1;
                    continue;
                }
                let midpoint = edge.inside.add(edge.outside).scale(0.5);
                let hit = self.sample(midpoint, pawn);
                traces += 1;
                if !hit.known {
                    self.crossings[index] = edge;
                    self.edge_cursor += 1;
                    continue;
                }
                let difference = if hit.floor {
                    edge_plane_z(edge.plane, hit.at) - hit.at.z
                } else {
                    512.0
                };
                if hit.floor && difference.abs() <= 1.0 && hit.normal.dot(edge.plane.normal) > 0.99
                {
                    edge.inside = hit.at;
                } else if !hit.floor || difference >= 8.0 {
                    edge.outside = midpoint;
                } else {
                    self.crossings[index] = edge;
                    self.edge_cursor += 1;
                    continue;
                }
                edge.iterations += 1;
                self.crossings[index] = edge;
            } else {
                if self.visibility_cursor == self.n_pending {
                    self.segments[..self.n_visible]
                        .copy_from_slice(&self.visible[..self.n_visible]);
                    self.n_segments = self.n_visible;
                    self.initialized = false;
                    return true;
                }
                if budget - traces < 3 {
                    break;
                }
                let segment = self.pending[self.visibility_cursor];
                self.visibility_cursor += 1;
                let mut seen = true;
                let mid = segment.a.add(segment.b).scale(0.5);
                for point in [segment.a, segment.b, mid] {
                    let to = point.add(Vec3::new(0.0, 0.0, 0.5));
                    let delta = to.sub(self.eye);
                    let hit = trace::trace_checked(self.eye, delta, pawn, trace::MASK_SOLID);
                    traces += 1;
                    seen &= hit.is_some_and(|hit| {
                        !hit.all_solid
                            && hit.fraction.is_finite()
                            && (0.995..=1.0).contains(&hit.fraction)
                    });
                }
                if seen && self.n_visible < EDGE_MAX_SEGMENTS {
                    self.visible[self.n_visible] = segment;
                    self.n_visible += 1;
                }
            }
        }
        false
    }
}

static EDGE_SCAN: Mutex<Option<Box<EdgeScan>>> = Mutex::new(None);

fn edge_approach_reach(ticks: i32, cap: f32) -> f32 {
    let n = ticks.max(0) as f32;
    (cap * DT * n * (n + 1.0) * 0.5).clamp(64.0, 192.0)
}

struct EdgeRankQuery {
    origin: Vec3,
    velocity: Vec3,
    mins: Vec3,
    maxs: Vec3,
    gravity: f32,
    cap: f32,
    horizon: i32,
}

/// Cheap trace-free ranking of one edge: ticks until the feet reach the edge
/// height and how much of the reachable lateral distance the boundary needs.
/// Negative = unreachable; smaller = better.
fn approach_edge_rank(query: &EdgeRankQuery, edge: &EdgeSegment) -> f32 {
    let EdgeRankQuery {
        origin,
        velocity,
        mins,
        maxs,
        gravity,
        cap,
        horizon,
    } = *query;
    let n = edge.outward;
    let mut tangent = edge.b.sub(edge.a);
    tangent.z = 0.0;
    let length = tangent.x.hypot(tangent.y);
    if !vec_finite(origin)
        || !vec_finite(velocity)
        || !vec_finite(n)
        || !length.is_finite()
        || length < 2.0
        || !gravity.is_finite()
        || gravity <= 0.0
        || !cap.is_finite()
        || cap <= 0.0
    {
        return -1.0;
    }
    tangent = tangent.scale(1.0 / length);
    let height = origin.z - (edge.a.z - 0.25);
    if !(0.0..=512.0).contains(&height) || height <= 0.0 {
        return -1.0;
    }
    let vz = velocity.z;
    let fall_time = (vz + (vz * vz + 2.0 * gravity * height).sqrt()) / gravity;
    let ticks = (fall_time / DT).ceil() as i32;
    if !(1..=horizon.min(EDGE_APPROACH_HORIZON)).contains(&ticks) {
        return -1.0;
    }
    let hull_radius = -(n.x * if n.x >= 0.0 { mins.x } else { maxs.x }
        + n.y * if n.y >= 0.0 { mins.y } else { maxs.y });
    let boundary = edge.a.dot(n) + hull_radius;
    let ballistic = origin.add(Vec3::new(velocity.x, velocity.y, 0.0).scale(fall_time));
    let reach = edge_approach_reach(ticks, cap);
    let need = (boundary - ballistic.dot(n)).abs();
    let along = ballistic.sub(edge.a).dot(tangent);
    let outside = (-along).max(along - length).max(0.0);
    if need > reach || outside > reach || boundary - origin.dot(n) <= 0.01 {
        return -1.0;
    }
    (need + outside) / reach + ticks as f32 * 0.01
}

struct EdgeApproach {
    edge_a: Vec3,
    normal: Vec3,
    tangent: Vec3,
    length: f32,
    boundary: f32,
    floor_z: f32,
    physics: Physics,
    target: Vec3,
    crossing_time: f32,
}

#[derive(Clone, Copy, Default)]
struct EdgeEntry {
    kind: u8, // 0 unknown, 1 enters, 2 lands short, 3 already past, 4 lands early
    slack: f32,
    contact: Vec3,
}

impl EdgeApproach {
    /// Steering law of amphs edge_approach.hpp::make_controller: match the
    /// arrival velocity needed to cross `target` at `crossing_time` using one
    /// full-strength air-acceleration direction per command.
    fn wish_at(&self, tick: i32, at: Vec3, vel: Vec3) -> Vec3 {
        let remaining = (self.crossing_time - (tick - 1) as f32 * DT).max(DT * 0.125);
        let n = self.normal;
        let tangent = self.tangent;
        let along_at = at.sub(self.edge_a).dot(tangent);
        let along_velocity = vel.dot(tangent);
        let arrival_along = along_at + along_velocity * remaining;
        let reachable_along = arrival_along.clamp(1.0, self.length - 1.0);
        let lateral_correction = (arrival_along - reachable_along).abs() > 1e-4;
        let tangent_speed = if lateral_correction {
            (reachable_along - along_at) / remaining
        } else {
            along_velocity
        };
        let normal_speed = self.target.sub(at).dot(n) / remaining;
        let desired = Vec3::new(
            n.x * normal_speed + tangent.x * tangent_speed,
            n.y * normal_speed + tangent.y * tangent_speed,
            0.0,
        );
        let flat = Vec3::new(vel.x, vel.y, 0.0);
        let change = desired.sub(flat);
        if change.x.hypot(change.y) <= 0.001 {
            return Vec3::default();
        }
        let along_weight = if lateral_correction { 1.0 } else { 0.01 };
        let cost = |result: Vec3| {
            let error = desired.sub(result);
            let normal = error.dot(n);
            let lateral = error.dot(tangent);
            normal * normal + along_weight * lateral * lateral
        };
        let physics = self.physics;
        let capped = physics.wish_cap.min(physics.max_speed);
        let evaluate = |yaw: f32, best_error: &mut f32, best_yaw: &mut f32| {
            let direction = Vec3::new(yaw.cos(), yaw.sin(), 0.0);
            let add = capped - flat.x * direction.x - flat.y * direction.y;
            let result = if add > 0.0 {
                let gain = (physics.air_accelerate * physics.max_speed * DT).min(add);
                if gain.is_finite() && gain > 0.0 {
                    Vec3::new(
                        flat.x + direction.x * gain,
                        flat.y + direction.y * gain,
                        0.0,
                    )
                } else {
                    flat
                }
            } else {
                flat
            };
            let error = cost(result);
            if error + 0.0001 < *best_error {
                *best_error = error;
                *best_yaw = yaw;
            }
        };
        let mut best_error = cost(flat);
        let mut best_yaw = -1.0f32;
        let step = std::f32::consts::PI / 16.0;
        for i in 0..32 {
            evaluate(i as f32 * step, &mut best_error, &mut best_yaw);
        }
        if best_yaw >= 0.0 {
            // Refine around the coarse winner: the add cap makes the gain
            // depend steeply on the angle to the current velocity.
            let center = best_yaw;
            for i in -16..=16 {
                evaluate(
                    center + i as f32 * step / 16.0,
                    &mut best_error,
                    &mut best_yaw,
                );
            }
            let fine = best_yaw;
            for i in -8..=8 {
                evaluate(
                    fine + i as f32 * step / 128.0,
                    &mut best_error,
                    &mut best_yaw,
                );
            }
        }
        if best_yaw >= 0.0 {
            Vec3::new(best_yaw.cos(), best_yaw.sin(), 0.0)
        } else {
            Vec3::default()
        }
    }

    /// Trace-free presim on the ideal lip: the feet must reach the floor while
    /// the hull is still over the platform and cross the hull-expanded edge
    /// before the contact tick ends.
    fn presim(&self, origin: Vec3, velocity: Vec3, contact_tick: i32) -> EdgeEntry {
        let mut at = origin;
        let mut vel = velocity;
        let dt = DT;
        let gravity = self.physics.gravity;
        let capped = self.physics.wish_cap.min(self.physics.max_speed);
        let last_tick = contact_tick.clamp(0, EDGE_APPROACH_HORIZON + 1) + 1;
        for tick in 1..=last_tick {
            let air = self.wish_at(tick, at, vel);
            vel.z -= gravity * dt * 0.5;
            let mut deferred = Vec3::default();
            if air.x.abs() > 0.0001 || air.y.abs() > 0.0001 {
                let add = capped - vel.dot(air);
                if add > 0.0 {
                    let full = self.physics.air_accelerate * self.physics.max_speed * dt;
                    if full.is_finite() && full > 0.0 {
                        let before = add.min(full * 0.5);
                        let after = add.min(full) - before;
                        vel.x += air.x * before;
                        vel.y += air.y * before;
                        deferred = air.scale(after);
                    }
                }
            }
            let end = at.add(vel.scale(dt));
            if vel.z < 0.0 && at.z > self.floor_z && end.z <= self.floor_z {
                let fraction = (at.z - self.floor_z) / (at.z - end.z);
                let contact = at.add(end.sub(at).scale(fraction));
                let before = self.boundary - contact.dot(self.normal);
                if before < 0.0 {
                    return EdgeEntry {
                        kind: 3,
                        contact,
                        ..EdgeEntry::default()
                    };
                }
                let after = vel.dot(self.normal) * dt * (1.0 - fraction) - before;
                if after <= 0.0 {
                    return EdgeEntry {
                        kind: 2,
                        contact,
                        ..EdgeEntry::default()
                    };
                }
                return EdgeEntry {
                    kind: 1,
                    slack: before.min(after),
                    contact,
                };
            }
            at = end;
            vel = vel.add(deferred);
            vel.z -= gravity * dt * 0.5;
            // Feet within 2 units of the top with the hull still over it is an
            // ordinary landing the tick before contact.
            if at.z >= self.floor_z
                && at.z - self.floor_z <= 2.0
                && at.dot(self.normal) < self.boundary
            {
                return EdgeEntry {
                    kind: 4,
                    contact: at,
                    ..EdgeEntry::default()
                };
            }
        }
        EdgeEntry::default()
    }
}

struct EdgePlan {
    wish: Vec3,
    slack: f32,
}

/// Plans one approach onto a ledge and validates it with the presim before
/// committing. Returns the world wish direction for this command.
fn plan_edge_approach(
    edge: &EdgeSegment,
    origin: Vec3,
    velocity: Vec3,
    mins: Vec3,
    maxs: Vec3,
    physics: Physics,
    pawn: usize,
) -> Option<EdgePlan> {
    let n = edge.outward;
    let mut tangent = edge.b.sub(edge.a);
    tangent.z = 0.0;
    let length = tangent.x.hypot(tangent.y);
    if !vec_finite(origin)
        || !vec_finite(velocity)
        || !vec_finite(edge.a)
        || !vec_finite(edge.b)
        || !vec_finite(n)
        || !vec_finite(mins)
        || !vec_finite(maxs)
        || (edge.a.z - edge.b.z).abs() > 0.1
        || n.z.abs() > 0.01
        || (n.length_sqr() - 1.0).abs() > 0.01
        || !length.is_finite()
        || length < 2.0
        || !physics.gravity.is_finite()
        || physics.gravity <= 0.0
        || !physics.air_accelerate.is_finite()
        || physics.air_accelerate <= 0.0
        || !physics.max_speed.is_finite()
        || physics.max_speed <= 0.0
        || physics.max_speed > 1000.0
        || !physics.wish_cap.is_finite()
        || physics.wish_cap <= 0.0
    {
        return None;
    }
    tangent = tangent.scale(1.0 / length);
    if tangent.dot(n).abs() > 0.01 {
        return None;
    }
    // Scanner raises contours .25 units only to prevent z-fighting.
    let floor_z = edge.a.z - 0.25;
    let height = origin.z - floor_z;
    if !(0.0..=512.0).contains(&height) || height <= 0.0 {
        return None;
    }
    let vz = velocity.z;
    let fall_time = (vz + (vz * vz + 2.0 * physics.gravity * height).sqrt()) / physics.gravity;
    if !fall_time.is_finite() || fall_time < 0.0001 || fall_time > EDGE_APPROACH_HORIZON as f32 * DT
    {
        return None;
    }
    let contact_tick = (fall_time / DT).ceil() as i32;
    let hull_radius = -(n.x * if n.x >= 0.0 { mins.x } else { maxs.x }
        + n.y * if n.y >= 0.0 { mins.y } else { maxs.y });
    let boundary = edge.a.dot(n) + hull_radius;
    let distance = boundary - origin.dot(n);
    if !distance.is_finite() || distance <= 0.01 || distance > 192.0 {
        return None;
    }
    let ballistic = origin
        .add(Vec3::new(velocity.x, velocity.y, 0.0).scale(fall_time))
        .sub(edge.a);
    let along = ballistic.dot(tangent).clamp(1.0, length - 1.0);
    let goal = edge.a.add(tangent.scale(along)).add(n.scale(hull_radius));
    let reach = edge_approach_reach(contact_tick, physics.wish_cap);
    let arrival_error_x = goal.x - origin.x - velocity.x * fall_time;
    let arrival_error_y = goal.y - origin.y - velocity.y * fall_time;
    if arrival_error_x.hypot(arrival_error_y) > reach {
        return None;
    }
    let mut best: Option<(f32, f32, Vec3, Vec3)> = None;
    // Aim points inside the contact tick; the last one nudges just past the
    // hull boundary (amphs edgebug_approach.hpp aims list).
    let aims = [
        (0.5f32, 0.0f32),
        (0.25, 0.0),
        (0.75, 0.0),
        (0.1, 0.0),
        (0.9, 0.0),
        (0.5, 0.05),
    ];
    for (index, (fraction, margin)) in aims.into_iter().enumerate() {
        let crossing_time = fall_time + (contact_tick as f32 * DT - fall_time) * fraction;
        let target = goal.add(n.scale(margin));
        let approach = EdgeApproach {
            edge_a: edge.a,
            normal: n,
            tangent,
            length,
            boundary,
            floor_z,
            physics,
            target,
            crossing_time,
        };
        let entry = approach.presim(origin, velocity, contact_tick);
        // The fall itself lands a tick early over this lip: its timing does not
        // depend on the aim, so the other aims land as well.
        if index == 0 && entry.kind == 4 {
            break;
        }
        if entry.kind == 1 && best.is_none_or(|(slack, _, _, _)| entry.slack > slack) {
            best = Some((entry.slack, crossing_time, target, entry.contact));
        }
    }
    let (slack, crossing_time, target, contact) = best?;
    // Verify the real floor under the hull at the predicted contact instead of
    // trusting the ideal lip: probe the hull edge that still overlaps it.
    let inside = n.scale(-1.0);
    let inside_radius = -(inside.x * if inside.x >= 0.0 { mins.x } else { maxs.x }
        + inside.y * if inside.y >= 0.0 { mins.y } else { maxs.y });
    let probe = contact.add(inside.scale(inside_radius));
    let from = Vec3::new(probe.x, probe.y, floor_z + 2.0);
    let hit = trace::trace_checked(from, Vec3::new(0.0, 0.0, -4.0), pawn, trace::MASK_SOLID)?;
    if hit.all_solid || hit.fraction >= 1.0 || hit.normal.z < FLOOR_NORMAL {
        return None;
    }
    let hit_z = from.z - 4.0 * hit.fraction;
    if (hit_z - floor_z).abs() > 1.0 {
        return None;
    }
    let approach = EdgeApproach {
        edge_a: edge.a,
        normal: n,
        tangent,
        length,
        boundary,
        floor_z,
        physics,
        target,
        crossing_time,
    };
    let wish = approach.wish_at(1, origin, velocity);
    (wish.x.hypot(wish.y) > 0.0001).then_some(EdgePlan { wish, slack })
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
    let duck = yandere_core::pawn::Pawn::new(pawn)
        .flags()
        .is_some_and(|flags| flags & FL_DUCKING != 0);
    let (fraction, normal) = sweep(origin, delta, pawn, duck)?;
    (fraction < 1.0 && normal.z >= FLOOR_NORMAL).then_some(fraction)
}

/// Keeps the incremental world-edge cache refreshing on the ground so the
/// first airborne command already sees local ledges (amphs `update_world_edges`
/// runs every command). Never steers or writes anything.
pub fn edge_scan(origin: Vec3, pawn: usize) {
    if !trace::available() || pawn == 0 || !vec_finite(origin) {
        return;
    }
    if let Ok(mut guard) = EDGE_SCAN.lock() {
        let scan = guard.get_or_insert_with(|| Box::new(EdgeScan::default()));
        scan.advance(pawn, origin, EDGE_SCAN_BUDGET);
    }
}

/// Approach planner for Edgebug (port of amphs edgebug_approach.hpp): scans
/// local world edges incrementally, ranks the reachable ledges and steers the
/// hull onto the lip with the per-tick air-strafe controller. `search_fov`
/// (degrees, centered on `view_yaw`) limits which edges may be targeted; 360
/// scans the full circle.
pub fn edge(
    origin: Vec3,
    velocity: Vec3,
    view_yaw: f32,
    search_fov: f32,
    pawn: usize,
    physics: Physics,
) -> Option<Guide> {
    if !trace::available()
        || pawn == 0
        || !view_yaw.is_finite()
        || !vec_finite(origin)
        || !vec_finite(velocity)
    {
        return None;
    }
    let player = yandere_core::pawn::Pawn::new(pawn);
    let flags = player.flags()?;
    let raw = player.collision_bounds()?;
    let (mins, maxs) = super::bhop::engine_hull_bounds(pawn, raw);
    let half_cone = if search_fov.is_finite() {
        (search_fov.clamp(0.0, 360.0) * 0.5).to_radians()
    } else {
        std::f32::consts::PI
    };
    let cone_limited = half_cone < std::f32::consts::PI - 1e-3;
    let mut top: [(f32, EdgeSegment); 4] = [(f32::INFINITY, EdgeSegment::default()); 4];
    let mut top_count = 0usize;
    let query = EdgeRankQuery {
        origin,
        velocity,
        mins,
        maxs,
        gravity: physics.gravity,
        cap: physics.wish_cap,
        horizon: EDGE_APPROACH_HORIZON,
    };
    {
        let mut guard = EDGE_SCAN.lock().ok()?;
        let scan = guard.get_or_insert_with(|| Box::new(EdgeScan::default()));
        // Keep the world edge cache refreshing even on the ground, before a
        // jump: the scan is incremental and survives the ascent.
        scan.advance(pawn, origin, EDGE_SCAN_BUDGET);
        if flags & FL_ONGROUND != 0 {
            return None;
        }
        for seg in &scan.segments[..scan.n_segments] {
            if cone_limited {
                let mid = seg.a.add(seg.b).scale(0.5);
                let dx = mid.x - origin.x;
                let dy = mid.y - origin.y;
                if dx.hypot(dy) > 1e-3 {
                    let bearing = dy.atan2(dx).to_degrees();
                    if wrap360(bearing - view_yaw).to_radians().abs() > half_cone {
                        continue;
                    }
                }
            }
            let rank = approach_edge_rank(&query, seg);
            if !(rank.is_finite() && rank >= 0.0) {
                continue;
            }
            if top_count == top.len() && rank >= top[top.len() - 1].0 {
                continue;
            }
            let slot = if top_count < top.len() {
                top_count += 1;
                top_count - 1
            } else {
                top.len() - 1
            };
            top[slot] = (rank, *seg);
            let mut pos = slot;
            while pos > 0 && top[pos].0 < top[pos - 1].0 {
                top.swap(pos, pos - 1);
                pos -= 1;
            }
        }
    }
    let mut fallback = None;
    for &(rank, edge) in &top[..top_count] {
        if let Some(plan) = plan_edge_approach(&edge, origin, velocity, mins, maxs, physics, pawn) {
            return Some(Guide {
                direction: plan.wish,
                // The source module treats duck as part of the edge trial,
                // not as a prerequisite from the current hull state. Holding
                // it is what lets the lip clip enter the edgebug window.
                duck: true,
                score: plan.slack - rank,
            });
        }
        // A strict presim can miss for one tick even when the lip is reachable.
        // Keep a provisional steer so the next tick can replace it.
        if fallback.is_none() {
            let mut tangent = edge.b.sub(edge.a);
            tangent.z = 0.0;
            let length = tangent.x.hypot(tangent.y);
            if length.is_finite() && length > 2.0 {
                tangent = tangent.scale(1.0 / length);
                let along = origin.sub(edge.a).dot(tangent).clamp(1.0, length - 1.0);
                let closest = edge.a.add(tangent.scale(along));
                let delta = Vec3::new(closest.x - origin.x, closest.y - origin.y, 0.0);
                let wish = delta.normalized();
                if wish.x.hypot(wish.y) > 0.001 {
                    fallback = Some(Guide {
                        direction: wish,
                        duck: true,
                        score: -rank,
                    });
                }
            }
        }
    }
    fallback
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
        // Trace normals point back toward the player. Never add an inward
        // component here: it makes entry correction climb into the wall.
        let away = hit.normal;
        let tangent = Vec3::new(-hit.normal.y, hit.normal.x, 0.0);
        let sign = if velocity.dot(tangent) >= 0.0 {
            1.0
        } else {
            -1.0
        };
        let guide = away.scale(0.15).add(tangent.scale(sign)).normalized();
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
    #[test]
    fn edge_approach_reach_is_clamped_and_monotonic() {
        assert!((edge_approach_reach(1, 30.0) - 64.0).abs() < 1e-4);
        assert!(edge_approach_reach(20, 30.0) > edge_approach_reach(10, 30.0));
        assert!((edge_approach_reach(120, 30.0) - 192.0).abs() < 1e-4);
    }
    #[test]
    fn edge_rank_prefers_reachable_ledges_and_rejects_unreachable_ones() {
        let edge = EdgeSegment {
            a: Vec3::new(0.0, 0.0, 0.25),
            b: Vec3::new(0.0, 64.0, 0.25),
            outward: Vec3::new(1.0, 0.0, 0.0),
        };
        let mins = Vec3::new(-16.0, -16.0, 0.0);
        let maxs = Vec3::new(16.0, 16.0, 72.0);
        let origin = Vec3::new(-20.0, 20.0, 30.0);
        let query = |origin: Vec3, velocity: Vec3| EdgeRankQuery {
            origin,
            velocity,
            mins,
            maxs,
            gravity: 800.0,
            cap: 30.0,
            horizon: EDGE_APPROACH_HORIZON,
        };
        let rank = approach_edge_rank(&query(origin, Vec3::new(250.0, 0.0, 0.0)), &edge);
        assert!(rank.is_finite() && rank >= 0.0, "rank={rank}");
        let away = approach_edge_rank(&query(origin, Vec3::new(-250.0, 0.0, 0.0)), &edge);
        assert_eq!(away, -1.0);
        let too_high = approach_edge_rank(
            &query(Vec3::new(-20.0, 20.0, 600.0), Vec3::new(0.0, 0.0, 0.0)),
            &edge,
        );
        assert_eq!(too_high, -1.0);
    }
    #[test]
    fn edge_presim_enters_through_the_lip_and_controller_steers_toward_it() {
        let physics = Physics::default();
        let a = Vec3::new(0.0, 0.0, 0.25);
        let normal = Vec3::new(1.0, 0.0, 0.0);
        let tangent = Vec3::new(0.0, 1.0, 0.0);
        let origin = Vec3::new(-20.0, 20.0, 31.0);
        let velocity = Vec3::new(250.0, 0.0, 0.0);
        let fall_time = (velocity.z
            + (velocity.z * velocity.z + 2.0 * physics.gravity * origin.z).sqrt())
            / physics.gravity;
        let contact_tick = (fall_time / DT).ceil() as i32;
        let along = origin
            .add(Vec3::new(velocity.x * fall_time, 0.0, 0.0))
            .sub(a)
            .dot(tangent)
            .clamp(1.0, 63.0);
        let goal = a.add(tangent.scale(along)).add(normal.scale(16.0));
        let mut entered = false;
        for (fraction, margin) in [
            (0.5f32, 0.0f32),
            (0.25, 0.0),
            (0.75, 0.0),
            (0.1, 0.0),
            (0.9, 0.0),
            (0.5, 0.05),
        ] {
            let crossing_time = fall_time + (contact_tick as f32 * DT - fall_time) * fraction;
            let approach = EdgeApproach {
                edge_a: a,
                normal,
                tangent,
                length: 64.0,
                boundary: 16.0,
                floor_z: 0.0,
                physics,
                target: goal.add(normal.scale(margin)),
                crossing_time,
            };
            let entry = approach.presim(origin, velocity, contact_tick);
            if entry.kind == 1 {
                assert!(entry.slack > 0.0);
                let wish = approach.wish_at(1, origin, velocity);
                assert!((wish.x.hypot(wish.y) - 1.0).abs() < 1e-3, "wish={wish:?}");
                entered = true;
                break;
            }
        }
        assert!(entered, "no aim entered through the lip");
    }
}
