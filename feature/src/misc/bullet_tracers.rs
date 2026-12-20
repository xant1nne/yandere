// Config: confirmed local events, bounded overlay + opt-in native particles.
// No offsets; event accessors are verified in votes.rs for build 14201.
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use yandere_core::{math::Vec3, state::GameState};
use yandere_render::DrawList;

const MAX_TRACES: usize = 48;
const MAX_HITS: usize = 32;
const IMPACT_WINDOW: Duration = Duration::from_millis(80);
const MAX_TRACE_DISTANCE: f32 = 32768.0;
const DEFAULT_LIFETIME: f32 = 1.0;
const MUZZLE_FORWARD_OFFSET: f32 = 18.0;
const MUZZLE_DOWN_OFFSET: f32 = 4.5;
const MAX_NATIVE_EFFECTS: usize = 96;
const NATIVE_EVENT_WINDOW: Duration = Duration::from_millis(120);
const NATIVE_BURST_LIFETIME: f32 = 0.18;
const NATIVE_BURST_RAYS: usize = 10;

#[derive(Clone, Copy)]
struct NativeEffect {
    id: u32,
    at: Instant,
    lifetime: f32,
}
struct NativePool {
    manager: usize,
    local: usize,
    watermark: Option<Instant>,
    effects: [Option<NativeEffect>; MAX_NATIVE_EFFECTS],
}
static NATIVE: Mutex<NativePool> = Mutex::new(NativePool {
    manager: 0,
    local: 0,
    watermark: None,
    effects: [None; MAX_NATIVE_EFFECTS],
});

impl NativePool {
    fn beam(
        &mut self,
        start: Vec3,
        end: Vec3,
        color: [u8; 4],
        width: f32,
        lifetime: f32,
        now: Instant,
    ) {
        let Some(slot) = self.effects.iter_mut().find(|slot| slot.is_none()) else {
            return;
        };
        let color = Vec3::new(color[0] as f32, color[1] as f32, color[2] as f32);
        if let Some(id) = crate::world::weather::lightning_beam(start, end, color, width) {
            *slot = Some(NativeEffect {
                id,
                at: now,
                lifetime,
            });
        }
    }

    fn burst(&mut self, point: Vec3, color: [u8; 4], strength: f32, now: Instant) {
        // Two alternating ray tiers with varied elevation and length read as a
        // fuller 3D spark cone instead of a flat fan of identical beams.
        for i in 0..NATIVE_BURST_RAYS {
            let angle =
                i as f32 * std::f32::consts::TAU / NATIVE_BURST_RAYS as f32 + (i % 2) as f32 * 0.21;
            let tier = if i % 2 == 0 { 1.0 } else { 0.62 };
            let elevation = 0.3 + (i as f32 * 0.77).sin().abs() * 0.85;
            let len = strength * tier * (0.82 + ((i * 5) % 3) as f32 * 0.09);
            let end = point.add(Vec3::new(angle.cos(), angle.sin(), elevation).scale(len));
            self.beam(
                point,
                end,
                color,
                0.3 + tier * 0.16,
                NATIVE_BURST_LIFETIME * (0.78 + tier * 0.38),
                now,
            );
        }
    }
}

