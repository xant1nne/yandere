// Config: pitch within [-89,89], backward=180, manual left/right=+90/-90 degrees.
// Command-only angles; MutationGuard and the global allow-writes flag are required.
use yandere_config::settings::AntiAimSettings;
use yandere_core::{
    math::{angle_to, QAngle},
    pawn::Pawn,
    state::GameState,
    usercmd::{UserCmd, IN_ATTACK, IN_RELOAD, IN_USE},
};
const IN_ATTACK2: u64 = 1 << 11;
const PITCH_LIMIT: f32 = 89.0;
pub fn angles(
    config: &AntiAimSettings,
    view: QAngle,
    at_target: Option<f32>,
    left: bool,
    right: bool,
) -> Option<QAngle> {
    if !view.yaw.is_finite() {
        return None;
    }
    let pitch = match config.pitch {
        0 => 0.0,
        1 => PITCH_LIMIT,
        2 => -PITCH_LIMIT,
        3 => config.custom_pitch,
        _ => return None,
    };
    if !pitch.is_finite() {
        return None;
    }
    let yaw = match (left, right) {
        (true, false) => view.yaw + 90.0,
        (false, true) => view.yaw - 90.0,
        _ => {
            if config.yaw_mode == 1 {
                at_target.unwrap_or(view.yaw) + 180.0
            } else {
                view.yaw + 180.0
            }
        }
    };
    if !yaw.is_finite() {
        return None;
    }
    Some(QAngle::new(pitch.clamp(-PITCH_LIMIT, PITCH_LIMIT), yaw, 0.0).normalized())
}
pub fn apply(cmd: UserCmd, state: &GameState) {
    if let Some(aim) = desired(cmd, state, false) {
        crate::misc::camera::request_silent_view();
        cmd.set_base_view_angles(aim);
    }
}
pub(crate) fn desired(
    cmd: UserCmd,
    state: &GameState,
    allow_primary_attack: bool,
) -> Option<QAngle> {
    let Some(settings) = state.try_settings() else {
        return None;
    };
    let cfg = settings.combat.antiaim.clone();
    let allowed = settings.misc.allow_writes;
    drop(settings);
    if !allowed
        || !cfg.enabled
        || !crate::misc::camera::silent_view_available()
        || !yandere_core::mutation::is_allowed()
        || yandere_render::menu::is_menu_open()
        || !crate::movement::game_has_input_focus()
        || cmd.buttons() & (IN_ATTACK2 | IN_USE | IN_RELOAD) != 0
        || (!allow_primary_attack && cmd.buttons() & IN_ATTACK != 0)
    {
        return None;
    }
    let Some(pawn) = (unsafe { Pawn::local() }) else {
        return None;
    };
    if !pawn.alive() || matches!(pawn.move_type(), None | Some(7 | 8 | 9)) {
        return None;
    }
    let view = unsafe {
        yandere_core::modules::csgo_input()
            .and_then(|input| {
                yandere_core::memory::read::<[f32; 3]>(
                    input + yandere_config::offsets::CSGO_INPUT_LIVE_VIEW_ANGLES,
                )
            })
            .filter(|raw| raw.iter().all(|v| v.is_finite()))
            .map(|raw| QAngle::new(raw[0], raw[1], raw[2]))
    }
    .or_else(super::local_view_angles);
    let Some(view) = view else {
        return None;
    };
    let snapshot = state.snapshot();
    if !snapshot.valid {
        return None;
    }
    let target_yaw = if cfg.yaw_mode == 1 {
        snapshot
            .players
            .iter()
            .filter(|p| p.alive && p.enemy)
            .min_by(|a, b| {
                a.origin
                    .distance_to(snapshot.local_origin)
                    .total_cmp(&b.origin.distance_to(snapshot.local_origin))
            })
            .map(|p| angle_to(snapshot.local_origin, p.origin).yaw)
    } else {
        None
    };
    let held = |key: u16| key != 0 && key <= 0xff && yandere_core::input::key_down(key);
    angles(
        &cfg,
        view,
        target_yaw,
        held(cfg.left_key),
        held(cfg.right_key),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn modes_and_manual_precedence() {
        let mut cfg = AntiAimSettings::default();
        cfg.pitch = 2;
        let view = QAngle::new(0.0, 10.0, 0.0);
        let a = angles(&cfg, view, None, false, false).unwrap();
        assert_eq!(a.pitch, -89.0);
        assert_eq!(a.yaw, -170.0);
        assert_eq!(angles(&cfg, view, None, true, false).unwrap().yaw, 100.0);
        cfg.yaw_mode = 1;
        assert_eq!(
            angles(&cfg, view, Some(90.0), false, false).unwrap().yaw,
            -90.0
        );
        cfg.pitch = 3;
        cfg.custom_pitch = f32::NAN;
        assert!(angles(&cfg, view, None, false, false).is_none());
    }
}
