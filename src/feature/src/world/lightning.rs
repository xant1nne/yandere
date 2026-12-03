// Config: bounded native rain lightning. No worker thread; all handles expire.
// Native particle offsets/ABI are owned by weather.rs; scene-light ABI by scene.rs.
use super::{scene, weather};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use yandere_core::{math::Vec3, state::GameState, trace};

const MAIN_SEGMENTS: usize = 7;
const BRANCHES: [usize; 2] = [2, 4];
const MAX_EFFECTS: usize = MAIN_SEGMENTS + BRANCHES.len();
const BOLT_HEIGHT: f32 = 1800.0;
const MIN_DISTANCE: f32 = 500.0;
const DISTANCE_SPREAD: f32 = 1000.0;
const WANDER: f32 = 120.0;
const BRANCH_DROP: f32 = 180.0;
const FLASH_BOOST: f32 = 1.8;
const PARTICLE_TAIL: f32 = 0.2;
const INITIAL_SEED: u32 = 0x71ac902d;
const DEFAULT_INTERVAL: f32 = 6.0;
const DEFAULT_DURATION: f32 = 0.3;
const MIN_INTERVAL: f32 = 2.0;
const MAX_INTERVAL: f32 = 60.0;
const MIN_DURATION: f32 = 0.15;
const MAX_DURATION: f32 = 0.8;

struct Storm {
    manager: usize,
    next: Option<Instant>,
    started: Option<Instant>,
    duration: f32,
    effects: Vec<u32>,
    seed: u32,
}
impl Storm {
    fn new() -> Self {
        Self {
            manager: 0,
            next: None,
            started: None,
            duration: DEFAULT_DURATION,
            effects: Vec::with_capacity(MAX_EFFECTS),
            seed: INITIAL_SEED,
        }
    }
    fn clear(&mut self, destroy: bool) {
        if destroy {
            for &effect in &self.effects {
                weather::destroy_lightning(effect);
            }
        }
        self.effects.clear();
        self.started = None;
    }
}
static STORM: OnceLock<Mutex<Storm>> = OnceLock::new();
static STRIKES: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_BEAMS: AtomicUsize = AtomicUsize::new(0);

fn finite(value: f32, fallback: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}
fn unit(seed: &mut u32) -> f32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    (*seed >> 8) as f32 / 16_777_216.0
}
fn flash_envelope(elapsed: f32, duration: f32) -> f32 {
    if elapsed < 0.0 || elapsed >= duration {
        return 0.0;
    }
    (elapsed / duration * std::f32::consts::PI).sin().max(0.0) * FLASH_BOOST
}
fn bolt(ground: Vec3, seed: &mut u32) -> Vec<(Vec3, Vec3)> {
    let mut points = [ground; MAIN_SEGMENTS + 1];
    for (index, point) in points.iter_mut().enumerate() {
        let progress = index as f32 / MAIN_SEGMENTS as f32;
        let wander = (progress * std::f32::consts::PI).sin() * WANDER;
        *point = Vec3::new(
            ground.x + (unit(seed) * 2.0 - 1.0) * wander,
            ground.y + (unit(seed) * 2.0 - 1.0) * wander,
            ground.z + BOLT_HEIGHT * (1.0 - progress),
        );
    }
    points[MAIN_SEGMENTS] = ground;
    let mut result = Vec::with_capacity(MAX_EFFECTS);
    for pair in points.windows(2) {
        result.push((pair[0], pair[1]));
    }
    for index in BRANCHES {
        let from = points[index];
        result.push((
            from,
            Vec3::new(
                from.x + (unit(seed) * 2.0 - 1.0) * WANDER,
                from.y + (unit(seed) * 2.0 - 1.0) * WANDER,
                from.z - BRANCH_DROP,
            ),
        ));
    }
    result
}

