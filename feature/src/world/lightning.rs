// Config: bounded native rain lightning. No worker thread; all handles expire.
// Native particle offsets/ABI are owned by weather.rs; scene-light ABI by scene.rs.
use super::{scene, weather};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use yandere_core::{math::Vec3, state::GameState, trace};

#[link(name = "winmm")]
extern "system" {
    fn mciSendStringW(command: *const u16, output: *mut u16, length: u32, callback: usize) -> u32;
}

const THUNDER_MP3: &[u8] = include_bytes!("../../../resources/src/audio/thunder_distant_03.mp3");
const MCI_MAX_VOLUME: f32 = 1000.0;
const STRIKE_HALF_ANGLE: f32 = 35.0;

fn audio_command(command: &str) -> bool {
    let wide: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();
    unsafe { mciSendStringW(wide.as_ptr(), std::ptr::null_mut(), 0, 0) == 0 }
}

#[derive(Default)]
struct ThunderAudio {
    path: Option<std::path::PathBuf>,
}
impl ThunderAudio {
    fn play(&mut self, distance: f32, volume: f32) {
        if self.path.is_none() {
            let path =
                std::env::temp_dir().join(format!("yandere-thunder-{}.mp3", std::process::id()));
            if std::fs::write(&path, THUNDER_MP3).is_err() {
                return;
            }
            if !audio_command(&format!(
                "open \"{}\" type mpegvideo alias yandere_thunder",
                path.display()
            )) {
                let _ = std::fs::remove_file(path);
                return;
            }
            self.path = Some(path);
        }
        let gain = (1.0 - distance / 6000.0).clamp(0.25, 1.0);
        let volume = (volume.clamp(0.0, 1.0) * MCI_MAX_VOLUME * gain) as u32;
        audio_command(&format!("setaudio yandere_thunder volume to {volume}"));
        audio_command("play yandere_thunder from 0");
    }
    fn close(&mut self) {
        if let Some(path) = self.path.take() {
            audio_command("close yandere_thunder");
            let _ = std::fs::remove_file(path);
        }
    }
}

const MAIN_SEGMENTS: usize = 15;
const MAX_BRANCHES: usize = 5;
const BRANCH_SEGMENTS: usize = 3;
const MAX_EFFECTS: usize = MAIN_SEGMENTS + MAX_BRANCHES * BRANCH_SEGMENTS;
const BOLT_HEIGHT: f32 = 1800.0;
const DEFAULT_DISTANCE: f32 = 900.0;
const DEFAULT_WIDTH: f32 = 2.5;
const WANDER: f32 = 120.0;
const BRANCH_DROP: f32 = 180.0;
const FLASH_BOOST: f32 = 1.8;
const PARTICLE_TAIL: f32 = 0.2;
const INITIAL_SEED: u32 = 0x71ac902d;
const DEFAULT_INTERVAL: f32 = 6.0;
const DEFAULT_DURATION: f32 = 0.3;
const MIN_INTERVAL: f32 = 1.0;
const MAX_INTERVAL: f32 = 60.0;
const MIN_DURATION: f32 = 0.15;
const MAX_DURATION: f32 = 0.8;

struct PendingThunder {
    at: Instant,
    distance: f32,
}

