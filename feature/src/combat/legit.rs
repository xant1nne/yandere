// Config: command-thread only; visible corrections use synthetic mouse pixels.
// All features are opt-in. No sleeping, RNG search or target redirection in trigger.
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use yandere_config::settings::LegitGroup;
use yandere_core::{
    math::{angle_diff, QAngle},
    state::GameState,
    usercmd::{UserCmd, IN_ATTACK},
};

const DEFAULT_COMMAND_DT: f32 = 1.0 / 64.0;
const MAX_TRIGGER_DELAY_MS: i32 = 1000;
const MAX_HUMANIZED_ACCEL: f32 = 0.5;
const MAX_COMMAND_GAP: Duration = Duration::from_millis(100);
const MOUSE_ACK_TIMEOUT: Duration = Duration::from_millis(10);
const MOUSE_VIEW_EPSILON: f32 = 0.0001;
const HISTORY_EYE_MAX_DISTANCE: f32 = 16.0;
const MAX_TRIGGER_TARGETS: usize = 64;
const SEED_CAPSULE_SCALE: f32 = 0.8;
const TRIGGER_STAT_COUNT: usize = 12;
static TRIGGER_STATS: [AtomicU64; TRIGGER_STAT_COUNT] =
    [const { AtomicU64::new(0) }; TRIGGER_STAT_COUNT];
static LOCAL_WEAPON_FIRES: AtomicU64 = AtomicU64::new(0);
pub(crate) fn observe_local_fire() {
    LOCAL_WEAPON_FIRES.fetch_add(1, Ordering::Relaxed);
}
#[repr(usize)]
enum TriggerStage {
    Checked,
    TraceUnknown,
    NoEntity,
    MissingCapsules,
    CapsuleMiss,
    Blocked,
    Target,
    Delay,
    WeaponWait,
    SeedMiss,
    DamageGate,
    Fired,
}
impl TriggerStage {
    fn record(self) {
        TRIGGER_STATS[self as usize].fetch_add(1, Ordering::Relaxed);
    }
}
pub fn diagnostics() -> String {
    const NAMES: [&str; TRIGGER_STAT_COUNT] = [
        "checked",
        "trace_unknown",
        "no_entity",
        "missing_capsules",
        "capsule_miss",
        "blocked",
        "target",
        "delay",
        "weapon_wait",
        "seed_miss",
        "damage_gate",
        "published",
    ];
    let values: Vec<_> = NAMES
        .iter()
        .zip(&TRIGGER_STATS)
        .map(|(name, count)| format!("{name}={}", count.swap(0, Ordering::Relaxed)))
        .collect();
    let index = super::rage::active_group_index();
    let enabled = yandere_core::state()
        .try_settings()
        .is_some_and(|settings| {
            settings.combat.legit.enabled
                && index
                    .and_then(|i| settings.combat.legit.groups.get(i))
                    .is_some_and(|group| group.triggerbot || group.give_me_your_seed)
        });
    format!(
        "trigger: active_group={index:?} enabled={enabled} {} local_weapon_fire={}",
        values.join(" "),
        LOCAL_WEAPON_FIRES.swap(0, Ordering::Relaxed)
    )
}

fn trigger_damage_allowed(damage: f32, health: i32, minimum: i32, penetrated: bool) -> bool {
    damage.is_finite()
        && damage > 0.0
        && (!penetrated || damage >= minimum.clamp(1, 100).min(health.max(1)) as f32)
}

