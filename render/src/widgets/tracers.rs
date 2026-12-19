// Config: projected world-space tracers; no offsets or game writes.
use crate::{Color, DrawList};
use yandere_core::math::{w2s, Vec2, Vec3};

pub const STYLE_NAMES: [&str; 5] = ["Beam", "Yandere", "Laser", "Pulse", "Lightning"];
const BEAM_GLOW_WIDTH: f32 = 5.0;
const LIGHTNING_SEGMENTS: usize = 18;
const PULSE_SEGMENTS: usize = 12;
pub const HEARTS_PER_FRAME: usize = 32;
const HEARTS_PER_TRACE: usize = 8;
const HEART_SPACING: f32 = 100.0;
const HEART_RADIUS: f32 = 5.0;
const NEAR_W: f32 = 0.01;
pub const IMPACT_LIFETIME: f32 = 0.55;
pub const HITMARKER_LIFETIME: f32 = 0.36;
pub const HIT_EFFECT_LIFETIME: f32 = 0.18;
pub const FORTNITE_DMG_LIFETIME: f32 = 0.92;
const IMPACT_FLASH_SECONDS: f32 = 0.075;
const IMPACT_SPARKS: usize = 10;
const IMPACT_DUST_PUFFS: usize = 4;
const IMPACT_GRAVITY: f32 = 260.0;
const IMPACT_SPARK_SPEED: f32 = 75.0;
const IMPACT_TRAIL_SECONDS: f32 = 0.025;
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
    if !age.is_finite() || !(0.0..IMPACT_LIFETIME).contains(&age) || !finite(point) {
        return;
    }
    let fade = 1.0 - age / IMPACT_LIFETIME;
    // Position-derived seed keeps every burst stable between render frames.
    let seed = point.x.to_bits().wrapping_mul(31)
        ^ point.y.to_bits().rotate_left(11)
        ^ point.z.to_bits().rotate_left(19);
    for i in 0..IMPACT_SPARKS {
        let phase =
            (seed.wrapping_add(i as u32 * 7919) % 65536) as f32 * (std::f32::consts::TAU / 65536.0);
        let velocity = Vec3::new(
            phase.cos() * IMPACT_SPARK_SPEED,
            phase.sin() * IMPACT_SPARK_SPEED,
            IMPACT_SPARK_SPEED * (0.4 + i as f32 / IMPACT_SPARKS as f32),
        );
        let position = |t: f32| {
            point
                .add(velocity.scale(t))
                .sub(Vec3::new(0.0, 0.0, 0.5 * IMPACT_GRAVITY * t * t))
        };
        if let Some((a, b)) = project_segment(
            matrix,
            position((age - IMPACT_TRAIL_SECONDS).max(0.0)),
            position(age),
            viewport.0,
            viewport.1,
        ) {
            dl.line(
                a.x,
                a.y,
                b.x,
                b.y,
                1.0,
                [255, 190, 90, (255.0 * fade * fade) as u8],
            );
        }
    }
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
    for i in 0..IMPACT_DUST_PUFFS {
        let phase = i as f32 * std::f32::consts::TAU / IMPACT_DUST_PUFFS as f32;
        let p = point.add(Vec3::new(
            phase.cos() * age * 10.0,
            phase.sin() * age * 10.0,
            age * 14.0,
        ));
        sprite(
            dl,
            p,
            1.0 + age * 12.0,
            [150, 137, 119, (32.0 * fade) as u8],
        );
    }
    if age < IMPACT_FLASH_SECONDS {
        let flash = 1.0 - age / IMPACT_FLASH_SECONDS;
        sprite(dl, point, 7.0, [255, 180, 65, (65.0 * flash) as u8]);
        sprite(dl, point, 2.0, [255, 244, 210, (230.0 * flash) as u8]);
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
    if style == 3 || style == 4 {
        let count = if style == 4 {
            LIGHTNING_SEGMENTS
        } else {
            PULSE_SEGMENTS
        };
        let delta = end.sub(start);
        let horizontal = Vec3::new(-delta.y, delta.x, 0.0).normalized();
        let perpendicular = if horizontal.length_sqr() > 0.5 {
            horizontal
        } else {
            Vec3::new(1.0, 0.0, 0.0)
        };
        let seed = start.x.to_bits() ^ end.y.to_bits().rotate_left(13);
        let mut previous = start;
        for i in 1..=count {
            let t = i as f32 / count as f32;
            let next = if style == 4 {
                let noise = seed.wrapping_add(i as u32 * 7919).rotate_left(7);
                let offset =
                    ((noise % 1024) as f32 / 511.5 - 1.0) * (std::f32::consts::PI * t).sin() * 5.0;
                start.add(delta.scale(t)).add(perpendicular.scale(offset))
            } else {
                start.add(delta.scale(t))
            };
            if style == 4 || i % 2 == 1 {
                if let Some((p, q)) =
                    project_segment(matrix, previous, next, viewport.0, viewport.1)
                {
                    dl.line(p.x, p.y, q.x, q.y, thickness + BEAM_GLOW_WIDTH, glow);
                    dl.line(p.x, p.y, q.x, q.y, thickness, color);
                }
            }
            previous = next;
        }
        return;
    }
    let glow_width = if style == 2 { 1.5 } else { BEAM_GLOW_WIDTH };
    dl.line(a.x, a.y, b.x, b.y, thickness + glow_width, glow);
    glow[3] = color[3] / 3;
    dl.line(a.x, a.y, b.x, b.y, thickness + glow_width * 0.4, glow);
    dl.line(a.x, a.y, b.x, b.y, thickness, color);
    let core = [255, 248, 240, (u16::from(color[3]) * 3 / 4) as u8];
    if style != 1 {
        dl.line(a.x, a.y, b.x, b.y, (thickness * 0.35).max(0.5), core);
    }
    if style != 1 || *heart_budget == 0 {
        return;
    }
    let delta = end.sub(start);
    let length = delta.length();
    if !length.is_finite() || length < HEART_SPACING {
        return;
    }
    let count = ((length / HEART_SPACING) as usize).min(HEARTS_PER_TRACE);
    for i in 0..count {
        if *heart_budget == 0 {
            break;
        }
        let point = start.add(delta.scale((i + 1) as f32 / (count + 1) as f32));
        let Some(screen) = w2s(matrix, point, viewport.0, viewport.1) else {
            continue;
        };
        if ![screen.x, screen.y].iter().all(|v| v.is_finite())
            || screen.x < HEART_RADIUS
            || screen.y < HEART_RADIUS
            || screen.x > viewport.0 - HEART_RADIUS
            || screen.y > viewport.1 - HEART_RADIUS
        {
            continue;
        }
        let points = HEART.map(|(x, y)| (screen.x + x * HEART_RADIUS, screen.y + y * HEART_RADIUS));
        dl.polyline(&points, thickness.min(1.5), color);
        *heart_budget -= 1;
    }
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
        draw_impact(
            dl,
            matrix,
            viewport,
            point,
            age / lifetime * IMPACT_LIFETIME,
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

    if style == 1 {
        // 3D world-space projected cube box (half-extent 2.5u).
        let h = 2.5;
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
            (base_a as f32 * 0.22 * fade) as u8,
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
                dl.line(sa.x, sa.y, sb.x, sb.y, 1.15, line_col);
            }
        }
    } else {
        // 3D orthogonal world cross + center dot.
        let r = 4.2;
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
                dl.line(sa.x, sa.y, sb.x, sb.y, 1.35, line_col);
            }
        }
        if let Some(c) = w2s(matrix, point, viewport.0, viewport.1) {
            if c.x >= 0.0 && c.x <= viewport.0 && c.y >= 0.0 && c.y <= viewport.1 {
                dl.circle_filled(c.x, c.y, 2.2, [255, 255, 255, (235.0 * fade) as u8]);
            }
        }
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
        for i in 0..10 {
            let a = (i as f32 + (seed & 7) as f32 * 0.13) * std::f32::consts::TAU / 10.0;
            let cx = w * 0.5 + a.cos() * radius;
            let cy = h * 0.5 + a.sin() * radius;
            let points = HEART.map(|(x, y)| (cx + x * 5.5, cy + y * 5.5));
            dl.polyline(&points, 1.5, [238, 88, 150, (240.0 * fade) as u8]);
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
    if !finite(spine_pos) || !yaw_deg.is_finite() {
        return;
    }
    let scale = scale.clamp(0.5, 2.0);
    let yaw = yaw_deg.to_radians();
    let fwd = Vec3::new(yaw.cos(), yaw.sin(), 0.0);
    let right = Vec3::new(yaw.sin(), -yaw.cos(), 0.0);
    let up = Vec3::new(0.0, 0.0, 1.0);
    let anchor = spine_pos.sub(fwd.scale(2.8)).add(up.scale(3.0));

    let flap = (time_sec * 2.4).sin() * 0.14;
    let base_a = if color[3] == 0 { 210u8 } else { color[3] };

    // 3 layered feather tiers: (count, span_x, length, width, z_offset, pitch_bias, alpha_mul)
    let tiers: [(usize, f32, f32, f32, f32, f32, f32); 3] = [
        (6, 34.0, 25.0, 5.0, 9.0, 0.32, 0.86), // primary long upper feathers
        (5, 25.0, 19.0, 4.3, 2.0, -0.08, 0.78), // secondary mid feathers
        (4, 17.0, 13.5, 3.6, -4.5, -0.35, 0.70), // lower covert plumes
    ];

    for side in [-1.0f32, 1.0f32] {
        for (tier_idx, &(count, span_x, len, width, z_off, pitch_bias, alpha_mul)) in
            tiers.iter().enumerate()
        {
            for k in 0..count {
                let frac = k as f32 / (count.saturating_sub(1).max(1)) as f32;
                let root_out = (2.2 + frac * span_x * 0.36) * scale;
                let root_back = (0.5 + frac * 4.5 + flap * 5.0 * frac) * scale;
                let root_z = (z_off + (1.0 - frac) * 6.0 + flap * 6.5 * frac) * scale;

                let root = anchor
                    .add(right.scale(side * root_out))
                    .sub(fwd.scale(root_back))
                    .add(up.scale(root_z));

                // Feather direction fans outward, slightly backward, and arcs from upward to downward.
                let out_dir = 0.78 + frac * 0.28;
                let back_dir = 0.35 + frac * 0.25 + flap * 0.45;
                let up_dir = pitch_bias + (0.45 - frac * 0.95) + flap * 0.35;
                let dir_raw = right
                    .scale(side * out_dir)
                    .sub(fwd.scale(back_dir))
                    .add(up.scale(up_dir));
                let dir_len = dir_raw.length_sqr().sqrt().max(1e-4);
                let dir = dir_raw.scale(1.0 / dir_len);

                let f_len = len * (0.78 + 0.32 * (1.0 - (frac - 0.35).abs())) * scale;
                let f_wid = width * scale;

                let tip = root.add(dir.scale(f_len));
                // Tangent perpendicular to feather axis for plume width.
                let perp = Vec3::new(-dir.y, dir.x, 0.35);
                let perp_len = perp.length_sqr().sqrt().max(1e-4);
                let perp = perp.scale(f_wid / perp_len);

                // A rounded, tapered plume replaces the old four-point diamond.
                // Width peaks below the midpoint and closes smoothly at the tip.
                const PLUME_POINTS: usize = 12;
                let mut poly = [(0.0, 0.0); PLUME_POINTS];
                let mut projected = true;
                for (index, point) in poly.iter_mut().enumerate() {
                    let (t, side) = if index < PLUME_POINTS / 2 {
                        (index as f32 / (PLUME_POINTS / 2) as f32, 1.0)
                    } else {
                        (
                            (PLUME_POINTS - index) as f32 / (PLUME_POINTS / 2) as f32,
                            -1.0,
                        )
                    };
                    let width = (std::f32::consts::PI * t).sin() * (1.0 - t * 0.45);
                    let world = root.add(dir.scale(f_len * t)).add(perp.scale(side * width));
                    if let Some(screen) = w2s(matrix, world, viewport.0, viewport.1)
                        .filter(|p| p.x.is_finite() && p.y.is_finite())
                    {
                        *point = (screen.x, screen.y);
                    } else {
                        projected = false;
                        break;
                    }
                }
                let (Some(a), Some(c)) = (
                    w2s(matrix, root, viewport.0, viewport.1),
                    w2s(matrix, tip, viewport.0, viewport.1),
                ) else {
                    continue;
                };
                if !projected || ![a.x, a.y, c.x, c.y].iter().all(|v| v.is_finite()) {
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

                dl.convex_poly(&poly, fill_col);
                // Restrained contour and a fine luminous quill.
                dl.polyline(&poly, 0.65, edge_col);
                dl.line(
                    a.x,
                    a.y,
                    c.x,
                    c.y,
                    0.75,
                    [255, 255, 255, (edge_a as f32 * 0.48) as u8],
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
