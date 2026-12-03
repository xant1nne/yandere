// Config: combat.antiaim.hide_shots is opt-in and defaults off.
// Indexed Rage-shot angle separation only; no tickbase shift or packet choking.
// Server-side concealment must be verified on the intended server.
use yandere_core::{math::QAngle, modules, mutation, state::GameState, usercmd::UserCmd};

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
    // Do not change the base angle after a seed/angle fixed-point calculation.
    if no_spread {
        yandere_core::state::set_combat_status("Hide on-shot: incompatible with current nospread");
        return;
    }
    if !mutation::is_allowed() || modules::build_supported() != Some(true) {
        return;
    }
    let Some(pose) = super::antiaim::desired(cmd, state, true) else {
        yandere_core::state::set_combat_status("Hide on-shot: AA pose unavailable");
        return;
    };
    if cmd.set_onshot_base_angles(shot, pose) {
        yandere_core::state::set_combat_status("Hide on-shot: angles separated; server unverified");
    } else {
        yandere_core::state::set_combat_status("Hide on-shot: no matching indexed shot");
    }
}