#[derive(Default)]
struct TriggerClock {
    target: usize,
    since: Option<Instant>,
}
impl TriggerClock {
    fn ready(&mut self, target: usize, now: Instant, delay: Duration) -> bool {
        if target == 0 {
            self.target = 0;
            self.since = None;
            return false;
        }
        if self.target != target {
            self.target = target;
            self.since = Some(now);
        }
        self.since
            .is_some_and(|start| now.saturating_duration_since(start) >= delay)
    }
}
#[derive(Default)]
struct Runtime {
    trigger: TriggerClock,
    pawn: usize,
    weapon: usize,
    group: usize,
    punch: QAngle,
    shots: i32,
    last_command: i32,
    last_time: Option<Instant>,
    last_step: [f32; 2],
    aim_target: usize,
    mouse_view: Option<QAngle>,
    mouse_sent: Option<Instant>,
}
impl Runtime {
    fn awaiting_mouse(&self, view: QAngle, now: Instant) -> bool {
        self.mouse_view
            .zip(self.mouse_sent)
            .is_some_and(|(previous, sent)| {
                now.saturating_duration_since(sent) < MOUSE_ACK_TIMEOUT
                    && angle_diff(view.pitch, previous.pitch).abs() < MOUSE_VIEW_EPSILON
                    && angle_diff(view.yaw, previous.yaw).abs() < MOUSE_VIEW_EPSILON
            })
    }
}
static RUNTIME: Mutex<Runtime> = Mutex::new(Runtime {
    trigger: TriggerClock {
        target: 0,
        since: None,
    },
    pawn: 0,
    weapon: 0,
    group: 0,
    punch: QAngle {
        pitch: 0.0,
        yaw: 0.0,
        roll: 0.0,
    },
    shots: 0,
    last_command: -1,
    last_time: None,
    last_step: [0.0; 2],
    aim_target: 0,
    mouse_view: None,
    mouse_sent: None,
});
pub fn reset() {
    *RUNTIME.lock() = Runtime::default();
    super::silent::reset_subpixel();
}
pub fn active(group: &LegitGroup) -> bool {
    group.aimbot || group.triggerbot || group.give_me_your_seed || group.rcs || group.standalone_rcs
}
fn eased_step(previous: [f32; 2], desired: [f32; 2], strength: i32) -> [f32; 2] {
    if strength <= 0 {
        return desired;
    }
    let strength = strength.clamp(0, 100) as f32 / 100.0;
    std::array::from_fn(|i| {
        let limit = MAX_HUMANIZED_ACCEL / strength.max(0.01);
        let next = previous[i] + (desired[i] - previous[i]).clamp(-limit, limit);
        // Stop at the target instead of carrying momentum past it.
        if desired[i] == 0.0 || next.signum() != desired[i].signum() {
            0.0
        } else {
            next.signum() * next.abs().min(desired[i].abs())
        }
    })
}
fn recoil_step(
    previous: QAngle,
    previous_shots: i32,
    punch: QAngle,
    shots: i32,
    strength: f32,
) -> [f32; 2] {
    if previous_shots <= 0 || shots < previous_shots {
        return [0.0; 2];
    }
    [
        (previous.pitch - punch.pitch) * strength,
        (previous.yaw - punch.yaw) * strength,
    ]
}
fn aim_step(error: [f32; 2], smooth: i32, dt: f32) -> [f32; 2] {
    let smooth_f = smooth.clamp(0, 100) as f32;
    let dt = dt.clamp(0.001, 1.0 / 32.0);
    // Responsive exponential smoothing: smooth=0 is fast (~41%/tick), smooth=8 is crisp legit (~22%/tick),
    // smooth=40+ is slow & soft, bounded to 180 deg/s so it never snaps unnaturally.
    let rate = 34.0 / (1.0 + smooth_f * 0.14);
    let gain = 1.0 - (-dt * rate).exp();
    let step = error.map(|e| e * gain);
    let length = step[0].hypot(step[1]);
    let limit = 180.0 * dt;
    let scale = if length > limit { limit / length } else { 1.0 };
    step.map(|e| e * scale)
}

