// Config: projected world-space tracers; no offsets or game writes.
use crate::{Color, DrawList};
use yandere_core::math::{w2s, Vec2, Vec3};

pub const STYLE_NAMES: [&str; 5] = ["Beam", "Yandere", "Laser", "Pulse", "Lightning"];
const BEAM_GLOW_WIDTH: f32 = 5.0;
const LIGHTNING_SEGMENTS: usize = 32;
const PULSE_SEGMENTS: usize = 12;
pub const HEARTS_PER_FRAME: usize = 48;
const HEARTS_PER_TRACE: usize = 12;
const HEART_SCREEN_SPACING: f32 = 104.0;
const HEART_RADIUS: f32 = 7.0;
const NEAR_W: f32 = 0.01;
pub const IMPACT_LIFETIME: f32 = 0.55;
pub const HITMARKER_LIFETIME: f32 = 0.36;
pub const HIT_EFFECT_LIFETIME: f32 = 0.18;
pub const FORTNITE_DMG_LIFETIME: f32 = 0.92;
const IMPACT_FLASH_SECONDS: f32 = 0.075;
const IMPACT_PULSE_SECONDS: f32 = 0.24;
const IMPACT_SPARKS: usize = 14;
const IMPACT_DUST_PUFFS: usize = 5;
const IMPACT_GRAVITY: f32 = 260.0;
const HEART: [(f32, f32); 17] = [
    (0.0, 0.95),
    (-0.3, 0.65),
    (-0.7, 0.3),
    (-0.95, -0.05),
    (-1.0, -0.4),
    (-0.8, -0.7),
    (-0.5, -0.85),
    (-0.2, -0.8),
    (0.0, -0.55),
    (0.2, -0.8),
    (0.5, -0.85),
    (0.8, -0.7),
    (1.0, -0.4),
    (0.95, -0.05),
    (0.7, 0.3),
    (0.3, 0.65),
    (0.0, 0.95),
];

fn finite(v: Vec3) -> bool {
    [v.x, v.y, v.z].iter().all(|v| v.is_finite())
}

fn ring(dl: &mut DrawList, cx: f32, cy: f32, radius: f32, thickness: f32, color: Color) {
    const SEGMENTS: usize = 48;
    let mut points = [(0.0f32, 0.0f32); SEGMENTS + 1];
    for (i, point) in points.iter_mut().enumerate() {
        let angle = i as f32 * std::f32::consts::TAU / SEGMENTS as f32;
        *point = (cx + angle.cos() * radius, cy + angle.sin() * radius);
    }
    dl.polyline(&points, thickness, color);
}

fn hash_unit(seed: u32, salt: u32) -> f32 {
    let mut h = seed.wrapping_add(salt.wrapping_mul(0x9E37_79B9));
    h ^= h >> 16;
    h = h.wrapping_mul(0x7FEB_352D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846C_A68B);
    h ^= h >> 16;
    h as f32 / u32::MAX as f32
}

fn heart_points(cx: f32, cy: f32, radius: f32, rotation: f32) -> [(f32, f32); 17] {
    let (sin, cos) = rotation.sin_cos();
    HEART.map(|(x, y)| {
        let rx = x * cos - y * sin;
        let ry = x * sin + y * cos;
        (cx + rx * radius, cy + ry * radius)
    })
}

/// Filled pink heart with a soft glow halo, used by the Yandere tracer and the
/// Yandere kill effect.
fn draw_heart(dl: &mut DrawList, cx: f32, cy: f32, radius: f32, rotation: f32, color: Color) {
    let points = heart_points(cx, cy, radius, rotation);
    let alpha = color[3];
    let glow = [
        color[0],
        color[1],
        color[2],
        (u16::from(alpha) * 2 / 5) as u8,
    ];
    dl.polyline(&points, (radius * 0.62).max(1.5), glow);
    // Two convex halves split down the symmetry axis give a solid fill.
    let left = [
        points[0], points[1], points[2], points[3], points[4], points[5], points[6], points[7],
        points[8],
    ];
    let right = [
        points[8], points[9], points[10], points[11], points[12], points[13], points[14],
        points[15], points[16],
    ];
    let body = [color[0], color[1], color[2], alpha];
    let shade = [
        (color[0] as f32 * 0.84) as u8,
        (color[1] as f32 * 0.78) as u8,
        (color[2] as f32 * 0.86) as u8,
        alpha,
    ];
    dl.convex_poly(&left, body);
    dl.convex_poly(&right, shade);
    let (sin, cos) = rotation.sin_cos();
    let hx = -0.42;
    let hy = -0.42;
    dl.circle_filled(
        cx + (hx * cos - hy * sin) * radius,
        cy + (hx * sin + hy * cos) * radius,
        (radius * 0.2).max(0.7),
        [255, 238, 247, alpha],
    );
    dl.polyline(
        &points,
        (radius * 0.16).clamp(0.75, 1.3),
        [255, 244, 250, alpha],
    );
}

fn clip_screen(a: Vec2, b: Vec2, width: f32, height: f32) -> Option<(Vec2, Vec2)> {
    if ![a.x, a.y, b.x, b.y, width, height]
        .iter()
        .all(|v| v.is_finite())
        || width <= 0.0
        || height <= 0.0
    {
        return None;
    }
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    if !dx.is_finite() || !dy.is_finite() {
        return None;
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for (p, q) in [
        (-dx, a.x),
        (dx, width - a.x),
        (-dy, a.y),
        (dy, height - a.y),
    ] {
        if p.abs() <= f32::EPSILON {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                lo = lo.max(t);
            } else {
                hi = hi.min(t);
            }
            if lo > hi {
                return None;
            }
        }
    }
    Some((
        Vec2::new(a.x + lo * dx, a.y + lo * dy),
        Vec2::new(a.x + hi * dx, a.y + hi * dy),
    ))
}

fn project_segment(
    matrix: &[f32; 16],
    mut start: Vec3,
    mut end: Vec3,
    width: f32,
    height: f32,
) -> Option<(Vec2, Vec2)> {
    if !finite(start) || !finite(end) || !matrix.iter().all(|v| v.is_finite()) {
        return None;
    }
    let w = |p: Vec3| matrix[12] * p.x + matrix[13] * p.y + matrix[14] * p.z + matrix[15];
    let (wa, wb) = (w(start), w(end));
    if !wa.is_finite() || !wb.is_finite() || (wa < NEAR_W && wb < NEAR_W) {
        return None;
    }
    if wa < NEAR_W {
        start = start.add(end.sub(start).scale((NEAR_W - wa) / (wb - wa)));
    } else if wb < NEAR_W {
        end = start.add(end.sub(start).scale((NEAR_W - wa) / (wb - wa)));
    }
    clip_screen(
        w2s(matrix, start, width, height)?,
        w2s(matrix, end, width, height)?,
        width,
        height,
    )
}

/// Analytic world-space particles from a confirmed event, with no mutable pool.
/// Uses the overlay projection; the glow does not illuminate scene geometry.
pub fn draw_impact(
    dl: &mut DrawList,
    matrix: &[f32; 16],
    viewport: (f32, f32),
    point: Vec3,
    age: f32,
) {
    draw_impact_colored(dl, matrix, viewport, point, age, [255, 190, 90, 235]);
}

