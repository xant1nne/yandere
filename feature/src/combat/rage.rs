// Rage: current/forecast pose scan -> scope/stop -> RCS -> indexed shot.
use yandere_config::offsets::{
    PAWN_SCOPED, PAWN_WEAPON_SERVICES, WEAPON_DEF_INDEX, WEAPON_SERVICE_ACTIVE,
};
use yandere_core::entity::EntityList;
use yandere_core::math::QAngle;
use yandere_core::memory;
use yandere_core::pawn::Pawn;
use yandere_core::state::GameState;
use yandere_core::usercmd::{UserCmd, IN_ATTACK, IN_ATTACK2};

use super::scan::{self, ScanConfig};
use super::{Decision, Reason};

pub(crate) fn active_weapon_def_index() -> Option<i16> {
    unsafe {
        let pawn = Pawn::local().filter(|p| p.alive())?;
        let services = memory::read_ptr(pawn.address + PAWN_WEAPON_SERVICES)?;
        let handle = memory::read::<u32>(services + WEAPON_SERVICE_ACTIVE)?;
        if handle == 0 || handle == u32::MAX {
            return None;
        }
        let weapon = EntityList::slot((handle & 0x7FFF) as usize)?;
        memory::read::<i16>(weapon + WEAPON_DEF_INDEX)
    }
}

/// Maps CS2 weapon `def_index` to `WEAPON_GROUPS` index:
/// 0=Pistols, 1=SMGs, 2=Rifles, 3=Shotguns, 4=Snipers, 5=Machine guns.
fn group_index_for_weapon(def: i16) -> Option<usize> {
    match def {
        1 | 2 | 3 | 4 | 30 | 32 | 36 | 61 | 63 | 64 => Some(0),
        17 | 19 | 23 | 24 | 26 | 33 | 34 => Some(1),
        7 | 8 | 10 | 13 | 16 | 39 | 60 => Some(2),
        25 | 27 | 29 | 35 => Some(3),
        9 | 11 | 38 | 40 => Some(4),
        14 | 28 => Some(5),
        _ => None,
    }
}

pub(crate) fn active_group_index() -> Option<usize> {
    active_weapon_def_index().and_then(group_index_for_weapon)
}

fn active_group<'a>(
    rb: &'a yandere_config::settings::RagebotSettings,
) -> &'a yandere_config::settings::WeaponGroup {
    active_weapon_def_index()
        .and_then(group_index_for_weapon)
        .and_then(|idx| rb.groups.get(idx))
        .unwrap_or_else(|| rb.group())
}

fn is_sniper_unscoped() -> bool {
    unsafe {
        let Some(pawn) = Pawn::local().filter(|p| p.alive()) else {
            return false;
        };
        if memory::read::<u8>(pawn.address + PAWN_SCOPED).unwrap_or(0) != 0 {
            return false;
        }
        // AWP (9), G3SG1 (11), SCAR-20 (38), SSG08 (40).
        matches!(active_weapon_def_index(), Some(9 | 11 | 38 | 40))
    }
}

pub fn evaluate(state: &GameState, tick: u32) -> Decision {
    evaluate_at(state, tick, None)
}

fn evaluate_at(state: &GameState, tick: u32, shot_tick: Option<i32>) -> Decision {
    let Some(settings) = state.try_settings() else {
        return Decision::default();
    };
    let rb = &settings.combat.ragebot;
    if !rb.enabled {
        return Decision::default();
    }
    let group = active_group(rb);
    let spread_mode = rb.spread_mode.min(2);
    let no_spread = rb.no_spread || spread_mode == 2;
    let cfg = ScanConfig {
        legit_zones: None,
        shot_tick,
        max_fov: group.max_fov,
        hitchance_target: if group.hitchance_override {
            group.hitchance_override_value
        } else {
            group.hitchance
        },
        min_damage: if group.min_damage_override {
            group.min_damage_override_value
        } else {
            group.min_damage
        },
        lethal_damage: group.lethal_damage,
        extrapolation_ticks: if group.extrapolation {
            group.extrapolation_ticks.clamp(
                super::math::MIN_EXTRAPOLATION_TICKS,
                super::math::MAX_EXTRAPOLATION_TICKS,
            ) as usize
        } else {
            0
        },
        backtrack_ticks: if group.backtrack {
            group
                .backtrack_ticks
                .clamp(1, super::lagcomp::MAX_LAG_TICKS as i32) as usize
        } else {
            0
        },
        use_multipoints: group.pointscale > 0.0,
        point_scale: group.pointscale / 100.0,
        dynamic_pointscale: group.dynamic_pointscale,
        hitboxes: group.hitboxes,
        allow_autowall: true,
        require_ready: true,
        seeded_spread: spread_mode == 1,
        no_spread,
        rank_candidates: true,
    };
    drop(settings);
    let decision = scan::scan(state, tick, 0, &cfg);
    super::report(decision.reason);
    decision
}

