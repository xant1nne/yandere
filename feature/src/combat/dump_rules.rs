// Config: second-payload damage rules (0x1466d0/0x37240), ranking prefix (0x186ec0),
// and ported ragebot.cpp algorithms (64-seed ForceShot refinement, TryRefine ranking,
// limiters, delay-shot gate, and knifebot geometry).
// Offsets: none; our cvar reader, snapshots and measured scan results supply inputs.
use std::time::{Duration, Instant};
use yandere_core::math::{QAngle, Vec3};

use super::{math::HitGroup, Decision};

const COUNTER_TERRORIST_TEAM: i32 = 3;
const DEFAULT_DAMAGE_SCALE: f32 = 1.0;
const SIMILAR_PROBABILITY: f32 = 0.15;
const MEDIUM_PROBABILITY: f32 = 0.07;
const SHOT_COUNT_PROBABILITY: f32 = 0.6;
const MAX_RANKED_SHOTS: f32 = 6.0;
const TICK_INTERVAL: f32 = 1.0 / 64.0;

/// 64-pair spiral spread grid ported from ragebot.cpp (`kSpreadPattern[64]`).
pub(super) const SPREAD_PATTERN: [(f32, f32); 64] = [
    (0.125000, 0.000000),
    (-0.130350, 0.119411),
    (0.018928, -0.215677),
    (0.152110, 0.198400),
    (-0.275236, -0.048685),
    (0.258346, -0.164339),
    (-0.085856, 0.319380),
    (-0.162956, -0.313760),
    (0.352246, 0.128639),
    (-0.365380, 0.150824),
    (0.175717, -0.375498),
    (0.129594, 0.413165),
    (-0.389946, -0.225981),
    (0.456798, -0.100427),
    (-0.278433, 0.396043),
    (-0.064256, -0.495854),
    (0.394092, 0.332140),
    (-0.529877, 0.021913),
    (0.386214, -0.384335),
    (-0.025821, 0.558420),
    (-0.367013, -0.439803),
    (0.581066, 0.078181),
    (-0.492087, 0.342382),
    (0.134404, -0.597441),
    (0.310740, 0.542278),
    (-0.607226, -0.193719),
    (0.589627, -0.272425),
    (-0.255353, 0.610160),
    (-0.227830, -0.633418),
    (0.606049, 0.318520),
    (-0.672982, 0.177398),
    (0.382428, -0.594768),
    (0.121626, 0.707695),
    (-0.576262, -0.446287),
    (0.736985, -0.061060),
    (-0.509308, 0.550550),
    (0.003707, -0.760336),
    (0.517724, 0.570712),
    (-0.777294, -0.072038),
    (0.629735, -0.477948),
    (-0.143255, 0.787466),
    (-0.431461, -0.685632),
    (0.790530, 0.216650),
    (-0.737688, 0.378571),
    (0.291485, -0.786233),
    (0.319654, 0.785221),
    (-0.774394, -0.366999),
    (0.827585, -0.255154),
    (-0.442413, 0.754914),
    (-0.185580, -0.864182),
    (0.727758, 0.516956),
    (-0.894467, 0.111483),
    (0.589838, -0.692976),
    (0.033482, 0.917948),
    (-0.650696, -0.660280),
    (0.934194, 0.047759),
    (-0.727517, 0.601119),
    (0.131537, -0.942840),
    (0.544522, 0.790804),
    (-0.943590, -0.217112),
    (0.849422, -0.481256),
    (-0.303713, 0.936220),
    (-0.411740, -0.902688),
    (0.920581, 0.390551),
];

fn normalize_safe(v: Vec3) -> Vec3 {
    let len_sqr = v.length_sqr();
    if !len_sqr.is_finite() || len_sqr <= 0.0 {
        return Vec3::default();
    }
    let len = len_sqr.sqrt();
    if len <= 1e-5 {
        return v;
    }
    v.scale(1.0 / len)
}