fn draw_impact_colored(
    dl: &mut DrawList,
    matrix: &[f32; 16],
    viewport: (f32, f32),
    point: Vec3,
    age: f32,
    color: Color,
) {
    if !age.is_finite() || !(0.0..IMPACT_LIFETIME).contains(&age) || !finite(point) {
        return;
    }
    let fade = (1.0 - age / IMPACT_LIFETIME).clamp(0.0, 1.0);
    // Position-derived seed keeps every burst stable between render frames.
    let seed = point.x.to_bits().wrapping_mul(31)
        ^ point.y.to_bits().rotate_left(11)
        ^ point.z.to_bits().rotate_left(19);
    let base_a = if color[3] == 0 { 235u8 } else { color[3] };
    let hot = |mix: f32, alpha: f32| -> Color {
        let mix = mix.clamp(0.0, 1.0);
        let alpha = (base_a as f32 * alpha.clamp(0.0, 1.0)) as u8;
        [
            (color[0] as f32 + (255.0 - color[0] as f32) * mix) as u8,
            (color[1] as f32 + (255.0 - color[1] as f32) * mix) as u8,
            (color[2] as f32 + (255.0 - color[2] as f32) * mix) as u8,
            alpha,
        ]
    };
    let sprite = |dl: &mut DrawList, p: Vec3, radius: f32, color: Color| {
        let Some(screen) = w2s(matrix, p, viewport.0, viewport.1) else {
            return;
        };
        let w = matrix[12] * p.x + matrix[13] * p.y + matrix[14] * p.z + matrix[15];
        let scale = (matrix[0] * matrix[0] + matrix[1] * matrix[1] + matrix[2] * matrix[2]).sqrt();
        let radius = (radius * viewport.0 * 0.5 * scale / w).clamp(0.5, 24.0);
        if screen.x.is_finite()
            && screen.y.is_finite()
            && radius.is_finite()
            && screen.x >= -radius
            && screen.x <= viewport.0 + radius
            && screen.y >= -radius
            && screen.y <= viewport.1 + radius
        {
            dl.circle_filled(screen.x, screen.y, radius, color);
        }
    };
    // Varied ballistic sparks: each has its own cone angle, speed, trail length
    // and thickness, drawn with a soft halo plus a white-hot core.
    for i in 0..IMPACT_SPARKS {
        let u = hash_unit(seed, i as u32 * 3 + 1);
        let v = hash_unit(seed, i as u32 * 3 + 2);
        let w = hash_unit(seed, i as u32 * 3 + 3);
        let azimuth = u * std::f32::consts::TAU;
        let elevation = 0.12 + v * 1.12;
        let speed = 55.0 + w * 150.0;
        let velocity = Vec3::new(
            azimuth.cos() * elevation.cos() * speed,
            azimuth.sin() * elevation.cos() * speed,
            elevation.sin() * speed + 18.0,
        );
        let flight = |t: f32| {
            point
                .add(velocity.scale(t))
                .sub(Vec3::new(0.0, 0.0, 0.5 * IMPACT_GRAVITY * t * t))
        };
        // Fast sparks burn out first. The slower embers coast after their trails vanish.
        let life = IMPACT_LIFETIME * (1.0 - 0.48 * w);
        let remaining = 1.0 - age / life;
        if remaining <= 0.0 {
            continue;
        }
        let head = flight(age);
        let trail = (0.018 + w * 0.036) * remaining;
        if let Some((a, b)) = project_segment(
            matrix,
            flight((age - trail).max(0.0)),
            head,
            viewport.0,
            viewport.1,
        ) {
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            let len = dx.hypot(dy);
            if len > 0.5 {
                let half = (0.65 + w * 0.65) / len;
                dl.line(a.x, a.y, b.x, b.y, 3.8, hot(0.1, remaining * 0.26));
                dl.convex_poly(
                    &[
                        (a.x, a.y),
                        (b.x - dy * half, b.y + dx * half),
                        (b.x + dy * half, b.y - dx * half),
                    ],
                    hot(remaining * 0.88, remaining),
                );
            }
        }
        sprite(
            dl,
            head,
            0.32 + 0.22 * remaining,
            hot(0.25 + remaining * 0.75, remaining.sqrt()),
        );
    }
    // Layered smoke/dust puffs that drift outward, rise and expand.
    let dust = [
        (150.0 + color[0] as f32 * 0.1) as u8,
        (140.0 + color[1] as f32 * 0.1) as u8,
        (128.0 + color[2] as f32 * 0.1) as u8,
    ];
    for i in 0..IMPACT_DUST_PUFFS {
        let u = hash_unit(seed, 100 + i as u32);
        let azimuth = (i as f32 + u * 0.7) * std::f32::consts::TAU / IMPACT_DUST_PUFFS as f32;
        let spread = 12.0 + u * 18.0;
        let p = point.add(Vec3::new(
            azimuth.cos() * age * spread,
            azimuth.sin() * age * spread,
            age * (10.0 + u * 12.0),
        ));
        let grow = 1.2 + age * (13.0 + u * 8.0);
        let puff_a = fade * (0.2 + u * 0.14);
        sprite(
            dl,
            p,
            grow * 1.35,
            [
                dust[0],
                dust[1],
                dust[2],
                (base_a as f32 * puff_a * 0.45) as u8,
            ],
        );
        sprite(
            dl,
            p,
            grow,
            [dust[0], dust[1], dust[2], (base_a as f32 * puff_a) as u8],
        );
    }
    // Expanding shockwave ring anchored to the 3D impact point.
    if age < IMPACT_PULSE_SECONDS {
        if let Some(screen) = w2s(matrix, point, viewport.0, viewport.1) {
            let w = matrix[12] * point.x + matrix[13] * point.y + matrix[14] * point.z + matrix[15];
            if w > NEAR_W && screen.x.is_finite() && screen.y.is_finite() {
                let scale =
                    (matrix[0] * matrix[0] + matrix[1] * matrix[1] + matrix[2] * matrix[2]).sqrt();
                let sc = viewport.0 * 0.5 * scale / w;
                let u = (age / IMPACT_PULSE_SECONDS).clamp(0.0, 1.0);
                let expansion = u * (2.0 - u);
                let radius = ((1.5 + expansion * 22.0) * sc).clamp(1.5, 42.0);
                let intensity = (1.0 - u).powi(2);
                ring(
                    dl,
                    screen.x,
                    screen.y,
                    radius,
                    3.8,
                    hot(0.0, intensity * 0.2),
                );
                ring(
                    dl,
                    screen.x,
                    screen.y,
                    radius,
                    1.1,
                    hot(0.65, intensity * 0.85),
                );
            }
        }
    }
    if age < IMPACT_FLASH_SECONDS {
        let flash = 1.0 - age / IMPACT_FLASH_SECONDS;
        sprite(dl, point, 10.0, hot(0.15, flash * 0.22));
        sprite(dl, point, 5.0, hot(0.55, flash * 0.55));
        sprite(dl, point, 1.8, hot(1.0, flash));
    }
}

