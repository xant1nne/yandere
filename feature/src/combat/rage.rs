// Rage: current/forecast pose scan -> ForceShot refinement -> scope/stop -> limiters -> RCS -> indexed shot.
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use yandere_config::offsets::{
    PAWN_SCOPED, PAWN_WEAPON_SERVICES, WEAPON_DEF_INDEX, WEAPON_SERVICE_ACTIVE,
};
use yandere_core::entity::EntityList;
use yandere_core::math::{QAngle, Vec3};
use yandere_core::memory;
use yandere_core::pawn::Pawn;
use yandere_core::state::GameState;
use yandere_core::usercmd::{UserCmd, IN_ATTACK, IN_ATTACK2, IN_DUCK};

use super::autostop::AutoStopOptions;
use super::dump_rules::{
    self, AutoRevolverAction, AutoRevolverState, KnifeAttack, LimiterConfig, LimiterState,
};
use super::scan::{self, ScanConfig};
use super::{Decision, Reason};

static LIMITER_STATE: Mutex<LimiterState> = Mutex::new(LimiterState::new());
static AUTO_REVOLVER: Mutex<AutoRevolverState> = Mutex::new(AutoRevolverState::new());
static REVOLVER_COCKING: AtomicBool = AtomicBool::new(false);

static LAST_TRACKED_TARGET: Mutex<Option<usize>> = Mutex::new(None);

pub fn is_revolver_cocking() -> bool {
    REVOLVER_COCKING.load(Ordering::Relaxed)
}

pub fn reset() {
    LIMITER_STATE.lock().reset();
    AUTO_REVOLVER.lock().reset();
    REVOLVER_COCKING.store(false, Ordering::Relaxed);
    *LAST_TRACKED_TARGET.lock() = None;
}

fn is_knife_def(def: i16) -> bool {
    matches!(def, 41 | 42 | 59 | 500..=526)
}

fn enemy_eye_yaw(address: usize) -> f32 {
    let Some(offset) = super::weapon::field("C_CSPlayerPawn", "m_angEyeAngles") else {
        return f32::NAN;
    };
    unsafe { memory::read::<f32>(address + offset + 4).unwrap_or(f32::NAN) }
}

