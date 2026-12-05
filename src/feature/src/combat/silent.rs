// Config: visible angular correction uses synthetic relative mouse pixels.
use yandere_core::math::{angle_diff, QAngle};
const MAX_MOUSE_DELTA: f64 = 2048.0;
const MIN_AXIS_SCALE: f64 = 1e-6;

fn pixels(
    current: QAngle,
    target: QAngle,
    sensitivity: f64,
    yaw: f64,
    pitch: f64,
) -> Option<(f32, f32)> {
    if ![current.pitch, current.yaw, target.pitch, target.yaw]
        .iter()
        .all(|v| v.is_finite())
        || ![sensitivity, yaw, pitch].iter().all(|v| v.is_finite())
        || sensitivity <= 0.0
        || yaw.abs() < MIN_AXIS_SCALE
        || pitch.abs() < MIN_AXIS_SCALE
    {
        return None;
    }
    Some((
        (-angle_diff(target.yaw, current.yaw) as f64 / (sensitivity * yaw))
            .clamp(-MAX_MOUSE_DELTA, MAX_MOUSE_DELTA) as f32,
        (angle_diff(target.pitch, current.pitch) as f64 / (sensitivity * pitch))
            .clamp(-MAX_MOUSE_DELTA, MAX_MOUSE_DELTA) as f32,
    ))
}

/// Visible aim only. Silent aim writes the command through UserCmd instead.
pub fn apply_angles(target: QAngle) -> bool {
    if !yandere_core::mutation::is_allowed()
        || yandere_core::modules::build_supported() != Some(true)
    {
        return false;
    }
    let Some(current) = super::local_view_angles() else {
        return false;
    };
    let (Some(sensitivity), Some(yaw), Some(pitch)) = (
        crate::cvar::read_command_number("sensitivity"),
        crate::cvar::read_command_number("m_yaw"),
        crate::cvar::read_command_number("m_pitch"),
    ) else {
        return false;
    };
    let Some((dx, dy)) = pixels(current, target, sensitivity, yaw, pitch) else {
        return false;
    };
    yandere_core::input::try_send_mouse_delta(dx, dy).is_some()
}

/// A relative correction already calculated in the physical mouse frame.
/// Do not subtract a second independently sampled camera/AA angle here.
pub fn apply_delta(pitch_delta: f32, yaw_delta: f32) -> Option<(i32, i32)> {
    if !yandere_core::mutation::is_allowed()
        || yandere_core::modules::build_supported() != Some(true)
    {
        return None;
    }
    let (Some(sensitivity), Some(yaw), Some(pitch)) = (
        crate::cvar::read_command_number("sensitivity"),
        crate::cvar::read_command_number("m_yaw"),
        crate::cvar::read_command_number("m_pitch"),
    ) else {
        return None;
    };
    let (dx, dy) = pixels(
        QAngle::default(),
        QAngle::new(pitch_delta, yaw_delta, 0.0),
        sensitivity,
        yaw,
        pitch,
    )?;
    yandere_core::input::try_send_mouse_delta(dx, dy)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn visible_mouse_correction_wraps_yaw_and_rejects_missing_scale() {
        let (x, y) = pixels(
            QAngle::new(0.0, 179.0, 0.0),
            QAngle::new(2.0, -179.0, 0.0),
            2.0,
            0.02,
            0.02,
        )
        .unwrap();
        assert_eq!((x, y), (-50.0, 50.0));
        assert!(pixels(QAngle::default(), QAngle::default(), 0.0, 0.02, 0.02).is_none());
        assert!(pixels(QAngle::default(), QAngle::default(), 1.0, f64::NAN, 0.02).is_none());
    }
}
