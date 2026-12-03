// Unified target scanner: hitbox extraction, multipoint, LagComp backtrack,
// native autowall (Rage + Legit), and capsule/sphere hitchance.
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use yandere_core::math::Vec3;
use yandere_core::state::{GameState, PlayerSnapshot};

use super::hitbox;
use super::lagcomp;
use super::math;
use super::multipoint;
use super::target;
use super::weapon;
use super::{Decision, Reason, Target};

const MAX_EVALUATION_TRACES: usize = 192;
const MAX_PENETRATION_TRACES: usize = 6;
const MAX_EVALUATION_TIME: std::time::Duration = std::time::Duration::from_millis(3);

static TRACE_ENTITY: AtomicUsize = AtomicUsize::new(0);
static TRACE_TARGET: AtomicUsize = AtomicUsize::new(0);
static TRACE_FRACTION: AtomicU32 = AtomicU32::new(0);

pub fn trace_diagnostics() -> String {
    format!(
        "trace_hit=0x{:x} trace_target=0x{:x} fraction={:.4}",
        TRACE_ENTITY.load(Ordering::Relaxed),
        TRACE_TARGET.load(Ordering::Relaxed),
        f32::from_bits(TRACE_FRACTION.load(Ordering::Relaxed))
    )
}

pub struct ScanConfig {
    pub max_fov: f32,
    pub hitchance_target: i32,
    pub min_damage: i32,
    pub lethal_damage: bool,
    pub extrapolation_ticks: usize,
    pub use_multipoints: bool,
    pub point_scale: f32,
    pub dynamic_pointscale: bool,
    pub hitboxes: [bool; 6],
    pub allow_autowall: bool,
    pub require_ready: bool,
    pub no_spread: bool,
}

struct Budget {
    traces: usize,
    pen_traces: usize,
    started: std::time::Instant,
}

impl Budget {
    fn exhausted(&self) -> bool {
        self.traces >= MAX_EVALUATION_TRACES || self.started.elapsed() >= MAX_EVALUATION_TIME
    }

    fn trace(
        &mut self,
        eye: Vec3,
        delta: Vec3,
        local: usize,
    ) -> Option<yandere_core::trace::TraceResult> {
        if self.exhausted() {
            return None;
        }
        self.traces += 1;
        let hit = yandere_core::trace::shot_trace_checked(eye, delta, local);
        if let Some(hit) = hit {
            TRACE_ENTITY.store(hit.hit_entity, Ordering::Relaxed);
            TRACE_FRACTION.store(hit.fraction.to_bits(), Ordering::Relaxed);
        }
        hit
    }
}

/// Approximate hitbox sphere radius in world units by CS2 hitgroup.
#[inline]
pub fn hitgroup_radius(group: math::HitGroup) -> f32 {
    match group {
        math::HitGroup::Head => 4.4,
        math::HitGroup::Chest => 6.8,
        math::HitGroup::Stomach => 6.2,
        _ => 4.2,
    }
}

/// Ray-sphere intersection test for capsule/hitbox hitchance.
#[inline]
pub fn ray_sphere(origin: Vec3, dir: Vec3, max_dist: f32, center: Vec3, radius: f32) -> bool {
    if radius <= 0.0 || !radius.is_finite() {
        return false;
    }
    let oc = center.sub(origin);
    let proj = oc.dot(dir);
    if proj < 0.0 || proj > max_dist {
        return false;
    }
    let perp_sq = oc.length_sqr() - proj * proj;
    perp_sq <= radius * radius
}