pub fn on_frame(state: &GameState) {
    let (wanted, color, interval, duration) = {
        let settings = state.settings();
        let config = &settings.visual.ambience;
        (
            settings.misc.allow_writes
                && config.weather_on
                && config.weather == 1
                && config.rain_lightning,
            config.rain_lightning_color,
            finite(
                config.rain_lightning_interval,
                DEFAULT_INTERVAL,
                MIN_INTERVAL,
                MAX_INTERVAL,
            ),
            finite(
                config.rain_lightning_duration,
                DEFAULT_DURATION,
                MIN_DURATION,
                MAX_DURATION,
            ),
        )
    };
    if !wanted && STORM.get().is_none() {
        return;
    }
    let (valid, origin, pawn) = {
        let snapshot = state.snapshot();
        (
            snapshot.valid,
            snapshot.local_origin,
            snapshot.local_address,
        )
    };
    let mut storm = STORM.get_or_init(|| Mutex::new(Storm::new())).lock();
    let manager = weather::manager_token();
    if storm.manager != manager {
        storm.clear(false);
        storm.manager = manager;
        storm.next = None;
    }
    if !wanted || !valid || !weather::is_active() || manager == 0 {
        storm.clear(manager != 0);
        storm.next = None;
        ACTIVE_BEAMS.store(0, Ordering::Relaxed);
        scene::set_lightning_flash(color, 0.0);
        return;
    }
    let now = Instant::now();
    if let Some(started) = storm.started {
        let age = now.duration_since(started).as_secs_f32();
        scene::set_lightning_flash(color, flash_envelope(age, storm.duration));
        if age < storm.duration + PARTICLE_TAIL {
            return;
        }
        storm.clear(true);
        ACTIVE_BEAMS.store(0, Ordering::Relaxed);
    }
    scene::set_lightning_flash(color, 0.0);
    let next = *storm
        .next
        .get_or_insert(now + Duration::from_secs_f32(interval));
    if now < next {
        return;
    }
    storm.next = Some(now + Duration::from_secs_f32(interval));
    let angle = unit(&mut storm.seed) * std::f32::consts::TAU;
    let distance = MIN_DISTANCE + unit(&mut storm.seed) * DISTANCE_SPREAD;
    let mut ground = Vec3::new(
        origin.x + angle.cos() * distance,
        origin.y + angle.sin() * distance,
        origin.z,
    );
    if trace::available() {
        let from = Vec3::new(ground.x, ground.y, ground.z + 512.0);
        let delta = Vec3::new(0.0, 0.0, -2012.0);
        let hit = trace::trace(from, delta, pawn, trace::MASK_SOLID);
        if (0.0..1.0).contains(&hit.fraction) {
            ground = from.add(delta.scale(hit.fraction));
        }
    }
    let rgb = Vec3::new(color[0] as f32, color[1] as f32, color[2] as f32);
    for (from, to) in bolt(ground, &mut storm.seed) {
        if let Some(effect) = weather::lightning_beam(from, to, rgb, duration + PARTICLE_TAIL) {
            storm.effects.push(effect);
        }
    }
    if !storm.effects.is_empty() {
        storm.started = Some(now);
        storm.duration = duration;
        STRIKES.fetch_add(1, Ordering::Relaxed);
    }
    ACTIVE_BEAMS.store(storm.effects.len(), Ordering::Relaxed);
}

pub fn diag_summary() -> String {
    format!(
        "lightning: strikes={} beams={}",
        STRIKES.load(Ordering::Relaxed),
        ACTIVE_BEAMS.load(Ordering::Relaxed)
    )
}
pub fn shutdown() {
    scene::set_lightning_flash([255; 4], 0.0);
    if let Some(storm) = STORM.get() {
        let mut storm = storm.lock();
        let destroy = storm.manager != 0 && storm.manager == weather::manager_token();
        storm.clear(destroy);
        storm.next = None;
    }
    ACTIVE_BEAMS.store(0, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lightning_geometry_is_bounded_and_ends_at_the_ground() {
        let ground = Vec3::new(10.0, 20.0, 30.0);
        let mut seed = INITIAL_SEED;
        let segments = bolt(ground, &mut seed);
        assert_eq!(segments.len(), MAX_EFFECTS);
        assert_eq!(segments[MAIN_SEGMENTS - 1].1, ground);
        for (from, to) in segments {
            assert!(from.x.is_finite() && to.x.is_finite());
            assert!(from.z > to.z);
            assert!((from.x - ground.x).abs() <= WANDER * 2.0);
        }
    }
    #[test]
    fn lightning_flash_has_one_bounded_pulse_and_expires() {
        assert_eq!(flash_envelope(0.0, 0.3), 0.0);
        assert!((flash_envelope(0.15, 0.3) - FLASH_BOOST).abs() < 0.0001);
        assert_eq!(flash_envelope(0.3, 0.3), 0.0);
        assert_eq!(flash_envelope(1.0, 0.3), 0.0);
        assert_eq!(
            finite(f32::NAN, DEFAULT_INTERVAL, MIN_INTERVAL, MAX_INTERVAL),
            DEFAULT_INTERVAL
        );
    }
}