pub fn run(cmd: UserCmd, state: &GameState, strafe: &mut crate::movement::QuantizedStrafe) {
    let (enabled, group, group_index) = {
        let Some(settings) = state.try_settings() else {
            reset();
            return;
        };
        let Some(index) = super::rage::active_group_index() else {
            reset();
            return;
        };
        let Some(group) = settings.combat.legit.groups.get(index) else {
            reset();
            return;
        };
        (settings.combat.legit.enabled, group.clone(), index)
    };
    if !enabled || !active(&group) {
        reset();
        return;
    }
    // The command may be a replay of our AA pose. Visible aim uses the mouse view.
    let Some(view) = super::local_view_angles().or_else(|| cmd.view_angles()) else {
        super::report(super::Reason::ViewUnknown);
        reset();
        return;
    };
    let Some(snapshot) = state.try_snapshot().map(|snapshot| snapshot.clone()) else {
        reset();
        return;
    };
    if !snapshot.valid || !snapshot.local_alive {
        reset();
        return;
    }
    let Some(eye) = UserCmd::local_eye_position() else {
        reset();
        return;
    };
    let Some(weapon_id) = active_weapon() else {
        reset();
        return;
    };
    let now = Instant::now();
    let command = cmd.command_number() as i32;
    let mut runtime = RUNTIME.lock();
    if runtime.pawn != snapshot.local_address
        || runtime.weapon != weapon_id
        || runtime.group != group_index
        || runtime
            .last_time
            .is_some_and(|t| now.saturating_duration_since(t) > MAX_COMMAND_GAP)
    {
        *runtime = Runtime::default();
    }
    let replay = command != 0 && runtime.last_time.is_some() && runtime.last_command == command;
    runtime.pawn = snapshot.local_address;
    runtime.weapon = weapon_id;
    runtime.group = group_index;
    runtime.last_command = command;
    let dt = runtime.last_time.map_or(DEFAULT_COMMAND_DT, |t| {
        now.saturating_duration_since(t).as_secs_f32()
    });
    if !replay {
        runtime.last_time = Some(now);
    }
    let recoil = (group.rcs || group.standalone_rcs || group.triggerbot || group.give_me_your_seed)
        .then(super::weapon::aim_punch)
        .flatten();
    let (shots, punch) = recoil
        .map(|(_, shots, p)| (shots, p))
        .unwrap_or((0, QAngle::default()));
    let rcs_on = group.rcs || group.standalone_rcs;
    let rcs_active = rcs_on && recoil.is_some() && shots >= group.rcs_start_shots.clamp(1, 10);
    let strength = if group.rcs {
        group.rcs_strength
    } else {
        group.standalone_rcs_strength
    }
    .clamp(0, 100) as f32
        / 100.0;
    let decision = group
        .aimbot
        .then(|| super::run_legit(state, cmd.client_tick().max(0) as u32, runtime.aim_target));
    if let Some(d) = decision.filter(|d| group.autostop && d.fire && d.target.is_some()) {
        // Keep the acquired point stable; measure accuracy for this target
        // instead of changing acquisition to another hitbox with a higher HC.
        if let (Some(target), Some(weapon)) = (
            snapshot
                .players
                .iter()
                .find(|p| d.target.is_some_and(|t| t.address == p.address)),
            super::weapon::Weapon::read(cmd.client_tick()),
        ) {
            let chance = super::math::entity_hitchance(
                d.angles,
                |seed| weapon.offset(seed),
                |direction| {
                    Some(
                        super::math::ray_box(
                            eye,
                            direction,
                            weapon.ballistics.range,
                            target.bounds_min,
                            target.bounds_max,
                        )
                        .is_some(),
                    )
                },
            );
            if let Some(chance) = chance {
                if super::autostop::apply(cmd, chance, group.trigger_hitchance as f32, true, true) {
                    strafe.cancel();
                }
            }
        }
    }
    let aiming = decision.filter(|d| {
        d.target.is_some() && matches!(d.reason, super::Reason::Ready | super::Reason::LowChance)
    });
    let mut step = [0.0; 2];
    if let Some(decision) = aiming {
        let target = decision.target.unwrap().address;
        if runtime.aim_target != target {
            runtime.last_step = [0.0; 2];
        }
        runtime.aim_target = target;
        let desired = QAngle::new(
            decision.angles.pitch
                - if rcs_active {
                    punch.pitch * strength
                } else {
                    0.0
                },
            decision.angles.yaw
                - if rcs_active {
                    punch.yaw * strength
                } else {
                    0.0
                },
            0.0,
        );
        step = aim_step(
            [
                angle_diff(desired.pitch, view.pitch),
                angle_diff(desired.yaw, view.yaw),
            ],
            group.smooth,
            dt,
        );
    } else {
        runtime.aim_target = 0;
        runtime.last_step = [0.0; 2];
        // Standalone RCS follows changes in punch, never yanks back on release.
        if group.standalone_rcs && rcs_active {
            step = recoil_step(
                runtime.punch,
                runtime.shots,
                punch,
                shots,
                group.standalone_rcs_strength.clamp(0, 100) as f32 / 100.0,
            );
        }
    }
    if !replay {
        runtime.punch = punch;
        runtime.shots = shots;
    }
    // Easing is for target acquisition. Standalone recoil uses the full delta
    // so its correction is not lost to a per-command acceleration clamp.
    if group.humanize && runtime.aim_target != 0 {
        step = eased_step(runtime.last_step, step, group.humanize_strength);
    }
    if !replay {
        runtime.last_step = step;
    }
    let mut effective_view = view;
    if !replay && step[0].abs() + step[1].abs() > 0.0001 {
        if group.direct_aim {
            let next_view = QAngle::new(
                (view.pitch + step[0]).clamp(-89.0, 89.0),
                view.yaw + step[1],
                0.0,
            )
            .normalized();
            if crate::misc::camera::write_real_view(next_view) && cmd.set_view_angles(next_view) {
                effective_view = next_view;
            } else {
                runtime.trigger.ready(0, now, Duration::ZERO);
                super::report(super::Reason::WriteFailed);
                return;
            }
        } else if !runtime.awaiting_mouse(view, now) {
            let Some((dx, dy)) = super::silent::apply_delta(step[0], step[1]) else {
                runtime.trigger.ready(0, now, Duration::ZERO);
                super::report(super::Reason::WriteFailed);
                return;
            };
            if dx != 0 || dy != 0 {
                runtime.mouse_view = Some(view);
                runtime.mouse_sent = Some(now);
            }
        }
    }
    run_trigger(
        cmd,
        &snapshot,
        effective_view,
        recoil.map(|(_, _, p)| p),
        &group,
        &mut runtime.trigger,
        strafe,
        now,
    );
}

