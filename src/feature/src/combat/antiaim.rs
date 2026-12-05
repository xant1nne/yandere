// Config: wallbang-main XY intent correction; preserve subtick movement input.
// Pitch within [-89,89], backward=view-180, manual left/right=-90/+90.
// Command-only angles; MutationGuard and allow-writes are required.
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use yandere_config::settings::AntiAimSettings;
use yandere_core::{
    math::{angle_to, QAngle},
    pawn::Pawn,
    state::GameState,
    usercmd::{UserCmd, FL_ONGROUND, IN_ATTACK, IN_USE},
};

const IN_ATTACK2: u64 = 1 << 11;
const PITCH_LIMIT: f32 = 89.0;
const MAX_YAW_STEP_DEG: f32 = 35.0;
static POSES: AtomicU64 = AtomicU64::new(0);
static LAST_YAW: Mutex<Option<f32>> = Mutex::new(None);

fn smooth_yaw(target_yaw: f32) -> f32 {
    if !target_yaw.is_finite() {
        return target_yaw;
    }
    let mut last = LAST_YAW.lock();
    let next = match *last {
        Some(prev) if prev.is_finite() => {
            let mut delta = (target_yaw - prev) % 360.0;
            if delta > 180.0 {
                delta -= 360.0;
            } else if delta < -180.0 {
                delta += 360.0;
            }
            if delta.abs() <= MAX_YAW_STEP_DEG {
                target_yaw
            } else {
                prev + delta.clamp(-MAX_YAW_STEP_DEG, MAX_YAW_STEP_DEG)
            }
        }
        _ => target_yaw,
    };
    let normalized = QAngle::new(0.0, next, 0.0).normalized().yaw;
    *last = Some(normalized);
    normalized
}

pub fn diagnostics() -> String {
    format!("aa poses={}", POSES.swap(0, Ordering::Relaxed))
}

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
        0 => view.pitch.clamp(-PITCH_LIMIT, PITCH_LIMIT),
        1 => PITCH_LIMIT,
        2 => -PITCH_LIMIT,
        3 => config.custom_pitch,
        _ => return None,
    };
    if !pitch.is_finite() {
        return None;
    }
    let base_yaw = if config.yaw_mode == 1 {
        at_target.unwrap_or(view.yaw) - 180.0
    } else {
        view.yaw - 180.0
    };
    let yaw = match (left, right) {
        (true, false) => base_yaw - 90.0,
        (false, true) => base_yaw + 90.0,
        _ => base_yaw,
    };
    if !yaw.is_finite() {
        return None;
    }
    Some(QAngle::new(pitch.clamp(-PITCH_LIMIT, PITCH_LIMIT), yaw, 0.0).normalized())
}

/// Wallbang-main 1:1 XY-plane intent projection for Source 2 `(forwardmove, leftmove)`.
fn project_movement(
    forward_move: f32,
    side_move: f32,
    old_yaw: f32,
    new_yaw: f32,
) -> Option<(f32, f32)> {
    if ![forward_move, side_move, old_yaw, new_yaw]
        .iter()
        .all(|v| v.is_finite())
        || (forward_move == 0.0 && side_move == 0.0)
    {
        return None;
    }
    let (os, oc) = old_yaw.to_radians().sin_cos();
    let (ns, nc) = new_yaw.to_radians().sin_cos();
    // Source 2 basis in XY: forward = (cos, sin), left = (-sin, cos) where leftmove > 0 is left.
    let intent_x = oc * forward_move - os * side_move;
    let intent_y = os * forward_move + oc * side_move;
    let intent_len = intent_x.hypot(intent_y);
    if !intent_len.is_finite() || intent_len <= f32::EPSILON {
        return None;
    }
    let dir_x = intent_x / intent_len;
    let dir_y = intent_y / intent_len;
    let corrected_forward = ((nc * dir_x + ns * dir_y) * intent_len).clamp(-1.0, 1.0);
    let corrected_side = ((-ns * dir_x + nc * dir_y) * intent_len).clamp(-1.0, 1.0);
    Some((corrected_forward, corrected_side))
}

fn correct_movement(cmd: UserCmd, old_angles: QAngle, modified_angles: QAngle, on_ground: bool) {
    let Some((forward, side)) = project_movement(
        cmd.forward_move(),
        cmd.side_move(),
        old_angles.yaw,
        modified_angles.yaw,
    ) else {
        return;
    };
    let _ = cmd.set_forward_move(forward);
    let _ = cmd.set_side_move(side);
    if on_ground {
        let _ = cmd.sync_movement_held_buttons();
    }
}

pub fn apply(cmd: UserCmd, state: &GameState) {
    apply_with_tick(cmd, state, None);
}