fn build_shot_basis(eye: Vec3, point: Vec3) -> (Vec3, Vec3, Vec3) {
    let forward = normalize_safe(point.sub(eye));
    let right = if forward.x.abs() < 0.001 && forward.y.abs() < 0.001 {
        Vec3::new(0.0, 1.0, 0.0)
    } else {
        normalize_safe(Vec3::new(-forward.y, forward.x, 0.0))
    };
    let up = Vec3::new(
        right.y * forward.z - right.z * forward.y,
        right.z * forward.x - right.x * forward.z,
        right.x * forward.y - right.y * forward.x,
    );
    (forward, right, up)
}

/// Port of `ForceShot` + `HitChance` point-shift (`ragebot.cpp:15199-15359`).
/// Runs 1..=3 passes with decreasing spread scale, shifting the aimpoint onto
/// the average hitting ray direction and returning `(best_point, best_chance_pct)`.
pub(super) fn refine_point_with_spread(
    eye: Vec3,
    original_point: Vec3,
    spread_cone: f32,
    iterations: usize,
    minimum_scale: f32,
    mut hit_ray: impl FnMut(Vec3) -> bool,
) -> (Vec3, f32) {
    if !spread_cone.is_finite() || spread_cone <= 1e-6 {
        return (original_point, 100.0);
    }
    let passes = iterations.clamp(1, 3);
    let min_scale = minimum_scale.clamp(0.1, 1.0);
    let mut current = original_point;
    let mut best_point = original_point;
    let mut best_chance = 0.0f32;

    for pass in 0..passes {
        let scale = if passes == 1 {
            1.0
        } else {
            1.0 - (1.0 - min_scale) * (pass as f32) / ((passes - 1) as f32)
        };
        let cone = spread_cone * scale;
        let (forward, right, up) = build_shot_basis(eye, current);
        if forward.length_sqr() <= 1e-6 {
            break;
        }
        let mut hits = 0u32;
        let mut dir_sum = Vec3::default();
        for &(sx, sy) in &SPREAD_PATTERN {
            let dir = normalize_safe(forward.add(right.scale(sx * cone)).add(up.scale(sy * cone)));
            if hit_ray(dir) {
                hits += 1;
                dir_sum = dir_sum.add(dir);
            }
        }
        let chance = (hits as f32) * (100.0 / 64.0);
        if chance > best_chance {
            best_chance = chance;
            best_point = current;
        }
        if hits == 64 {
            return (current, 100.0);
        }
        if hits == 0 {
            break;
        }
        let average = normalize_safe(dir_sum.scale(1.0 / hits as f32));
        let delta = current.sub(eye);
        let along = delta.dot(average);
        if along > 0.0 && along.is_finite() {
            let shifted = eye.add(average.scale(along));
            if shifted.x.is_finite() && shifted.y.is_finite() && shifted.z.is_finite() {
                current = shifted;
            }
        }
    }
    (best_point, best_chance)
}

/// Ported `delay_shot` / `delay_shot_damage` gate (`ragebot.cpp` `cfg_delay_shot`).
/// Holds fire when target is moving rapidly or hitchance has room to settle,
/// unless the shot is already lethal or clears the elevated damage floor.
pub(super) fn should_delay_shot(
    delay_shot: bool,
    delay_shot_damage: bool,
    hitchance: f32,
    required_hitchance: f32,
    damage: f32,
    min_damage: f32,
    target_health: i32,
    target_velocity: Vec3,
) -> bool {
    if !delay_shot {
        return false;
    }
    if damage >= target_health.max(1) as f32 {
        return false;
    }
    if delay_shot_damage && damage >= (min_damage.max(1.0) * 1.5).min(target_health.max(1) as f32) {
        return false;
    }
    let speed_2d = target_velocity.x.hypot(target_velocity.y);
    let settled_hc = (required_hitchance + 15.0).min(90.0);
    speed_2d > 110.0 && hitchance < settled_hc
}

#[derive(Clone, Copy, Debug)]
pub(super) struct LimiterConfig {
    pub enabled: bool,
    pub aim_speed_deg_per_sec: f32,
    pub reaction_time_ms: i32,
    pub kill_delay_ms: i32,
}

