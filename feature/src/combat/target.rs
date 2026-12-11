// Config block: null; чистый выбор цели по FOV/дистанции/HP.
use yandere_core::math::{w2s, QAngle, Vec2, Vec3};
use yandere_core::state::PlayerSnapshot;

pub(crate) fn is_enemy(player: &PlayerSnapshot, local: usize, teammates_are_enemies: bool) -> bool {
    player.alive
        && player.address != 0
        && player.address != local
        && (2..=3).contains(&player.team)
        && (player.enemy || teammates_are_enemies)
}

#[inline]
pub fn score(player: &PlayerSnapshot, local: Vec3) -> f32 {
    let dist = player.origin.distance_to(local);
    let hp_bonus = (100 - player.health.min(100)) as f32 * 0.1;
    let spotted_bonus = if player.spotted { 20.0 } else { 0.0 };
    1000.0 - dist + hp_bonus + spotted_bonus
}

/// FOV is evaluated at an actual candidate point, never the pawn's feet.
pub fn within_fov(eye: Vec3, view: QAngle, point: Vec3, max_fov: f32) -> bool {
    if !super::math::finite(eye)
        || !super::math::finite(point)
        || !view.pitch.is_finite()
        || !view.yaw.is_finite()
        || !max_fov.is_finite()
        || max_fov < 0.0
    {
        return false;
    }
    let delta = point.sub(eye);
    if delta.length_sqr() < 1e-8 {
        return false;
    }
    view.forward()
        .dot(delta.normalized())
        .clamp(-1.0, 1.0)
        .acos()
        .to_degrees()
        <= max_fov.min(180.0)
}

#[derive(Clone, Copy)]
pub(crate) struct HitboxZone {
    pub center: Vec2,
    pub radius: f32,
}

impl HitboxZone {
    /// A dimensionless distance shared by acquisition and on-screen geometry.
    pub fn capture_distance(self, width: f32, height: f32) -> Option<f32> {
        self.capture_from(Vec2::new(width * 0.5, height * 0.5))
    }
    pub fn capture_from(self, crosshair: Vec2) -> Option<f32> {
        let distance = (self.center.x - crosshair.x).hypot(self.center.y - crosshair.y);
        (distance.is_finite() && distance <= self.radius).then_some(distance / self.radius)
    }
}

pub(crate) fn hitbox_zone(
    matrix: &[f32; 16],
    point: Vec3,
    width: f32,
    height: f32,
    radius: f32,
) -> Option<HitboxZone> {
    if !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
        || !radius.is_finite()
        || radius <= 0.0
        || !super::math::finite(point)
        || matrix.iter().any(|value| !value.is_finite())
    {
        return None;
    }
    let center = w2s(matrix, point, width, height)?;
    if !center.x.is_finite() || !center.y.is_finite() {
        return None;
    }
    Some(HitboxZone {
        center,
        radius: radius.clamp(1.0, 240.0),
    })
}

/// Screen-space zone for a world-space sphere of `world_radius` centred at
/// `point`. The live view-matrix focal scale over the point depth keeps far
/// targets small instead of a fixed pixel radius that dwarfs a distant hitbox.
pub(crate) fn projected_zone(
    matrix: &[f32; 16],
    point: Vec3,
    width: f32,
    height: f32,
    world_radius: f32,
) -> Option<HitboxZone> {
    if !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
        || !world_radius.is_finite()
        || world_radius <= 0.0
        || !super::math::finite(point)
        || matrix.iter().any(|value| !value.is_finite())
    {
        return None;
    }
    let depth = matrix[12] * point.x + matrix[13] * point.y + matrix[14] * point.z + matrix[15];
    if !depth.is_finite() || depth <= 0.0 {
        return None;
    }
    let focal = (matrix[4] * matrix[4] + matrix[5] * matrix[5] + matrix[6] * matrix[6]).sqrt();
    if !focal.is_finite() || focal <= 0.0 {
        return None;
    }
    let center = w2s(matrix, point, width, height)?;
    let radius = (focal * world_radius / depth * (height * 0.5)).clamp(1.0, 240.0);
    if !radius.is_finite() || radius <= 0.0 || !center.x.is_finite() || !center.y.is_finite() {
        return None;
    }
    Some(HitboxZone { center, radius })
}

