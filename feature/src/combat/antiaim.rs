// Config: replay-stable AA pose; shared base + subtick movement correction.
// Pitch within [-89,89], backward=view-180, manual left/right=-90/+90.
// Command-only angles; MutationGuard and allow-writes are required.
use std::sync::atomic::{AtomicU64, Ordering};
use yandere_config::settings::AntiAimSettings;
use yandere_core::{
    math::{angle_to, QAngle},
    pawn::Pawn,
    state::GameState,
    usercmd::{UserCmd, IN_ATTACK, IN_USE},
};

const IN_ATTACK2: u64 = 1 << 11;
const PITCH_LIMIT: f32 = 89.0;
const COMMAND_INTERVAL: f64 = 1.0 / 64.0;
const MAX_SPIN_SPEED: f32 = 1440.0;
static POSES: AtomicU64 = AtomicU64::new(0);
static DELTA_REBUILT: AtomicU64 = AtomicU64::new(0);
static DELTA_SKIPPED: AtomicU64 = AtomicU64::new(0);

pub fn diagnostics() -> String {
    let config = yandere_core::state()
        .try_settings()
        .map(|settings| settings.combat.antiaim.clone());
    format!(
        "aa poses={} delta=[rebuilt:{} skipped:{}] aa_cfg={:?}",
        POSES.swap(0, Ordering::Relaxed),
        DELTA_REBUILT.swap(0, Ordering::Relaxed),
        DELTA_SKIPPED.swap(0, Ordering::Relaxed),
        config
    )
}