pub fn apply_with_tick(
    cmd: UserCmd,
    state: &GameState,
    before: Option<crate::movement::MovementTick>,
) {
    let Some((old_angles, aim, mut on_ground)) = desired_with_context(cmd, state, false) else {
        *LAST_YAW.lock() = None;
        return;
    };
    if let Some(pawn) = unsafe { Pawn::local() } {
        on_ground = before
            .and_then(|t| t.grounded_for(pawn.address))
            .unwrap_or(on_ground);
    }
    crate::misc::camera::request_silent_view();
    // A rebuilt command may already be corrected into its AA frame. Project
    // from its actual current frame so reapplying AA cannot rotate input twice.
    let movement_angles = cmd.view_angles().unwrap_or(old_angles);
    // Preserve pitch without redundant rewrites when the command already carries
    // the target AA pitch (e.g. steady down pose while hide_shots handles shots).
    let target_yaw = smooth_yaw(aim.yaw);
    let target = match cmd.view_angles() {
        Some(cur) if (cur.pitch - aim.pitch).abs() <= 0.01 => {
            QAngle::new(cur.pitch, target_yaw, aim.roll)
        }
        _ => QAngle::new(aim.pitch, target_yaw, aim.roll),
    };
    if cmd.write_base_view_angles_only(target) {
        correct_movement(cmd, movement_angles, target, on_ground);
        POSES.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn after_rage_shot(cmd: UserCmd, state: &GameState, shot: QAngle) {
    let Some(settings) = state.try_settings() else {
        return;
    };
    let enabled = settings.combat.antiaim.hide_shots;
    let eligible = settings.misc.allow_writes
        && settings.combat.antiaim.enabled
        && settings.combat.ragebot.enabled
        && settings.combat.ragebot.silent;
    let no_spread = settings.combat.ragebot.no_spread;
    drop(settings);
    if !enabled {
        return;
    }
    if !eligible {
        yandere_core::state::set_combat_status("Hide on-shot: requires AA + Silent Rage");
        return;
    }
    if no_spread {
        yandere_core::state::set_combat_status("Hide on-shot: incompatible with current nospread");
        return;
    }
    if !yandere_core::mutation::is_allowed()
        || yandere_core::modules::build_supported() != Some(true)
    {
        return;
    }
    let Some(pose) = desired(cmd, state, true) else {
        yandere_core::state::set_combat_status("Hide on-shot: AA pose unavailable");
        return;
    };
    if cmd.set_onshot_base_angles(shot, pose) {
        yandere_core::state::set_combat_status("Hide on-shot: angles separated; server unverified");
    } else {
        yandere_core::state::set_combat_status("Hide on-shot: no matching indexed shot");
    }
}

pub(crate) fn desired(
    cmd: UserCmd,
    state: &GameState,
    allow_primary_attack: bool,
) -> Option<QAngle> {
    desired_with_context(cmd, state, allow_primary_attack).map(|(_, aim, _)| aim)
}

fn desired_with_context(
    cmd: UserCmd,
    state: &GameState,
    allow_primary_attack: bool,
) -> Option<(QAngle, QAngle, bool)> {
    let Some(settings) = state.try_settings() else {
        return None;
    };
    let cfg = settings.combat.antiaim.clone();
    let allowed = settings.misc.allow_writes;
    drop(settings);
    let buttons = cmd.buttons() | cmd.base_buttons();
    if !allowed
        || !cfg.enabled
        || !crate::misc::camera::silent_view_available()
        || !yandere_core::mutation::is_allowed()
        || yandere_render::menu::is_menu_open()
        || !crate::movement::game_has_input_focus()
        || buttons & IN_USE != 0
        || (!allow_primary_attack && buttons & IN_ATTACK != 0)
    {
        return None;
    }
    let Some(pawn) = (unsafe { Pawn::local() }) else {
        return None;
    };
    if !pawn.alive() || matches!(pawn.move_type(), None | Some(0 | 7 | 8 | 9)) {
        return None;
    }
    if buttons & IN_ATTACK2 != 0
        && super::rage::active_weapon_def_index().is_none_or(|def| {
            def == 64
                || def == 31
                || def == 42
                || (43..=49).contains(&def)
                || def == 59
                || def >= 500
        })
    {
        // Utility/knife secondary actions and revolver charging own their angles.
        return None;
    }
    let (_, view) = crate::misc::camera::real_view()?;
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
    let aim = angles(
        &cfg,
        view,
        target_yaw,
        held(cfg.left_key),
        held(cfg.right_key),
    )?;
    let on_ground = pawn.flags().is_some_and(|f| f & FL_ONGROUND != 0);
    Some((view, aim, on_ground))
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

    #[test]
    fn movement_projection_preserves_world_intent() {
        let (f, s) = project_movement(1.0, 0.0, 0.0, 180.0).unwrap();
        assert!((f + 1.0).abs() < 1e-4 && s.abs() < 1e-4);
        let (f, s) = project_movement(1.0, 0.0, 0.0, 90.0).unwrap();
        assert!(f.abs() < 1e-4 && (s + 1.0).abs() < 1e-4);
        let (f, s) = project_movement(0.0, 1.0, 0.0, 90.0).unwrap();
        assert!((f - 1.0).abs() < 1e-4 && s.abs() < 1e-4);
        assert!(project_movement(0.0, 0.0, 0.0, 180.0).is_none());
    }
}
