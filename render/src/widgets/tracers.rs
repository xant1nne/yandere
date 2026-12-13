// Config: projected world-space tracers; no offsets or game writes.
use crate::{Color, DrawList};
use yandere_core::math::{w2s, Vec2, Vec3};

pub const STYLE_NAMES: [&str; 2] = ["Line", "Yandere"];
pub const HEARTS_PER_FRAME: usize = 32;
const HEARTS_PER_TRACE: usize = 8;
const HEART_SPACING: f32 = 100.0;
const HEART_RADIUS: f32 = 5.0;
const NEAR_W: f32 = 0.01;
pub const IMPACT_LIFETIME: f32 = 0.55;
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
    if style == 1 {
        let mut glow = color;
        glow[3] /= 5;
        dl.line(a.x, a.y, b.x, b.y, thickness + 3.0, glow);
    } else {
        // Line: a dark outline keeps the tracer readable over bright surfaces
        // (otherwise a thin light-coloured line vanishes against the sky).
        dl.line(a.x, a.y, b.x, b.y, thickness + 2.0, [0, 0, 0, color[3]]);
    }
    dl.line(a.x, a.y, b.x, b.y, thickness, color);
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
