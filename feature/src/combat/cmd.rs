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
static PROFILE_LEGIT_US: AtomicU64 = AtomicU64::new(0);
static PROFILE_LEGIT_MAX: AtomicU64 = AtomicU64::new(0);
static PROFILE_LEGIT_CALLS: AtomicU64 = AtomicU64::new(0);
static PROFILE_STRAFE_US: AtomicU64 = AtomicU64::new(0);
static PROFILE_STRAFE_MAX: AtomicU64 = AtomicU64::new(0);
static PROFILE_STRAFE_CALLS: AtomicU64 = AtomicU64::new(0);
pub fn profile_summary() -> String {
    let commands = PROFILE_COMMANDS.swap(0, Ordering::Relaxed);
    let runs = PROFILE_EVAL_CALLS.swap(0, Ordering::Relaxed);
    let legit_runs = PROFILE_LEGIT_CALLS.swap(0, Ordering::Relaxed);
    let strafe_runs = PROFILE_STRAFE_CALLS.swap(0, Ordering::Relaxed);
    let avg = |sum: u64, calls: u64| if calls > 0 { sum / calls } else { 0 };
    format!(
        "cmd_stage move_avg={}us eval_avg={}us eval_max={}us runs={} legit_avg={}us legit_max={}us strafe_publish_avg={}us strafe_publish_max={}us status={} {} {} | {} | {}",
        avg(PROFILE_MOVE_US.swap(0, Ordering::Relaxed), commands),
        avg(PROFILE_EVAL_US.swap(0, Ordering::Relaxed), runs),
        PROFILE_EVAL_MAX.swap(0, Ordering::Relaxed),
        runs,
        avg(PROFILE_LEGIT_US.swap(0, Ordering::Relaxed), legit_runs),
        PROFILE_LEGIT_MAX.swap(0, Ordering::Relaxed),
        avg(PROFILE_STRAFE_US.swap(0, Ordering::Relaxed), strafe_runs),
        PROFILE_STRAFE_MAX.swap(0, Ordering::Relaxed),
        yandere_core::state::combat_status(),
        super::weapon::diagnostics(),
        super::trace_diagnostics(),
        super::lagcomp::diagnostics(),
        super::antiaim::diagnostics()
    )
}

fn publish_strafe(
    strafe: crate::movement::QuantizedStrafe,
    cmd: UserCmd,
    state: &GameState,
    initial: Option<(f32, f32)>,
) {
    let started = std::time::Instant::now();
    strafe.publish();
    // cheat.cpp:1462-1541: sync and sort producer steps, then zero base axes
    // when the list is nonempty. input::apply handles the empty-list case.
    cmd.finalize_subtick_cmd(initial);
    let elapsed = started.elapsed().as_micros() as u64;
    PROFILE_STRAFE_US.fetch_add(elapsed, Ordering::Relaxed);
    PROFILE_STRAFE_MAX.fetch_max(elapsed, Ordering::Relaxed);
    PROFILE_STRAFE_CALLS.fetch_add(1, Ordering::Relaxed);
    crate::movement::recorder::capture(cmd, state);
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
                || misc.movement.strafe_assist
                || misc.movement.movement_fix
                || misc.movement.mini_jump
                || misc.movement.edgejump
                || misc.movement.jumpbug
                || misc.movement.edgebug
                || misc.movement.pixel_surf
                || misc.movement.fast_ladder
                || misc.movement.edgestop
                || settings.combat.quickpeek.enabled
                || misc.movement.slow_walk
                || settings.combat.ragebot.enabled
                || settings.combat.antiaim.enabled
                || (settings.combat.legit.enabled
                    && settings
                        .combat
                        .legit
                        .groups
                        .iter()
                        .any(super::legit::active)))
}

#[cfg(test)]
mod command_gate_tests {
    use super::*;

