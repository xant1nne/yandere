// Ragebot execution: scan (LagComp + Autowall + Capsule HC) -> Autoscope -> Autostop -> RCS -> Shot.
use yandere_config::offsets::{PAWN_SCOPED, PAWN_WEAPON_SERVICES, WEAPON_DEF_INDEX, WEAPON_SERVICE_ACTIVE};
use yandere_core::entity::EntityList;
use yandere_core::math::QAngle;
use yandere_core::memory;
use yandere_core::pawn::Pawn;
use yandere_core::state::GameState;
use yandere_core::usercmd::{UserCmd, IN_ATTACK, IN_ATTACK2};

use super::scan::{self, ScanConfig};
use super::{Decision, Reason};

fn is_sniper_unscoped() -> bool {
    unsafe {
        let Some(pawn) = Pawn::local().filter(|p| p.alive()) else {
            return false;
        };
        if memory::read::<u8>(pawn.address + PAWN_SCOPED).unwrap_or(0) != 0 {
            return false;
        }
        let Some(services) = memory::read_ptr(pawn.address + PAWN_WEAPON_SERVICES) else {
            return false;
        };
        let Some(handle) = memory::read::<u32>(services + WEAPON_SERVICE_ACTIVE) else {
            return false;
        };
        if handle == 0 || handle == u32::MAX {
            return false;
        }
        let Some(weapon) = EntityList::slot((handle & 0x7FFF) as usize) else {
            return false;
        };
        let def = memory::read::<i16>(weapon + WEAPON_DEF_INDEX).unwrap_or(0);
        // AWP (9), G3SG1 (11), SCAR-20 (38), SSG08 (40).
        matches!(def, 9 | 11 | 38 | 40)
    }
}

pub fn evaluate(state: &GameState, tick: u32) -> Decision {
    let Some(settings) = state.try_settings() else {
        return Decision::default();
    };
    let rb = &settings.combat.ragebot;
    if !rb.enabled {
        return Decision::default();
    }
    let group = rb.group();
    let cfg = ScanConfig {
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
            group
                .extrapolation_ticks
                .clamp(super::math::MIN_EXTRAPOLATION_TICKS, super::math::MAX_EXTRAPOLATION_TICKS)
                as usize
        } else {
            0
        },
        use_multipoints: group.pointscale > 0.0,
        point_scale: group.pointscale / 100.0,
        dynamic_pointscale: group.dynamic_pointscale,
        hitboxes: group.hitboxes,
        allow_autowall: true,
        require_ready: true,
        no_spread: rb.no_spread,
    };
    drop(settings);
    let decision = scan::scan(state, tick, 0, &cfg);
    super::report(decision.reason);
    decision
}

pub fn run(cmd: UserCmd, state: &GameState) -> Option<Decision> {
    let Some(settings) = state.try_settings() else {
        return None;
    };
    let rb = &settings.combat.ragebot;
    let auto_fire = rb.auto_fire;
    let silent = rb.silent;
    let group = rb.group();
    let autostop_ground = group.autostop;
    let autostop_air = group.air_autostop;
    drop(settings);

    if !auto_fire && cmd.buttons() & IN_ATTACK == 0 {
        return None;
    }

    let decision = evaluate(state, cmd.client_tick().max(0) as u32);

    // Fatality-style autostop: only brake while weapon is ready and hitchance is
    // holding back the shot; immediately release after firing (WeaponNotReady).
    if decision.target.is_some() && decision.reason == Reason::LowChance {
        if autostop_ground || autostop_air {
            super::autostop::apply(cmd, autostop_ground, autostop_air);
        }
    }
    if decision.target.is_some()
        && matches!(decision.reason, Reason::Ready | Reason::LowChance)
        && is_sniper_unscoped()
    {
        cmd.set_button(IN_ATTACK2, true);
        return Some(decision);
    }

    if !decision.fire || decision.target.is_none() {
        return Some(decision);
    }

    let no_spread = state
        .try_settings()
        .is_some_and(|s| s.combat.ragebot.no_spread);
    // When NoSpread is active, aim punch was already subtracted before the seed
    // search in scan.rs so the final shot angle preserves the exact server seed.
    let want = if no_spread {
        decision.angles.normalized()
    } else {
        let punch = super::weapon::aim_punch()
            .map(|(_, _, p)| p)
            .unwrap_or_default();
        QAngle::new(
            decision.angles.pitch - punch.pitch,
            decision.angles.yaw - punch.yaw,
            0.0,
        )
        .normalized()
    };

    if silent {
        crate::misc::camera::request_silent_view();
    }
    if !silent && !super::silent::apply_angles(want) {
        super::report(Reason::WriteFailed);
        return Some(decision);
    }
    let written = if auto_fire {
        cmd.set_primary_shot(want)
    } else {
        cmd.set_shot_view_angles(want)
    };
    if written {
        super::hide_shots::after_rage_shot(cmd, state, want);
        if let Some(target) = decision.target {
            crate::event_feed::note_intent(target.address);
        }
    } else {
        super::report(Reason::WriteFailed);
    }
    Some(decision)
}