// Midpoint displacement in screen pixels keeps the discharge visible even
// when the view is aligned with the shot. Only the endpoints seed the shape.
fn lightning(dl: &mut DrawList, a: Vec2, b: Vec2, seed: u32, color: Color, width: f32) {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = dx.hypot(dy);
    if !len.is_finite() || len < 0.5 {
        return;
    }
    let (tx, ty) = (dx / len, dy / len);
    let noise = |i| hash_unit(seed, i) * 2.0 - 1.0;
    let count = ((len / 12.0).ceil() as usize)
        .clamp(2, LIGHTNING_SEGMENTS)
        .next_power_of_two();
    let mut points = [(0.0, 0.0); LIGHTNING_SEGMENTS + 1];
    points[0] = (a.x, a.y);
    points[count] = (b.x, b.y);
    let mut step = count / 2;
    let mut amplitude = (len * 0.09).min(55.0);
    while step > 0 {
        for i in (step..count).step_by(step * 2) {
            let (x, y) = points[i - step];
            let (u, v) = points[i + step];
            let offset = noise(i as u32) * amplitude;
            let t = 0.5 + noise(i as u32 + 40) * 0.14;
            points[i] = (x + (u - x) * t - ty * offset, y + (v - y) * t + tx * offset);
        }
        step /= 2;
        amplitude *= 0.62;
    }
    let alpha = |v: f32| (color[3] as f32 * v) as u8;
    let tint = |v| [color[0], color[1], color[2], alpha(v)];
    // Forks sit behind the luminous main channel.
    if count >= 8 {
        for k in 0..(count / 8) {
            let salt = 100 + k as u32 * 20;
            let origin = points[2 + k * 8 + (hash_unit(seed, salt) * 3.0) as usize];
            let side = if k % 2 == 0 { 1.0 } else { -1.0 };
            let reach = len.min(840.0) * (0.14 + noise(salt + 1) * 0.06);
            let mut prev = origin;
            for j in 1..=6 {
                let t = j as f32 / 6.0;
                let along = reach * (t + noise(salt + 2 * j) * 0.09);
                let across = side * reach * (t * 0.74 + noise(salt + 2 * j + 1) * 0.16);
                let x = origin.0 + tx * along - ty * across;
                let y = origin.1 + ty * along + tx * across;
                let strength = 1.0 - t * 0.8;
                dl.line(prev.0, prev.1, x, y, width + 2.0, tint(0.22 * strength));
                dl.line(
                    prev.0,
                    prev.1,
                    x,
                    y,
                    0.55 + width * strength * 0.6,
                    tint(strength),
                );
                prev = (x, y);
            }
        }
    }
    laser_path(dl, &points[..=count], color, width);
}

fn laser_path(dl: &mut DrawList, path: &[(f32, f32)], color: Color, thickness: f32) {
    let alpha = color[3];
    let tint = |a| [color[0], color[1], color[2], a];
    dl.polyline(path, thickness + 9.0, tint(alpha / 10));
    dl.polyline(path, thickness + 4.2, tint(alpha / 4));
    dl.polyline(
        path,
        thickness + 1.4,
        tint((u16::from(alpha) * 3 / 4) as u8),
    );
    dl.polyline(path, thickness, color);
    let core = [255, 255, 255, (u16::from(alpha) * 9 / 10) as u8];
    dl.polyline(path, (thickness * 0.42).max(0.6), core);
    let flare = (thickness * 1.5).clamp(1.6, 4.0);
    for (px, py) in [path[0], path[path.len() - 1]] {
        dl.circle_filled(px, py, flare * 2.6, tint(alpha / 3));
        dl.circle_filled(px, py, flare, core);
    }
}

pub fn draw_trace(
    dl: &mut DrawList,
    matrix: &[f32; 16],
    viewport: (f32, f32),
    start: Vec3,
    end: Vec3,
    style: usize,
    color: Color,
    thickness: f32,
    heart_budget: &mut usize,
) {
    let Some((a, b)) = project_segment(matrix, start, end, viewport.0, viewport.1) else {
        return;
    };
    let thickness = if thickness.is_finite() {
        thickness.clamp(0.5, 4.0)
    } else {
        1.5
    };
    let mut glow = color;
    glow[3] /= 7;
    if style == 4 {
        let seed = start.x.to_bits()
            ^ start.y.to_bits().rotate_left(7)
            ^ start.z.to_bits().rotate_left(11)
            ^ end.x.to_bits().rotate_left(17)
            ^ end.y.to_bits().rotate_left(21)
            ^ end.z.to_bits().rotate_left(25);
        lightning(dl, a, b, seed, color, thickness);
        return;
    }
    if style == 3 {
        let delta = end.sub(start);
        let at = |i: usize| start.add(delta.scale(i as f32 / PULSE_SEGMENTS as f32));
        for i in (0..PULSE_SEGMENTS).step_by(2) {
            if let Some((p, q)) = project_segment(matrix, at(i), at(i + 1), viewport.0, viewport.1)
            {
                dl.line(p.x, p.y, q.x, q.y, thickness + BEAM_GLOW_WIDTH, glow);
                dl.line(p.x, p.y, q.x, q.y, thickness, color);
            }
        }
        return;
    }
    if style == 2 {
        laser_path(dl, &[(a.x, a.y), (b.x, b.y)], color, thickness);
        return;
    }
    if style == 1 {
        yandere_trail(dl, a, b, color, thickness, heart_budget);
        return;
    }
    dl.line(a.x, a.y, b.x, b.y, thickness + BEAM_GLOW_WIDTH, glow);
    glow[3] = color[3] / 3;
    dl.line(a.x, a.y, b.x, b.y, thickness + BEAM_GLOW_WIDTH * 0.4, glow);
    dl.line(a.x, a.y, b.x, b.y, thickness, color);
    let core = [255, 248, 240, (u16::from(color[3]) * 3 / 4) as u8];
    dl.line(a.x, a.y, b.x, b.y, (thickness * 0.35).max(0.5), core);
}

fn yandere_trail(
    dl: &mut DrawList,
    a: Vec2,
    b: Vec2,
    color: Color,
    width: f32,
    budget: &mut usize,
) {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = dx.hypot(dy);
    if color[3] == 0 || !len.is_finite() || len < 0.5 {
        return;
    }
    let count = if len < 42.0 {
        0
    } else {
        ((len / HEART_SCREEN_SPACING).round() as usize)
            .clamp(1, HEARTS_PER_TRACE)
            .min(*budget)
    };
    let tint = |opacity: f32| {
        [
            color[0],
            color[1],
            color[2],
            (color[3] as f32 * opacity) as u8,
        ]
    };
    let pearl = [255, 233, 246, color[3]];
    let spacing = len / (count + 1) as f32;
    let point = |s: f32, offset: f32| {
        (
            a.x + (dx * s - dy * offset) / len,
            a.y + (dy * s + dx * offset) / len,
        )
    };
    // Leave a gap around each heart so the strands don't show through as it fades.
    let arc = (spacing * 0.065).min(6.0);
    let radius = |i: usize| {
        if i % 2 == 1 {
            HEART_RADIUS
        } else {
            HEART_RADIUS * 0.73
        }
    };
    for i in 0..=count {
        let dir = if i % 2 == 0 { 1.0 } else { -1.0 };
        let start = if i == 0 { 0.0 } else { radius(i) + 2.0 };
        let end = if i == count {
            spacing
        } else {
            spacing - radius(i + 1) - 2.0
        };
        let base = spacing * i as f32;
        let mut ribbon = [(0.0, 0.0); 9];
        let mut echo = ribbon;
        for j in 0..=8 {
            let t = j as f32 / 8.0;
            let s = base + start + (end - start) * t;
            let wave = if count == 0 {
                0.0
            } else {
                dir * arc * 4.0 * t * (1.0 - t)
            };
            ribbon[j] = point(s, wave);
            echo[j] = point(s, -wave * 0.7);
        }
        dl.polyline(&ribbon, width + 5.0, tint(0.08));
        dl.polyline(&ribbon, width + 1.2, tint(0.42));
        dl.polyline(&ribbon, (width * 0.55).max(0.8), pearl);
        if count > 0 {
            dl.polyline(&echo, 1.1, tint(0.7));
            if spacing > 52.0 {
                let (x, y) = echo[4];
                let r = if i % 2 == 0 { 3.4 } else { 2.5 };
                dl.circle_filled(x, y, r * 1.5, tint(0.15));
                for side in [-1.0, 1.0] {
                    dl.convex_poly(
                        &[(x, y - r * 1.5), (x + side * 0.85, y), (x, y + r * 1.5)],
                        pearl,
                    );
                    dl.convex_poly(&[(x - r, y), (x, y + side * 0.8), (x + r, y)], pearl);
                }
            }
        }
        if i > 0 {
            let (x, y) = point(base, 0.0);
            let r = radius(i);
            dl.circle_filled(x, y, r * 1.65, tint(0.1));
            draw_heart(dl, x, y, r, dir * 0.2, color);
        }
    }
    *budget -= count;
}

