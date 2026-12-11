// Config: 64 deterministic integration samples, game units, seconds. No game offsets.
// These are integration samples, not reconstructed server RNG seeds.
use yandere_core::math::{QAngle, Vec3};
pub const HITCHANCE_SAMPLES: usize = 64;
pub const MIN_EXTRAPOLATION_TICKS: i32 = 1;
pub const MAX_EXTRAPOLATION_TICKS: i32 = 12;
const EPSILON: f32 = 1e-6;
const FALLOFF_DISTANCE: f32 = 500.0;
pub fn finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}
#[derive(Clone, Copy, Debug)]
pub struct Spread {
    pub inaccuracy: f32,
    pub spread: f32,
}
impl Spread {
    pub fn valid(self) -> bool {
        self.inaccuracy.is_finite()
            && self.spread.is_finite()
            && self.inaccuracy >= 0.0
            && self.spread >= 0.0
    }
    #[cfg(test)]
    pub fn offset(self, random: [f32; 4]) -> Option<(f32, f32)> {
        if !self.valid()
            || random
                .iter()
                .any(|v| !v.is_finite() || !(0.0..1.0).contains(v))
        {
            return None;
        }
        let (s1, c1) = (random[1] * std::f32::consts::TAU).sin_cos();
        let (s2, c2) = (random[3] * std::f32::consts::TAU).sin_cos();
        Some((
            random[0] * self.inaccuracy * c1 + random[2] * self.spread * c2,
            random[0] * self.inaccuracy * s1 + random[2] * self.spread * s2,
        ))
    }
    #[cfg(test)]
    pub fn direction(self, aim: QAngle, random: [f32; 4]) -> Option<Vec3> {
        if ![aim.pitch, aim.yaw, aim.roll].iter().all(|v| v.is_finite()) {
            return None;
        }
        let (x, y) = self.offset(random)?;
        spread_direction(aim, x, y)
    }
}
/// Source angle basis including roll; geometric model, not a claim of server RNG parity.
pub fn spread_direction(aim: QAngle, x: f32, y: f32) -> Option<Vec3> {
    if ![aim.pitch, aim.yaw, aim.roll, x, y]
        .iter()
        .all(|v| v.is_finite())
    {
        return None;
    }
    let (sp, cp) = aim.pitch.to_radians().sin_cos();
    let (sy, cy) = aim.yaw.to_radians().sin_cos();
    let (sr, cr) = aim.roll.to_radians().sin_cos();
    let forward = Vec3::new(cp * cy, cp * sy, -sp);
    let right = Vec3::new(-sr * sp * cy + cr * sy, -sr * sp * sy - cr * cy, -sr * cp);
    let up = Vec3::new(cr * sp * cy + sr * sy, cr * sp * sy - sr * cy, cr * cp);
    Some(forward.add(right.scale(x)).add(up.scale(y)).normalized())
}
/// Runs exactly 64 supplied spread rays against the caller's entity geometry.
pub fn entity_hitchance(
    aim: QAngle,
    mut offset: impl FnMut(u32) -> Option<(f32, f32)>,
    mut hit: impl FnMut(Vec3) -> Option<bool>,
) -> Option<f32> {
    let mut hits = 0;
    for seed in 0..HITCHANCE_SAMPLES {
        let (x, y) = offset(seed as u32)?;
        if hit(spread_direction(aim, x, y)?)? {
            hits += 1;
        }
    }
    Some(hits as f32 * 100.0 / HITCHANCE_SAMPLES as f32)
}

