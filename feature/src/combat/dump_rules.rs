// Config: second-payload damage rules (0x1466d0/0x37240) and ranking prefix (0x186ec0).
// Offsets: none; our cvar reader, snapshots and measured scan results supply inputs.
use super::{math::HitGroup, Decision};

const COUNTER_TERRORIST_TEAM: i32 = 3;
const DEFAULT_DAMAGE_SCALE: f32 = 1.0;
const SIMILAR_PROBABILITY: f32 = 0.15;
const SHOT_COUNT_PROBABILITY: f32 = 0.6;
const MAX_RANKED_SHOTS: f32 = 6.0;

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
    if (pa - pb).abs() < SIMILAR_PROBABILITY
        && pa > SHOT_COUNT_PROBABILITY
        && pb > SHOT_COUNT_PROBABILITY
    {
        let sa = shots(a.health, candidate.damage);
        let sb = shots(b.health, current.damage);
        if sa != sb {
            return sa < sb;
        }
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
}