struct TriggerCandidate<'a> {
    player: &'a yandere_core::state::PlayerSnapshot,
    capsules: Vec<super::hitbox::Capsule>,
    damage: f32,
    penetrated: bool,
}

fn trigger_candidate<'a>(
    snapshot: &'a yandere_core::state::Snapshot,
    eye: yandere_core::math::Vec3,
    direction: yandere_core::math::Vec3,
    weapon: &super::weapon::Weapon,
    group: &LegitGroup,
) -> Option<TriggerCandidate<'a>> {
    let Some(hit) = yandere_core::trace::shot_trace_checked(
        eye,
        direction.scale(weapon.ballistics.range),
        snapshot.local_address,
    ) else {
        TriggerStage::TraceUnknown.record();
        return None;
    };
    if hit.all_solid {
        TriggerStage::Blocked.record();
        return None;
    }
    let ffa = crate::cvar::read_command_number("mp_teammates_are_enemies")
        .is_some_and(|value| value.is_finite() && value != 0.0);
    let direct = snapshot.players.iter().any(|p| {
        p.address == hit.hit_entity && super::target::is_enemy(p, snapshot.local_address, ffa)
    });
    if !direct && !group.autowall {
        TriggerStage::NoEntity.record();
        return None;
    }
    let mut nearest = None;
    let mut nearest_distance = f32::INFINITY;
    let mut geometry_found = false;
    for player in snapshot
        .players
        .iter()
        .filter(|p| super::target::is_enemy(p, snapshot.local_address, ffa))
        .take(MAX_TRIGGER_TARGETS)
    {
        if direct && player.address != hit.hit_entity {
            continue;
        }
        let mut capsules = super::hitbox::capsules(player.address, &group.hitboxes);
        if capsules.is_empty() {
            capsules = super::hitbox::bone_capsules(player.address, &group.hitboxes);
        }
        if group.give_me_your_seed {
            for capsule in &mut capsules {
                capsule.radius *= SEED_CAPSULE_SCALE;
            }
        }
        geometry_found |= !capsules.is_empty();
        let contact = capsules
            .iter()
            .filter_map(|capsule| {
                capsule
                    .ray_entry(eye, direction, weapon.ballistics.range)
                    .map(|distance| (*capsule, distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let Some((capsule, distance)) = contact else {
            continue;
        };
        if distance >= nearest_distance {
            continue;
        }
        nearest_distance = distance;
        nearest = Some((player, capsules, capsule));
    }
    let Some((player, capsules, capsule)) = nearest else {
        if direct {
            // Source 2's own TraceShape already confirmed a direct crosshair hit on this enemy.
            // If reconstructed capsules missed slightly (e.g. crouched/moving model), accept
            // the confirmed hit as long as any body hitbox is enabled or the hit point is near head height.
            if let Some(target_player) = snapshot.players.iter().find(|p| {
                p.address == hit.hit_entity
                    && super::target::is_enemy(p, snapshot.local_address, ffa)
            }) {
                let dist = (hit.fraction * weapon.ballistics.range).max(1.0);
                let hit_pt = eye.add(direction.scale(dist));
                let rel_z = hit_pt.z - target_player.origin.z;
                let any_body = group.hitboxes[1]
                    || group.hitboxes[2]
                    || group.hitboxes[3]
                    || group.hitboxes[4];
                let hit_head = rel_z >= 52.0;
                let allowed = if hit_head {
                    group.hitboxes[0] || any_body
                } else {
                    any_body || !group.hitboxes.iter().any(|&h| h)
                };
                if allowed {
                    let hit_group = if hit_head {
                        super::math::HitGroup::Head
                    } else {
                        super::math::HitGroup::Chest
                    };
                    let damage = weapon.ballistics.damage(
                        dist,
                        hit_group,
                        target_player.armor as f32,
                        target_player.helmet,
                    )?;
                    return Some(TriggerCandidate {
                        player: target_player,
                        capsules: Vec::new(),
                        damage,
                        penetrated: false,
                    });
                }
            }
        }
        if geometry_found {
            TriggerStage::CapsuleMiss.record();
        } else {
            TriggerStage::MissingCapsules.record();
        }
        return None;
    };
    let damage = if direct {
        weapon.ballistics.damage(
            nearest_distance,
            capsule.group,
            player.armor as f32,
            player.helmet,
        )?
    } else {
        let (_, damage, power, modifier, range) = super::weapon::penetration_parameters()?;
        let Some(incoming) = yandere_core::trace::autowall_damage(
            eye,
            direction,
            range,
            snapshot.local_address,
            player.address,
            snapshot.local_team,
            damage,
            power,
            modifier,
        ) else {
            TriggerStage::Blocked.record();
            return None;
        };
        weapon
            .ballistics
            .scale_hit(incoming, capsule.group, player.armor as f32, player.helmet)?
    };
    Some(TriggerCandidate {
        player,
        capsules,
        damage,
        penetrated: !direct,
    })
}

fn run_trigger(
    cmd: UserCmd,
    snapshot: &yandere_core::state::Snapshot,
    view: QAngle,
    punch: Option<QAngle>,
    group: &LegitGroup,
    clock: &mut TriggerClock,
    strafe: &mut crate::movement::QuantizedStrafe,
    now: Instant,
) {
    if !(group.triggerbot || group.give_me_your_seed) || cmd.buttons() & IN_ATTACK != 0 {
        clock.ready(0, now, Duration::ZERO);
        return;
    }
    TriggerStage::Checked.record();
    let punch_angles = punch.unwrap_or_default();
    let ballistic = super::weapon::ballistic_view(view, punch_angles).unwrap_or(view);
    let needs_accuracy = group.give_me_your_seed || group.trigger_hitchance > 0;
    let Some(weapon) = super::weapon::Weapon::read_for_scan(cmd.client_tick(), needs_accuracy)
    else {
        TriggerStage::WeaponWait.record();
        clock.ready(0, now, Duration::ZERO);
        super::report(super::Reason::WeaponUnknown);
        return;
    };
    let Some(mut eye) = UserCmd::local_eye_position() else {
        clock.ready(0, now, Duration::ZERO);
        return;
    };
    let (shot_tick, shot_position) = cmd.trigger_shot_sample().unwrap_or((None, None));
    if group.give_me_your_seed {
        if let Some(recorded) = shot_position.filter(|point| {
            point.length_sqr() > 1.0 && point.distance_to(eye) < HISTORY_EYE_MAX_DISTANCE
        }) {
            eye = recorded;
        }
    }
    let center = trigger_candidate(snapshot, eye, ballistic.forward(), &weapon, group);
    let seeded = if group.give_me_your_seed {
        let tick = shot_tick.unwrap_or(weapon.tick);
        weapon
            .seeded_direction_at(ballistic, ballistic, tick)
            .and_then(|ray| trigger_candidate(snapshot, eye, ray, &weapon, group))
    } else {
        None
    };
    let Some(acquired) = center.as_ref().or(seeded.as_ref()) else {
        clock.ready(0, now, Duration::ZERO);
        yandere_core::state::set_combat_status("Trigger: shot ray misses eligible capsules");
        return;
    };
    TriggerStage::Target.record();
    let delayed = clock.ready(
        acquired.player.address,
        now,
        Duration::from_millis(group.trigger_delay.clamp(0, MAX_TRIGGER_DELAY_MS) as u64),
    );
    if !delayed || !weapon.ready {
        if !delayed {
            TriggerStage::Delay.record();
        }
        if !weapon.ready {
            TriggerStage::WeaponWait.record();
            super::report(super::Reason::WeaponNotReady);
        }
        return;
    }
    let candidate = if group.give_me_your_seed {
        let Some(candidate) = seeded
            .as_ref()
            .filter(|c| c.player.address == acquired.player.address)
        else {
            TriggerStage::SeedMiss.record();
            yandere_core::state::set_combat_status(
                "Trigger: current spread ray misses acquired target",
            );
            return;
        };
        candidate
    } else {
        acquired
    };
    if !trigger_damage_allowed(
        candidate.damage,
        candidate.player.health,
        group.min_damage,
        candidate.penetrated,
    ) {
        TriggerStage::DamageGate.record();
        super::report(super::Reason::LowDamage);
        return;
    }
    if !group.give_me_your_seed && group.trigger_hitchance > 0 && !candidate.capsules.is_empty() {
        let chance = super::math::entity_hitchance(
            ballistic,
            |sample| weapon.offset(sample),
            |ray| {
                Some(candidate.capsules.iter().any(|capsule| {
                    capsule
                        .ray_entry(eye, ray, weapon.ballistics.range)
                        .is_some()
                }))
            },
        );
        if !chance.is_some_and(|value| value >= group.trigger_hitchance.clamp(0, 100) as f32) {
            super::report(if chance.is_some() {
                super::Reason::LowChance
            } else {
                super::Reason::AccuracyUnknown
            });
            if group.autostop
                && chance.is_some_and(|value| {
                    super::autostop::apply(cmd, value, group.trigger_hitchance as f32, true, true)
                })
            {
                strafe.cancel();
            }
            return;
        }
    }
    // Re-evaluate every native command; never redirect a shot to an aim target
    // that the current ballistic ray did not hit.
    if cmd.set_trigger_shot(view) {
        TriggerStage::Fired.record();
        crate::event_feed::note_intent(candidate.player.address);
        yandere_core::state::set_combat_status("Trigger: attack command published");
    } else {
        super::report(super::Reason::WriteFailed);
    }
}

fn active_weapon() -> Option<usize> {
    use yandere_config::offsets::{PAWN_WEAPON_SERVICES, WEAPON_SERVICE_ACTIVE};
    unsafe {
        let pawn = yandere_core::pawn::Pawn::local().filter(|p| p.alive())?;
        let services = yandere_core::memory::read_ptr(pawn.address + PAWN_WEAPON_SERVICES)?;
        let handle = yandere_core::memory::read::<u32>(services + WEAPON_SERVICE_ACTIVE)?;
        if handle == 0 || handle == u32::MAX {
            return None;
        }
        yandere_core::entity::EntityList::slot((handle & 0x7fff) as usize)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trigger_min_damage_filters_only_wallbangs_and_allows_lethal_damage() {
        assert!(trigger_damage_allowed(30.0, 100, 82, false));
        assert!(!trigger_damage_allowed(30.0, 100, 82, true));
        assert!(trigger_damage_allowed(30.0, 20, 82, true));
        assert!(!trigger_damage_allowed(0.0, 20, 1, false));
        assert!(!trigger_damage_allowed(f32::NAN, 20, 1, true));
    }
    #[test]
    fn mouse_correction_waits_for_observation_without_freezing_input() {
        let now = Instant::now();
        let view = QAngle::new(1.0, 179.0, 0.0);
        let state = Runtime {
            mouse_view: Some(view),
            mouse_sent: Some(now),
            ..Runtime::default()
        };
        assert!(state.awaiting_mouse(view, now + Duration::from_millis(5)));
        assert!(!state.awaiting_mouse(QAngle::new(1.0, 179.1, 0.0), now + Duration::from_millis(5)));
        assert!(!state.awaiting_mouse(view, now + MOUSE_ACK_TIMEOUT));
    }
    #[test]
    fn smooth_is_monotonic_bounded_and_independent_of_callback_rate() {
        for smooth in [0, 20, 50, 80, 100] {
            let mut error = [0.1, -0.1];
            let mut half_error = error;
            for _ in 0..64 {
                let step = aim_step(error, smooth, 1.0 / 64.0);
                assert!(step[0] >= 0.0 && step[0] <= error[0]);
                error = [error[0] - step[0], error[1] - step[1]];
            }
            for _ in 0..128 {
                let step = aim_step(half_error, smooth, 1.0 / 128.0);
                half_error = [half_error[0] - step[0], half_error[1] - step[1]];
            }
            assert!((error[0] - half_error[0]).abs() < 0.00001);
            assert!(
                aim_step([90.0, 90.0], smooth, 1.0 / 64.0)[0]
                    .hypot(aim_step([90.0, 90.0], smooth, 1.0 / 64.0)[1])
                    <= 180.0 / 64.0 + 0.0001
            );
        }
    }
    #[test]
    fn delay_requires_continuous_same_target_and_resets_on_loss() {
        let mut clock = TriggerClock::default();
        let t = Instant::now();
        let d = Duration::from_millis(50);
        assert!(!clock.ready(1, t, d));
        assert!(!clock.ready(1, t + Duration::from_millis(49), d));
        assert!(clock.ready(1, t + d, d));
        assert!(!clock.ready(2, t + d, d));
        assert!(!clock.ready(0, t + d, d));
        assert!(!clock.ready(2, t + d, d));
        assert!(clock.ready(2, t + Duration::from_millis(100), d));
    }
    #[test]
    fn humanize_bounds_acceleration_and_never_overshoots_or_reverses() {
        assert_eq!(eased_step([0.0; 2], [20.0, -20.0], 100), [0.5, -0.5]);
        assert_eq!(eased_step([5.0, -5.0], [0.1, -0.1], 100), [0.1, -0.1]);
        assert_eq!(eased_step([5.0, -5.0], [-1.0, 1.0], 100), [0.0, 0.0]);
        assert_eq!(eased_step([5.0, -5.0], [0.0, 0.0], 100), [0.0, 0.0]);
        assert_eq!(eased_step([0.0; 2], [20.0, -20.0], 0), [20.0, -20.0]);
    }
    #[test]
    fn recoil_follows_delta_but_does_not_pull_back_after_reset() {
        let previous = QAngle::new(2.0, -1.0, 0.0);
        let punch = QAngle::new(3.0, -2.0, 0.0);
        assert_eq!(recoil_step(previous, 2, punch, 3, 0.5), [-0.5, 0.5]);
        assert_eq!(
            recoil_step(previous, 2, QAngle::default(), 0, 1.0),
            [0.0; 2]
        );
        assert_eq!(recoil_step(QAngle::default(), 0, punch, 5, 1.0), [0.0; 2]);
    }
}