#[cfg(test)]
pub fn samples(seed: u32) -> [[f32; 4]; HITCHANCE_SAMPLES] {
    let mut state = seed as u64;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((state >> 40) as u32) as f32 / 16777216.0
    };
    std::array::from_fn(|i| {
        [
            (i as f32 + next()) / HITCHANCE_SAMPLES as f32,
            next(),
            next(),
            next(),
        ]
    })
}
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg(test)]
pub struct HitChance {
    pub hits: u8,
    pub samples: u8,
}
#[cfg(test)]
impl HitChance {
    pub fn percent(self) -> f32 {
        self.hits as f32 * 100.0 / self.samples as f32
    }
    pub fn meets(self, threshold: i32) -> bool {
        u32::from(self.hits) * 100 >= threshold.clamp(0, 100) as u32 * u32::from(self.samples)
    }
}
/// Exactly 64 ray tests. Unavailable traces cannot authorize a shot.
#[cfg(test)]
pub fn hitchance(
    spread: Spread,
    aim: QAngle,
    seed: u32,
    mut hit: impl FnMut(Vec3) -> Option<bool>,
) -> Option<HitChance> {
    let mut hits = 0;
    for random in samples(seed) {
        if hit(spread.direction(aim, random)?)? {
            hits += 1;
        }
    }
    Some(HitChance {
        hits,
        samples: HITCHANCE_SAMPLES as u8,
    })
}
pub fn ray_box(start: Vec3, direction: Vec3, range: f32, min: Vec3, max: Vec3) -> Option<f32> {
    if !finite(start)
        || !finite(direction)
        || !finite(min)
        || !finite(max)
        || !range.is_finite()
        || range <= 0.0
        || direction.length_sqr() < EPSILON
    {
        return None;
    }
    let (mut enter, mut exit) = (0.0f32, range);
    for (o, d, lo, hi) in [
        (start.x, direction.x, min.x, max.x),
        (start.y, direction.y, min.y, max.y),
        (start.z, direction.z, min.z, max.z),
    ] {
        if lo > hi {
            return None;
        }
        if d.abs() < EPSILON {
            if o < lo || o > hi {
                return None;
            }
            continue;
        }
        let (a, b) = ((lo - o) / d, (hi - o) / d);
        enter = enter.max(a.min(b));
        exit = exit.min(a.max(b));
        if enter > exit {
            return None;
        }
    }
    Some(enter)
}
#[derive(Clone, Copy, Debug)]
pub enum HitGroup {
    Head,
    Chest,
    Stomach,
    Arm,
    Leg,
}
#[derive(Clone, Copy, Debug)]
pub struct Ballistics {
    pub base_damage: f32,
    pub range: f32,
    pub range_modifier: f32,
    pub armor_ratio: f32,
    pub head_multiplier: f32,
}
impl Ballistics {
    /// A native contact without a verified hitgroup cannot inherit the selected
    /// bone's multiplier. Use the lowest possible damage for threshold decisions.
    pub fn unknown_hit_damage(self, distance: f32, armor: f32, helmet: bool) -> Option<f32> {
        [
            HitGroup::Head,
            HitGroup::Chest,
            HitGroup::Stomach,
            HitGroup::Arm,
            HitGroup::Leg,
        ]
        .into_iter()
        .try_fold(f32::INFINITY, |lowest, group| {
            self.damage(distance, group, armor, helmet)
                .map(|value| lowest.min(value))
        })
    }

    pub fn scale_unknown_hit(self, raw: f32, armor: f32, helmet: bool) -> Option<f32> {
        [
            HitGroup::Head,
            HitGroup::Chest,
            HitGroup::Stomach,
            HitGroup::Arm,
            HitGroup::Leg,
        ]
        .into_iter()
        .try_fold(f32::INFINITY, |lowest, group| {
            self.scale_hit(raw, group, armor, helmet)
                .map(|value| lowest.min(value))
        })
    }
    /// Direct hits only. Penetration requires measured surfaces and weapon parameters.
    pub fn damage(self, distance: f32, group: HitGroup, armor: f32, helmet: bool) -> Option<f32> {
        if ![
            self.base_damage,
            self.range,
            self.range_modifier,
            self.armor_ratio,
            self.head_multiplier,
            distance,
            armor,
        ]
        .iter()
        .all(|v| v.is_finite())
            || self.base_damage < 0.0
            || self.range <= 0.0
            || distance < 0.0
            || distance > self.range
            || !(0.0..=1.0).contains(&self.range_modifier)
            || self.range_modifier == 0.0
            || self.armor_ratio < 0.0
            || self.head_multiplier <= 0.0
            || armor < 0.0
        {
            return None;
        }
        let falloff = self.base_damage * self.range_modifier.powf(distance / FALLOFF_DISTANCE);
        self.scale_hit(falloff, group, armor, helmet)
    }

