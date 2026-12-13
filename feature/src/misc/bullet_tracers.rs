// Config: confirmed local fire/impact events, bounded read-only overlay.
// No offsets; event accessors are verified in votes.rs for build 14201.
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use yandere_core::{math::Vec3, state::GameState};
use yandere_render::DrawList;

const MAX_TRACES: usize = 48;
const IMPACT_WINDOW: Duration = Duration::from_millis(80);
const MAX_TRACE_DISTANCE: f32 = 32768.0;
const DEFAULT_LIFETIME: f32 = 1.0;
const MUZZLE_FORWARD_OFFSET: f32 = 18.0;
const MUZZLE_DOWN_OFFSET: f32 = 4.5;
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
struct Pool {
    local: usize,
    fire: Option<Fire>,
    traces: VecDeque<Trace>,
    impacts: [Option<Impact>; MAX_TRACES],
    next_impact: usize,
}
impl Pool {
    const fn new() -> Self {
        Self {
            local: 0,
            fire: None,
            traces: VecDeque::new(),
            impacts: [None; MAX_TRACES],
            next_impact: 0,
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

    fn expire_impacts(&mut self, now: Instant) {
        for impact in &mut self.impacts {
            if impact.is_some_and(|impact| {
                now.checked_duration_since(impact.at)
                    .is_none_or(|age| age.as_secs_f32() >= yandere_render::tracers::IMPACT_LIFETIME)
            }) {
                *impact = None;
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
    if !config.bullet_tracers {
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
    let now = Instant::now();
    let mut traces = [None; MAX_TRACES];
    let mut impacts = [None; MAX_TRACES];
    if let Some(mut pool) = POOL.try_lock() {
        pool.local(local);
        pool.expire_impacts(now);
        impacts = pool.impacts;
        pool.traces.retain(|trace| {
            now.checked_duration_since(trace.at)
                .is_some_and(|age| age.as_secs_f32() < lifetime)
        });
        for (out, trace) in traces.iter_mut().zip(pool.traces.iter()) {
            *out = Some(*trace);
        }
    }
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
    for impact in impacts.into_iter().flatten() {
        let age = now.saturating_duration_since(impact.at).as_secs_f32();
        yandere_render::tracers::draw_impact(dl, &matrix, viewport, impact.point, age);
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
        pool.expire_impacts(now + Duration::from_millis(100));
        assert_eq!(pool.impacts.iter().flatten().count(), MAX_TRACES);
        pool.expire_impacts(
            now + Duration::from_secs_f32(yandere_render::tracers::IMPACT_LIFETIME),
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