/// Runs alongside the existing particle pipeline, outside event and overlay
/// callbacks. Resource epochs discard stale handles without touching freed managers.
pub(crate) fn native_frame(state: &GameState, manager: usize, valid: bool, epoch_changed: bool) {
    let Some(settings) = state.try_settings() else {
        return;
    };
    let cfg = settings.visual.tracers.clone();
    let allowed = settings.misc.allow_writes && yandere_core::mutation::is_allowed();
    drop(settings);
    let Some(snapshot) = state.try_snapshot() else {
        return;
    };
    let local = snapshot.local_address;
    drop(snapshot);
    let now = Instant::now();
    let mut native = NATIVE.lock();
    if epoch_changed || manager != native.manager || !valid {
        native.effects.fill(None);
        native.watermark = Some(now);
    }
    native.manager = manager;
    let wanted = valid
        && manager != 0
        && allowed
        && (cfg.bullet_tracers || cfg.bullet_impacts || cfg.hit_effect);
    let local_changed = native.local != local;
    native.local = local;
    for slot in &mut native.effects {
        if slot.is_some_and(|effect| {
            !wanted
                || local_changed
                || now.saturating_duration_since(effect.at).as_secs_f32() >= effect.lifetime
        }) {
            if let Some(effect) = slot.take() {
                crate::world::weather::destroy_lightning(effect.id);
            }
        }
    }
    if !wanted || local_changed {
        native.watermark = Some(now);
        return;
    }
    let Some(pool) = POOL.try_lock() else {
        return;
    };
    if pool.local != local {
        native.watermark = Some(now);
        return;
    }
    let fresh = |at: Instant| {
        at <= now
            && native.watermark.is_none_or(|last| at > last)
            && now.saturating_duration_since(at) <= NATIVE_EVENT_WINDOW
    };
    let mut traces = [None; MAX_TRACES];
    let mut impacts = [None; MAX_TRACES];
    let mut hits = [None; MAX_HITS];
    for (out, trace) in traces
        .iter_mut()
        .zip(pool.traces.iter().filter(|t| fresh(t.at)))
    {
        *out = Some(*trace);
    }
    for (out, impact) in impacts
        .iter_mut()
        .zip(pool.impacts.iter().flatten().filter(|t| fresh(t.at)))
    {
        *out = Some(*impact);
    }
    for (out, hit) in hits
        .iter_mut()
        .zip(pool.hits.iter().flatten().filter(|t| fresh(t.at)))
    {
        *out = Some(*hit);
    }
    drop(pool);
    native.watermark = Some(now);
    if cfg.bullet_tracers && matches!(cfg.tracer_style, 0 | 2) {
        let width_scale = if cfg.tracer_style == 2 { 0.15 } else { 0.35 };
        let width = if cfg.tracer_width.is_finite() {
            cfg.tracer_width.clamp(0.5, 4.0) * width_scale
        } else {
            0.5
        };
        let lifetime = if cfg.tracer_lifetime.is_finite() {
            cfg.tracer_lifetime.clamp(0.1, 3.0)
        } else {
            DEFAULT_LIFETIME
        };
        for trace in traces.into_iter().flatten() {
            native.beam(
                trace.start,
                trace.end,
                cfg.tracer_color,
                width,
                lifetime,
                now,
            );
        }
    }
    if cfg.bullet_impacts && cfg.bullet_impact_type == 0 {
        for impact in impacts.into_iter().flatten() {
            native.burst(impact.point, cfg.bullet_impact_color, 7.0, now);
        }
    }
    if cfg.hit_effect {
        for hit in hits.into_iter().flatten() {
            if let Some(point) = hit.world_pos {
                native.burst(point, cfg.hit_color, if hit.kill { 14.0 } else { 9.0 }, now);
            }
        }
    }
}

