// Config block: null; чистый выбор цели по FOV/дистанции/HP.
use yandere_core::math::{QAngle, Vec3};
use yandere_core::state::PlayerSnapshot;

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

#[cfg(test)]
mod point_fov_tests {
    use super::*;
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