struct Storm {
    manager: usize,
    next: Option<Instant>,
    started: Option<Instant>,
    duration: f32,
    interval: f32,
    effects: Vec<u32>,
    pending_thunder: Vec<PendingThunder>,
    audio: ThunderAudio,
    seed: u32,
}
impl Storm {
    fn new() -> Self {
        Self {
            manager: 0,
            next: None,
            started: None,
            duration: DEFAULT_DURATION,
            interval: DEFAULT_INTERVAL,
            effects: Vec::with_capacity(MAX_EFFECTS),
            pending_thunder: Vec::new(),
            audio: ThunderAudio::default(),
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
        self.pending_thunder.clear();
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
fn bolt(ground: Vec3, height: f32, branches: usize, seed: &mut u32) -> Vec<(Vec3, Vec3)> {
    let mut points = [ground; MAIN_SEGMENTS + 1];
    for (index, point) in points.iter_mut().enumerate() {
        let progress = index as f32 / MAIN_SEGMENTS as f32;
        let wander = (progress * std::f32::consts::PI).sin() * WANDER;
        *point = Vec3::new(
            ground.x + (unit(seed) * 2.0 - 1.0) * wander,
            ground.y + (unit(seed) * 2.0 - 1.0) * wander,
            ground.z + height * (1.0 - progress),
        );
    }
    points[MAIN_SEGMENTS] = ground;
    let mut result = Vec::with_capacity(MAX_EFFECTS);
    for pair in points.windows(2) {
        result.push((pair[0], pair[1]));
    }
    let branches = branches.min(MAX_BRANCHES);
    for branch in 0..branches {
        let index = 2 + branch * (MAIN_SEGMENTS - 4) / branches;
        let mut from = points[index];
        let angle = unit(seed) * std::f32::consts::TAU;
        for _ in 0..BRANCH_SEGMENTS {
            let heading = angle + (unit(seed) - 0.5) * 0.8;
            let to = Vec3::new(
                from.x + heading.cos() * WANDER,
                from.y + heading.sin() * WANDER,
                from.z - (height / MAIN_SEGMENTS as f32).min(BRANCH_DROP / BRANCH_SEGMENTS as f32),
            );
            result.push((from, to));
            from = to;
        }
    }
    result
}

pub fn on_frame(state: &GameState) {
    let (
        wanted,
        color,
        interval,
        duration,
        width,
        height,
        distance,
        branches,
        flash,
        sound,
        volume,
    ) = {
        let Some(settings) = state.try_settings() else {
            return;
        };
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
            finite(config.rain_lightning_width, DEFAULT_WIDTH, 0.25, 8.0),
            finite(config.rain_lightning_height, BOLT_HEIGHT, 300.0, 4000.0),
            finite(
                config.rain_lightning_distance,
                DEFAULT_DISTANCE,
                250.0,
                3000.0,
            ),
            config.rain_lightning_branches.clamp(0, MAX_BRANCHES as i32) as usize,
            config.rain_lightning_flash,
            config.rain_lightning_sound,
            finite(config.rain_lightning_volume, 0.65, 0.0, 1.0),
        )
    };
    if !wanted && STORM.get().is_none() {
        return;
    }
    let (valid, origin) = {
        let Some(snapshot) = state.try_snapshot() else {
            return;
        };
        (snapshot.valid, snapshot.local_origin)
    };
    let in_map = yandere_core::engine::is_in_map();
    let live_pawn = if in_map {
        unsafe { yandere_core::pawn::Pawn::local() }
    } else {
        None
    };
    let mut storm = STORM.get_or_init(|| Mutex::new(Storm::new())).lock();
    let manager = weather::manager_token();
    if storm.manager != manager {
        storm.clear(false);
        storm.audio.close();
        storm.manager = manager;
        storm.next = None;
    }
    let Some(live_pawn) = live_pawn else {
        storm.clear(false);
        storm.audio.close();
        storm.next = None;
        ACTIVE_BEAMS.store(0, Ordering::Relaxed);
        scene::set_lightning_flash(color, 0.0);
        return;
    };
    if !wanted || !valid || !in_map || !weather::is_active() || manager == 0 {
        storm.clear(in_map && manager != 0);
        storm.audio.close();
        storm.next = None;
        ACTIVE_BEAMS.store(0, Ordering::Relaxed);
        scene::set_lightning_flash(color, 0.0);
        return;
    }
    let now = Instant::now();
    let mut ready_thunder = Vec::new();
    storm.pending_thunder.retain(|item| {
        if now >= item.at {
            ready_thunder.push(item.distance);
            false
        } else {
            true
        }
    });
    for dist in ready_thunder {
        if sound && volume > 0.0 {
            storm.audio.play(dist, volume);
        }
    }
    if !sound || volume <= 0.0 {
        storm.audio.close();
        storm.pending_thunder.clear();
    }
    if let Some(started) = storm.started {
        let age = now.duration_since(started).as_secs_f32();
        scene::set_lightning_flash(
            color,
            if flash {
                flash_envelope(age, storm.duration)
            } else {
                0.0
            },
        );
        if age < storm.duration + PARTICLE_TAIL {
            return;
        }
        // Expire geometry without discarding thunder still travelling to us.
        for effect in storm.effects.drain(..) {
            weather::destroy_lightning(effect);
        }
        storm.started = None;
        ACTIVE_BEAMS.store(0, Ordering::Relaxed);
    }
    scene::set_lightning_flash(color, 0.0);
    if storm.interval != interval {
        storm.interval = interval;
        storm.next = Some(now + Duration::from_secs_f32(interval));
    }
    let next = *storm
        .next
        .get_or_insert(now + Duration::from_secs_f32(interval));
    if now < next {
        return;
    }
    storm.next = Some(now + Duration::from_secs_f32(interval));
    let yaw = crate::misc::camera::real_view().map_or(0.0, |(_, view)| view.yaw);
    let angle = (yaw + (unit(&mut storm.seed) * 2.0 - 1.0) * STRIKE_HALF_ANGLE).to_radians();
    let mut ground = Vec3::new(
        origin.x + angle.cos() * distance,
        origin.y + angle.sin() * distance,
        origin.z,
    );
    if trace::available() {
        let from = Vec3::new(ground.x, ground.y, ground.z + 512.0);
        let delta = Vec3::new(0.0, 0.0, -2012.0);
        if let Some(hit) = trace::trace_checked(from, delta, live_pawn.address, trace::MASK_SOLID) {
            if (0.0..1.0).contains(&hit.fraction) {
                ground = from.add(delta.scale(hit.fraction));
            }
        }
    }
    let rgb = Vec3::new(color[0] as f32, color[1] as f32, color[2] as f32);
    for (from, to) in bolt(ground, height, branches, &mut storm.seed) {
        if let Some(effect) = weather::lightning_beam(from, to, rgb, width) {
            storm.effects.push(effect);
        }
    }
    if !storm.effects.is_empty() {
        storm.started = Some(now);
        storm.duration = duration;
        let delay = (distance / 3400.0).clamp(0.05, 2.5);
        if sound && volume > 0.0 {
            storm.pending_thunder.push(PendingThunder {
                at: now + Duration::from_secs_f32(delay),
                distance,
            });
        }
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
        storm.audio.close();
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
        let segments = bolt(ground, BOLT_HEIGHT, MAX_BRANCHES, &mut seed);
        assert_eq!(segments.len(), MAX_EFFECTS);
        assert_eq!(segments[MAIN_SEGMENTS - 1].1, ground);
        for (from, to) in segments {
            assert!(from.x.is_finite() && to.x.is_finite());
            assert!(from.z > to.z);
            assert!((from.x - ground.x).abs() <= WANDER * (BRANCH_SEGMENTS + 1) as f32);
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
    #[test]
    fn geometry_controls_change_height_and_branch_count_without_underground_forks() {
        let ground = Vec3::new(0.0, 0.0, 20.0);
        let mut seed = INITIAL_SEED;
        let plain = bolt(ground, 300.0, 0, &mut seed);
        assert_eq!(plain.len(), MAIN_SEGMENTS);
        assert_eq!(plain[0].0.z, 320.0);
        let branched = bolt(ground, 300.0, MAX_BRANCHES, &mut seed);
        assert_eq!(branched.len(), MAX_EFFECTS);
        assert!(branched
            .iter()
            .all(|(from, to)| from.z > to.z && to.z >= ground.z));
        assert_eq!(
            finite(0.1, DEFAULT_INTERVAL, MIN_INTERVAL, MAX_INTERVAL),
            1.0
        );
    }
}