pub(crate) fn native_shutdown() {
    let mut native = NATIVE.lock();
    if native.manager != 0 && native.manager == crate::world::weather::manager_token() {
        for effect in native.effects.iter().flatten() {
            crate::world::weather::destroy_lightning(effect.id);
        }
    }
    native.effects.fill(None);
    native.manager = 0;
    native.local = 0;
    native.watermark = None;
}
#[derive(Clone, Copy)]
struct Fire {
    eye: Vec3,
    at: Instant,
}
#[derive(Clone, Copy)]
struct Trace {
    start: Vec3,
    end: Vec3,
    at: Instant,
    fire_at: Instant,
}
#[derive(Clone, Copy)]
struct Impact {
    point: Vec3,
    at: Instant,
}
#[derive(Clone, Copy)]
struct HitPopup {
    world_pos: Option<Vec3>,
    damage: i32,
    armor_hit: bool,
    headshot: bool,
    kill: bool,
    at: Instant,
    seed: u32,
}
struct Pool {
    local: usize,
    fire: Option<Fire>,
    traces: VecDeque<Trace>,
    impacts: [Option<Impact>; MAX_TRACES],
    next_impact: usize,
    hits: [Option<HitPopup>; MAX_HITS],
    next_hit: usize,
    hit_seq: u32,
}
impl Pool {
    const fn new() -> Self {
        Self {
            local: 0,
            fire: None,
            traces: VecDeque::new(),
            impacts: [None; MAX_TRACES],
            next_impact: 0,
            hits: [None; MAX_HITS],
            next_hit: 0,
            hit_seq: 0,
        }
    }
    fn local(&mut self, local: usize) {
        if self.local != local {
            *self = Self {
                local,
                ..Self::new()
            };
        }
    }
    fn fire(&mut self, local: usize, eye: Vec3, now: Instant) {
        self.local(local);
        self.fire = (local != 0 && finite(eye)).then_some(Fire { eye, at: now });
    }
    fn impact(&mut self, local: usize, fallback_eye: Option<Vec3>, end: Vec3, now: Instant) {
        if local == 0 || !finite(end) {
            return;
        }
        self.local(local);
        // The confirmed event remains usable even when no muzzle/eye is available.
        self.impacts[self.next_impact] = Some(Impact {
            point: end,
            at: now,
        });
        self.next_impact = (self.next_impact + 1) % MAX_TRACES;
        let fire = self
            .fire
            .filter(|fire| {
                now.checked_duration_since(fire.at)
                    .is_some_and(|age| age <= IMPACT_WINDOW)
            })
            .or_else(|| {
                fallback_eye
                    .filter(|&eye| finite(eye))
                    .map(|eye| Fire { eye, at: now })
            });
        let Some(fire) = fire else {
            return;
        };
        let delta = end.sub(fire.eye);
        let distance = delta.length_sqr();
        if !distance.is_finite()
            || !(1.0..=MAX_TRACE_DISTANCE * MAX_TRACE_DISTANCE).contains(&distance)
        {
            return;
        }
        if self
            .traces
            .back()
            .is_some_and(|trace| trace.fire_at == fire.at && end.sub(trace.end).length_sqr() < 0.1)
        {
            return;
        }
        // Offset start slightly forward & down from the camera eyeball so `w > 0`
        // (avoids near-plane clipping jitter when projecting the tracer segment).
        let len = distance.sqrt();
        let dir = delta.scale(1.0 / len);
        let forward = MUZZLE_FORWARD_OFFSET.min(len * 0.25);
        let start = Vec3::new(
            fire.eye.x + dir.x * forward,
            fire.eye.y + dir.y * forward,
            fire.eye.z + dir.z * forward - MUZZLE_DOWN_OFFSET,
        );
        if self.traces.len() >= MAX_TRACES {
            self.traces.pop_front();
        }
        self.traces.push_back(Trace {
            start,
            end,
            at: now,
            fire_at: fire.at,
        });
    }

    fn expire_impacts(&mut self, now: Instant, max_age: f32) {
        let limit = max_age.max(yandere_render::tracers::IMPACT_LIFETIME);
        for impact in &mut self.impacts {
            if impact.is_some_and(|impact| {
                now.checked_duration_since(impact.at)
                    .is_none_or(|age| age.as_secs_f32() >= limit)
            }) {
                *impact = None;
            }
        }
    }

    fn hit(
        &mut self,
        local: usize,
        world_pos: Option<Vec3>,
        damage: i32,
        armor_hit: bool,
        headshot: bool,
        kill: bool,
        now: Instant,
    ) {
        if local == 0 {
            return;
        }
        self.local(local);
        self.hit_seq = self.hit_seq.wrapping_add(1);
        let pos = world_pos.filter(|&p| finite(p));
        self.hits[self.next_hit] = Some(HitPopup {
            world_pos: pos,
            damage,
            armor_hit,
            headshot,
            kill,
            at: now,
            seed: self
                .hit_seq
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223),
        });
        self.next_hit = (self.next_hit + 1) % MAX_HITS;
    }

    fn expire_hits(&mut self, now: Instant) {
        let limit = yandere_render::tracers::FORTNITE_DMG_LIFETIME
            .max(yandere_render::tracers::HITMARKER_LIFETIME);
        for hit in &mut self.hits {
            if hit.is_some_and(|h| {
                now.checked_duration_since(h.at)
                    .is_none_or(|age| age.as_secs_f32() >= limit)
            }) {
                *hit = None;
            }
        }
    }
}
fn finite(v: Vec3) -> bool {
    [v.x, v.y, v.z].iter().all(|v| v.is_finite())
}
static POOL: Mutex<Pool> = Mutex::new(Pool::new());
pub fn clear() {
    *POOL.lock() = Pool::new();
}
pub fn observe_fire(local: usize, eye: Option<Vec3>) {
    let mut pool = POOL.lock();
    if let Some(eye) = eye {
        pool.fire(local, eye, Instant::now());
    } else {
        pool.local(local);
        pool.fire = None;
    }
}
pub fn observe_impact(local: usize, fallback_eye: Option<Vec3>, end: Vec3) {
    POOL.lock().impact(local, fallback_eye, end, Instant::now());
}
pub fn observe_hit(
    local: usize,
    world_pos: Option<Vec3>,
    damage: i32,
    armor_hit: bool,
    headshot: bool,
    kill: bool,
) {
    POOL.lock().hit(
        local,
        world_pos,
        damage,
        armor_hit,
        headshot,
        kill,
        Instant::now(),
    );
}
pub fn diag_summary() -> String {
    let active = POOL.try_lock().map_or(0, |p| p.traces.len());
    format!("tracers: active={active}")
}

