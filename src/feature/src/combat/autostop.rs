// Snappy counter-strafe autostop for Rage (ground + air) and Legit (ground).
// Brakes against horizontal velocity into the accurate speed window rather than
// dragging through a slow full stop to zero.
use yandere_core::math::Vec3;
use yandere_core::pawn::Pawn;
use yandere_core::usercmd::{
    UserCmd, FL_ONGROUND, IN_BACK, IN_FORWARD, IN_MOVELEFT, IN_MOVERIGHT,
};

const ACCURATE_GROUND_SPEED: f32 = 75.0;
const AIR_MIN_SPEED: f32 = 20.0;
const BRAKE_RAMP: f32 = 45.0;
const BUTTON_DEADZONE: f32 = 0.15;

const MOVETYPE_NOCLIP: u8 = 7;
const MOVETYPE_OBSERVER: u8 = 8;
const MOVETYPE_LADDER: u8 = 9;

/// Computes `(forward_move, left_move)` in `[-1.0, 1.0]` to counter-strafe `velocity`
/// relative to `yaw_deg`. Returns `None` if no braking is needed.
pub fn compute_brake(velocity: Vec3, yaw_deg: f32, on_ground: bool) -> Option<(f32, f32)> {
    if !velocity.x.is_finite() || !velocity.y.is_finite() || !yaw_deg.is_finite() {
        return None;
    }
    let speed = velocity.x.hypot(velocity.y);
    if on_ground {
        if speed <= ACCURATE_GROUND_SPEED {
            return None;
        }
        let scale = ((speed - ACCURATE_GROUND_SPEED) / BRAKE_RAMP).clamp(0.35, 1.0);
        Some(counter_vector(velocity.x, velocity.y, speed, yaw_deg, scale))
    } else {
        if speed <= AIR_MIN_SPEED {
            return None;
        }
        let scale = ((speed - AIR_MIN_SPEED) / BRAKE_RAMP).clamp(0.4, 1.0);
        Some(counter_vector(velocity.x, velocity.y, speed, yaw_deg, scale))
    }
}

fn counter_vector(vx: f32, vy: f32, speed: f32, yaw_deg: f32, scale: f32) -> (f32, f32) {
    let rad = yaw_deg.to_radians();
    let (sin_y, cos_y) = rad.sin_cos();
    let v_fwd = vx * cos_y + vy * sin_y;
    let v_left = -vx * sin_y + vy * cos_y;
    let fwd = (-v_fwd / speed) * scale;
    let left = (-v_left / speed) * scale;
    (fwd.clamp(-1.0, 1.0), left.clamp(-1.0, 1.0))
}

/// Applies counter-strafe autostop to `cmd`.
/// `allow_ground` enables ground braking; `allow_air` enables mid-air horizontal braking.
pub fn apply(cmd: UserCmd, allow_ground: bool, allow_air: bool) -> bool {
    if !allow_ground && !allow_air {
        return false;
    }
    let Some(pawn) = (unsafe { Pawn::local() }) else {
        return false;
    };
    if !pawn.alive() {
        return false;
    }
    if matches!(
        pawn.move_type(),
        Some(MOVETYPE_LADDER | MOVETYPE_NOCLIP | MOVETYPE_OBSERVER)
    ) {
        return false;
    }
    let flags = pawn.flags().unwrap_or(0);
    let on_ground = flags & FL_ONGROUND != 0;
    if (on_ground && !allow_ground) || (!on_ground && !allow_air) {
        return false;
    }
    let Some(velocity) = pawn.abs_velocity() else {
        return false;
    };
    let Some(angles) = super::local_view_angles().or_else(|| cmd.view_angles()) else {
        return false;
    };
    let Some((fwd, left)) = compute_brake(velocity, angles.yaw, on_ground) else {
        return false;
    };

    cmd.set_forward_move(fwd);
    cmd.set_side_move(left);

    let movement_buttons = IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT;
    cmd.clear_button_events(movement_buttons);
    cmd.set_button(IN_FORWARD, fwd > BUTTON_DEADZONE);
    cmd.set_button(IN_BACK, fwd < -BUTTON_DEADZONE);
    cmd.set_button(IN_MOVELEFT, left > BUTTON_DEADZONE);
    cmd.set_button(IN_MOVERIGHT, left < -BUTTON_DEADZONE);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ground_brake_opposes_velocity_and_stops_at_accurate_window() {
        // Running straight forward (+X) at yaw 0 -> full back brake (-1, 0).
        let (fwd, left) = compute_brake(Vec3::new(250.0, 0.0, 0.0), 0.0, true).unwrap();
        assert!((fwd - (-1.0)).abs() < 1e-4);
        assert!(left.abs() < 1e-4);

        // Strafing left (+Y) at yaw 0 -> full right brake (0, -1).
        let (fwd, left) = compute_brake(Vec3::new(0.0, 250.0, 0.0), 0.0, true).unwrap();
        assert!(fwd.abs() < 1e-4);
        assert!((left - (-1.0)).abs() < 1e-4);

        // Already inside accurate speed window -> no brake, do not freeze player.
        assert!(compute_brake(Vec3::new(60.0, 0.0, 0.0), 0.0, true).is_none());
    }

    #[test]
    fn air_brake_opposes_horizontal_drift_and_skips_tiny_speed() {
        assert!(compute_brake(Vec3::new(10.0, 5.0, -200.0), 0.0, false).is_none());
        let (fwd, left) = compute_brake(Vec3::new(180.0, 180.0, -150.0), 0.0, false).unwrap();
        assert!(fwd < -0.6 && left < -0.6);
    }
}
