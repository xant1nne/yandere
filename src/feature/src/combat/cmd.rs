// Config: opt-in command features; all command writes require MutationGuard.
use yandere_core::mutation;
use yandere_core::state::GameState;
use yandere_core::usercmd::UserCmd;

use std::sync::atomic::{AtomicU64, Ordering};
static PROFILE_COMMANDS: AtomicU64 = AtomicU64::new(0);
static PROFILE_MOVE_US: AtomicU64 = AtomicU64::new(0);
static PROFILE_EVAL_US: AtomicU64 = AtomicU64::new(0);
static PROFILE_EVAL_MAX: AtomicU64 = AtomicU64::new(0);
static PROFILE_EVAL_CALLS: AtomicU64 = AtomicU64::new(0);
pub fn profile_summary() -> String {
    let commands = PROFILE_COMMANDS.swap(0, Ordering::Relaxed).max(1);
    let runs = PROFILE_EVAL_CALLS.swap(0, Ordering::Relaxed).max(1);
    format!(
        "cmd_stage move_avg={}us eval_avg={}us eval_max={}us runs={} status={} {} {} {}",
        PROFILE_MOVE_US.swap(0, Ordering::Relaxed) / commands,
        PROFILE_EVAL_US.swap(0, Ordering::Relaxed) / runs,
        PROFILE_EVAL_MAX.swap(0, Ordering::Relaxed),
        runs,
        yandere_core::state::combat_status(),
        super::weapon::diagnostics(),
        super::trace_diagnostics(),
        crate::movement::strafe_diagnostics()
    )
}

/// Published by the render callback so an idle CreateMove never reads command
/// memory or waits for settings locks on the simulation thread.
pub fn requires_command(settings: &yandere_config::Settings) -> bool {
    requires_non_bhop_command(settings) || (settings.misc.allow_writes && settings.misc.bhop)
}

pub fn needs_command_data(settings: &yandere_config::Settings, buttons: u64) -> bool {
    requires_non_bhop_command(settings)
        || (settings.misc.allow_writes
            && settings.misc.bhop
            && buttons & yandere_core::usercmd::IN_JUMP != 0)
}

fn requires_non_bhop_command(settings: &yandere_config::Settings) -> bool {
    let misc = &settings.misc;
    crate::movement::recorder::needs_commands()
        || misc.allow_writes
            && (misc.autostrafe
                || misc.movement.mini_jump
                || misc.movement.edgejump
                || misc.movement.jumpbug
                || misc.movement.edgebug
                || misc.movement.pixel_surf
                || misc.movement.edgestop
                || settings.combat.ragebot.enabled
                || settings.combat.antiaim.enabled
                || (settings.combat.legit.enabled
                    && super::legit::active(settings.combat.legit.group())))
}

#[cfg(test)]
mod command_gate_tests {
    use super::*;

    #[test]
    fn idle_command_path_stays_off_and_each_movement_feature_enables_it() {
        let mut settings = yandere_config::Settings::default();
        settings.combat.ragebot.enabled = false;
        settings.combat.legit.enabled = false;
        settings.misc.bhop = false;
        settings.misc.autostrafe = false;
        settings.misc.movement.mini_jump = false;
        settings.misc.movement.edgejump = false;
        settings.misc.movement.jumpbug = false;
        settings.misc.allow_writes = true;
        assert!(!requires_command(&settings));
        for index in 0..5 {
            let mut enabled = settings.clone();
            match index {
                0 => enabled.misc.bhop = true,
                1 => enabled.misc.autostrafe = true,
                2 => enabled.misc.movement.mini_jump = true,
                3 => enabled.misc.movement.edgejump = true,
                _ => enabled.misc.movement.jumpbug = true,
            }
            assert!(requires_command(&enabled));
            enabled.misc.allow_writes = false;
            assert!(!requires_command(&enabled));
        }
        settings.combat.ragebot.enabled = true;
        assert!(requires_command(&settings));
    }

    #[test]
    fn bhop_only_does_not_prepare_commands_until_jump_input() {
        let mut settings = yandere_config::Settings::default();
        settings.combat.ragebot.enabled = false;
        settings.combat.antiaim.enabled = false;
        settings.combat.legit.enabled = false;
        settings.misc.allow_writes = true;
        settings.misc.bhop = true;
        settings.misc.autostrafe = false;
        assert!(requires_command(&settings));
        assert!(!needs_command_data(&settings, 0));
        assert!(needs_command_data(
            &settings,
            yandere_core::usercmd::IN_JUMP
        ));
        settings.misc.autostrafe = true;
        assert!(needs_command_data(&settings, 0));
    }
    #[test]
    fn each_legit_backend_enables_commands_without_aimbot() {
        for index in 0..4 {
            let mut settings = yandere_config::Settings::default();
            settings.misc.allow_writes = true;
            settings.misc.bhop = false;
            settings.combat.legit.enabled = true;
            let group = &mut settings.combat.legit.groups[0];
            match index {
                0 => group.triggerbot = true,
                1 => group.give_me_your_seed = true,
                2 => group.rcs = true,
                _ => group.standalone_rcs = true,
            }
            assert!(requires_command(&settings));
            settings.combat.legit.enabled = false;
            assert!(!requires_command(&settings));
        }
    }
}

/// Вызывается из detour'а CCSGOInput::CreateMove (игровой поток).
pub fn on_create_move(cmd: UserCmd, state: &GameState) {
    PROFILE_COMMANDS.fetch_add(1, Ordering::Relaxed);
    let Some(settings) = state.try_settings() else {
        return;
    };
    let allowed = settings.misc.allow_writes;
    let rage_enabled = settings.combat.ragebot.enabled;
    let silent = settings.combat.ragebot.silent;
    drop(settings);
    if cmd.base() == 0 {
        return;
    }
    if crate::movement::recorder::playback(cmd, state) {
        return;
    }
    if yandere_render::menu::is_menu_open() || !crate::movement::game_has_input_focus() {
        super::legit::reset();
        // Let movement clear its toggle/detection state through its existing blocked-input path.
        super::report(super::Reason::InputBlocked);
        crate::movement::on_create_move(cmd, state);
        yandere_core::state::set_movement_activity(false, false, false);
        return;
    }
    if !allowed || !mutation::is_allowed() {
        super::legit::reset();
        crate::movement::recorder::capture(cmd, state);
        return;
    }
    if rage_enabled && silent && !crate::misc::camera::silent_view_available() {
        super::report(super::Reason::ViewUnknown);
        return;
    }
    let Some(_guard) = mutation::acquire() else {
        return;
    };

    let move_started = std::time::Instant::now();
    let _quantized_strafe = crate::movement::QuantizedStrafe::begin(cmd, state);
    crate::movement::on_create_move(cmd, state);
    crate::movement::recorder::capture(cmd, state);
    PROFILE_MOVE_US.fetch_add(move_started.elapsed().as_micros() as u64, Ordering::Relaxed);

    if !rage_enabled {
        super::legit::run(cmd, state);
        super::antiaim::apply(cmd, state);
        return;
    }
    super::legit::reset();

    let eval_started = std::time::Instant::now();
    let decision = super::rage::run(cmd, state);
    let eval_us = eval_started.elapsed().as_micros() as u64;
    PROFILE_EVAL_US.fetch_add(eval_us, Ordering::Relaxed);
    PROFILE_EVAL_MAX.fetch_max(eval_us, Ordering::Relaxed);
    PROFILE_EVAL_CALLS.fetch_add(1, Ordering::Relaxed);
    if !decision.is_some_and(|d| d.fire && d.target.is_some()) {
        super::antiaim::apply(cmd, state);
    }
}