pub fn draw(dl: &mut DrawList, state: &GameState) {
    let Some(settings) = state.try_settings() else {
        return;
    };
    let config = settings.visual.tracers.clone();
    let accent = if settings.menu.accent == [120, 180, 255, 255] {
        [224, 104, 154, 255]
    } else {
        settings.menu.accent
    };
    drop(settings);
    let any_active = config.bullet_tracers
        || config.bullet_impacts
        || config.hit_marker
        || config.hit_effect
        || config.kill_effect
        || config.fortnite_damage;
    if !any_active {
        clear();
        return;
    }
    let Some(snapshot) = state.try_snapshot() else {
        return;
    };
    if !snapshot.valid {
        drop(snapshot);
        clear();
        return;
    }
    let (matrix, viewport, local) = (
        snapshot.view_matrix,
        (snapshot.screen_w, snapshot.screen_h),
        snapshot.local_address,
    );
    drop(snapshot);
    let lifetime = if config.tracer_lifetime.is_finite() {
        config.tracer_lifetime.clamp(0.1, 3.0)
    } else {
        DEFAULT_LIFETIME
    };
    let impact_lifetime = if config.bullet_impacts && config.bullet_impact_lifetime.is_finite() {
        config.bullet_impact_lifetime.clamp(0.25, 10.0)
    } else {
        yandere_render::tracers::IMPACT_LIFETIME
    };
    let now = Instant::now();
    let mut traces = [None; MAX_TRACES];
    let mut impacts = [None; MAX_TRACES];
    let mut hits = [None; MAX_HITS];
    if let Some(mut pool) = POOL.try_lock() {
        pool.local(local);
        pool.expire_impacts(now, impact_lifetime);
        pool.expire_hits(now);
        impacts = pool.impacts;
        hits = pool.hits;
        pool.traces.retain(|trace| {
            now.checked_duration_since(trace.at)
                .is_some_and(|age| age.as_secs_f32() < lifetime)
        });
        for (out, trace) in traces.iter_mut().zip(pool.traces.iter()) {
            *out = Some(*trace);
        }
    }
    if config.bullet_tracers {
        let mut hearts = yandere_render::tracers::HEARTS_PER_FRAME;
        for trace in traces.into_iter().flatten() {
            let alpha = (1.0 - now.saturating_duration_since(trace.at).as_secs_f32() / lifetime)
                .clamp(0.0, 1.0);
            let mut color = if config.tracer_style == 1 {
                accent
            } else {
                config.tracer_color
            };
            // A zero-alpha pick must not silently hide the Line style; treat it as
            // opaque. Linear fade keeps the line visible instead of the old
            // `alpha*alpha` curve that erased a thin line almost immediately.
            let base_alpha = if color[3] == 0 { 255u8 } else { color[3] };
            color[3] = (base_alpha as f32 * alpha) as u8;
            yandere_render::tracers::draw_trace(
                dl,
                &matrix,
                viewport,
                trace.start,
                trace.end,
                config.tracer_style,
                color,
                config.tracer_width,
                &mut hearts,
            );
        }
    }
    if config.bullet_impacts || config.bullet_tracers {
        let style = if config.bullet_impacts {
            config.bullet_impact_type
        } else {
            0
        };
        for impact in impacts.into_iter().flatten() {
            let age = now.saturating_duration_since(impact.at).as_secs_f32();
            yandere_render::tracers::draw_impact_styled(
                dl,
                &matrix,
                viewport,
                impact.point,
                age,
                impact_lifetime,
                style,
                config.bullet_impact_color,
            );
        }
    }
    if config.hit_effect {
        if let Some(latest) = hits.into_iter().flatten().max_by_key(|h| h.at) {
            let age = now.saturating_duration_since(latest.at).as_secs_f32();
            yandere_render::tracers::draw_hit_effect(
                dl,
                viewport,
                age,
                config.hit_color,
                config.hit_effect_type,
            );
        }
    }
    if config.kill_effect {
        if let Some(latest) = hits
            .into_iter()
            .flatten()
            .filter(|h| h.kill)
            .max_by_key(|h| h.at)
        {
            let age = now.saturating_duration_since(latest.at).as_secs_f32();
            yandere_render::tracers::draw_kill_effect(
                dl,
                viewport,
                age,
                config.kill_effect_type,
                latest.seed,
            );
        }
    }
    if config.hit_marker {
        let latest = hits.iter().flatten().map(|hit| hit.at).max();
        for hit in hits.into_iter().flatten() {
            // Screen confirmation represents the latest hit once; older
            // contacts may retain their world markers without stacking at center.
            let mode = if Some(hit.at) == latest {
                config.hit_marker_type
            } else if config.hit_marker_type == 0 {
                continue;
            } else {
                1
            };
            let age = now.saturating_duration_since(hit.at).as_secs_f32();
            yandere_render::tracers::draw_hitmarker(
                dl,
                &matrix,
                viewport,
                hit.world_pos,
                age,
                mode,
                config.hit_color,
                hit.headshot,
                hit.kill,
            );
        }
    }
    if config.fortnite_damage {
        for hit in hits.into_iter().flatten() {
            if let Some(wp) = hit.world_pos {
                let age = now.saturating_duration_since(hit.at).as_secs_f32();
                yandere_render::tracers::draw_fortnite_damage(
                    dl,
                    &matrix,
                    viewport,
                    wp,
                    hit.damage,
                    hit.armor_hit,
                    hit.headshot,
                    hit.kill,
                    age,
                    hit.seed,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn impacts_are_bounded_expire_independently_and_reset_with_local() {
        let mut pool = Pool::new();
        let now = Instant::now();
        pool.impact(1, None, Vec3::new(f32::NAN, 0.0, 0.0), now);
        pool.impact(0, None, Vec3::new(1.0, 0.0, 0.0), now);
        assert!(pool.impacts.iter().all(Option::is_none));
        for i in 0..MAX_TRACES + 1 {
            pool.impact(1, None, Vec3::new(i as f32, 0.0, 0.0), now);
        }
        assert!(pool.traces.is_empty());
        assert_eq!(pool.impacts.iter().flatten().count(), MAX_TRACES);
        assert_eq!(pool.impacts[0].unwrap().point.x, MAX_TRACES as f32);
        pool.expire_impacts(
            now + Duration::from_millis(100),
            yandere_render::tracers::IMPACT_LIFETIME,
        );
        assert_eq!(pool.impacts.iter().flatten().count(), MAX_TRACES);
        pool.expire_impacts(
            now + Duration::from_secs_f32(yandere_render::tracers::IMPACT_LIFETIME),
            yandere_render::tracers::IMPACT_LIFETIME,
        );
        assert!(pool.impacts.iter().all(Option::is_none));
        pool.impact(1, None, Vec3::new(10.0, 0.0, 0.0), now);
        pool.local(2);
        assert!(pool.impacts.iter().all(Option::is_none));
        assert_eq!(pool.next_impact, 0);
    }

    #[test]
    fn only_recent_confirmed_local_shots_create_bounded_tracers() {
        let mut pool = Pool::new();
        let now = Instant::now();
        pool.impact(1, None, Vec3::new(100.0, 0.0, 0.0), now);
        assert!(pool.traces.is_empty());
        pool.fire(1, Vec3::default(), now);
        pool.impact(2, None, Vec3::new(100.0, 0.0, 0.0), now);
        assert!(pool.traces.is_empty());
        pool.fire(1, Vec3::default(), now);
        pool.impact(1, None, Vec3::new(f32::NAN, 0.0, 0.0), now);
        assert!(pool.traces.is_empty());
        for i in 1..=100 {
            pool.impact(1, None, Vec3::new(i as f32 * 10.0, 0.0, 0.0), now);
        }
        assert_eq!(pool.traces.len(), MAX_TRACES);
        pool.impact(1, None, Vec3::new(1000.0, 0.0, 0.0), now);
        assert_eq!(pool.traces.len(), MAX_TRACES);
        let last = pool.traces.back().unwrap().end;
        pool.impact(
            1,
            None,
            Vec3::new(2000.0, 0.0, 0.0),
            now + IMPACT_WINDOW + Duration::from_millis(1),
        );
        assert_eq!(pool.traces.back().unwrap().end, last);
        pool.local(2);
        assert!(pool.traces.is_empty());
        assert!(pool.fire.is_none());
    }
}