    /// Applies exact CS2 hitgroup multiplier and armor/helmet absorption to a
    /// post-distance / post-penetration damage value.
    pub fn scale_hit(
        self,
        incoming_damage: f32,
        group: HitGroup,
        armor: f32,
        helmet: bool,
    ) -> Option<f32> {
        if !incoming_damage.is_finite()
            || incoming_damage < 0.0
            || !armor.is_finite()
            || armor < 0.0
            || !self.armor_ratio.is_finite()
            || self.armor_ratio < 0.0
            || !self.head_multiplier.is_finite()
            || self.head_multiplier <= 0.0
        {
            return None;
        }
        let mult = match group {
            HitGroup::Head => self.head_multiplier,
            HitGroup::Stomach => 1.25,
            HitGroup::Leg => 0.75,
            _ => 1.0,
        };
        let raw = incoming_damage * mult;
        let armored = armor > 0.0
            && match group {
                HitGroup::Head => helmet,
                HitGroup::Leg => false,
                _ => true,
            };
        let value = if armored {
            let reduced = raw * (self.armor_ratio * 0.5).clamp(0.0, 1.0);
            if (raw - reduced) * 0.5 > armor {
                raw - armor * 2.0
            } else {
                reduced
            }
        } else {
            raw
        };
        value.is_finite().then_some(value.max(0.0))
    }
}
#[derive(Clone, Copy, Debug)]
#[cfg(test)]
pub struct LagWindow {
    pub server_time: f64,
    pub outgoing_latency: f64,
    pub interpolation: f64,
    pub max_unlag: f64,
    pub tolerance: f64,
}
#[cfg(test)]
impl LagWindow {
    pub fn valid_record(self, simulation_time: f64) -> bool {
        if ![
            self.server_time,
            self.outgoing_latency,
            self.interpolation,
            self.max_unlag,
            self.tolerance,
            simulation_time,
        ]
        .iter()
        .all(|v| v.is_finite() && *v >= 0.0)
            || self.max_unlag == 0.0
        {
            return false;
        }
        let age = self.server_time - simulation_time;
        let correction = (self.outgoing_latency + self.interpolation).min(self.max_unlag);
        age >= 0.0 && age <= self.max_unlag && (correction - age).abs() <= self.tolerance
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_hitgroup_never_borrows_a_headshot_multiplier() {
        let gun = Ballistics {
            base_damage: 40.0,
            range: 8000.0,
            range_modifier: 1.0,
            armor_ratio: 1.0,
            head_multiplier: 4.0,
        };
        assert_eq!(gun.unknown_hit_damage(100.0, 0.0, false), Some(30.0));
        assert_eq!(gun.unknown_hit_damage(100.0, 100.0, true), Some(20.0));
        assert_eq!(gun.scale_unknown_hit(20.0, 0.0, false), Some(15.0));
        assert!(gun.unknown_hit_damage(f32::NAN, 0.0, false).is_none());
    }
    #[test]
    fn exactly_64_rays_and_integer_threshold() {
        let mut count = 0;
        let hc = hitchance(
            Spread {
                inaccuracy: 0.0,
                spread: 0.0,
            },
            QAngle::default(),
            1,
            |v| {
                count += 1;
                Some(v.x > 0.99)
            },
        )
        .unwrap();
        assert_eq!(count, 64);
        assert_eq!(hc.hits, 64);
        assert!(hc.meets(100));
        assert!(!HitChance {
            hits: 31,
            samples: 64
        }
        .meets(49));
    }
    #[test]
    fn unknown_geometry_fails_closed() {
        assert!(hitchance(
            Spread {
                inaccuracy: 0.1,
                spread: 0.1
            },
            QAngle::default(),
            1,
            |_| None
        )
        .is_none());
    }
    #[test]
    fn ray_rejects_behind_target() {
        let (min, max) = (Vec3::new(10.0, -1.0, -1.0), Vec3::new(12.0, 1.0, 1.0));
        assert_eq!(
            ray_box(Vec3::default(), Vec3::new(1.0, 0.0, 0.0), 20.0, min, max),
            Some(10.0)
        );
        assert!(ray_box(Vec3::default(), Vec3::new(-1.0, 0.0, 0.0), 20.0, min, max).is_none());
    }
    #[test]
    fn damage_uses_distance_armor_and_helmet() {
        let gun = Ballistics {
            base_damage: 100.0,
            range: 8000.0,
            range_modifier: 0.5,
            armor_ratio: 1.0,
            head_multiplier: 4.0,
        };
        assert_eq!(gun.damage(500.0, HitGroup::Chest, 100.0, false), Some(25.0));
        assert_eq!(gun.damage(0.0, HitGroup::Head, 0.0, false), Some(400.0));
        assert_eq!(gun.damage(0.0, HitGroup::Chest, 1.0, false), Some(98.0));
    }
    #[test]
    fn lag_window_rejects_future_stale_and_nan() {
        let w = LagWindow {
            server_time: 10.0,
            outgoing_latency: 0.05,
            interpolation: 0.02,
            max_unlag: 0.2,
            tolerance: 0.03,
        };
        assert!(w.valid_record(9.93));
        assert!(!w.valid_record(10.01));
        assert!(!w.valid_record(9.0));
        assert!(!w.valid_record(f64::NAN));
    }
}

#[cfg(test)]
mod entity_geometry_tests {
    use super::*;
    #[test]
    fn entity_chance_uses_every_ray_and_does_not_accept_unknown_geometry() {
        let mut calls = 0;
        let chance = entity_hitchance(
            QAngle::default(),
            |seed| Some(if seed < 32 { (0.0, 0.0) } else { (1.0, 1.0) }),
            |direction| {
                calls += 1;
                Some(
                    ray_box(
                        Vec3::default(),
                        direction,
                        1000.0,
                        Vec3::new(99.0, -1.0, -1.0),
                        Vec3::new(101.0, 1.0, 1.0),
                    )
                    .is_some(),
                )
            },
        );
        assert_eq!(chance, Some(50.0));
        assert_eq!(calls, 64);
        assert_eq!(
            entity_hitchance(QAngle::default(), |_| Some((0.0, 0.0)), |_| None),
            None
        );
        let rolled = spread_direction(QAngle::new(0.0, 0.0, 90.0), 0.1, 0.0).unwrap();
        assert!(rolled.z < 0.0 && rolled.y.abs() < 0.00001);
    }
}