/// Scans enemies against `cfg` using LagComp, native autowall, and hitbox-sphere hitchance.
pub fn scan(state: &GameState, tick: u32, preferred: usize, cfg: &ScanConfig) -> Decision {
    let mut out = Decision::default();
    let snapshot = state.snapshot().clone();
    if !snapshot.valid {
        lagcomp::clear();
        out.reason = Reason::InvalidSnapshot;
        return out;
    }
    let Some(local_angles) = super::local_view_angles() else {
        out.reason = Reason::ViewUnknown;
        return out;
    };
    let Some(eye) =
        yandere_core::usercmd::UserCmd::local_eye_position().filter(|p| math::finite(*p))
    else {
        out.reason = Reason::ViewUnknown;
        return out;
    };

    let mut enemies: Vec<&PlayerSnapshot> = snapshot
        .players
        .iter()
        .filter(|p| p.alive && p.enemy)
        .collect();
    enemies.sort_by(|a, b| target::score(b, eye).total_cmp(&target::score(a, eye)));
    if preferred != 0 {
        enemies.sort_by_key(|p| p.address != preferred);
    }
    if enemies.is_empty() {
        out.reason = Reason::NoTarget;
        return out;
    }

    lagcomp::record_enemies(&enemies, tick);

    let Some(weapon) = weapon::Weapon::read(tick.min(i32::MAX as u32) as i32) else {
        out.reason = Reason::WeaponUnknown;
        return out;
    };
    if cfg.require_ready && !weapon.ready {
        // Still expose the best in-FOV target so Rage autostop can brake between shots.
        if let Some(p) = enemies
            .iter()
            .find(|p| target::within_fov(eye, local_angles, p.origin, cfg.max_fov))
        {
            out.target = Some(Target {
                index: p.index,
                address: p.address,
                origin: p.origin,
                velocity: p.velocity,
                health: p.health,
                score: target::score(p, eye),
            });
        }
        out.reason = Reason::WeaponNotReady;
        return out;
    }

    let pen_params = cfg
        .allow_autowall
        .then(weapon::penetration_parameters)
        .flatten();
    let mut budget = Budget {
        traces: 0,
        pen_traces: 0,
        started: std::time::Instant::now(),
    };

    out.reason = Reason::NoTarget;
    let mut best: Option<Decision> = None;
    let mut low_chance_target: Option<Target> = None;

    for player in enemies {
        if budget.exhausted() {
            if best.is_none() {
                out.reason = Reason::Budget;
            }
            break;
        }
        let required_damage = if cfg.min_damage > 100 {
            (player.health + (cfg.min_damage - 100)).max(1) as f32
        } else {
            cfg.min_damage.max(1) as f32
        };
        let points = hitbox::extract(player.address, &cfg.hitboxes);
        if points.is_empty() {
            out.reason = Reason::NoPoint;
            continue;
        }
        let scale = if cfg.dynamic_pointscale {
            multipoint::dynamic_scale(player.origin.distance_to(eye), cfg.point_scale)
        } else {
            cfg.point_scale
        };
        let armor = unsafe {
            yandere_core::memory::read::<i32>(player.address + yandere_config::offsets::PAWN_ARMOR)
        }
        .unwrap_or(player.armor);
        let helmet = unsafe { yandere_core::pawn::Pawn::new(player.address).item_services() }
            .map(|(h, _)| h)
            .unwrap_or(false);

        // Pose offsets to evaluate: extrapolated (or internally interpolated) pose first,
        // then oldest backtrack record.
        let predicted = if cfg.extrapolation_ticks > 0 {
            lagcomp::LagComp::extrapolate_origin(player, cfg.extrapolation_ticks)
        } else {
            lagcomp::interpolated_origin(player.index, player.address, player.origin)
        };
        let mut pose_deltas = Vec::with_capacity(2);
        pose_deltas.push(predicted.sub(player.origin));
        let history = lagcomp::valid_records(player.index, player.address, tick, lagcomp::MAX_LAG_TICKS);
        if let Some(oldest) = history.last() {
            let bt_delta = oldest.origin.sub(player.origin);
            if bt_delta.length_sqr() > 4.0 {
                pose_deltas.push(bt_delta);
            }
        }

        for pose_delta in pose_deltas {
            for hitpoint in &points {
                let center = hitpoint.position.add(pose_delta);
                let candidates = if cfg.use_multipoints {
                    multipoint::build(center, multipoint::POINT_RADIUS, scale)
                } else {
                    vec![center]
                };
                let radius = hitgroup_radius(hitpoint.group);

                for point in candidates {
                    if budget.exhausted() {
                        break;
                    }
                    if !target::within_fov(eye, local_angles, point, cfg.max_fov) {
                        continue;
                    }
                    let tgt = Target {
                        index: player.index,
                        address: player.address,
                        origin: player.origin,
                        velocity: player.velocity,
                        health: player.health,
                        score: target::score(player, eye),
                    };
                    out.target = Some(tgt);
                    out.point = point;
                    TRACE_TARGET.store(player.address, Ordering::Relaxed);
                    let mut angles = yandere_core::math::angle_to(eye, point);
                    out.angles = angles;

                    let Some(hit) = budget.trace(eye, point.sub(eye), snapshot.local_address)
                    else {
                        out.reason = if budget.exhausted() {
                            Reason::Budget
                        } else {
                            Reason::TraceUnknown
                        };
                        continue;
                    };

                    let damage = if hit.hit_entity != player.address || hit.all_solid {
                        let pen_dmg =
                            if !hit.all_solid && budget.pen_traces < MAX_PENETRATION_TRACES {
                                budget.pen_traces += 1;
                                pen_params.and_then(|(dmg, power, modifier, range)| {
                                    yandere_core::trace::autowall_damage(
                                        eye,
                                        point.sub(eye),
                                        range,
                                        snapshot.local_address,
                                        player.address,
                                        snapshot.local_team,
                                        dmg,
                                        power,
                                        modifier,
                                    )
                                })
                            } else {
                                None
                            };
                        match pen_dmg {
                            Some(raw) if raw > 0.0 => {
                                let scaled = weapon
                                    .ballistics
                                    .scale_hit(raw, hitpoint.group, armor as f32, helmet)
                                    .unwrap_or(0.0);
                                if scaled >= required_damage {
                                    scaled
                                } else {
                                    out.reason = Reason::LowDamage;
                                    continue;
                                }
                            }
                            _ => {
                                out.reason = Reason::Blocked;
                                continue;
                            }
                        }
                    } else {
                        let Some(d) = weapon.ballistics.damage(
                            eye.distance_to(point),
                            hitpoint.group,
                            armor as f32,
                            helmet,
                        ) else {
                            out.reason = Reason::WeaponUnknown;
                            continue;
                        };
                        if d < required_damage {
                            out.reason = Reason::LowDamage;
                            continue;
                        }
                        d
                    };

                    let chance = if cfg.no_spread || cfg.hitchance_target <= 0 {
                        Some(100.0)
                    } else {
                        math::entity_hitchance(
                            angles,
                            |seed| weapon.offset(seed),
                            |dir| {
                                Some(ray_sphere(
                                    eye,
                                    dir,
                                    weapon.ballistics.range,
                                    point,
                                    radius,
                                ))
                            },
                        )
                    };
                    let Some(chance) = chance else {
                        out.reason = Reason::AccuracyUnknown;
                        continue;
                    };
                    if chance < cfg.hitchance_target.clamp(0, 100) as f32 {
                        low_chance_target = Some(tgt);
                        out.reason = Reason::LowChance;
                        continue;
                    }
                    if cfg.no_spread {
                        // Subtract aim punch BEFORE NoSpread seed search so the final
                        // transmitted angle keeps the exact fixed-point seed on the server.
                        let punch = weapon::aim_punch()
                            .map(|(_, _, p)| p)
                            .unwrap_or_default();
                        let compensated = yandere_core::math::QAngle::new(
                            angles.pitch - punch.pitch,
                            angles.yaw - punch.yaw,
                            0.0,
                        )
                        .normalized();
                        let Some(corrected) = weapon.correct_spread(compensated) else {
                            out.reason = Reason::NoSpreadUnknown;
                            continue;
                        };
                        angles = corrected;
                    }

                    let candidate = Decision {
                        fire: true,
                        target: Some(tgt),
                        point,
                        angles,
                        hitchance: chance,
                        damage,
                        reason: Reason::Ready,
                    };

                    let is_lethal = damage >= player.health as f32;
                    if cfg.lethal_damage && is_lethal {
                        return candidate;
                    }
                    if best.is_none_or(|b| candidate.damage > b.damage) {
                        best = Some(candidate);
                    }
                    if !cfg.lethal_damage {
                        return candidate;
                    }
                }
            }
        }
    }

    if let Some(decision) = best {
        return decision;
    }
    if let Some(tgt) = low_chance_target {
        out.target = Some(tgt);
        out.reason = Reason::LowChance;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ray_sphere_hits_head_center_and_misses_outside_radius() {
        let eye = Vec3::new(0.0, 0.0, 0.0);
        let center = Vec3::new(100.0, 0.0, 0.0);
        assert!(ray_sphere(eye, Vec3::new(1.0, 0.0, 0.0), 500.0, center, 4.4));
        // 10 degrees off at 100u is ~17.6u away > 4.4u radius.
        let off = Vec3::new(0.9848, 0.1736, 0.0);
        assert!(!ray_sphere(eye, off, 500.0, center, 4.4));
        // Behind camera.
        assert!(!ray_sphere(eye, Vec3::new(-1.0, 0.0, 0.0), 500.0, center, 4.4));
    }
}