pub fn run(
    cmd: UserCmd,
    state: &GameState,
    strafe: &mut crate::movement::QuantizedStrafe,
) -> Option<Decision> {
    let Some(settings) = state.try_settings() else {
        return None;
    };
    let rb = &settings.combat.ragebot;
    let auto_fire = rb.auto_fire;
    let silent = rb.silent;
    let no_spread = rb.no_spread || rb.spread_mode.min(2) == 2;
    // Do not inherit the menu's selected firearm group while holding utility.
    active_weapon_def_index().and_then(group_index_for_weapon)?;
    let group = active_group(rb);
    let autostop_ground = group.autostop;
    let autostop_air = group.air_autostop;
    let max_fov = group.max_fov;
    let required_chance = if group.hitchance_override {
        group.hitchance_override_value
    } else {
        group.hitchance
    };
    drop(settings);

    if !auto_fire && cmd.buttons() & IN_ATTACK == 0 {
        return None;
    }

    let mut decision = evaluate_at(
        state,
        cmd.client_tick().max(0) as u32,
        cmd.primary_shot_tick(),
    );

    let needs_scope = decision.target.is_some()
        && matches!(decision.reason, Reason::Ready | Reason::LowChance)
        && is_sniper_unscoped();

    // Both stop modes use the selected target's measured HC, without an apex gate.
    if (autostop_ground || autostop_air)
        && decision.target.is_some()
        && decision.reason == Reason::LowChance
        && !needs_scope
    {
        if super::autostop::apply(
            cmd,
            decision.hitchance,
            required_chance as f32,
            autostop_ground,
            autostop_air,
        ) {
            strafe.cancel();
        }
    }
    if needs_scope {
        decision.fire = false;
        decision.reason =
            if cmd.press_button(IN_ATTACK2) && cmd.push_subtick_button(IN_ATTACK2, 0.0, true) {
                Reason::ScopePending
            } else {
                Reason::WriteFailed
            };
        super::report(decision.reason);
        return Some(decision);
    }

    if !decision.fire || decision.target.is_none() {
        return Some(decision);
    }

    // When NoSpread is active, aim punch was already subtracted before the seed
    // search in scan.rs so the final shot angle preserves the exact server seed.
    let want = if no_spread {
        decision.angles.normalized()
    } else {
        let Some((_, _, punch)) = super::weapon::aim_punch() else {
            decision.fire = false;
            decision.reason = Reason::AccuracyUnknown;
            super::report(decision.reason);
            return Some(decision);
        };
        QAngle::new(
            decision.angles.pitch - punch.pitch,
            decision.angles.yaw - punch.yaw,
            0.0,
        )
        .normalized()
    };

    // The scan may spend a couple of milliseconds in traces/seed search.  Recheck
    // against the current physical camera immediately before a silent command write;
    // otherwise a fast mouse flick can publish a now-out-of-FOV shot.
    let final_fov_ok = UserCmd::local_eye_position()
        .zip(super::local_view_angles())
        .is_some_and(|(eye, view)| super::target::within_fov(eye, view, decision.point, max_fov));
    if !final_fov_ok {
        decision.fire = false;
        decision.reason = Reason::NoTarget;
        super::report(decision.reason);
        return Some(decision);
    }

    if silent {
        crate::misc::camera::request_silent_view();
    }
    if !silent && !super::silent::apply_angles(want) {
        decision.fire = false;
        decision.reason = Reason::WriteFailed;
        super::report(decision.reason);
        return Some(decision);
    }
    let written = if auto_fire {
        cmd.set_primary_shot(want)
    } else {
        cmd.set_shot_view_angles(want)
    };
    if written {
        super::antiaim::after_rage_shot(cmd, state, want);
        if let Some(target) = decision.target {
            crate::event_feed::note_intent(target.address);
        }
    } else {
        decision.fire = false;
        decision.reason = Reason::WriteFailed;
        super::report(decision.reason);
    }
    Some(decision)
}
