// Current-pose target scanner with optional bounded velocity forecast,
// native penetration and sphere-proxy hitchance (not native capsule geometry).
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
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
const MAX_SNAPSHOT_AGE: std::time::Duration = std::time::Duration::from_millis(200);
const PEN_CACHE_AGE: std::time::Duration = std::time::Duration::from_micros(15625);
const PEN_CACHE_CAPACITY: usize = 64;
type PenKey = (usize, usize, i32, u32, i32, u32, [u32; 13]);
static PEN_CACHE: Mutex<Vec<(PenKey, std::time::Instant, f32)>> = Mutex::new(Vec::new());
static PEN_CACHE_HITS: AtomicUsize = AtomicUsize::new(0);

// Rebuilt inputs often repeat an identical ray within one simulation tick.
// Cache raw penetration only: HC, readiness, damage thresholds and shots stay live.
fn cached_penetration(key: PenKey, trace: impl FnOnce() -> Option<f32>) -> Option<f32> {
    {
        let cache = PEN_CACHE.lock();
        if let Some((_, _, damage)) = cache
            .iter()
            .find(|(old, at, _)| *old == key && at.elapsed() < PEN_CACHE_AGE)
        {
            PEN_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
            return Some(*damage);
        }
    }
    let damage = trace()?;
    if !damage.is_finite() {
        return None;
    }
    let mut cache = PEN_CACHE.lock();
    cache.retain(|(old, at, _)| *old != key && at.elapsed() < PEN_CACHE_AGE);
    if cache.len() >= PEN_CACHE_CAPACITY {
        cache.remove(0);
    }
    cache.push((key, std::time::Instant::now(), damage));
    Some(damage)
}

static TRACE_ENTITY: AtomicUsize = AtomicUsize::new(0);
static TRACE_TARGET: AtomicUsize = AtomicUsize::new(0);
static TRACE_FRACTION: AtomicU32 = AtomicU32::new(0);
static PEN_GATE: AtomicU32 = AtomicU32::new(0);
static PEN_SCALED_DAMAGE: AtomicU32 = AtomicU32::new(0);
static BACKTRACK_REQUESTED: AtomicUsize = AtomicUsize::new(0);
static ELIGIBLE_ENEMIES: AtomicUsize = AtomicUsize::new(0);
static TEAMMATES_ARE_ENEMIES: AtomicUsize = AtomicUsize::new(0);

// Last completed scan decision, refreshed on every `scan` call. This is the
// R1 retest evidence: reason, evaluation cost, which pose was actually chosen
// (live or forecast), requested horizon/delta and target geometry.
static SCAN_DURATION_US: AtomicU64 = AtomicU64::new(0);
static SCAN_POSE: AtomicU32 = AtomicU32::new(0); // 0 none, 1 live, 2 forecast
static SCAN_EXTRAP_TICKS: AtomicUsize = AtomicUsize::new(0);
static SCAN_DELTA_BITS: AtomicU32 = AtomicU32::new(0);
static SCAN_BACKTRACK_TICKS: AtomicUsize = AtomicUsize::new(0);
static SCAN_HC_BITS: AtomicU32 = AtomicU32::new(0);
static SCAN_DMG_BITS: AtomicU32 = AtomicU32::new(0);
static SCAN_DIST_BITS: AtomicU32 = AtomicU32::new(0);
static SCAN_REASON: Mutex<&'static str> = Mutex::new("none");

#[derive(Clone, Copy)]
struct ScanDiagnostics {
    reason: &'static str,
    duration_us: u64,
    pose: u8,
    extrapolation_ticks: usize,
    delta: f32,
    backtrack_ticks: usize,
    hitchance: f32,
    damage: f32,
    distance: f32,
}

fn format_scan_diag(d: ScanDiagnostics) -> String {
    let pose = match d.pose {
        1 => "live",
        2 => "forecast",
        _ => "none",
    };
    format!(
        "last_scan reason={} eval={}us pose={} extr={}t delta={:.3} bt_req={} hc={:.1} dmg={:.1} dist={:.1}",
        d.reason,
        d.duration_us,
        pose,
        d.extrapolation_ticks,
        d.delta,
        d.backtrack_ticks,
        d.hitchance,
        d.damage,
        d.distance,
    )
}

