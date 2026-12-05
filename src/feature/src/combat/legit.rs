// Config: command-thread only; visible corrections use synthetic mouse pixels.
// All features are opt-in. No sleeping, RNG search or target redirection in trigger.
use parking_lot::Mutex;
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
const MOUSE_ACK_TIMEOUT: Duration = Duration::from_millis(32);
const MOUSE_VIEW_EPSILON: f32 = 0.0001;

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
    let smooth = smooth.clamp(0, 100) as f32 / 100.0;
    let dt = dt.clamp(0.001, 1.0 / 32.0);
    let gain = 1.0 - (-dt / (0.06 + 0.71 * smooth * smooth)).exp();
    let step = error.map(|e| e * gain);
    let length = step[0].hypot(step[1]);
    let limit = (180.0 - 120.0 * smooth) * dt;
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
    let strength = if group.standalone_rcs {
        group.standalone_rcs_strength
    } else {
        group.rcs_strength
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
            step = recoil_step(runtime.punch, runtime.shots, punch, shots, strength);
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
    let awaiting_mouse = runtime.awaiting_mouse(view, now);
    if !replay && !awaiting_mouse && step[0].abs() + step[1].abs() > 0.0001 {
        let Some((dx, dy)) = super::silent::apply_delta(step[0], step[1]) else {
            runtime.trigger.ready(0, now, Duration::ZERO);
            super::report(super::Reason::WriteFailed);
            return;
        };
        if dx != 0 || dy != 0 {
            runtime.mouse_view = Some(view);
            runtime.mouse_sent = Some(now);
        }
        // Trigger below evaluates this command's existing view, before the
        // synthetic mouse correction arrives; it never fires at a future pose.
    }
    if !(group.triggerbot || group.give_me_your_seed)
        || recoil.is_none()
        || cmd.buttons() & IN_ATTACK != 0
    {
        if (group.triggerbot || group.give_me_your_seed) && recoil.is_none() {
            super::report(super::Reason::AccuracyUnknown);
        }
        runtime.trigger.ready(0, now, Duration::ZERO);
        return;
    }
    let Some(weapon) = super::weapon::Weapon::read(cmd.client_tick()) else {
        super::report(super::Reason::WeaponUnknown);
        runtime.trigger.ready(0, now, Duration::ZERO);
        return;
    };
    let ballistic_view = QAngle::new(view.pitch + punch.pitch, view.yaw + punch.yaw, 0.0);
    let trace_target = |direction: yandere_core::math::Vec3| {
        yandere_core::trace::shot_trace_checked(
            eye,
            direction.scale(weapon.ballistics.range),
            snapshot.local_address,
        )
        .filter(|hit| !hit.all_solid && hit.fraction < 1.0)
        .and_then(|hit| {
            snapshot
                .players
                .iter()
                .find(|p| p.address == hit.hit_entity && p.enemy && p.alive)
        })
    };
    let center = trace_target(ballistic_view.forward());
    let seeded = if group.give_me_your_seed {
        let shot_tick = cmd.primary_shot_tick().unwrap_or(weapon.tick);
        weapon
            .seeded_direction_at(view, ballistic_view, shot_tick)
            .and_then(trace_target)
    } else {
        None
    };
    // Keep acquisition delay running while the center stays on the same player;
    // an unfavorable seed is a wait, not a lost/reacquired target.
    let Some(target) = center.or(seeded) else {
        super::report(super::Reason::NoTarget);
        runtime.trigger.ready(0, now, Duration::ZERO);
        return;
    };
    let ready = runtime.trigger.ready(
        target.address,
        now,
        Duration::from_millis(group.trigger_delay.clamp(0, MAX_TRIGGER_DELAY_MS) as u64),
    );
    if !ready || !weapon.ready {
        if !weapon.ready {
            super::report(super::Reason::WeaponNotReady);
        }
        return;
    }
    if group.give_me_your_seed {
        if !seeded.is_some_and(|hit| hit.address == target.address) {
            yandere_core::state::set_combat_status("Seed trigger: current seed misses target");
            return;
        }
    } else {
        // Ordinary trigger keeps its configured probability threshold. A known
        // seeded hit must not be rejected by an unrelated Monte Carlo estimate.
        let chance = super::math::entity_hitchance(
            ballistic_view,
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
        if !chance.is_some_and(|value| value >= group.trigger_hitchance.clamp(0, 100) as f32) {
            super::report(if chance.is_some() {
                super::Reason::LowChance
            } else {
                super::Reason::AccuracyUnknown
            });
            if group.autostop {
                if let Some(chance) = chance {
                    if super::autostop::apply(
                        cmd,
                        chance,
                        group.trigger_hitchance as f32,
                        true,
                        true,
                    ) {
                        strafe.cancel();
                    }
                }
            }
            return;
        }
    }
    // Preserve the same mouse view in base and indexed shot data. Replays
    // publish the attack again, but never enqueue the mouse correction again.
    if cmd.set_primary_shot(view) {
        crate::event_feed::note_intent(target.address);
        super::report(super::Reason::Ready);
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