#[derive(Debug, Default)]
pub(super) struct LimiterState {
    active_target: Option<usize>,
    acquired_at: Option<Instant>,
    kill_cooldown_until: Option<Instant>,
}

impl LimiterState {
    pub const fn new() -> Self {
        Self {
            active_target: None,
            acquired_at: None,
            kill_cooldown_until: None,
        }
    }

    pub fn reset(&mut self) {
        self.active_target = None;
        self.acquired_at = None;
        self.kill_cooldown_until = None;
    }

    pub fn note_target_killed(&mut self, now: Instant, kill_delay_ms: i32) {
        self.active_target = None;
        self.acquired_at = None;
        if kill_delay_ms > 0 {
            self.kill_cooldown_until = Some(now + Duration::from_millis(kill_delay_ms as u64));
        }
    }

    /// Returns `true` when reaction time and kill delay allow firing at `target_address`.
    pub fn allow_fire(&mut self, target_address: usize, now: Instant, cfg: LimiterConfig) -> bool {
        if !cfg.enabled {
            self.active_target = Some(target_address);
            return true;
        }
        if let Some(until) = self.kill_cooldown_until {
            if now < until {
                return false;
            }
            self.kill_cooldown_until = None;
        }
        if self.active_target != Some(target_address) {
            self.active_target = Some(target_address);
            self.acquired_at = Some(now);
        }
        let delay = cfg.reaction_time_ms.max(0) as u64;
        if delay == 0 {
            return true;
        }
        self.acquired_at
            .is_some_and(|at| now.saturating_duration_since(at) >= Duration::from_millis(delay))
    }
}