fn current_scan_diag() -> ScanDiagnostics {
    let pose = SCAN_POSE.load(Ordering::Relaxed);
    let code = u8::try_from(pose).unwrap_or(0);
    ScanDiagnostics {
        reason: *SCAN_REASON.lock(),
        duration_us: SCAN_DURATION_US.load(Ordering::Relaxed),
        pose: code,
        extrapolation_ticks: SCAN_EXTRAP_TICKS.load(Ordering::Relaxed),
        delta: f32::from_bits(SCAN_DELTA_BITS.load(Ordering::Relaxed)),
        backtrack_ticks: SCAN_BACKTRACK_TICKS.load(Ordering::Relaxed),
        hitchance: f32::from_bits(SCAN_HC_BITS.load(Ordering::Relaxed)),
        damage: f32::from_bits(SCAN_DMG_BITS.load(Ordering::Relaxed)),
        distance: f32::from_bits(SCAN_DIST_BITS.load(Ordering::Relaxed)),
    }
}

fn note_candidate(pose: u8, delta: Vec3, distance: f32) {
    SCAN_POSE.store(u32::from(pose), Ordering::Relaxed);
    SCAN_DELTA_BITS.store(delta.length().to_bits(), Ordering::Relaxed);
    SCAN_DIST_BITS.store(distance.to_bits(), Ordering::Relaxed);
}

#[repr(u32)]
enum PenGate {
    NotReached,
    Disabled,
    ParametersUnknown,
    AllSolid,
    TraceLimit,
    NativeUnknown,
    NoDamage,
    LowDamage,
    Accepted,
}

const PEN_GATE_LABELS: [&str; 9] = [
    "not_reached",
    "disabled",
    "parameters_unknown",
    "all_solid",
    "trace_limit",
    "native_unknown",
    "no_damage",
    "low_damage",
    "accepted",
];

fn report_pen_gate(gate: PenGate) {
    PEN_GATE.store(gate as u32, Ordering::Relaxed);
}

pub fn trace_diagnostics() -> String {
    format!(
        "trace_hit=0x{:x} trace_target=0x{:x} fraction={:.4} pen_gate={} pen_scaled={} bt_requested_ticks={} pen_cache_hits={} eligible_enemies={} ffa={} rewind=unavailable | {} | {}",
        TRACE_ENTITY.load(Ordering::Relaxed),
        TRACE_TARGET.load(Ordering::Relaxed),
        f32::from_bits(TRACE_FRACTION.load(Ordering::Relaxed)),
        PEN_GATE_LABELS
            .get(PEN_GATE.load(Ordering::Relaxed) as usize)
            .unwrap_or(&"unknown"),
        f32::from_bits(PEN_SCALED_DAMAGE.load(Ordering::Relaxed)),
        BACKTRACK_REQUESTED.load(Ordering::Relaxed),
        PEN_CACHE_HITS.swap(0, Ordering::Relaxed),
        ELIGIBLE_ENEMIES.load(Ordering::Relaxed),
        TEAMMATES_ARE_ENEMIES.load(Ordering::Relaxed),
        format_scan_diag(current_scan_diag()),
        yandere_core::trace::autowall_diagnostics()
    )
}

pub struct ScanConfig {
    /// Body/chest and head capture radii in pixels. None uses the angular FOV.
    pub legit_zones: Option<[f32; 2]>,
    pub shot_tick: Option<i32>,
    pub max_fov: f32,
    pub hitchance_target: i32,
    pub min_damage: i32,
    pub lethal_damage: bool,
    pub extrapolation_ticks: usize,
    pub backtrack_ticks: usize,
    pub use_multipoints: bool,
    pub point_scale: f32,
    pub dynamic_pointscale: bool,
    pub hitboxes: [bool; 6],
    pub allow_autowall: bool,
    pub max_penetration_traces: usize,
    pub force_shot: bool,
    pub force_shot_hitchance: i32,
    pub double_precision: bool,
    pub require_ready: bool,
    pub seeded_spread: bool,
    pub no_spread: bool,
    pub rank_candidates: bool,
}

struct Budget {
    traces: usize,
    pen_traces: usize,
    started: std::time::Instant,
}