    #[test]
    fn movement_fix_requests_commands_without_autostrafe_or_jump() {
        let mut settings = yandere_config::Settings::default();
        settings.combat.ragebot.enabled = false;
        settings.combat.antiaim.enabled = false;
        settings.combat.legit.enabled = false;
        settings.misc.bhop = false;
        settings.misc.autostrafe = false;
        settings.misc.allow_writes = true;
        settings.misc.movement.strafe_assist = false;
        settings.misc.movement.movement_fix = false;
        assert!(!requires_command(&settings));
        settings.misc.movement.movement_fix = true;
        assert!(requires_command(&settings));
        assert!(needs_command_data(&settings, 0));
        settings.misc.allow_writes = false;
        assert!(!requires_command(&settings));
    }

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
        for index in 0..7 {
            let mut enabled = settings.clone();
            match index {
                0 => enabled.misc.bhop = true,
                1 => enabled.misc.autostrafe = true,
                2 => enabled.misc.movement.mini_jump = true,
                3 => enabled.misc.movement.edgejump = true,
                4 => enabled.misc.movement.jumpbug = true,
                5 => enabled.misc.movement.slow_walk = true,
                _ => enabled.misc.movement.strafe_assist = true,
            }
            assert!(requires_command(&enabled));
            assert!(needs_command_data(&enabled, yandere_core::usercmd::IN_JUMP));
            if index == 6 {
                assert!(needs_command_data(&enabled, 0));
            }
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
    fn quick_peek_requests_commands_only_when_writes_allowed() {
        let mut settings = yandere_config::Settings::default();
        settings.combat.ragebot.enabled = false;
        settings.combat.antiaim.enabled = false;
        settings.combat.legit.enabled = false;
        settings.misc.bhop = false;
        settings.misc.autostrafe = false;
        settings.misc.allow_writes = true;
        assert!(!requires_command(&settings));
        settings.combat.quickpeek.enabled = true;
        assert!(requires_command(&settings));
        assert!(needs_command_data(&settings, 0));
        settings.misc.allow_writes = false;
        assert!(!requires_command(&settings));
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
    on_create_move_with_movement(cmd, state, None);
}

pub fn on_create_move_with_movement(
    cmd: UserCmd,
    state: &GameState,
    before: Option<crate::movement::MovementTick>,
) {
    PROFILE_COMMANDS.fetch_add(1, Ordering::Relaxed);
    // Same seed the native SetupMove uses for this command; the final subtick
    // stage needs it to derive the analog sync delta (subtick `prestate.last_movement_impulses`).
    let initial = before.and_then(|tick| tick.impulses());
    let Some(settings) = state.try_settings() else {
        crate::movement::autopeek::reset();
        crate::movement::pixelsurf::reset_for_skipped_tick();
        return;
    };
    let allowed = settings.misc.allow_writes;
    let rage_enabled = settings.combat.ragebot.enabled;
    let silent = settings.combat.ragebot.silent;
    drop(settings);
    if cmd.base() == 0 {
        crate::movement::autopeek::reset();
        crate::movement::pixelsurf::reset_for_skipped_tick();
        return;
    }
    // Movement features set this when they own the base axes; drop it every tick
    // so a stale owner can never suppress another command's finalize.
    cmd.clear_base_movement_owner();
    if crate::movement::recorder::playback(cmd, state) {
        crate::movement::autopeek::reset();
        crate::movement::pixelsurf::reset_for_skipped_tick();
        return;
    }
    if yandere_render::menu::is_menu_open() || !crate::movement::game_has_input_focus() {
        super::legit::reset();
        super::rage::reset();
        crate::movement::autopeek::reset();
        // Let movement clear its toggle/detection state through its existing blocked-input path.
        super::report_non_scan(super::Reason::InputBlocked);
        crate::movement::on_create_move(cmd, state);
        yandere_core::state::set_movement_activity(false, false, false);
        return;
    }
    if !allowed || !mutation::is_allowed() {
        super::legit::reset();
        super::rage::reset();
        crate::movement::autopeek::reset();
        crate::movement::pixelsurf::reset_for_skipped_tick();
        crate::movement::recorder::capture(cmd, state);
        return;
    }
    let Some(_guard) = mutation::acquire() else {
        crate::movement::autopeek::reset();
        crate::movement::pixelsurf::reset_for_skipped_tick();
        return;
    };
    super::lagcomp::capture_self(cmd, state);
    crate::misc::nade_helper::apply_aim(cmd, state);
    crate::misc::projectile::on_create_move(cmd, state);

    let move_started = std::time::Instant::now();
    let mut quantized_strafe =
        crate::movement::QuantizedStrafe::begin_with_tick(cmd, state, before);
    let exclusive_movement = crate::movement::on_create_move_with_tick(cmd, state, before);
    if exclusive_movement {
        quantized_strafe.cancel();
        crate::movement::autopeek::reset();
    }
    PROFILE_MOVE_US.fetch_add(move_started.elapsed().as_micros() as u64, Ordering::Relaxed);

    // Missing silent-camera support blocks Rage shots, not independent movement.
    if rage_enabled && silent && !crate::misc::camera::silent_view_available() {
        super::report_non_scan(super::Reason::ViewUnknown);
        crate::movement::autopeek::reset();
        publish_strafe(quantized_strafe, cmd, state, initial);
        return;
    }

    if !rage_enabled {
        super::rage::reset();
        let started = std::time::Instant::now();
        super::legit::run(cmd, state, &mut quantized_strafe);
        let elapsed = started.elapsed().as_micros() as u64;
        PROFILE_LEGIT_US.fetch_add(elapsed, Ordering::Relaxed);
        PROFILE_LEGIT_MAX.fetch_max(elapsed, Ordering::Relaxed);
        PROFILE_LEGIT_CALLS.fetch_add(1, Ordering::Relaxed);
        if !exclusive_movement && crate::movement::autopeek::on_create_move(cmd, state, false) {
            quantized_strafe.cancel();
        }
        if !exclusive_movement {
            super::antiaim::apply_with_tick(cmd, state, before);
        }
        publish_strafe(quantized_strafe, cmd, state, initial);
        return;
    }
    super::legit::reset();

    let eval_started = std::time::Instant::now();
    let decision = super::rage::run(cmd, state, &mut quantized_strafe);
    let eval_us = eval_started.elapsed().as_micros() as u64;
    PROFILE_EVAL_US.fetch_add(eval_us, Ordering::Relaxed);
    PROFILE_EVAL_MAX.fetch_max(eval_us, Ordering::Relaxed);
    PROFILE_EVAL_CALLS.fetch_add(1, Ordering::Relaxed);
    let rage_fired = decision.is_some_and(|d| d.fire && d.target.is_some());
    if rage_fired {
        quantized_strafe.cancel();
    }
    if !exclusive_movement && crate::movement::autopeek::on_create_move(cmd, state, rage_fired) {
        quantized_strafe.cancel();
    }
    if !rage_fired && !exclusive_movement {
        super::antiaim::apply_with_tick_ex(cmd, state, before, super::rage::is_revolver_cocking());
    }
    publish_strafe(quantized_strafe, cmd, state, initial);
}