fn run_knifebot(cmd: UserCmd, state: &GameState, silent: bool) -> Option<Decision> {
    let Some(eye) = UserCmd::local_eye_position() else {
        super::report_non_scan(Reason::ViewUnknown);
        return None;
    };
    let snapshot = state.snapshot();
    if snapshot.local_address == 0 || !snapshot.local_alive {
        super::report_non_scan(Reason::InvalidSnapshot);
        return None;
    }
    let mut best: Option<(f32, KnifeAttack, QAngle, Vec3, super::Target)> = None;
    let mut trace_unavailable = false;
    for player in &snapshot.players {
        if !player.alive || !player.enemy || player.address == snapshot.local_address {
            continue;
        }
        let center = if player.collision_valid {
            Vec3::new(
                (player.bounds_min.x + player.bounds_max.x) * 0.5,
                (player.bounds_min.y + player.bounds_max.y) * 0.5,
                (player.bounds_min.z + player.bounds_max.z) * 0.5,
            )
        } else {
            player.origin.add(Vec3::new(0.0, 0.0, 42.0))
        };
        let dist = eye.distance_to(center);
        let Some((attack, angles)) = dump_rules::evaluate_knife_target(
            eye,
            center,
            enemy_eye_yaw(player.address),
            player.health,
            player.armor > 0,
        ) else {
            continue;
        };
        let Some(hit) =
            yandere_core::trace::shot_trace_checked(eye, center.sub(eye), snapshot.local_address)
        else {
            trace_unavailable = true;
            continue;
        };
        if hit.hit_entity != player.address && hit.fraction < 0.95 {
            continue;
        }
        let tgt = super::Target {
            index: player.index,
            address: player.address,
            origin: player.origin,
            velocity: player.velocity,
            health: player.health,
            score: super::target::score(player, eye),
        };
        if best.as_ref().is_none_or(|(d, _, _, _, _)| dist < *d) {
            best = Some((dist, attack, angles, center, tgt));
        }
    }
    let Some((_, attack, angles, point, tgt)) = best else {
        super::report_non_scan(if trace_unavailable {
            Reason::TraceUnknown
        } else {
            Reason::NoTarget
        });
        return None;
    };
    let want = angles.normalized();
    if !silent && !super::silent::apply_angles(want) {
        super::report_non_scan(Reason::WriteFailed);
        return Some(Decision {
            fire: false,
            target: Some(tgt),
            point,
            angles: want,
            hitchance: 100.0,
            damage: 0.0,
            reason: Reason::WriteFailed,
        });
    }
    let button = match attack {
        KnifeAttack::Primary => IN_ATTACK,
        KnifeAttack::Secondary => IN_ATTACK2,
    };
    let previous_angles = cmd.view_angles();
    let button_was_pressed = cmd.buttons() & button != 0;
    let written = cmd.set_shot_view_angles(want)
        && cmd.press_button(button)
        && cmd.push_subtick_button(button, 0.0, true);
    if !written {
        // Best-effort rollback so a failed later write cannot leave the attack
        // button or base angles from a chain that reports WriteFailed.
        // Limitations: when the attack button was already held its changed-edge
        // bits/appended subtick step are not restored, and the movement axes and
        // rotated subtick events changed by `set_shot_view_angles` are not undone
        // by the base-angle-only restore below.
        if !button_was_pressed {
            let _ = cmd.set_button(button, false);
            cmd.clear_button_events(button);
        }
        if let Some(previous_angles) = previous_angles {
            let _ = cmd.write_base_view_angles_only(previous_angles);
        }
    } else if silent {
        crate::misc::camera::request_silent_view();
    }
    let reason = if written {
        Reason::Ready
    } else {
        Reason::WriteFailed
    };
    super::report_non_scan(reason);
    Some(Decision {
        fire: written,
        target: Some(tgt),
        point,
        angles: want,
        hitchance: 100.0,
        damage: if attack == KnifeAttack::Secondary {
            55.0
        } else {
            34.0
        },
        reason,
    })
}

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
        super::report_non_scan(Reason::Disabled);
        return Decision::default();
    };
    let rb = &settings.combat.ragebot;
    if !rb.enabled {
        super::report_non_scan(Reason::Disabled);
        return Decision::default();
    }
    let group = active_group(rb);
    let spread_mode = rb.spread_mode.min(2);
    let no_spread = rb.no_spread || spread_mode == 2;
    let effective_fov = if rb.limiters {
        group.max_fov.min(rb.aim_fov.clamp(1.0, 180.0))
    } else {
        group.max_fov
    };
    let max_pen = if rb.limiters {
        rb.max_walls.clamp(0, 6) as usize
    } else {
        6
    };
    let cfg = ScanConfig {
        legit_zones: None,
        shot_tick,
        max_fov: effective_fov,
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
            super::lagcomp::extrapolation_ticks(
                group.extrapolation_ticks,
                state.snapshot().local_ping,
            )
        } else {
            // Autonomous ping compensation (same rule as the movement lagcomp):
            // the live pose trails the server by the one-way delay, so even with
            // the group toggle off the scan horizon extends by the ping part
            // once it reaches two ticks (~32 ms RTT). Standing targets cost
            // nothing: a zero forecast delta is skipped inside the scan.
            let ticks = super::lagcomp::ping_ticks(state.snapshot().local_ping);
            if ticks >= 2 {
                ticks
            } else {
                0
            }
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
        allow_autowall: max_pen > 0,
        max_penetration_traces: max_pen,
        force_shot: group.force_shot,
        force_shot_hitchance: group.force_shot_hitchance,
        double_precision: group.double_precision,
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
        super::report_non_scan(Reason::Disabled);
        return None;
    };
    let rb = &settings.combat.ragebot;
    let auto_fire = rb.auto_fire;
    let silent = rb.silent;
    let no_spread = rb.no_spread || rb.spread_mode.min(2) == 2;
    let knifebot = rb.knifebot;
    let auto_revolver = rb.auto_revolver;
    let duck_peek_assist = rb.duck_peek_assist;
    let limiter_cfg = LimiterConfig {
        enabled: rb.limiters,
        aim_speed_deg_per_sec: rb.aim_speed,
        reaction_time_ms: rb.reaction_time_ms,
        kill_delay_ms: rb.kill_delay_ms,
    };
    let limiter_fov = rb.aim_fov.clamp(1.0, 180.0);
    let weapon_def = active_weapon_def_index();
    if knifebot && weapon_def.is_some_and(is_knife_def) {
        drop(settings);
        return run_knifebot(cmd, state, silent);
    }
    // Do not inherit the menu's selected firearm group while holding utility.
    if weapon_def != Some(64) {
        AUTO_REVOLVER.lock().reset();
    }
    if weapon_def.and_then(group_index_for_weapon).is_none() {
        super::report_non_scan(Reason::WeaponUnknown);
        return None;
    }
    let group = active_group(rb);
    let stop_options = AutoStopOptions {
        ground: group.autostop,
        air: group.air_autostop,
        between_shots: group.stop_between_shots,
        on_land: group.stop_on_land,
    };
    let auto_scope = group.auto_scope;
    let delay_shot = group.delay_shot;
    let delay_shot_damage = group.delay_shot_damage;
    let min_damage = if group.min_damage_override {
        group.min_damage_override_value
    } else {
        group.min_damage
    } as f32;
    let max_fov = if limiter_cfg.enabled {
        group.max_fov.min(limiter_fov)
    } else {
        group.max_fov
    };
    let required_chance = if group.hitchance_override {
        group.hitchance_override_value
    } else {
        group.hitchance
    };
    drop(settings);

    // Detect if the previously engaged target died so kill_delay engages cleanly.
    if limiter_cfg.enabled {
        let mut tracked = LAST_TRACKED_TARGET.lock();
        if let Some(prev_addr) = *tracked {
            let snap = state.snapshot();
            let still_alive = snap
                .players
                .iter()
                .any(|p| p.address == prev_addr && p.alive);
            if !still_alive {
                *tracked = None;
                LIMITER_STATE
                    .lock()
                    .note_target_killed(Instant::now(), limiter_cfg.kill_delay_ms);
            }
        }
    }

    let apply_auto_revolver = |fired: bool| {
        REVOLVER_COCKING.store(false, Ordering::Relaxed);
        if !auto_revolver || weapon_def != Some(64) {
            return;
        }
        if fired {
            AUTO_REVOLVER.lock().reset();
            return;
        }
        let Some(rev) = super::weapon::revolver_state(cmd.client_tick()) else {
            AUTO_REVOLVER.lock().reset();
            return;
        };
        let ping_ms = state.snapshot().local_ping;
        let manual_secondary = cmd.buttons() & IN_ATTACK2 != 0;
        let action = AUTO_REVOLVER.lock().update(
            rev.tick,
            rev.next_primary_tick,
            rev.postpone_ready_tick,
            rev.clip,
            rev.in_reload,
            ping_ms,
            manual_secondary,
        );
        match action {
            AutoRevolverAction::HoldAttack => {
                REVOLVER_COCKING.store(true, Ordering::Relaxed);
                let _ = cmd.press_button(IN_ATTACK);
            }
            AutoRevolverAction::ReleaseAttack => {
                let _ = cmd.remove_buttons(IN_ATTACK);
                let _ = cmd.push_subtick_button(IN_ATTACK, 0.0, false);
            }
            AutoRevolverAction::None => {}
        }
    };

    if !auto_fire && cmd.buttons() & IN_ATTACK == 0 {
        apply_auto_revolver(false);
        super::report_non_scan(Reason::Disabled);
        return None;
    }

    let mut decision = evaluate_at(
        state,
        cmd.client_tick().max(0) as u32,
        cmd.primary_shot_tick(),
    );

    let needs_scope = auto_scope
        && decision.target.is_some()
        && matches!(decision.reason, Reason::Ready | Reason::LowChance)
        && is_sniper_unscoped();

    let stop_allowed = stop_options.ground
        || stop_options.air
        || stop_options.between_shots
        || stop_options.on_land;
    let stop_reason = decision.reason == Reason::LowChance
        || (stop_options.between_shots && decision.reason == Reason::WeaponNotReady);
    // Both stop modes use the selected target's measured HC, without an apex gate.
    if stop_allowed && decision.target.is_some() && stop_reason && !needs_scope {
        if super::autostop::apply_with_options(
            cmd,
            decision.hitchance,
            required_chance as f32,
            stop_options,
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
        apply_auto_revolver(false);
        return Some(decision);
    }

    let target = decision.target.unwrap();

    // Delay-shot gate: hold fire briefly while target moves fast and HC is unsettled.
    if dump_rules::should_delay_shot(
        delay_shot,
        delay_shot_damage,
        decision.hitchance,
        required_chance as f32,
        decision.damage,
        min_damage,
        target.health,
        target.velocity,
    ) {
        apply_auto_revolver(false);
        decision.fire = false;
        decision.reason = Reason::LowChance;
        super::report(decision.reason);
        return Some(decision);
    }

    // Limiter reaction-time / kill-delay gate.
    if limiter_cfg.enabled {
        *LAST_TRACKED_TARGET.lock() = Some(target.address);
        if !LIMITER_STATE
            .lock()
            .allow_fire(target.address, Instant::now(), limiter_cfg)
        {
            apply_auto_revolver(false);
            decision.fire = false;
            decision.reason = Reason::WeaponNotReady;
            super::report(decision.reason);
            return Some(decision);
        }
    }

    // When NoSpread is active, aim punch was already subtracted before the seed
    // search in scan.rs so the final shot angle preserves the exact server seed.
    let mut want = if no_spread {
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

    // Limiter angular slew clamp (aim_speed): step smoothly toward target before firing.
    if limiter_cfg.enabled && limiter_cfg.aim_speed_deg_per_sec > 0.0 {
        if let Some(current_view) = super::local_view_angles() {
            let (stepped, reached) =
                dump_rules::step_aim_angles(current_view, want, limiter_cfg.aim_speed_deg_per_sec);
            want = stepped;
            if !reached {
                if !silent {
                    let _ = super::silent::apply_angles(want);
                }
                decision.fire = false;
                decision.angles = want;
                decision.reason = Reason::WeaponNotReady;
                super::report(decision.reason);
                return Some(decision);
            }
        }
    }

    // Duck-peek assist: release crouch on the ready shot tick for a clean peek-shot.
    if duck_peek_assist && cmd.buttons() & IN_DUCK != 0 {
        let _ = cmd.remove_buttons(IN_DUCK);
        let _ = cmd.push_subtick_button(IN_DUCK, 0.0, false);
    }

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
        let written = if auto_fire {
            cmd.set_primary_shot(want)
        } else {
            cmd.set_shot_view_angles(want)
        };
        if !written {
            apply_auto_revolver(false);
            decision.fire = false;
            decision.reason = Reason::WriteFailed;
            super::report(decision.reason);
            return Some(decision);
        }
        crate::misc::camera::request_silent_view();
        apply_auto_revolver(true);
        super::antiaim::after_rage_shot(cmd, state, want);
        if let Some(target) = decision.target {
            crate::event_feed::note_intent(target.address);
        }
        return Some(decision);
    }
    if !super::silent::apply_angles(want) {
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
        apply_auto_revolver(true);
        super::antiaim::after_rage_shot(cmd, state, want);
        if let Some(target) = decision.target {
            crate::event_feed::note_intent(target.address);
        }
    } else {
        apply_auto_revolver(false);
        decision.fire = false;
        decision.reason = Reason::WriteFailed;
        super::report(decision.reason);
    }
    Some(decision)
}
