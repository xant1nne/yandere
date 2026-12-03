// Config block: POINT_GRID, MIN_SCALE, MAX_SCALE — все tunables именованные.
use yandere_core::math::Vec3;

pub const POINT_GRID: i32 = 3;
pub const MIN_SCALE: f32 = 0.15;
pub const MAX_SCALE: f32 = 1.0;
pub const POINT_RADIUS: f32 = 6.0;

pub fn build(center: Vec3, radius: f32, pointscale: f32) -> Vec<Vec3> {
    if !super::math::finite(center)
        || !radius.is_finite()
        || radius < 0.0
        || !pointscale.is_finite()
    {
        return Vec::new();
    }
    if pointscale <= 0.0 || radius == 0.0 {
        return vec![center];
    }
    let scale = pointscale.clamp(MIN_SCALE, MAX_SCALE);
    let step = radius * scale / POINT_GRID as f32;
    let half = (POINT_GRID - 1) as f32 * 0.5;
    let mut out = Vec::with_capacity((POINT_GRID * POINT_GRID) as usize);
    out.push(center);
    for x in 0..POINT_GRID {
        for z in 0..POINT_GRID {
            if x == POINT_GRID / 2 && z == POINT_GRID / 2 {
                continue;
            }
            out.push(Vec3::new(
                center.x + (x as f32 - half) * step,
                center.y,
                center.z + (z as f32 - half) * step,
            ));
        }
    }
    out
}

pub fn dynamic_scale(distance: f32, base: f32) -> f32 {
    let d = distance.max(1.0);
    (base * (512.0 / d)).clamp(MIN_SCALE, MAX_SCALE)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_scale_is_exact_center_and_enabled_grid_starts_at_center() {
        let center = Vec3::new(1.0, 2.0, 3.0);
        assert_eq!(build(center, 6.0, 0.0), vec![center]);
        let points = build(center, 6.0, 1.0);
        assert_eq!(points.len(), 9);
        assert_eq!(points[0], center);
        assert!(build(center, 6.0, f32::NAN).is_empty());
    }
}