pub fn angles(
    config: &AntiAimSettings,
    view: QAngle,
    at_target: Option<f32>,
    left: bool,
    right: bool,
) -> Option<QAngle> {
    if !view.yaw.is_finite() || !config.yaw_offset.is_finite() {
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
    let base_yaw = if config.yaw_mode == 1 {
        at_target.unwrap_or(view.yaw) - 180.0
    } else {
        view.yaw - 180.0
    };
    let base_yaw = base_yaw + config.yaw_offset.clamp(-180.0, 180.0);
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

pub fn apply(cmd: UserCmd, state: &GameState) {
    apply_with_tick(cmd, state, None);
}

pub fn apply_with_tick(
    cmd: UserCmd,
    state: &GameState,
    before: Option<crate::movement::MovementTick>,
) {
    apply_with_tick_ex(cmd, state, before, false);
}

pub fn apply_with_tick_ex(
    cmd: UserCmd,
    state: &GameState,
    before: Option<crate::movement::MovementTick>,
    allow_primary_attack: bool,
) {
    let Some(target) = desired(cmd, state, allow_primary_attack) else {
        return;
    };
    crate::misc::camera::request_silent_view();
    // Match neverlose (`usercmd::write_angles`) and wallbang (`antiaim::correct_movement`):
    // rewrite the held directional button word only on the ground so airborne keys keep
    // steering strafe; corrected axes/rotated subtick events still preserve world movement.
    let grounded = unsafe { Pawn::local() }.is_some_and(|pawn| {
        before.and_then(|tick| tick.grounded_for(pawn.address)) == Some(true)
            || pawn
                .flags()
                .is_some_and(|flags| flags & yandere_core::usercmd::FL_ONGROUND != 0)
    });
    let native_axes = (cmd.forward_move(), cmd.side_move());
    let native_yaw = cmd.view_angles().map(|v| v.yaw);
    if !cmd.set_antiaim_angles_grounded(target, true, grounded) {
        return;
    }
    POSES.fetch_add(1, Ordering::Relaxed);
    rebuild_analog_delta(cmd, native_axes, native_yaw, target.yaw);
}

/// Neverlose `fix_movement`/`write_move` (usercmd.cpp:346-372): the server builds
/// the move from subtick deltas applied on top of the axes the previous command
/// left in `CPlayer_MovementServices`, so rotating those deltas in place does
/// not rotate the actual move — with a changed yaw the player walks toward the
/// fake angle and loses speed (jittery/stuck movement with spinning AA). The
/// in-place rotation the angle write just performed is replaced by one analog
/// delta carrying the fully rotated wish against the previous command's axes.
/// Purely best-effort: on any unavailable input the in-place rotation stays.
fn rebuild_analog_delta(
    cmd: UserCmd,
    native_axes: (f32, f32),
    native_yaw: Option<f32>,
    wire_yaw: f32,
) {
    let Some(old_yaw) = native_yaw.filter(|v| v.is_finite()) else {
        return;
    };
    if !wire_yaw.is_finite()
        || !native_axes.0.is_finite()
        || !native_axes.1.is_finite()
        || yandere_core::math::angle_diff(wire_yaw, old_yaw).abs() < 0.001
        || (native_axes.0.abs() < 1e-4 && native_axes.1.abs() < 1e-4)
    {
        return;
    }
    let Some((forward, side)) =
        yandere_core::math::correct_movement(native_axes.0, native_axes.1, old_yaw, wire_yaw)
    else {
        return;
    };
    let limit = forward.abs().max(side.abs()).max(1.0);
    let moved = (forward / limit, side / limit);
    let Some(previous) = crate::movement::movement_services_state()
        .map(|st| (st.forward, st.left))
        .filter(|(f, s)| f.is_finite() && s.is_finite())
    else {
        DELTA_SKIPPED.fetch_add(1, Ordering::Relaxed);
        return;
    };
    // The base axes were already rotated by the angle write with the same
    // formula; only the subtick deltas need the absolute-delta rebuild.
    if cmd.movement_trajectory(&[moved], previous) {
        DELTA_REBUILT.fetch_add(1, Ordering::Relaxed);
    } else {
        DELTA_SKIPPED.fetch_add(1, Ordering::Relaxed);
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
    let no_spread =
        settings.combat.ragebot.no_spread || settings.combat.ragebot.spread_mode.min(2) == 2;
    drop(settings);
    if !enabled {
        return;
    }
    if !eligible {
        super::report_status("Hide on-shot: requires AA + Silent Rage");
        return;
    }
    if no_spread {
        super::report_status("Hide on-shot: incompatible with current nospread");
        return;
    }
    if !yandere_core::mutation::is_allowed()
        || yandere_core::modules::build_supported() != Some(true)
    {
        return;
    }
    let Some(pose) = desired(cmd, state, true) else {
        super::report_status("Hide on-shot: AA pose unavailable");
        return;
    };
    if cmd.set_onshot_base_angles(shot, pose) {
        super::report_status("Hide on-shot: angles separated; server unverified");
    } else {
        super::report_status("Hide on-shot: no matching indexed shot");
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
    let target_yaw = if cfg.yaw_mode == 1 {
        let ffa = crate::cvar::read_command_number("mp_teammates_are_enemies")
            .is_some_and(|value| value.is_finite() && value != 0.0);
        // Backward has no render-snapshot dependency. At-target can use a
        // matching snapshot, but a refresh/respawn must not drop the whole AA pose.
        state
            .try_snapshot()
            .filter(|snapshot| snapshot.valid && snapshot.local_address == pawn.address)
            .and_then(|snapshot| {
                snapshot
                    .players
                    .iter()
                    .filter(|p| super::target::is_enemy(p, pawn.address, ffa))
                    .min_by(|a, b| {
                        a.origin
                            .distance_to(snapshot.local_origin)
                            .total_cmp(&b.origin.distance_to(snapshot.local_origin))
                    })
                    .map(|p| angle_to(snapshot.local_origin, p.origin).yaw)
            })
    } else {
        None
    };
    let held = |key: u16| key != 0 && key <= 0xff && yandere_core::input::key_down(key);
    let left = cfg.manual_left || held(cfg.left_key);
    let right = cfg.manual_right || held(cfg.right_key);
    let mut aim = angles(&cfg, view, target_yaw, left, right)?;
    if cfg.spin && left == right {
        aim.yaw += spin_offset(cmd.command_number(), cfg.spin_speed)?;
        aim = aim.normalized();
    }
    if cfg.jitter {
        let airborne = pawn
            .flags()
            .is_none_or(|flags| flags & yandere_core::usercmd::FL_ONGROUND == 0);
        aim.yaw += super::dump_aa::jitter(
            cfg.jitter_style,
            cfg.jitter_range,
            cmd.command_number() as u32,
            cfg.jitter_disable_air && airborne,
        )?;
        aim = aim.normalized();
    }
    Some(aim)
}

fn spin_offset(command: i64, speed: f32) -> Option<f32> {
    if command <= 0 || !speed.is_finite() {
        return None;
    }
    // f64 avoids long-session f32 precision loss. Replaying a command always
    // produces the same phase, so duplicate CreateMove calls cannot speed it up.
    Some(
        ((command as f64 * COMMAND_INTERVAL * speed.clamp(-MAX_SPIN_SPEED, MAX_SPIN_SPEED) as f64)
            .rem_euclid(360.0)) as f32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spin_is_command_stable_bounded_and_reversible() {
        assert_eq!(spin_offset(64, 180.0), Some(180.0));
        assert_eq!(spin_offset(128, 180.0), Some(0.0));
        assert_eq!(spin_offset(32, -180.0), Some(270.0));
        assert_eq!(spin_offset(1, f32::INFINITY), None);
        assert_eq!(spin_offset(0, 180.0), None);
        let phase = spin_offset(100_000_000, 73.0).unwrap();
        assert!((0.0..360.0).contains(&phase));
        assert_eq!(spin_offset(100_000_000, 73.0), Some(phase));
    }

    #[test]
    fn zero_down_and_backward_follow_modes_independently_of_mouse_pitch_and_target() {
        let mut cfg = AntiAimSettings::default();
        for pitch in [-67.0, 0.0, 42.0] {
            for yaw in [-179.0, 10.0, 179.0] {
                let view = QAngle::new(pitch, yaw, 0.0);
                cfg.pitch = 0;
                let zero = angles(&cfg, view, Some(80.0), false, false).unwrap();
                assert_eq!(zero.pitch, 0.0);
                assert!(yandere_core::math::angle_diff(zero.yaw, yaw - 180.0).abs() < 0.001);
                cfg.pitch = 1;
                let down = angles(&cfg, view, Some(-40.0), false, false).unwrap();
                assert_eq!(down.pitch, 89.0);
                assert_eq!(down.yaw, zero.yaw);
            }
        }
    }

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