fn hsv_to_rgba(h: f32, s: f32, v: f32, a: u8) -> Color {
    let h = h.rem_euclid(1.0) * 6.0;
    let i = h.floor() as i32;
    let f = h - i as f32;
    let p = v * (1.0 - s);
    let q = v * (1.0 - f * s);
    let t = v * (1.0 - (1.0 - f) * s);
    let (r, g, b) = match i {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [
        (r.clamp(0.0, 1.0) * 255.0) as u8,
        (g.clamp(0.0, 1.0) * 255.0) as u8,
        (b.clamp(0.0, 1.0) * 255.0) as u8,
        a,
    ]
}

/// Bullet impact marker with 3 styles: 0 = Sparks, 1 = 3D Box, 2 = 3D Cross.
pub fn draw_impact_styled(
    dl: &mut DrawList,
    matrix: &[f32; 16],
    viewport: (f32, f32),
    point: Vec3,
    age: f32,
    lifetime: f32,
    style: usize,
    color: Color,
) {
    if !age.is_finite()
        || !lifetime.is_finite()
        || lifetime <= 0.0
        || age < 0.0
        || age >= lifetime
        || !finite(point)
    {
        return;
    }
    if style == 0 {
        // Match the lifetime control instead of disappearing at the fixed
        // particle age regardless of the selected impact duration.
        draw_impact_colored(
            dl,
            matrix,
            viewport,
            point,
            age / lifetime * IMPACT_LIFETIME,
            color,
        );
        return;
    }
    let fade = if age > lifetime * 0.7 {
        ((lifetime - age) / (lifetime * 0.3)).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let base_a = if color[3] == 0 { 220u8 } else { color[3] };
    let line_col = [color[0], color[1], color[2], (base_a as f32 * fade) as u8];
    let glow_col = [
        color[0],
        color[1],
        color[2],
        (base_a as f32 * fade * 0.22) as u8,
    ];
    // Brief pop-in scale so the marker lands with a punch, then settles.
    let pop = 1.0 + 0.32 * (1.0 - (age / (lifetime * 0.16).max(0.001)).min(1.0));
    impact_pulse(
        dl,
        matrix,
        viewport,
        point,
        age,
        (lifetime * 0.3).min(0.45),
        [color[0], color[1], color[2], base_a],
    );

    if style == 1 {
        // 3D world-space projected cube box (half-extent 2.5u).
        let h = 2.5 * pop;
        let corners_3d = [
            Vec3::new(point.x - h, point.y - h, point.z - h),
            Vec3::new(point.x + h, point.y - h, point.z - h),
            Vec3::new(point.x + h, point.y + h, point.z - h),
            Vec3::new(point.x - h, point.y + h, point.z - h),
            Vec3::new(point.x - h, point.y - h, point.z + h),
            Vec3::new(point.x + h, point.y - h, point.z + h),
            Vec3::new(point.x + h, point.y + h, point.z + h),
            Vec3::new(point.x - h, point.y + h, point.z + h),
        ];
        let mut pts = [Vec2::new(0.0, 0.0); 8];
        for (i, &c) in corners_3d.iter().enumerate() {
            let Some(p) = w2s(matrix, c, viewport.0, viewport.1) else {
                return;
            };
            if !p.x.is_finite() || !p.y.is_finite() {
                return;
            }
            pts[i] = p;
        }
        let fill_col = [
            color[0],
            color[1],
            color[2],
            (base_a as f32 * 0.26 * fade) as u8,
        ];
        let faces = [
            [0, 1, 2, 3],
            [4, 5, 6, 7],
            [0, 1, 5, 4],
            [2, 3, 7, 6],
            [1, 2, 6, 5],
            [0, 3, 7, 4],
        ];
        for f in faces {
            let poly = [
                (pts[f[0]].x, pts[f[0]].y),
                (pts[f[1]].x, pts[f[1]].y),
                (pts[f[2]].x, pts[f[2]].y),
                (pts[f[3]].x, pts[f[3]].y),
            ];
            dl.convex_poly(&poly, fill_col);
        }
        let edges = [
            (0, 1),
            (1, 2),
            (2, 3),
            (3, 0),
            (4, 5),
            (5, 6),
            (6, 7),
            (7, 4),
            (0, 4),
            (1, 5),
            (2, 6),
            (3, 7),
        ];
        for (a, b) in edges {
            if let Some((sa, sb)) = clip_screen(pts[a], pts[b], viewport.0, viewport.1) {
                dl.line(sa.x, sa.y, sb.x, sb.y, 3.6, glow_col);
                dl.line(sa.x, sa.y, sb.x, sb.y, 1.2, line_col);
            }
        }
    } else {
        // 3D orthogonal world cross + glowing center dot.
        let r = 4.2 * pop;
        let axes = [
            (
                Vec3::new(point.x - r, point.y, point.z),
                Vec3::new(point.x + r, point.y, point.z),
            ),
            (
                Vec3::new(point.x, point.y - r, point.z),
                Vec3::new(point.x, point.y + r, point.z),
            ),
            (
                Vec3::new(point.x, point.y, point.z - r),
                Vec3::new(point.x, point.y, point.z + r),
            ),
        ];
        for (a, b) in axes {
            if let Some((sa, sb)) = project_segment(matrix, a, b, viewport.0, viewport.1) {
                dl.line(sa.x, sa.y, sb.x, sb.y, 3.8, glow_col);
                dl.line(sa.x, sa.y, sb.x, sb.y, 1.4, line_col);
            }
        }
        if let Some(c) = w2s(matrix, point, viewport.0, viewport.1) {
            if c.x >= 0.0 && c.x <= viewport.0 && c.y >= 0.0 && c.y <= viewport.1 {
                dl.circle_filled(c.x, c.y, 4.6, glow_col);
                dl.circle_filled(c.x, c.y, 2.2, [255, 255, 255, (235.0 * fade) as u8]);
            }
        }
    }
}

/// Expanding hit-pulse ring with a hot center flare shared by the 3D markers.
fn impact_pulse(
    dl: &mut DrawList,
    matrix: &[f32; 16],
    viewport: (f32, f32),
    point: Vec3,
    age: f32,
    span: f32,
    color: Color,
) {
    if !age.is_finite() || !span.is_finite() || span <= 0.0 || age < 0.0 || age >= span {
        return;
    }
    let Some(screen) = w2s(matrix, point, viewport.0, viewport.1) else {
        return;
    };
    let w = matrix[12] * point.x + matrix[13] * point.y + matrix[14] * point.z + matrix[15];
    if w <= NEAR_W || !screen.x.is_finite() || !screen.y.is_finite() {
        return;
    }
    let norm = (matrix[0] * matrix[0] + matrix[1] * matrix[1] + matrix[2] * matrix[2]).sqrt();
    let sc = viewport.0 * 0.5 * norm / w;
    let u = (age / span).clamp(0.0, 1.0);
    let radius = ((0.9 + u * 5.2) * sc).clamp(2.0, 46.0);
    let a = (color[3] as f32 * (1.0 - u).powf(1.5) * 0.55) as u8;
    ring(
        dl,
        screen.x,
        screen.y,
        radius,
        1.2,
        [color[0], color[1], color[2], a],
    );
    if u < 0.5 {
        let f = (1.0 - u / 0.5) * (color[3] as f32 / 255.0);
        let cr = (1.4 * sc).clamp(1.2, 9.0);
        dl.circle_filled(
            screen.x,
            screen.y,
            cr * 1.8,
            [color[0], color[1], color[2], (110.0 * f) as u8],
        );
        dl.circle_filled(
            screen.x,
            screen.y,
            cr * 0.8,
            [255, 255, 255, (230.0 * f) as u8],
        );
    }
}

fn draw_hitmarker_at(
    dl: &mut DrawList,
    cx: f32,
    cy: f32,
    age: f32,
    color: Color,
    headshot: bool,
    kill: bool,
) {
    let t = (age / HITMARKER_LIFETIME).clamp(0.0, 1.0);
    let fade = (1.0 - t * t).clamp(0.0, 1.0);
    let pop = 1.0 + (1.0 - (t * 3.5).min(1.0)) * 0.25;
    let boost = if kill {
        1.30
    } else if headshot {
        1.18
    } else {
        1.0
    };
    let gap = (4.2 + t * 4.0) * boost;
    let len = 6.2 * pop * boost;
    let thick = if kill || headshot { 1.9 } else { 1.5 };

    let col = if kill {
        [255, 76, 86, (255.0 * fade) as u8]
    } else if headshot {
        [255, 224, 52, (255.0 * fade) as u8]
    } else {
        let base_a = if color[3] == 0 { 255u8 } else { color[3] };
        [color[0], color[1], color[2], (base_a as f32 * fade) as u8]
    };
    let outline = [0, 0, 0, (190.0 * fade) as u8];

    // A brief expanding confirmation ring differentiates headshots and kills
    // without covering the center of the crosshair during sustained fire.
    if (headshot || kill) && t < 0.65 {
        let mut halo = col;
        halo[3] = (halo[3] as f32 * (1.0 - t / 0.65) * 0.4) as u8;
        ring(dl, cx, cy, (10.0 + t * 20.0) * boost, 1.0, halo);
    }

    for (dx, dy) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let x0 = cx + dx * gap;
        let y0 = cy + dy * gap;
        let x1 = cx + dx * (gap + len);
        let y1 = cy + dy * (gap + len);
        dl.line(x0, y0, x1, y1, thick + 1.6, outline);
        dl.line(x0, y0, x1, y1, thick, col);
    }
}

/// Animated hitmarker cross: mode 0 = Screen, 1 = World 3D, 2 = Both.
pub fn draw_hitmarker(
    dl: &mut DrawList,
    matrix: &[f32; 16],
    viewport: (f32, f32),
    world_pos: Option<Vec3>,
    age: f32,
    mode: usize,
    color: Color,
    headshot: bool,
    kill: bool,
) {
    if !age.is_finite() || !(0.0..HITMARKER_LIFETIME).contains(&age) {
        return;
    }
    if mode == 0 || mode == 2 {
        draw_hitmarker_at(
            dl,
            viewport.0 * 0.5,
            viewport.1 * 0.5,
            age,
            color,
            headshot,
            kill,
        );
    }
    if (mode == 1 || mode == 2) && world_pos.is_some() {
        let wp = world_pos.unwrap();
        if finite(wp) {
            if let Some(sp) = w2s(matrix, wp, viewport.0, viewport.1) {
                if sp.x >= -32.0
                    && sp.x <= viewport.0 + 32.0
                    && sp.y >= -32.0
                    && sp.y <= viewport.1 + 32.0
                {
                    draw_hitmarker_at(dl, sp.x, sp.y, age, color, headshot, kill);
                }
            }
        }
    }
}

/// Brief translucent edge pulse when landing a shot.
pub fn draw_hit_effect(
    dl: &mut DrawList,
    viewport: (f32, f32),
    age: f32,
    color: Color,
    style: usize,
) {
    if !age.is_finite() || !(0.0..HIT_EFFECT_LIFETIME).contains(&age) {
        return;
    }
    let fade = (1.0 - age / HIT_EFFECT_LIFETIME).powf(1.6);
    let edge_a = (42.0 * fade) as u8;
    if edge_a == 0 {
        return;
    }
    let c = [color[0], color[1], color[2], edge_a];
    let z = [color[0], color[1], color[2], 0];
    let (w, h) = viewport;
    let band = (h * 0.08).clamp(24.0, 90.0);
    if style == 1 {
        let radius = 24.0 + age * 420.0;
        for (offset, rgb) in [
            (-3.0, [255, 70, 110]),
            (0.0, [255, 255, 255]),
            (3.0, [70, 185, 255]),
        ] {
            ring(
                dl,
                w * 0.5 + offset,
                h * 0.5,
                radius,
                1.6,
                [rgb[0], rgb[1], rgb[2], (150.0 * fade) as u8],
            );
        }
    } else if style == 2 {
        let radius = 18.0 + age * 260.0;
        for i in 0..12 {
            let a = i as f32 * std::f32::consts::TAU / 12.0;
            let inner = radius * 0.55;
            dl.line(
                w * 0.5 + a.cos() * inner,
                h * 0.5 + a.sin() * inner,
                w * 0.5 + a.cos() * radius,
                h * 0.5 + a.sin() * radius,
                1.5,
                [c[0], c[1], c[2], (210.0 * fade) as u8],
            );
        }
    } else {
        dl.rect_multicolor(0.0, 0.0, w, band, c, c, z, z);
        dl.rect_multicolor(0.0, h - band, w, band, z, z, c, c);
        dl.rect_multicolor(0.0, 0.0, band, h, c, z, z, c);
        dl.rect_multicolor(w - band, 0.0, band, h, z, c, c, z);
    }
}

pub fn draw_kill_effect(
    dl: &mut DrawList,
    viewport: (f32, f32),
    age: f32,
    style: usize,
    seed: u32,
) {
    const LIFE: f32 = 0.62;
    if !age.is_finite() || !(0.0..LIFE).contains(&age) {
        return;
    }
    let (w, h) = viewport;
    let fade = (1.0 - age / LIFE).powf(1.4);
    let radius = 24.0 + age * 310.0;
    if style == 1 {
        ring(
            dl,
            w * 0.5,
            h * 0.5,
            radius,
            3.0,
            [130, 120, 255, (220.0 * fade) as u8],
        );
        ring(
            dl,
            w * 0.5,
            h * 0.5,
            radius * 0.72,
            1.3,
            [220, 210, 255, (180.0 * fade) as u8],
        );
    } else if style == 2 {
        ring(
            dl,
            w * 0.5,
            h * 0.5,
            radius * 0.55,
            1.2,
            [255, 170, 205, (150.0 * fade) as u8],
        );
        let alpha = (240.0 * fade) as u8;
        for i in 0..10 {
            let a = (i as f32 + (seed & 7) as f32 * 0.13) * std::f32::consts::TAU / 10.0;
            let cx = w * 0.5 + a.cos() * radius;
            let cy = h * 0.5 + a.sin() * radius;
            let tilt = (hash_unit(seed, i as u32 + 3) - 0.5) * 0.7;
            let r = 6.0 + (i % 3) as f32 * 1.1;
            draw_heart(dl, cx, cy, r, tilt, [238, 88, 150, alpha]);
        }
    } else {
        for i in 0..18 {
            let a = i as f32 * std::f32::consts::TAU / 18.0;
            let inner = radius * 0.28;
            dl.line(
                w * 0.5 + a.cos() * inner,
                h * 0.5 + a.sin() * inner,
                w * 0.5 + a.cos() * radius,
                h * 0.5 + a.sin() * radius,
                2.0,
                [255, 54, 76, (230.0 * fade) as u8],
            );
        }
    }
}

/// 1:1 Fortnite-style popping world-space damage number.
/// Springs out from the 3D hit point with parabolic arc, bold 8-way outline,
/// gold on headshot, shield-cyan on armor hit, and crisp white on flesh.
pub fn draw_fortnite_damage(
    dl: &mut DrawList,
    matrix: &[f32; 16],
    viewport: (f32, f32),
    world_pos: Vec3,
    damage: i32,
    armor_hit: bool,
    headshot: bool,
    kill: bool,
    age: f32,
    seed: u32,
) {
    if !age.is_finite()
        || !(0.0..FORTNITE_DMG_LIFETIME).contains(&age)
        || damage <= 0
        || !finite(world_pos)
    {
        return;
    }
    let Some(base) = w2s(matrix, world_pos, viewport.0, viewport.1) else {
        return;
    };
    if !base.x.is_finite()
        || !base.y.is_finite()
        || base.x < -80.0
        || base.x > viewport.0 + 80.0
        || base.y < -80.0
        || base.y > viewport.1 + 80.0
    {
        return;
    }

    // Fortnite arc physics: brisk upward pop + sideways fan-out + gravity curve.
    let side = if seed & 1 == 0 { 1.0 } else { -1.0 };
    let vx = side * (32.0 + (seed.wrapping_mul(2654435761) >> 24) as f32 * 0.14);
    let vy0 = -142.0 - ((seed >> 3) % 18) as f32;
    let gravity = 390.0;
    let dx = vx * age * (1.0 - 0.35 * (age / FORTNITE_DMG_LIFETIME));
    let dy = vy0 * age + 0.5 * gravity * age * age;

    // Fortnite spring pop scale: snappy overshoot then settle.
    let base_scale = if headshot {
        1.82
    } else if kill {
        1.68
    } else {
        1.48
    };
    let pop_mul = if age < 0.08 {
        let u = age / 0.08;
        0.58 + u * 0.88 // 0.58 -> 1.46 overshoot
    } else if age < 0.21 {
        let u = (age - 0.08) / 0.13;
        1.46 - u * 0.44 // 1.46 -> 1.02 settle
    } else {
        let u = ((age - 0.21) / (FORTNITE_DMG_LIFETIME - 0.21)).clamp(0.0, 1.0);
        1.02 - u * 0.10
    };
    let scale = base_scale * pop_mul;

    let alpha_f = if age < 0.62 {
        1.0
    } else {
        ((FORTNITE_DMG_LIFETIME - age) / (FORTNITE_DMG_LIFETIME - 0.62)).clamp(0.0, 1.0)
    };
    let a = (255.0 * alpha_f) as u8;
    if a == 0 {
        return;
    }

    let (main_col, glow_col) = if headshot {
        (
            [255, 224, 42, a],
            Some([255, 160, 20, (a as f32 * 0.38) as u8]),
        )
    } else if armor_hit {
        (
            [60, 212, 255, a],
            Some([28, 138, 255, (a as f32 * 0.36) as u8]),
        )
    } else {
        ([255, 255, 255, a], None)
    };

    let label = damage.to_string();
    let tw = dl.text_width(&label, scale);
    let th = dl.text_height(scale);
    let x = (base.x + dx - tw * 0.5).round();
    let y = (base.y + dy - th * 0.5).round();

    // Soft outer glow for headshot / shield hits.
    if let Some(gc) = glow_col {
        for &(ox, oy) in &[(-2.5, 0.0), (2.5, 0.0), (0.0, -2.5), (0.0, 2.5)] {
            dl.text(x + ox, y + oy, &label, gc, scale);
        }
    }
    // Bold Fortnite drop shadow + 8-directional black stroke.
    let shadow = [0, 0, 0, (220.0 * alpha_f) as u8];
    dl.text(x + 2.0, y + 2.5, &label, shadow, scale);
    let stroke = [8, 10, 14, (245.0 * alpha_f) as u8];
    let r = (scale * 0.85).clamp(1.1, 2.0);
    for &(ox, oy) in &[
        (-r, 0.0),
        (r, 0.0),
        (0.0, -r),
        (0.0, r),
        (-r, -r),
        (r, -r),
        (-r, r),
        (r, r),
    ] {
        dl.text(x + ox, y + oy, &label, stroke, scale);
    }
    // Slight horizontal bold double-pass + crisp fill.
    dl.text(x + 0.5, y, &label, main_col, scale);
    dl.text(x, y, &label, main_col, scale);
}

/// 3D world-space China Hat cone above the local player's head (thirdperson).
pub fn draw_china_hat(
    dl: &mut DrawList,
    matrix: &[f32; 16],
    viewport: (f32, f32),
    head_pos: Vec3,
    radius: f32,
    color: Color,
    rainbow: bool,
    time_sec: f32,
) {
    if !finite(head_pos) {
        return;
    }
    let radius = radius.clamp(8.0, 32.0);
    let height = radius * 0.48;
    // Caller supplies HEAD, not NECK. Keep the brim close to the crown.
    let base_z = head_pos.z + 2.0;
    let apex = Vec3::new(head_pos.x, head_pos.y, base_z + height);
    let Some(apex_2d) = w2s(matrix, apex, viewport.0, viewport.1) else {
        return;
    };
    if !apex_2d.x.is_finite() || !apex_2d.y.is_finite() {
        return;
    }

    let depth_of = |p: Vec3| matrix[12] * p.x + matrix[13] * p.y + matrix[14] * p.z + matrix[15];
    let center_depth = depth_of(Vec3::new(head_pos.x, head_pos.y, base_z));

    const SEGS: usize = 48;
    let mut rim_3d = [Vec3::default(); SEGS + 1];
    let mut rim_2d = [None; SEGS + 1];
    let mut rim_w = [0.0; SEGS + 1];
    for i in 0..=SEGS {
        let ang = (i as f32 / SEGS as f32) * std::f32::consts::TAU;
        let wp = Vec3::new(
            head_pos.x + ang.cos() * radius,
            head_pos.y + ang.sin() * radius,
            base_z,
        );
        let p2 = w2s(matrix, wp, viewport.0, viewport.1)
            .filter(|p| p.x.is_finite() && p.y.is_finite())
            .map(|p| (p.x, p.y));
        rim_3d[i] = wp;
        rim_2d[i] = p2;
        rim_w[i] = depth_of(wp);
    }

    let base_a = if color[3] == 0 { 165u8 } else { color[3] };

    // Sort cone facets back-to-front by camera depth so front faces always layer
    // cleanly over back faces instead of flattening into a 2D triangle.
    let mut order: [(usize, f32); SEGS] =
        std::array::from_fn(|i| (i, 0.5 * (rim_w[i] + rim_w[i + 1])));
    order.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));

    // Pass 1: subtle back rim arc (further than hat center).
    for &(i, mid_w) in &order {
        if mid_w <= center_depth {
            continue;
        }
        let (Some(a), Some(b)) = (rim_2d[i], rim_2d[i + 1]) else {
            continue;
        };
        let frac = i as f32 / SEGS as f32;
        let back_col = if rainbow {
            hsv_to_rgba(
                frac + time_sec * 0.32,
                0.75,
                0.78,
                (base_a as f32 * 0.55) as u8,
            )
        } else {
            [
                (color[0] as f32 * 0.72) as u8,
                (color[1] as f32 * 0.72) as u8,
                (color[2] as f32 * 0.72) as u8,
                (base_a as f32 * 0.55) as u8,
            ]
        };
        dl.line(a.0, a.1, b.0, b.1, 1.3, back_col);
    }

    // Pass 2: depth-sorted translucent cone facets with directional 3D shading.
    for &(i, mid_w) in &order {
        let (Some(a), Some(b)) = (rim_2d[i], rim_2d[i + 1]) else {
            continue;
        };
        let frac = i as f32 / SEGS as f32;
        let is_front = mid_w <= center_depth;
        let mid_3d = rim_3d[i].add(rim_3d[i + 1]).scale(0.5);
        let nx = (mid_3d.x - head_pos.x) / radius;
        let ny = (mid_3d.y - head_pos.y) / radius;
        let light = (0.72 + 0.28 * (nx * 0.65 + ny * 0.45 + 0.35).clamp(0.0, 1.0))
            * if is_front { 1.0 } else { 0.74 };
        let alpha_scale = if is_front { 0.56 } else { 0.30 };
        let facet_col = if rainbow {
            hsv_to_rgba(
                frac + time_sec * 0.32,
                0.78,
                (0.98 * light).clamp(0.35, 1.0),
                (base_a as f32 * alpha_scale) as u8,
            )
        } else {
            [
                (color[0] as f32 * light).min(255.0) as u8,
                (color[1] as f32 * light).min(255.0) as u8,
                (color[2] as f32 * light).min(255.0) as u8,
                (base_a as f32 * alpha_scale) as u8,
            ]
        };
        let tri = [(apex_2d.x, apex_2d.y), a, b];
        dl.convex_poly(&tri, facet_col);
    }

    // Pass 3: crisp luminous front rim arc so the circular brim reads in 3D.
    for &(i, mid_w) in &order {
        if mid_w > center_depth {
            continue;
        }
        let (Some(a), Some(b)) = (rim_2d[i], rim_2d[i + 1]) else {
            continue;
        };
        let frac = i as f32 / SEGS as f32;
        let rim_col = if rainbow {
            hsv_to_rgba(frac + time_sec * 0.32, 0.82, 1.0, base_a.max(225))
        } else {
            [
                color[0].saturating_add(36),
                color[1].saturating_add(36),
                color[2].saturating_add(36),
                base_a.max(225),
            ]
        };
        dl.line(a.0, a.1, b.0, b.1, 2.0, rim_col);
    }

    // Small glowing apex highlight.
    let apex_col = if rainbow {
        hsv_to_rgba(time_sec * 0.32, 0.45, 1.0, base_a.max(210))
    } else {
        [
            color[0].saturating_add(50),
            color[1].saturating_add(50),
            color[2].saturating_add(50),
            base_a.max(210),
        ]
    };
    dl.circle_filled(apex_2d.x, apex_2d.y, 1.8, apex_col);
}