impl Budget {
    fn hull(
        &mut self,
        from: Vec3,
        delta: Vec3,
        mins: Vec3,
        maxs: Vec3,
        pawn: usize,
    ) -> Option<yandere_core::trace::TraceResult> {
        if self.exhausted() {
            return None;
        }
        self.traces += 1;
        yandere_core::trace::hull_trace_checked(
            from,
            delta,
            mins,
            maxs,
            pawn,
            yandere_core::trace::MASK_SOLID,
        )
    }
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

/// Conservative hitbox sphere radius in world units by CS2 hitgroup.
#[inline]
pub fn hitgroup_radius(group: math::HitGroup) -> f32 {
    match group {
        math::HitGroup::Head => 3.6,
        math::HitGroup::Chest => 5.6,
        math::HitGroup::Stomach => 5.2,
        _ => 3.6,
    }
}

/// Ray-sphere intersection test for capsule/hitbox hitchance.
#[inline]
pub fn ray_sphere(origin: Vec3, dir: Vec3, max_dist: f32, center: Vec3, radius: f32) -> bool {
    if !math::finite(origin)
        || !math::finite(dir)
        || !math::finite(center)
        || radius <= 0.0
        || !radius.is_finite()
        || !max_dist.is_finite()
        || max_dist < 0.0
        || !dir.length_sqr().is_finite()
        || dir.length_sqr() <= f32::EPSILON
        || !(radius * radius).is_finite()
    {
        return false;
    }
    let dir = dir.normalized();
    let oc = center.sub(origin);
    if !oc.length_sqr().is_finite() {
        return false;
    }
    // Closest point on the finite shot segment also covers intersections at
    // either endpoint, even when the sphere centre lies beyond weapon range.
    let proj = oc.dot(dir).clamp(0.0, max_dist);
    oc.sub(dir.scale(proj)).length_sqr() <= radius * radius
}

fn reset_scan_geometry() {
    SCAN_POSE.store(0, Ordering::Relaxed);
    SCAN_DELTA_BITS.store(0.0f32.to_bits(), Ordering::Relaxed);
    SCAN_HC_BITS.store(0.0f32.to_bits(), Ordering::Relaxed);
    SCAN_DMG_BITS.store(0.0f32.to_bits(), Ordering::Relaxed);
    SCAN_DIST_BITS.store(0.0f32.to_bits(), Ordering::Relaxed);
    SCAN_DURATION_US.store(0, Ordering::Relaxed);
    SCAN_EXTRAP_TICKS.store(0, Ordering::Relaxed);
    SCAN_BACKTRACK_TICKS.store(0, Ordering::Relaxed);
    TRACE_ENTITY.store(0, Ordering::Relaxed);
    TRACE_TARGET.store(0, Ordering::Relaxed);
    TRACE_FRACTION.store(0, Ordering::Relaxed);
    report_pen_gate(PenGate::NotReached);
    PEN_SCALED_DAMAGE.store(0, Ordering::Relaxed);
    BACKTRACK_REQUESTED.store(0, Ordering::Relaxed);
    ELIGIBLE_ENEMIES.store(0, Ordering::Relaxed);
    TEAMMATES_ARE_ENEMIES.store(0, Ordering::Relaxed);
}

/// Scans current/forecast points using native traces and sphere-proxy hitchance.
pub fn scan(state: &GameState, tick: u32, preferred: usize, cfg: &ScanConfig) -> Decision {
    let started = std::time::Instant::now();
    reset_scan_geometry();
    let decision = scan_inner(state, tick, preferred, cfg);
    *SCAN_REASON.lock() = decision.reason.label();
    SCAN_DURATION_US.store(started.elapsed().as_micros() as u64, Ordering::Relaxed);
    SCAN_EXTRAP_TICKS.store(cfg.extrapolation_ticks, Ordering::Relaxed);
    SCAN_BACKTRACK_TICKS.store(cfg.backtrack_ticks, Ordering::Relaxed);
    // Only a genuinely tagged candidate (live/forecast) carries geometry; a
    // provisional FOV-only target with no accepted point leaves pose=none.
    if SCAN_POSE.load(Ordering::Relaxed) != 0 {
        SCAN_HC_BITS.store(decision.hitchance.to_bits(), Ordering::Relaxed);
        SCAN_DMG_BITS.store(decision.damage.to_bits(), Ordering::Relaxed);
    }
    decision
}

/// Keeps `last_scan reason=` aligned with the final post-gate decision reported
/// by `combat::report` (rage limiter/delay/scope/write gates).
pub(crate) fn note_reported_reason(label: &'static str) {
    *SCAN_REASON.lock() = label;
}

/// A non-scan decision (for example knifebot) must not leave the previous
/// firearm scan's pose/HC/damage/distance attached to its reason.
pub(crate) fn note_non_scan_reason(label: &'static str) {
    *SCAN_REASON.lock() = label;
    reset_scan_geometry();
}

fn scan_inner(state: &GameState, tick: u32, preferred: usize, cfg: &ScanConfig) -> Decision {
    ELIGIBLE_ENEMIES.store(0, Ordering::Relaxed);
    report_pen_gate(PenGate::NotReached);
    BACKTRACK_REQUESTED.store(
        cfg.backtrack_ticks.min(lagcomp::MAX_LAG_TICKS as usize),
        Ordering::Relaxed,
    );
    PEN_SCALED_DAMAGE.store(0, Ordering::Relaxed);
    let mut out = Decision::default();
    // Unavailable historical rewind must not disable the independent live-pose scan.
    let Some(snapshot) = state.try_snapshot().map(|snapshot| snapshot.clone()) else {
        out.reason = Reason::InvalidSnapshot;
        return out;
    };
    if !snapshot.valid
        || !snapshot.local_alive
        || snapshot
            .observed_at
            .and_then(|at| std::time::Instant::now().checked_duration_since(at))
            .is_none_or(|age| age > MAX_SNAPSHOT_AGE)
    {
        lagcomp::clear();
        PEN_CACHE.lock().clear();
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

    let ffa = crate::cvar::read_command_number("mp_teammates_are_enemies")
        .is_some_and(|value| value.is_finite() && value != 0.0);
    TEAMMATES_ARE_ENEMIES.store(usize::from(ffa), Ordering::Relaxed);
    let capture_center = cfg.legit_zones.and_then(|_| {
        let (_, _, punch) = weapon::aim_punch()?;
        let view = weapon::ballistic_view(local_angles, punch)?;
        yandere_core::math::w2s(
            &snapshot.view_matrix,
            eye.add(view.forward().scale(8192.0)),
            snapshot.screen_w,
            snapshot.screen_h,
        )
    });
    let mut enemies: Vec<&PlayerSnapshot> = snapshot
        .players
        .iter()
        .filter(|p| target::is_enemy(p, snapshot.local_address, ffa))
        .collect();
    ELIGIBLE_ENEMIES.store(enemies.len(), Ordering::Relaxed);
    enemies.sort_by(|a, b| target::score(b, eye).total_cmp(&target::score(a, eye)));
    if preferred != 0 {
        enemies.sort_by_key(|p| p.address != preferred);
    }
    if let Some(observed_at) = snapshot.observed_at {
        lagcomp::record_enemies(&enemies, snapshot.client_tick, observed_at);
    }
    if enemies.is_empty() {
        out.reason = Reason::NoEnemies;
        return out;
    }

    let Some(mut weapon) = weapon::Weapon::read_for_scan(
        tick.min(i32::MAX as u32) as i32,
        cfg.require_ready || cfg.no_spread || cfg.hitchance_target > 0,
    ) else {
        out.reason = Reason::WeaponUnknown;
        return out;
    };
    // Readiness uses live tickbase; seed uses the selected input sample's tick.
    if let Some(tick) = cfg.shot_tick.filter(|&tick| tick > 0) {
        weapon.tick = tick;
    }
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

    let damage_rules = super::dump_rules::DamageRules::live();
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
    let mut low_chance: Option<Decision> = None;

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
        let mut points = hitbox::extract(player.address, &cfg.hitboxes);
        let zone_for = |point: Vec3, group: math::HitGroup| {
            let radii = cfg.legit_zones?;
            let radius = match group {
                math::HitGroup::Chest => radii[0],
                math::HitGroup::Head => radii[1],
                _ => return None,
            };
            target::hitbox_zone(
                &snapshot.view_matrix,
                point,
                snapshot.screen_w,
                snapshot.screen_h,
                radius,
            )
        };
        if cfg.legit_zones.is_some() {
            // When both zones overlap, acquire the nearer normalized center.
            let distance = |p: &hitbox::HitPoint| {
                zone_for(p.position, p.group)
                    .and_then(|zone| capture_center.and_then(|center| zone.capture_from(center)))
                    .unwrap_or(f32::INFINITY)
            };
            points.sort_by(|a, b| distance(a).total_cmp(&distance(b)));
        }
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

        // Always evaluate the live pose first. Translating current bones onto an
        // old origin is not a historical pose or a server-validated rewind.
        for pose_index in 0..1 + usize::from(cfg.extrapolation_ticks > 0) {
            let pose_delta = if pose_index == 0 {
                Vec3::default()
            } else {
                // Only pay for forecasting after the live-pose scan. Every
                // movement/support sweep consumes the shared trace/time budget.
                let Some(predicted) = lagcomp::LagComp::extrapolate_with_trace(
                    player,
                    cfg.extrapolation_ticks,
                    |from, delta, mins, maxs| budget.hull(from, delta, mins, maxs, player.address),
                ) else {
                    continue;
                };
                let delta = predicted.sub(player.origin);
                if delta.length_sqr() <= f32::EPSILON {
                    continue;
                }
                delta
            };
            // Spend the bounded penetration budget on distinct hitboxes first;
            // the head's nine multipoints must not starve chest/body centers.
            for point_pass in 0..if cfg.use_multipoints { 2 } else { 1 } {
                for hitpoint in &points {
                    let center = hitpoint.position.add(pose_delta);
                    let radius = hitgroup_radius(hitpoint.group);
                    let candidates = if point_pass == 0 {
                        vec![center]
                    } else {
                        multipoint::build_towards(center, eye, radius, scale)
                            .into_iter()
                            .skip(1)
                            .collect()
                    };

                    let Some(base_damage) = damage_rules.incoming(
                        weapon.ballistics.base_damage,
                        player.team,
                        hitpoint.group,
                    ) else {
                        out.reason = Reason::WeaponUnknown;
                        continue;
                    };
                    if base_damage <= 0.0 {
                        continue;
                    }
                    let ballistics = math::Ballistics {
                        base_damage,
                        ..weapon.ballistics
                    };
                    for point in candidates {
                        if budget.exhausted() {
                            break;
                        }
                        let inside = if cfg.legit_zones.is_some() {
                            zone_for(point, hitpoint.group)
                                .and_then(|zone| {
                                    capture_center.and_then(|center| zone.capture_from(center))
                                })
                                .is_some()
                        } else {
                            target::within_fov(eye, local_angles, point, cfg.max_fov)
                        };
                        if !inside {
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
                            let pen_dmg = if !cfg.allow_autowall {
                                report_pen_gate(PenGate::Disabled);
                                None
                            } else if pen_params.is_none() {
                                report_pen_gate(PenGate::ParametersUnknown);
                                None
                            } else if hit.all_solid {
                                report_pen_gate(PenGate::AllSolid);
                                None
                            } else if budget.pen_traces
                                >= cfg.max_penetration_traces.min(MAX_PENETRATION_TRACES)
                            {
                                report_pen_gate(PenGate::TraceLimit);
                                None
                            } else {
                                report_pen_gate(PenGate::NativeUnknown);
                                budget.pen_traces += 1;
                                pen_params.and_then(|(handle, dmg, power, modifier, range)| {
                                    let delta = point.sub(eye);
                                    let key = (
                                        snapshot.local_address,
                                        player.address,
                                        snapshot.local_team,
                                        snapshot.client_tick,
                                        player.simulation_tick,
                                        handle,
                                        [
                                            eye.x,
                                            eye.y,
                                            eye.z,
                                            delta.x,
                                            delta.y,
                                            delta.z,
                                            range,
                                            dmg,
                                            power,
                                            modifier,
                                            player.origin.x,
                                            player.origin.y,
                                            player.origin.z,
                                        ]
                                        .map(f32::to_bits),
                                    );
                                    cached_penetration(key, || {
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
                                })
                            };
                            match pen_dmg {
                                Some(raw) if raw > 0.0 => {
                                    let scaled = damage_rules
                                        .incoming(raw, player.team, hitpoint.group)
                                        .and_then(|incoming| {
                                            weapon.ballistics.scale_hit(
                                                incoming,
                                                hitpoint.group,
                                                armor as f32,
                                                helmet,
                                            )
                                        })
                                        .unwrap_or(0.0);
                                    PEN_SCALED_DAMAGE.store(scaled.to_bits(), Ordering::Relaxed);
                                    if scaled >= required_damage {
                                        report_pen_gate(PenGate::Accepted);
                                        scaled
                                    } else {
                                        report_pen_gate(PenGate::LowDamage);
                                        out.reason = Reason::LowDamage;
                                        continue;
                                    }
                                }
                                Some(_) => {
                                    report_pen_gate(PenGate::NoDamage);
                                    out.reason = Reason::Blocked;
                                    continue;
                                }
                                None => {
                                    out.reason = Reason::Blocked;
                                    continue;
                                }
                            }
                        } else {
                            let Some(d) = ballistics.damage(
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

                        if cfg.seeded_spread {
                            let seeded = weapon.seeded_direction(angles, angles);
                            if !seeded.is_some_and(|direction| {
                                ray_sphere(eye, direction, weapon.ballistics.range, center, radius)
                            }) {
                                out.reason = Reason::LowChance;
                                continue;
                            }
                        }

                        let mut point = point;
                        let mut required_hc = cfg.hitchance_target.clamp(0, 100) as f32;
                        let mut chance =
                            if cfg.seeded_spread || cfg.no_spread || cfg.hitchance_target <= 0 {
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
                                            center,
                                            radius,
                                        ))
                                    },
                                )
                            };
                        if let Some(current_hc) = chance {
                            if (cfg.force_shot || cfg.double_precision)
                                && !cfg.seeded_spread
                                && !cfg.no_spread
                                && current_hc < required_hc
                            {
                                if let Some(spread_cone) = weapon.spread_cone() {
                                    let passes = if cfg.double_precision { 3 } else { 2 };
                                    let min_scale = if cfg.force_shot { 0.4 } else { 0.65 };
                                    let (refined_point, _) =
                                        super::dump_rules::refine_point_with_spread(
                                            eye,
                                            point,
                                            spread_cone,
                                            passes,
                                            min_scale,
                                            |dir| {
                                                ray_sphere(
                                                    eye,
                                                    dir,
                                                    weapon.ballistics.range,
                                                    center,
                                                    radius,
                                                )
                                            },
                                        );
                                    if target::within_fov(
                                        eye,
                                        local_angles,
                                        refined_point,
                                        cfg.max_fov,
                                    ) {
                                        let refined_angles =
                                            yandere_core::math::angle_to(eye, refined_point);
                                        if let Some(verified_hc) = math::entity_hitchance(
                                            refined_angles,
                                            |seed| weapon.offset(seed),
                                            |dir| {
                                                Some(ray_sphere(
                                                    eye,
                                                    dir,
                                                    weapon.ballistics.range,
                                                    center,
                                                    radius,
                                                ))
                                            },
                                        ) {
                                            if verified_hc > current_hc {
                                                point = refined_point;
                                                angles = refined_angles;
                                                chance = Some(verified_hc);
                                            }
                                        }
                                    }
                                }
                                if cfg.force_shot {
                                    let floor = cfg.force_shot_hitchance.clamp(0, 100) as f32;
                                    if floor < required_hc {
                                        required_hc = floor;
                                    }
                                }
                            }
                        }
                        let Some(chance) = chance else {
                            out.reason = Reason::AccuracyUnknown;
                            continue;
                        };
                        if chance < required_hc {
                            // Keep HC with its own target/point. Returning the
                            // default 0% made every adaptive stop a full brake.
                            let candidate = Decision {
                                fire: false,
                                target: Some(tgt),
                                point,
                                angles,
                                hitchance: chance,
                                damage,
                                reason: Reason::LowChance,
                            };
                            if low_chance.is_none_or(|old| candidate.hitchance > old.hitchance) {
                                // `best` is returned ahead of `low_chance`, so only tag
                                // low_chance while no returned candidate exists yet.
                                if best.is_none() {
                                    note_candidate(
                                        (pose_index + 1) as u8,
                                        pose_delta,
                                        eye.distance_to(point),
                                    );
                                }
                                low_chance = Some(candidate);
                            }
                            out.reason = Reason::LowChance;
                            continue;
                        }
                        if cfg.no_spread {
                            // Subtract aim punch BEFORE NoSpread seed search so the final
                            // transmitted angle keeps the exact fixed-point seed on the server.
                            let Some((_, _, punch)) = weapon::aim_punch() else {
                                out.reason = Reason::AccuracyUnknown;
                                continue;
                            };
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

                        if cfg.rank_candidates {
                            if best.as_ref().is_none_or(|old| {
                                super::dump_rules::prefer(&candidate, old, cfg.lethal_damage)
                            }) {
                                note_candidate(
                                    (pose_index + 1) as u8,
                                    pose_delta,
                                    eye.distance_to(point),
                                );
                                best = Some(candidate);
                            }
                            continue;
                        }
                        let is_lethal = damage >= player.health as f32;
                        if cfg.lethal_damage && is_lethal {
                            note_candidate(
                                (pose_index + 1) as u8,
                                pose_delta,
                                eye.distance_to(point),
                            );
                            return candidate;
                        }
                        if best.is_none_or(|b| candidate.damage > b.damage) {
                            note_candidate(
                                (pose_index + 1) as u8,
                                pose_delta,
                                eye.distance_to(point),
                            );
                            best = Some(candidate);
                        }
                        if !cfg.lethal_damage {
                            note_candidate(
                                (pose_index + 1) as u8,
                                pose_delta,
                                eye.distance_to(point),
                            );
                            return candidate;
                        }
                    }
                }
            }
        }
    }
    if let Some(decision) = best {
        return decision;
    }
    if let Some(decision) = low_chance {
        return decision;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_diagnostics_formats_last_decision_pose_and_cost() {
        let line = format_scan_diag(ScanDiagnostics {
            reason: "ready",
            duration_us: 420,
            pose: 2,
            extrapolation_ticks: 2,
            delta: 1.5,
            backtrack_ticks: 0,
            hitchance: 87.5,
            damage: 100.0,
            distance: 1234.5,
        });
        assert_eq!(
            line,
            "last_scan reason=ready eval=420us pose=forecast extr=2t delta=1.500 bt_req=0 hc=87.5 dmg=100.0 dist=1234.5"
        );
        let none = format_scan_diag(ScanDiagnostics {
            reason: "no enemies",
            duration_us: 0,
            pose: 0,
            extrapolation_ticks: 0,
            delta: 0.0,
            backtrack_ticks: 0,
            hitchance: 0.0,
            damage: 0.0,
            distance: 0.0,
        });
        assert!(none.contains("pose=none"));
    }

    #[test]
    fn penetration_cache_reuses_exact_ray_but_not_changed_tick_or_unknown() {
        let key = (usize::MAX, 42, 2, 100, 100, 1, [0; 13]);
        assert_eq!(cached_penetration(key, || Some(37.0)), Some(37.0));
        assert_eq!(
            cached_penetration(key, || panic!("duplicate native trace")),
            Some(37.0)
        );
        let changed = (key.0, key.1, key.2, 101, key.4, key.5, key.6);
        assert_eq!(cached_penetration(changed, || None), None);
        assert_eq!(cached_penetration(changed, || Some(12.0)), Some(12.0));
        let mut ray = key.6;
        ray[3] = 1;
        assert_eq!(
            cached_penetration((key.0, key.1, key.2, key.3, key.4, key.5, ray), || Some(
                8.0
            )),
            Some(8.0)
        );
    }

    #[test]
    fn sphere_intersection_includes_range_endpoint_and_normalizes_direction() {
        let eye = Vec3::default();
        assert!(ray_sphere(
            eye,
            Vec3::new(2.0, 0.0, 0.0),
            100.0,
            Vec3::new(104.0, 0.0, 0.0),
            4.4
        ));
        assert!(!ray_sphere(
            eye,
            Vec3::new(1.0, 0.0, 0.0),
            100.0,
            Vec3::new(105.0, 0.0, 0.0),
            4.4
        ));
        for direction in [Vec3::default(), Vec3::new(f32::NAN, 0.0, 0.0)] {
            assert!(!ray_sphere(
                eye,
                direction,
                100.0,
                Vec3::new(10.0, 0.0, 0.0),
                4.4
            ));
        }
        assert!(!ray_sphere(
            eye,
            Vec3::new(1.0, 0.0, 0.0),
            f32::NAN,
            Vec3::new(10.0, 0.0, 0.0),
            4.4
        ));
    }

    #[test]
    fn ray_sphere_hits_head_center_and_misses_outside_radius() {
        let eye = Vec3::new(0.0, 0.0, 0.0);
        let center = Vec3::new(100.0, 0.0, 0.0);
        assert!(ray_sphere(
            eye,
            Vec3::new(1.0, 0.0, 0.0),
            500.0,
            center,
            4.4
        ));
        // 10 degrees off at 100u is ~17.6u away > 4.4u radius.
        let off = Vec3::new(0.9848, 0.1736, 0.0);
        assert!(!ray_sphere(eye, off, 500.0, center, 4.4));
        // Behind camera.
        assert!(!ray_sphere(
            eye,
            Vec3::new(-1.0, 0.0, 0.0),
            500.0,
            center,
            4.4
        ));
    }
}