/// Clamps angular delta per tick to `aim_speed_deg_per_sec * TICK_INTERVAL`.
/// Returns `(stepped_angles, reached_target)`.
pub(super) fn step_aim_angles(
    current: QAngle,
    desired: QAngle,
    aim_speed_deg_per_sec: f32,
) -> (QAngle, bool) {
    if !aim_speed_deg_per_sec.is_finite() || aim_speed_deg_per_sec <= 0.0 {
        return (desired.normalized(), true);
    }
    let max_step = (aim_speed_deg_per_sec * TICK_INTERVAL).max(0.25);
    let dp = desired.pitch - current.pitch;
    let mut dy = (desired.yaw - current.yaw) % 360.0;
    if dy > 180.0 {
        dy -= 360.0;
    } else if dy < -180.0 {
        dy += 360.0;
    }
    let dist = dp.hypot(dy);
    if !dist.is_finite() || dist <= max_step {
        return (desired.normalized(), true);
    }
    let ratio = max_step / dist;
    (
        QAngle::new(current.pitch + dp * ratio, current.yaw + dy * ratio, 0.0).normalized(),
        false,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KnifeAttack {
    Primary,
    Secondary,
}

/// Pure KnifeBot geometry & attack-mode selection (slash vs stab/backstab).
pub(super) fn evaluate_knife_target(
    eye: Vec3,
    target_center: Vec3,
    target_yaw_deg: f32,
    target_health: i32,
    has_armor: bool,
) -> Option<(KnifeAttack, QAngle)> {
    const SLASH_RANGE: f32 = 48.0;
    const STAB_RANGE: f32 = 32.0;
    const BACKSTAB_DOT: f32 = 0.475;

    let delta = target_center.sub(eye);
    let dist = delta.length();
    if !dist.is_finite() || dist <= 1e-3 || dist > SLASH_RANGE {
        return None;
    }
    let angles = yandere_core::math::angle_to(eye, target_center);
    let horiz_len = delta.x.hypot(delta.y);
    let is_backstab = if horiz_len > 1e-3 && target_yaw_deg.is_finite() {
        let (sy, cy) = target_yaw_deg.to_radians().sin_cos();
        let dot = (delta.x / horiz_len) * cy + (delta.y / horiz_len) * sy;
        dot > BACKSTAB_DOT
    } else {
        false
    };
    let stab_damage = if is_backstab {
        if has_armor {
            153
        } else {
            180
        }
    } else if has_armor {
        55
    } else {
        65
    };
    if dist <= STAB_RANGE && (is_backstab || target_health <= stab_damage) {
        Some((KnifeAttack::Secondary, angles))
    } else {
        Some((KnifeAttack::Primary, angles))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AutoRevolverAction {
    None,
    HoldAttack,
    ReleaseAttack,
}

/// Ping-safe R8 Revolver cocking state machine.
/// Dual-guard against misfires on high ping/jitter:
/// 1) Local cock timer caps IN_ATTACK hold strictly below the 16-tick fire window,
///    even when server packets are delayed by 150ms+.
/// 2) Networked `m_nPostponeFireReadyTicks` releases `safety_margin` ticks early
///    (`2..=6` ticks scaled by live ping) and enforces a 2-tick release cooldown.
#[derive(Debug, Default)]
pub(super) struct AutoRevolverState {
    cock_start_tick: Option<i32>,
    release_until_tick: i32,
    last_tick: i32,
}

impl AutoRevolverState {
    pub const fn new() -> Self {
        Self {
            cock_start_tick: None,
            release_until_tick: 0,
            last_tick: 0,
        }
    }

    pub fn reset(&mut self) {
        self.cock_start_tick = None;
        self.release_until_tick = 0;
        self.last_tick = 0;
    }

    pub fn update(
        &mut self,
        current_tick: i32,
        next_primary_tick: i32,
        postpone_ready_tick: i32,
        clip: i32,
        in_reload: bool,
        ping_ms: u32,
        manual_secondary: bool,
    ) -> AutoRevolverAction {
        if current_tick <= 0 || clip <= 0 || in_reload || manual_secondary {
            self.reset();
            return AutoRevolverAction::None;
        }
        // Tick rollback / round restart resets cock tracking cleanly.
        if self.last_tick > 0 && current_tick < self.last_tick {
            self.reset();
        }
        self.last_tick = current_tick;

        // Weapon still in post-shot / deploy recovery.
        if current_tick < next_primary_tick {
            self.cock_start_tick = None;
            return AutoRevolverAction::ReleaseAttack;
        }

        // Enforce 2-tick clean release so the server always resets the hammer.
        if current_tick < self.release_until_tick {
            self.cock_start_tick = None;
            return AutoRevolverAction::ReleaseAttack;
        }

        let one_way_ticks = ((ping_ms as f32 * 0.5) / 15.625).ceil() as i32;
        let safety_margin = (2 + one_way_ticks).clamp(2, 6);
        let max_hold_ticks = (14 - (one_way_ticks / 2).min(3)).clamp(10, 14);

        let start = *self.cock_start_tick.get_or_insert(current_tick);
        let held_ticks = current_tick.saturating_sub(start);

        // Guard A: local cock timer never lets IN_ATTACK reach the 16-tick fire mark.
        if held_ticks >= max_hold_ticks {
            self.cock_start_tick = None;
            self.release_until_tick = current_tick.saturating_add(2);
            return AutoRevolverAction::ReleaseAttack;
        }

        // Guard B: networked postpone ready tick releases early by ping-scaled safety_margin.
        let has_postpone = postpone_ready_tick > 0 && postpone_ready_tick < i32::MAX / 2;
        if has_postpone && current_tick >= postpone_ready_tick.saturating_sub(safety_margin) {
            self.cock_start_tick = None;
            self.release_until_tick = current_tick.saturating_add(2);
            return AutoRevolverAction::ReleaseAttack;
        }

        AutoRevolverAction::HoldAttack
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct DamageRules {
    pub headshot_only: bool,
    pub ct_head: f32,
    pub ct_body: f32,
    pub t_head: f32,
    pub t_body: f32,
}

impl DamageRules {
    pub fn live() -> Self {
        let scale = |name| {
            crate::cvar::read_command_number(name)
                .filter(|value| value.is_finite())
                .map_or(DEFAULT_DAMAGE_SCALE, |value| value as f32)
        };
        Self {
            headshot_only: crate::cvar::read_command_number("mp_damage_headshot_only")
                .is_some_and(|value| value.is_finite() && value != 0.0),
            ct_head: scale("mp_damage_scale_ct_head"),
            ct_body: scale("mp_damage_scale_ct_body"),
            t_head: scale("mp_damage_scale_t_head"),
            t_body: scale("mp_damage_scale_t_body"),
        }
    }

    /// Team/hitgroup scaling precedes armor absorption for both direct and wall hits.
    pub fn incoming(self, damage: f32, team: i32, group: HitGroup) -> Option<f32> {
        if !damage.is_finite() || damage < 0.0 {
            return None;
        }
        let head = matches!(group, HitGroup::Head);
        if self.headshot_only && !head {
            return Some(0.0);
        }
        let scale = match (team == COUNTER_TERRORIST_TEAM, head) {
            (true, true) => self.ct_head,
            (true, false) => self.ct_body,
            (false, true) => self.t_head,
            (false, false) => self.t_body,
        };
        let value = damage * scale;
        (scale.is_finite() && scale >= 0.0 && value.is_finite()).then_some(value)
    }
}

fn shots(health: i32, damage: f32) -> f32 {
    (health.max(1) as f32 / damage)
        .ceil()
        .clamp(1.0, MAX_RANKED_SHOTS)
}

/// Recovered probability/STK ordering; snapshot score breaks unavailable record-metric ties.
pub(super) fn prefer(candidate: &Decision, current: &Decision, prefer_lethal: bool) -> bool {
    let (Some(a), Some(b)) = (candidate.target, current.target) else {
        return false;
    };
    if !candidate.damage.is_finite() || candidate.damage <= 0.0 || !candidate.hitchance.is_finite()
    {
        return false;
    }
    if !current.damage.is_finite() || current.damage <= 0.0 || !current.hitchance.is_finite() {
        return true;
    }
    if prefer_lethal {
        let (a_lethal, b_lethal) = (
            candidate.damage >= a.health as f32,
            current.damage >= b.health as f32,
        );
        if a_lethal != b_lethal {
            return a_lethal;
        }
    }
    let pa = candidate.hitchance.clamp(0.0, 100.0) / 100.0;
    let pb = current.hitchance.clamp(0.0, 100.0) / 100.0;
    let chance_delta = (pa - pb).abs();
    if chance_delta >= SIMILAR_PROBABILITY {
        return pa > pb;
    }
    if pa > SHOT_COUNT_PROBABILITY && pb > SHOT_COUNT_PROBABILITY {
        let sa = shots(a.health, candidate.damage);
        let sb = shots(b.health, current.damage);
        if sa != sb {
            return sa < sb;
        }
    }
    if chance_delta >= MEDIUM_PROBABILITY {
        return pa > pb;
    }
    if pa != pb {
        return pa > pb;
    }
    if a.score != b.score {
        return a.score > b.score;
    }
    candidate.damage > current.damage
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::{Reason, Target};
    #[test]
    fn team_scaling_and_headshot_only_apply_before_low_armor() {
        let rules = DamageRules {
            headshot_only: false,
            ct_head: 0.5,
            ct_body: 2.0,
            t_head: 1.5,
            t_body: 0.25,
        };
        assert_eq!(rules.incoming(40.0, 3, HitGroup::Head), Some(20.0));
        assert_eq!(rules.incoming(40.0, 2, HitGroup::Chest), Some(10.0));
        let gun = super::super::math::Ballistics {
            base_damage: 40.0,
            range: 1000.0,
            range_modifier: 1.0,
            armor_ratio: 1.0,
            head_multiplier: 4.0,
        };
        assert_eq!(
            gun.scale_hit(
                rules.incoming(40.0, 3, HitGroup::Chest).unwrap(),
                HitGroup::Chest,
                1.0,
                false
            ),
            Some(78.0)
        );
        assert_eq!(
            DamageRules {
                headshot_only: true,
                ..rules
            }
            .incoming(40.0, 3, HitGroup::Chest),
            Some(0.0)
        );
        assert!(DamageRules {
            ct_body: -1.0,
            ..rules
        }
        .incoming(40.0, 3, HitGroup::Chest)
        .is_none());
    }
    fn decision(chance: f32, damage: f32, health: i32) -> Decision {
        Decision {
            fire: true,
            hitchance: chance,
            damage,
            reason: Reason::Ready,
            target: Some(Target {
                index: 1,
                address: 0x1000,
                origin: Default::default(),
                velocity: Default::default(),
                health,
                score: 1.0,
            }),
            ..Decision::default()
        }
    }
    #[test]
    fn similar_reliable_chance_prefers_fewer_shots_but_large_difference_prefers_probability() {
        assert!(prefer(
            &decision(80.0, 100.0, 100),
            &decision(90.0, 40.0, 100),
            false
        ));
        assert!(!prefer(
            &decision(65.0, 100.0, 100),
            &decision(95.0, 40.0, 100),
            false
        ));
        assert!(!prefer(
            &decision(50.0, 100.0, 100),
            &decision(60.0, 40.0, 100),
            false
        ));
        assert!(prefer(
            &decision(65.0, 100.0, 100),
            &decision(95.0, 40.0, 100),
            true
        ));
        assert!(!prefer(
            &decision(100.0, f32::NAN, 100),
            &decision(80.0, 50.0, 100),
            false
        ));
    }

    #[test]
    fn force_shot_refinement_shifts_edge_point_toward_sphere_center() {
        let eye = Vec3::new(0.0, 0.0, 0.0);
        let center = Vec3::new(200.0, 0.0, 0.0);
        let radius = 8.0;
        // Aim near the edge of the sphere so only half the spread cone intersects.
        let edge_point = Vec3::new(200.0, 7.0, 0.0);
        let (refined, chance) = refine_point_with_spread(eye, edge_point, 0.06, 3, 0.4, |dir| {
            super::super::scan::ray_sphere(eye, dir, 1000.0, center, radius)
        });
        assert!(
            refined.y.abs() < edge_point.y.abs(),
            "refined={refined:?} should move closer to center"
        );
        assert!(
            chance > 50.0,
            "chance={chance} should improve after refinement"
        );
    }

    #[test]
    fn delay_shot_holds_fast_target_unless_lethal_or_high_damage() {
        let fast = Vec3::new(220.0, 0.0, 0.0);
        let slow = Vec3::new(20.0, 0.0, 0.0);
        assert!(should_delay_shot(
            true, false, 60.0, 55.0, 40.0, 25.0, 100, fast
        ));
        assert!(!should_delay_shot(
            true, false, 60.0, 55.0, 100.0, 25.0, 100, fast
        ));
        assert!(!should_delay_shot(
            true, true, 60.0, 55.0, 40.0, 25.0, 100, fast
        ));
        assert!(!should_delay_shot(
            true, false, 60.0, 55.0, 40.0, 25.0, 100, slow
        ));
        assert!(!should_delay_shot(
            false, false, 60.0, 55.0, 40.0, 25.0, 100, fast
        ));
    }

    #[test]
    fn limiters_enforce_reaction_kill_delay_and_angular_slew() {
        let mut state = LimiterState::new();
        let t0 = Instant::now();
        let cfg = LimiterConfig {
            enabled: true,
            aim_speed_deg_per_sec: 128.0, // 2 deg per 1/64s tick
            reaction_time_ms: 100,
            kill_delay_ms: 200,
        };
        assert!(!state.allow_fire(0x1000, t0, cfg));
        assert!(!state.allow_fire(0x1000, t0 + Duration::from_millis(50), cfg));
        assert!(state.allow_fire(0x1000, t0 + Duration::from_millis(120), cfg));

        state.note_target_killed(t0 + Duration::from_millis(130), cfg.kill_delay_ms);
        assert!(!state.allow_fire(0x2000, t0 + Duration::from_millis(250), cfg));
        // Cooldown expires at 330ms, then reaction_time (100ms) starts on new target.
        assert!(!state.allow_fire(0x2000, t0 + Duration::from_millis(340), cfg));
        assert!(state.allow_fire(0x2000, t0 + Duration::from_millis(450), cfg));

        let (stepped, reached) = step_aim_angles(
            QAngle::new(0.0, 179.0, 0.0),
            QAngle::new(0.0, -171.0, 0.0),
            128.0,
        );
        assert!(!reached);
        assert!((stepped.yaw - (-179.0)).abs() < 0.05);
    }

    #[test]
    fn knifebot_selects_stab_for_backstab_or_low_hp_and_slash_otherwise() {
        let eye = Vec3::new(0.0, 0.0, 0.0);
        // Enemy facing away (+X, yaw=0) at 28u -> backstab Secondary.
        let (atk, _) =
            evaluate_knife_target(eye, Vec3::new(28.0, 0.0, 0.0), 0.0, 100, true).unwrap();
        assert_eq!(atk, KnifeAttack::Secondary);
        // Enemy facing us (-X, yaw=180) at 28u with 100 HP -> Primary slash.
        let (atk, _) =
            evaluate_knife_target(eye, Vec3::new(28.0, 0.0, 0.0), 180.0, 100, true).unwrap();
        assert_eq!(atk, KnifeAttack::Primary);
        // Enemy facing us at 28u with 50 HP -> Secondary stab kills.
        let (atk, _) =
            evaluate_knife_target(eye, Vec3::new(28.0, 0.0, 0.0), 180.0, 50, true).unwrap();
        assert_eq!(atk, KnifeAttack::Secondary);
        // Enemy at 44u -> only Primary slash reaches.
        let (atk, _) =
            evaluate_knife_target(eye, Vec3::new(44.0, 0.0, 0.0), 0.0, 20, false).unwrap();
        assert_eq!(atk, KnifeAttack::Primary);
        // Enemy beyond 48u -> out of range.
        assert!(evaluate_knife_target(eye, Vec3::new(55.0, 0.0, 0.0), 0.0, 20, false).is_none());
    }

    #[test]
    fn auto_revolver_never_misfires_on_high_ping_or_delayed_postpone_tick() {
        let mut rev = AutoRevolverState::new();
        // Simulate 150ms ping where networked postpone_ready_tick is stale/missing (0).
        // Guard A must release IN_ATTACK strictly before 16 ticks and hold release for 2 ticks.
        let mut max_consecutive_hold = 0;
        let mut current_hold = 0;
        for tick in 100..160 {
            let action = rev.update(tick, 90, 0, 8, false, 150, false);
            if action == AutoRevolverAction::HoldAttack {
                current_hold += 1;
                max_consecutive_hold = max_consecutive_hold.max(current_hold);
            } else {
                current_hold = 0;
            }
        }
        assert!(
            max_consecutive_hold <= 12,
            "held {max_consecutive_hold} ticks on 150ms ping without release"
        );
        assert!(max_consecutive_hold >= 10);

        // Simulate networked postpone_ready_tick arriving on 100ms ping (safety_margin = 6).
        rev.reset();
        assert_eq!(
            rev.update(200, 190, 216, 8, false, 100, false),
            AutoRevolverAction::HoldAttack
        );
        // At tick 210 (216 - 6), Guard B must release early to prevent server misfire.
        assert_eq!(
            rev.update(210, 190, 216, 8, false, 100, false),
            AutoRevolverAction::ReleaseAttack
        );
        // Cooldown holds release for tick 211 as well.
        assert_eq!(
            rev.update(211, 190, 216, 8, false, 100, false),
            AutoRevolverAction::ReleaseAttack
        );
        // Manual secondary fire or reload immediately disengages.
        assert_eq!(
            rev.update(215, 190, 230, 8, false, 100, true),
            AutoRevolverAction::None
        );
        assert_eq!(
            rev.update(216, 190, 230, 8, true, 100, false),
            AutoRevolverAction::None
        );
    }
}