#[cfg(test)]
mod point_fov_tests {
    use super::*;
    #[test]
    fn hitbox_zones_follow_the_target_and_apply_distinct_screen_radii() {
        let identity = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let point = Vec3::new(0.08, 0.0, 0.0);
        let body = hitbox_zone(&identity, point, 1000.0, 1000.0, 60.0).unwrap();
        let head = hitbox_zone(&identity, point, 1000.0, 1000.0, 30.0).unwrap();
        assert!((body.center.x - 540.0).abs() < 0.001);
        assert!(body.capture_distance(1000.0, 1000.0).is_some());
        assert!(head.capture_distance(1000.0, 1000.0).is_none());
        let moved = hitbox_zone(&identity, Vec3::new(0.2, 0.0, 0.0), 1000.0, 1000.0, 60.0).unwrap();
        assert!(moved.center.x > body.center.x);
        assert!(moved.capture_distance(1000.0, 1000.0).is_none());
        let diagonal =
            hitbox_zone(&identity, Vec3::new(0.08, 0.08, 0.0), 1000.0, 1000.0, 50.0).unwrap();
        assert!(diagonal.capture_distance(1000.0, 1000.0).is_none());
        let boundary = HitboxZone {
            center: Vec2::new(550.0, 500.0),
            radius: 50.0,
        };
        assert_eq!(boundary.capture_distance(1000.0, 1000.0), Some(1.0));
        let mut behind = identity;
        behind[15] = -1.0;
        assert!(hitbox_zone(&behind, point, 1000.0, 1000.0, 60.0).is_none());
        for radius in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(hitbox_zone(&identity, point, 1000.0, 1000.0, radius).is_none());
        }
        assert!(hitbox_zone(&identity, point, 0.0, 1000.0, 60.0).is_none());
    }
    #[test]
    fn projected_zone_shrinks_with_depth_and_rejects_behind() {
        let identity = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let near = projected_zone(&identity, Vec3::new(0.0, 0.0, 0.0), 1000.0, 1000.0, 0.1)
            .expect("near zone");
        assert!((near.radius - 50.0).abs() < 0.001);
        let mut deep = identity;
        deep[14] = 2.0;
        let far =
            projected_zone(&deep, Vec3::new(0.0, 0.0, 1.0), 1000.0, 1000.0, 0.1).expect("far zone");
        assert!(far.radius < near.radius);
        assert!(projected_zone(&deep, Vec3::new(0.0, 0.0, 1.0), 1000.0, 1000.0, 0.0).is_none());
        let mut behind = identity;
        behind[15] = -1.0;
        assert!(projected_zone(&behind, Vec3::new(0.0, 0.0, 0.0), 1000.0, 1000.0, 0.1).is_none());
    }
    #[test]
    fn free_for_all_allows_same_team_but_never_local_dead_or_spectator() {
        let mut player = PlayerSnapshot {
            address: 0x2000,
            team: 2,
            alive: true,
            ..Default::default()
        };
        assert!(!is_enemy(&player, 0x1000, false));
        assert!(is_enemy(&player, 0x1000, true));
        assert!(!is_enemy(&player, 0x2000, true));
        player.enemy = true;
        assert!(is_enemy(&player, 0x1000, false));
        player.alive = false;
        assert!(!is_enemy(&player, 0x1000, true));
        player.alive = true;
        player.team = 1;
        assert!(!is_enemy(&player, 0x1000, true));
    }
    #[test]
    fn fov_uses_candidate_point_instead_of_feet_and_rejects_diagonal_outside_cone() {
        let eye = Vec3::new(0.0, 0.0, 64.0);
        assert!(within_fov(
            eye,
            QAngle::default(),
            Vec3::new(100.0, 0.0, 64.0),
            4.0
        ));
        assert!(!within_fov(
            eye,
            QAngle::default(),
            Vec3::new(100.0, 0.0, 0.0),
            4.0
        ));
        assert!(!within_fov(
            Vec3::default(),
            QAngle::default(),
            QAngle::new(4.0, 4.0, 0.0).forward().scale(100.0),
            4.0
        ));
    }
}