/// 3D world-space layered Angel Wings anchored to the local player's upper back (thirdperson).
pub fn draw_angel_wings(
    dl: &mut DrawList,
    matrix: &[f32; 16],
    viewport: (f32, f32),
    spine_pos: Vec3,
    yaw_deg: f32,
    scale: f32,
    color: Color,
    rainbow: bool,
    time_sec: f32,
) {
    if !finite(spine_pos) || !yaw_deg.is_finite() || !scale.is_finite() || !time_sec.is_finite() {
        return;
    }
    let scale = scale.clamp(0.5, 2.0);
    let yaw = yaw_deg.to_radians();
    let fwd = Vec3::new(yaw.cos(), yaw.sin(), 0.0);
    let right = Vec3::new(yaw.sin(), -yaw.cos(), 0.0);
    let up = Vec3::new(0.0, 0.0, 1.0);
    let anchor = spine_pos.sub(fwd.scale(2.8)).add(up.scale(3.0));

    let base_a = if color[3] == 0 { 210u8 } else { color[3] };
    // Long flight feathers behind two shorter rows of overlapping coverts.
    let tiers = [
        (10, 1.0, 4.6, 0.84),
        (8, 0.72, 4.0, 0.9),
        (6, 0.48, 3.4, 1.0),
    ];
    for side in [-1.0f32, 1.0f32] {
        let outward = right.scale(side);
        for (tier_idx, &(count, span, width, alpha_mul)) in tiers.iter().enumerate() {
            for k in 0..count {
                let frac = k as f32 / (count - 1) as f32;
                let phase = time_sec * 2.1 - frac * 0.85 - tier_idx as f32 * 0.18;
                let lift = phase.sin();
                let sweep = 0.38 + 0.13 * phase.cos();
                let x = 2.0 + frac * 16.0 * span;
                let z = (frac * 19.0 + (frac * std::f32::consts::PI).sin() * 3.0) * span;
                let dx = (9.0 + frac * 16.0) * span;
                let dz = (-21.0 + frac * frac * 31.0 + lift * (2.0 + frac * 4.0)) * span;
                let world = |u: f32, v: f32| {
                    anchor
                        .add(outward.scale(u * scale))
                        .sub(fwd.scale((u * sweep + tier_idx as f32 * 0.75) * scale))
                        .add(up.scale(v * scale))
                };
                let root = world(x, z);
                let tip = world(x + dx, z + dz);
                let perp = up
                    .scale(dx)
                    .sub(outward.scale(dz))
                    .normalized()
                    .scale(width * scale);
                let project = |p| {
                    w2s(matrix, p, viewport.0, viewport.1)
                        .filter(|v| v.x.is_finite() && v.y.is_finite())
                        .map(|v| (v.x, v.y))
                };
                // Two differently lit vanes share a swept quill.
                let mut top = [(0.0, 0.0); 7];
                let mut bottom = top;
                let mut shaft = top;
                let mut visible = true;
                for i in 0..=6 {
                    let t = i as f32 / 6.0;
                    let profile = 4.0 * t * (1.0 - t);
                    let center = root
                        .add(tip.sub(root).scale(t))
                        .add(perp.scale(0.42 * profile));
                    let spread = perp.scale(profile * (1.0 - 0.4 * t));
                    let (Some(a), Some(b), Some(c)) = (
                        project(center.add(spread)),
                        project(center.sub(spread)),
                        project(center),
                    ) else {
                        visible = false;
                        break;
                    };
                    top[i] = a;
                    bottom[i] = b;
                    shaft[i] = c;
                }
                if !visible {
                    continue;
                }

                let fill_a = (base_a as f32 * alpha_mul * 0.58) as u8;
                let edge_a = (base_a as f32 * alpha_mul) as u8;
                let (fill_col, edge_col) = if rainbow {
                    let hue = frac * 0.45 + tier_idx as f32 * 0.14 + time_sec * 0.25;
                    (
                        hsv_to_rgba(hue, 0.55, 1.0, fill_a),
                        hsv_to_rgba(hue, 0.72, 1.0, edge_a),
                    )
                } else {
                    let bright = 0.88 + 0.12 * (1.0 - tier_idx as f32 * 0.25);
                    (
                        [
                            (color[0] as f32 * bright).min(255.0) as u8,
                            (color[1] as f32 * bright).min(255.0) as u8,
                            (color[2] as f32 * bright).min(255.0) as u8,
                            fill_a,
                        ],
                        [
                            color[0].saturating_add(18),
                            color[1].saturating_add(18),
                            color[2].saturating_add(18),
                            edge_a,
                        ],
                    )
                };

                let shade = [
                    fill_col[0] / 3 * 2,
                    fill_col[1] / 3 * 2,
                    fill_col[2] / 3 * 2,
                    fill_a,
                ];
                for i in 1..=6 {
                    dl.convex_poly(&[shaft[i - 1], top[i - 1], top[i], shaft[i]], fill_col);
                    dl.convex_poly(&[shaft[i - 1], bottom[i - 1], bottom[i], shaft[i]], shade);
                }
                dl.polyline(&top, 0.9, edge_col);
                dl.polyline(&shaft, 0.75, [255, 255, 255, edge_a / 2]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lightning_and_wings_have_bounded_finite_geometry() {
        let mut dl = DrawList::new();
        dl.begin(800.0, 600.0);
        let color = [155, 120, 255, 240];
        for end in [Vec2 { x: 740.0, y: 50.0 }, Vec2 { x: 50.0, y: 550.0 }] {
            dl.begin(800.0, 600.0);
            lightning(&mut dl, Vec2 { x: 50.0, y: 50.0 }, end, 42, color, 1.5);
            // 32 segments, five layers, four six-segment forks and two flares.
            assert!((1..=1416).contains(&dl.vertices().len()));
            assert!(dl
                .vertices()
                .iter()
                .all(|v| v.x.is_finite() && v.y.is_finite()));
            // Either side of the centreline is valid. Ignore the glow's half-width.
            assert!(dl.vertices().iter().any(|v| {
                // DrawList stores normalized device coordinates.
                let transverse = if end.x == 50.0 {
                    (v.x + 1.0) * 400.0
                } else {
                    (1.0 - v.y) * 300.0
                };
                (transverse - 50.0).abs() > 15.0
            }));
        }
        dl.begin(800.0, 600.0);
        let matrix = [
            0.0, 0.02, 0.0, 0.0, 0.0, 0.0, 0.02, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        draw_angel_wings(
            &mut dl,
            &matrix,
            (800.0, 600.0),
            Vec3::new(0.0, 0.0, 0.0),
            0.0,
            1.0,
            color,
            false,
            1.0,
        );
        assert!((1..=6912).contains(&dl.vertices().len()));
        assert!(dl
            .vertices()
            .iter()
            .all(|v| v.x.is_finite() && v.y.is_finite()));
        assert!(dl.vertices().iter().any(|v| v.x < -0.75));
        assert!(dl.vertices().iter().any(|v| v.x > 0.75));
    }

    #[test]
    fn impact_expires_and_rejects_invalid_coordinates() {
        let mut dl = DrawList::new();
        dl.begin(800.0, 600.0);
        let matrix = [
            0.002, 0.0, 0.0, 0.0, 0.0, 0.002, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        for age in [f32::NAN, -1.0, IMPACT_LIFETIME, 2.0] {
            draw_impact(
                &mut dl,
                &matrix,
                (800.0, 600.0),
                Vec3::new(0.0, 0.0, 0.0),
                age,
            );
        }
        draw_impact(
            &mut dl,
            &matrix,
            (800.0, 600.0),
            Vec3::new(f32::NAN, 0.0, 0.0),
            0.01,
        );
        assert!(dl.vertices().is_empty());
        draw_impact(
            &mut dl,
            &matrix,
            (800.0, 600.0),
            Vec3::new(0.0, 0.0, 0.0),
            0.01,
        );
        assert!(!dl.vertices().is_empty());
        assert!(dl
            .vertices()
            .iter()
            .all(|v| v.x.is_finite() && v.y.is_finite()));
    }

    #[test]
    fn screen_clipping_keeps_crossing_segments_and_rejects_invisible_ones() {
        let (a, b) = clip_screen(
            Vec2::new(-100.0, 50.0),
            Vec2::new(200.0, 50.0),
            100.0,
            100.0,
        )
        .unwrap();
        assert_eq!((a.x, b.x), (0.0, 100.0));
        assert!(clip_screen(
            Vec2::new(-10.0, -20.0),
            Vec2::new(-10.0, 10.0),
            100.0,
            100.0
        )
        .is_none());
    }
    #[test]
    fn heart_budget_is_respected_and_emitted_vertices_are_finite() {
        let mut dl = DrawList::new();
        dl.begin(800.0, 600.0);
        let matrix = [
            0.002, 0.0, 0.0, 0.0, 0.0, 0.002, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let mut budget = 2;
        draw_trace(
            &mut dl,
            &matrix,
            (800.0, 600.0),
            Vec3::new(-300.0, 0.0, 0.0),
            Vec3::new(300.0, 0.0, 0.0),
            1,
            [224, 104, 154, 0],
            1.5,
            &mut budget,
        );
        assert!(dl.vertices().is_empty());
        assert_eq!(budget, 2);
        draw_trace(
            &mut dl,
            &matrix,
            (800.0, 600.0),
            Vec3::new(-300.0, 0.0, 0.0),
            Vec3::new(300.0, 0.0, 0.0),
            1,
            [224, 104, 154, 255],
            1.5,
            &mut budget,
        );
        assert_eq!(budget, 0);
        assert!(dl
            .vertices()
            .iter()
            .all(|v| v.x.is_finite() && v.y.is_finite()));
    }
}
