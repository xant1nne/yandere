// Config: native rain; embedded snow/stars and bounded lightning (build 14201).
// Particle ABI uses signatures below; shader offsets are aliased in shader_calls.
// Weather modes match settings.visual.ambience.weather: 0 snow, 1 rain, 2 stars.
use parking_lot::Mutex;
use std::ffi::c_char;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

use super::shader_calls::{SHADER_CALL_RVAS, SHADER_FLOAT_RVA};
use yandere_config::signatures::{
    SIG_FS_CLOSE_SITE, SIG_FS_SERVICE_READ_SITE, SIG_PARTICLE_CONTROL_POINT,
    SIG_PARTICLE_CREATE_EFFECT, SIG_PARTICLE_DESTROY, SIG_PARTICLE_INIT_PATH,
    SIG_PARTICLE_MANAGER_GLOBAL, SIG_PARTICLE_TRANSFORM, SIG_RESOURCE_PRECACHE,
};
use yandere_core::hooks::{CallHook, VTableHook};
use yandere_core::math::Vec3;
use yandere_core::memory;
use yandere_core::modules::create_interface;
use yandere_core::modules::module_base;
use yandere_core::pattern::scan_module;
use yandere_core::state::GameState;
use yandere_resources::weather_particles::{controls, RAIN_VPCF, SNOW_VPCF, STARS_VPCF};
use yandere_resources::LIGHTNING_TRACER_VPCF;

pub const INVALID_EFFECT: u32 = u32::MAX;

/// Source 2 global shader parameter hashes for rain wetness & wind (Source 2 shader globals).
pub mod shader_hash {
    pub const WIND_DIRECTION: u32 = 0x2A41_6C12;
    pub const WIND_STRENGTH_FREQ: u32 = 0xEB0D_997E;
    pub const RAIN_EXPOSURE_TO_SKY: u32 = 0x374C_1B3C;
    pub const RAIN_TIMER: u32 = 0x2DBE_E393;
    pub const RAIN_WETNESS: u32 = 0x0F59_2812;
}

const PATH_SNOW: &[u8] = b"particles/embedded/snow.vpcf\0";
// Native rain has short textured trails, precipitation blockers and impact children.
const PATH_RAIN: &[u8] = b"particles/embedded/rain.vpcf\0";
static STOPPING: AtomicBool = AtomicBool::new(false);
const PATH_STARS: &[u8] = b"particles/embedded/stars.vpcf\0";
const PATH_TRACER: &[u8] = b"particles/embedded/tracer.vpcf\0";

type InitPathFn = unsafe extern "system" fn(*mut PathBuffer, *const c_char);
type PrecacheFn = unsafe extern "system" fn(usize, *mut PathBuffer, *const c_char);
type CreateEffectFn =
    unsafe extern "system" fn(usize, *mut u32, *const c_char, i32, usize, usize, usize, i32);
type ControlPointFn = unsafe extern "system" fn(usize, u32, i32, *const Vec3, i32);
type TransformFn = unsafe extern "system" fn(usize, u32, i32, *const PackedTransform, i32);
type DestroyFn = unsafe extern "system" fn(usize, u32, bool, bool);
type FsCloseFn = unsafe extern "system" fn(usize, i32);
type FsAllocFn = unsafe extern "system" fn(usize, usize, *const c_char) -> usize;
type ServiceReadFn = unsafe extern "system" fn(usize) -> usize;
type SetShaderParamFn = unsafe extern "system" fn(usize, u32, *mut [f32; 4]) -> usize;

const PATH_FLAGS_OFFSET: usize = 0x04;
const PATH_RESOURCE_TAG_OFFSET: usize = 0xD8;
const PATH_INLINE_FLAGS: u32 = 0xC00000C8;
const INSTALL_RETRY: std::time::Duration = std::time::Duration::from_secs(2);

#[repr(C, align(8))]
struct PathBuffer {
    bytes: [u8; 0x100],
}

impl PathBuffer {
    fn zeroed() -> Self {
        let mut path = Self {
            bytes: [0u8; 0x100],
        };
        path.bytes[PATH_FLAGS_OFFSET..PATH_FLAGS_OFFSET + 4]
            .copy_from_slice(&PATH_INLINE_FLAGS.to_le_bytes());
        path
    }

    fn set_tag(&mut self, fourcc: [u8; 4]) {
        // path_buffer: 8-byte header, 0xC8-byte string union, then two u64s.
        // unknown4 is at +0xD8; +0x10 belongs to the path text.
        let tag = u64::from(u32::from_le_bytes(fourcc));
        self.bytes[PATH_RESOURCE_TAG_OFFSET..PATH_RESOURCE_TAG_OFFSET + 8]
            .copy_from_slice(&tag.to_le_bytes());
    }

    fn set_vpcf_tag(&mut self) {
        self.set_tag(*b"vpcf");
    }
}

type BlockingLoadResourceFn = unsafe extern "system" fn(usize, *mut PathBuffer, usize) -> usize;

/// Preloads a compiled resource (`.vtex`, `.vmdl`, ...) via `IResourceSystem`
/// (`precache` + vfunc 79), native Source 2 loader. `tag` is the resource
/// fourcc (`vtex`, `vmdl`, ...).
pub(crate) unsafe fn preload_resource(path: &str, tag: &[u8; 4]) -> Option<usize> {
    if yandere_core::modules::build_supported() != Some(true) {
        return None;
    }
    let init_path: InitPathFn =
        std::mem::transmute(scan_module("client.dll", SIG_PARTICLE_INIT_PATH)?);
    let precache: PrecacheFn =
        std::mem::transmute(scan_module("resourcesystem.dll", SIG_RESOURCE_PRECACHE)?);
    let resource_system = resolve_resource_system()?;
    let vtable = memory::read_ptr(resource_system)?;
    let blocking_load_addr = memory::read_ptr(vtable + 79 * std::mem::size_of::<usize>())?;
    let blocking_load: BlockingLoadResourceFn = std::mem::transmute(blocking_load_addr);

    let c_path = std::ffi::CString::new(path).ok()?;
    let mut buf = PathBuffer::zeroed();
    init_path(&mut buf, c_path.as_ptr());
    buf.set_tag(*tag);
    precache(resource_system, &mut buf, b"\0".as_ptr() as *const c_char);

    let mut buf = PathBuffer::zeroed();
    init_path(&mut buf, c_path.as_ptr());
    buf.set_tag(*tag);
    let binding = blocking_load(resource_system, &mut buf, 0);
    if !memory::is_plausible_ptr(binding) {
        return None;
    }
    let texture = memory::read_ptr(binding)?;
    (texture != 0).then_some(binding)
}

/// Preloads a `pak01`/loose `.vtex` texture resource.
pub(crate) unsafe fn preload_vtex(path: &str) -> Option<usize> {
    preload_resource(path, b"vtex")
}

#[repr(C, align(16))]
struct PackedTransform {
    position: [f32; 4],
    rotation: [f32; 4],
}

struct ParticleApi {
    init_path: InitPathFn,
    precache: PrecacheFn,
    create_effect: CreateEffectFn,
    control_point: ControlPointFn,
    transform: Option<TransformFn>,
    destroy: DestroyFn,
    manager_global: usize,
    resource_system: usize,
    fs_close: FsCloseFn,
}

unsafe impl Send for ParticleApi {}
unsafe impl Sync for ParticleApi {}

struct WeatherState {
    effect: u32,
    active_mode: Option<usize>,
    last_manager: usize,
    last_map: Option<String>,
    // Four fixed particle paths. RandomState/HashSet touches compiler TLS,
    // which is unavailable on host threads in a manually mapped DLL.
    precached: Vec<&'static str>,
    started_at: Instant,
    last_attempt: Option<Instant>,
    retry_count: u8,
}

impl Default for WeatherState {
    fn default() -> Self {
        Self {
            effect: INVALID_EFFECT,
            active_mode: None,
            last_manager: 0,
            last_map: None,
            precached: Vec::new(),
            started_at: Instant::now(),
            last_attempt: None,
            retry_count: 0,
        }
    }
}

static API: OnceLock<Option<ParticleApi>> = OnceLock::new();
static SERVICE_HOOK: Mutex<Option<VTableHook>> = Mutex::new(None);
static SERVICE_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static SHADER_HOOKS: Mutex<Vec<CallHook>> = Mutex::new(Vec::new());
static SHADER_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static SHADER_WET_HITS: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_3D: AtomicBool = AtomicBool::new(false);
static RAIN_WETNESS: AtomicBool = AtomicBool::new(false);
static WIND_ACTIVE: AtomicBool = AtomicBool::new(false);
static RAIN_SPEED_BITS: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static RAIN_DENSITY_BITS: AtomicU32 = AtomicU32::new(1.5f32.to_bits());
static RAIN_TIME_BITS: AtomicU32 = AtomicU32::new(0);
static WIND_STRENGTH_BITS: AtomicU32 = AtomicU32::new(0);
static ACTIVE_EFFECT_ID: AtomicU32 = AtomicU32::new(INVALID_EFFECT);
static STATE: OnceLock<Mutex<WeatherState>> = OnceLock::new();
static CLOCK_START: OnceLock<Instant> = OnceLock::new();
static LAST_INSTALL: Mutex<Option<Instant>> = Mutex::new(None);
const MAX_SHADER_MAPS: usize = 256;
const WEATHER_HASHES: [u32; 5] = [
    shader_hash::RAIN_EXPOSURE_TO_SKY,
    shader_hash::RAIN_WETNESS,
    shader_hash::RAIN_TIMER,
    shader_hash::WIND_DIRECTION,
    shader_hash::WIND_STRENGTH_FREQ,
];
#[derive(Clone)]
struct ShaderMap {
    address: usize,
    originals: [Option<[f32; 4]>; 5],
}
static SHADER_MAPS: Mutex<Vec<ShaderMap>> = Mutex::new(Vec::new());
static SHADER_EPOCH: Mutex<(usize, Option<String>)> = Mutex::new((0, None));
static EMBEDDED_READS: AtomicUsize = AtomicUsize::new(0);
static DELIVERED_RESOURCES: AtomicU32 = AtomicU32::new(0);
static SERVICE_CALLS: AtomicUsize = AtomicUsize::new(0);

fn state_lock() -> &'static Mutex<WeatherState> {
    STATE.get_or_init(|| Mutex::new(WeatherState::default()))
}

unsafe fn rip_target(instr_addr: usize, disp_offset: usize, instr_len: usize) -> Option<usize> {
    let rel = memory::read_unchecked::<i32>(instr_addr + disp_offset)?;
    Some((instr_addr + instr_len).wrapping_add(rel as isize as usize))
}

fn resolve_resource_system() -> Option<usize> {
    for version in 13..=25 {
        let name = format!("ResourceSystem{version:03}");
        if let Some(ptr) = create_interface("resourcesystem.dll", &name) {
            return Some(ptr);
        }
    }
    None
}

pub fn install() {
    if STOPPING.load(Ordering::Acquire) || installed() {
        return;
    }
    if yandere_core::modules::build_supported() != Some(true) {
        return;
    }
    if API.get().is_none() {
        let api = (|| unsafe {
            let init_path: InitPathFn =
                std::mem::transmute(scan_module("client.dll", SIG_PARTICLE_INIT_PATH)?);
            let precache: PrecacheFn =
                std::mem::transmute(scan_module("resourcesystem.dll", SIG_RESOURCE_PRECACHE)?);
            let create_effect: CreateEffectFn =
                std::mem::transmute(scan_module("client.dll", SIG_PARTICLE_CREATE_EFFECT)?);
            let control_point: ControlPointFn =
                std::mem::transmute(scan_module("client.dll", SIG_PARTICLE_CONTROL_POINT)?);
            let transform = scan_module("client.dll", SIG_PARTICLE_TRANSFORM)
                .map(|addr| std::mem::transmute::<usize, TransformFn>(addr));
            let destroy: DestroyFn =
                std::mem::transmute(scan_module("client.dll", SIG_PARTICLE_DESTROY)?);
            let mgr_site = scan_module("client.dll", SIG_PARTICLE_MANAGER_GLOBAL)?;
            let manager_global = rip_target(mgr_site, 3, 7)?;
            let resource_system = resolve_resource_system()?;
            let fs_close_site = scan_module("filesystem_stdio.dll", SIG_FS_CLOSE_SITE)?;
            let fs_close_addr = rip_target(fs_close_site + 9, 1, 5)?;
            let fs_close: FsCloseFn = std::mem::transmute(fs_close_addr);

            Some(ParticleApi {
                init_path,
                precache,
                create_effect,
                control_point,
                transform,
                destroy,
                manager_global,
                resource_system,
                fs_close,
            })
        })();
        // A missing module/interface during startup must remain retryable.
        if api.is_some() {
            let _ = API.set(api);
        }
    }
    if API.get().and_then(Option::as_ref).is_none() {
        return;
    }
    unsafe {
        let Some(read_site) = scan_module("filesystem_stdio.dll", SIG_FS_SERVICE_READ_SITE) else {
            return;
        };
        let Some(vtable_slot) = rip_target(read_site + 4, 3, 7) else {
            return;
        };
        let Some(orig) = memory::read_ptr(vtable_slot) else {
            return;
        };
        SERVICE_ORIGINAL.store(orig, Ordering::Release);
        let Some(hook) =
            VTableHook::install_slot(vtable_slot, hk_service_read as *const () as usize)
        else {
            return;
        };
        *SERVICE_HOOK.lock() = Some(hook);
    }
    // Wetness uses verified direct-call patches, installed lazily by on_frame.
}

fn install_shader_hook() {
    if yandere_core::modules::build_supported() != Some(true) {
        return;
    }
    if !SHADER_HOOKS.lock().is_empty() {
        return;
    }
    let Some(base) = module_base("client.dll") else {
        return;
    };
    let target = base + SHADER_FLOAT_RVA;
    let sites: Vec<usize> = SHADER_CALL_RVAS.iter().map(|rva| base + rva).collect();
    if sites.iter().any(|&site| unsafe {
        memory::read::<u8>(site) != Some(0xE8)
            || memory::read::<i32>(site + 1)
                .is_none_or(|rel| (site + 5).wrapping_add_signed(rel as isize) != target)
    }) {
        return;
    }
    SHADER_ORIGINAL.store(target, Ordering::Release);
    if let Ok(hooks) =
        unsafe { CallHook::install_batch(&sites, hk_set_shader_param as *const () as usize) }
    {
        *SHADER_HOOKS.lock() = hooks;
    }
}

#[repr(C, align(16))]
struct ShaderVector([f32; 4]);

unsafe extern "system" fn hk_set_shader_param(
    map: usize,
    hash: u32,
    value: *mut [f32; 4],
) -> usize {
    let original = SHADER_ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return 0;
    }
    let call: SetShaderParamFn = std::mem::transmute(original);
    let replacement = if STOPPING.load(Ordering::Acquire) {
        None
    } else {
        rain_wetness_shader_param(
            hash,
            f32::from_bits(RAIN_TIME_BITS.load(Ordering::Relaxed)),
            f32::from_bits(RAIN_SPEED_BITS.load(Ordering::Relaxed)),
        )
    };
    if !value.is_null() && map != 0 {
        if let Some(index) = WEATHER_HASHES.iter().position(|&h| h == hash) {
            // Capture the caller's actual value, never invent dry-map defaults.
            // Hold the lock through publication so shutdown cannot restore first
            // and then be overwritten by a callback already in flight.
            let mut maps = SHADER_MAPS.lock();
            if replacement.is_some()
                && !maps.iter().any(|m| m.address == map)
                && maps.len() < MAX_SHADER_MAPS
            {
                maps.push(ShaderMap {
                    address: map,
                    originals: [None; 5],
                });
            }
            if let Some(saved) = maps.iter_mut().find(|m| m.address == map) {
                saved.originals[index] = Some(std::ptr::read_unaligned(value));
            }
            if !STOPPING.load(Ordering::Acquire) {
                if let Some(replacement) = rain_wetness_shader_param(
                    hash,
                    f32::from_bits(RAIN_TIME_BITS.load(Ordering::Relaxed)),
                    f32::from_bits(RAIN_SPEED_BITS.load(Ordering::Relaxed)),
                ) {
                    let mut local = ShaderVector(replacement);
                    SHADER_WET_HITS.fetch_add(1, Ordering::Relaxed);
                    return call(map, hash, &mut local.0);
                }
            }
        }
    }
    call(map, hash, value)
}

fn restore_shader_state() {
    let original = SHADER_ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return;
    }
    let mut maps = SHADER_MAPS.lock();
    let call: SetShaderParamFn = unsafe { std::mem::transmute(original) };
    for map in maps.drain(..) {
        if unsafe { memory::read::<[u8; 16]>(map.address) }.is_none() {
            continue;
        }
        for (index, value) in map.originals.into_iter().enumerate() {
            if let Some(value) = value {
                let mut aligned = ShaderVector(value);
                unsafe {
                    call(map.address, WEATHER_HASHES[index], &mut aligned.0);
                }
            }
        }
    }
}

fn sync_shader_epoch() {
    let manager = manager_token();
    let map = yandere_core::engine::map_name();
    let mut epoch = SHADER_EPOCH.lock();
    if *epoch != (manager, map.clone()) {
        // Old maps may already have been destroyed during a level transition.
        // Discard their addresses; never call native setters against the old epoch.
        SHADER_MAPS.lock().clear();
        *epoch = (manager, map);
    }
}

pub fn installed() -> bool {
    SERVICE_HOOK.lock().is_some() && API.get().is_some_and(Option::is_some)
}

pub fn is_active() -> bool {
    ACTIVE_3D.load(Ordering::Relaxed)
}

pub fn rain_wetness_active() -> bool {
    RAIN_WETNESS.load(Ordering::Relaxed)
}

/// Computes the Source 2 shader parameter `[f32; 4]` override for rain wetness & wind.
pub fn rain_wetness_shader_param(hash: u32, elapsed_secs: f32, speed: f32) -> Option<[f32; 4]> {
    let wet = RAIN_WETNESS.load(Ordering::Relaxed);
    let wind_on = WIND_ACTIVE.load(Ordering::Relaxed);
    if !wet && !wind_on {
        return None;
    }
    match hash {
        shader_hash::RAIN_EXPOSURE_TO_SKY if wet => Some([1.0, 1.0, 1.0, 1.0]),
        shader_hash::RAIN_WETNESS if wet => {
            Some([f32::from_bits(RAIN_DENSITY_BITS.load(Ordering::Relaxed)); 4])
        }
        shader_hash::RAIN_TIMER if wet => {
            let v = elapsed_secs * speed.clamp(0.0, 4.0);
            Some([v, v, v, v])
        }
        shader_hash::WIND_DIRECTION if wind_on => {
            let sign = f32::from_bits(WIND_STRENGTH_BITS.load(Ordering::Relaxed)).signum();
            let angle = (elapsed_secs * 0.25).sin() * 0.5;
            Some([sign * angle.cos(), sign * angle.sin(), 0.0, 0.0])
        }
        shader_hash::WIND_STRENGTH_FREQ if wind_on => {
            let w = f32::from_bits(WIND_STRENGTH_BITS.load(Ordering::Relaxed)).abs();
            Some([w, 1.0, 0.0, 0.0])
        }
        _ => None,
    }
}

pub fn diag_summary() -> String {
    format!(
        "weather3d: hook={} shader={} active={} wetness={} wet_hits={} effect={:#x} embedded_reads={} service_calls={}",
        installed(),
        SHADER_HOOKS.lock().len(),
        is_active(),
        rain_wetness_active(),
        SHADER_WET_HITS.load(Ordering::Relaxed),
        ACTIVE_EFFECT_ID.load(Ordering::Relaxed),
        EMBEDDED_READS.load(Ordering::Relaxed),
        SERVICE_CALLS.load(Ordering::Relaxed)
    )
}

pub fn on_frame(state: &GameState) {
    if STOPPING.load(Ordering::Acquire) {
        return;
    }
    sync_shader_epoch();
    let native_wanted = state.try_settings().is_some_and(|settings| {
        let cfg = &settings.visual.tracers;
        settings.misc.allow_writes && (cfg.bullet_tracers || cfg.bullet_impacts || cfg.hit_effect)
    });
    let (wanted, mode, color, wind, wet, density, speed, particle_density, particle_speed) = {
        let Some(settings) = state.try_settings() else {
            return;
        };
        let amb = &settings.visual.ambience;
        (
            settings.misc.allow_writes && amb.weather_on,
            amb.weather,
            amb.weather_color,
            amb.weather_wind,
            amb.wet_world,
            amb.wet_world_density,
            amb.wet_world_speed,
            amb.weather_density,
            amb.weather_speed,
        )
    };
    let current_map = yandere_core::engine::map_name();
    let in_map = current_map.is_some();
    let live_pawn = if in_map {
        unsafe { yandere_core::pawn::Pawn::local() }
    } else {
        None
    };
    let wanted = wanted && in_map && live_pawn.is_some() && {
        let Some(snapshot) = state.try_snapshot() else {
            return;
        };
        snapshot.valid && snapshot.local_address != 0
    };
    let wet_wanted = wanted && mode == 1 && wet;
    let wind_clamped = if wind.is_finite() {
        wind.clamp(-2.0, 2.0)
    } else {
        0.0
    };
    let wind_wanted = wanted && wind_clamped.abs() > 0.01;
    let was_wet = RAIN_WETNESS.swap(wet_wanted, Ordering::AcqRel);
    let was_wind = WIND_ACTIVE.swap(wind_wanted, Ordering::AcqRel);
    if (was_wet && !wet_wanted) || (was_wind && !wind_wanted) {
        if in_map && live_pawn.is_some() {
            restore_shader_state();
        } else {
            // Level teardown / disconnect: cached shader maps may already be freed.
            SHADER_MAPS.lock().clear();
        }
    }
    WIND_STRENGTH_BITS.store(wind_clamped.to_bits(), Ordering::Relaxed);
    RAIN_DENSITY_BITS.store(
        if density.is_finite() {
            density.clamp(0.0, 4.0)
        } else {
            1.5
        }
        .to_bits(),
        Ordering::Relaxed,
    );
    RAIN_SPEED_BITS.store(
        if speed.is_finite() {
            speed.clamp(0.0, 4.0)
        } else {
            1.0
        }
        .to_bits(),
        Ordering::Relaxed,
    );
    let clock = CLOCK_START.get_or_init(Instant::now);
    RAIN_TIME_BITS.store(clock.elapsed().as_secs_f32().to_bits(), Ordering::Relaxed);
    let shader_wanted = wet_wanted || wind_wanted;
    if ((wanted || native_wanted) && !installed())
        || (shader_wanted && SHADER_HOOKS.lock().is_empty())
    {
        let now = Instant::now();
        let mut last = LAST_INSTALL.lock();
        if last.is_none_or(|previous| now.duration_since(previous) >= INSTALL_RETRY) {
            *last = Some(now);
            if (wanted || native_wanted) && !installed() {
                install();
            }
            if shader_wanted {
                install_shader_hook();
            }
        }
    }

    if !installed() {
        ACTIVE_3D.store(false, Ordering::Relaxed);
        return;
    }
    let Some(api) = API.get().and_then(Option::as_ref) else {
        ACTIVE_3D.store(false, Ordering::Relaxed);
        return;
    };
    let manager = unsafe {
        memory::read_ptr(api.manager_global)
            .filter(|&ptr| memory::read_ptr(ptr).is_some())
            .unwrap_or(0)
    };
    let (valid, local_address, origin) = {
        let Some(snapshot) = state.try_snapshot() else {
            return;
        };
        (
            snapshot.valid,
            snapshot.local_address,
            snapshot.local_origin,
        )
    };
    let mut guard = state_lock().lock();

    let epoch_changed = manager != guard.last_manager || current_map != guard.last_map;
    if epoch_changed {
        SHADER_MAPS.lock().clear();
        guard.effect = INVALID_EFFECT;
        guard.active_mode = None;
        guard.last_manager = manager;
        guard.last_map = current_map;
        guard.precached.clear();
        guard.last_attempt = None;
        guard.retry_count = 0;
        ACTIVE_EFFECT_ID.store(INVALID_EFFECT, Ordering::Relaxed);
    }

    // Release the weather lock: beam precaching uses the same state lock.
    drop(guard);
    crate::misc::bullet_tracers::native_frame(
        state,
        manager,
        valid && in_map && live_pawn.is_some() && local_address != 0,
        epoch_changed,
    );
    let mut guard = state_lock().lock();

    if !wanted || !valid || !in_map || live_pawn.is_none() || local_address == 0 || manager == 0 {
        if in_map && live_pawn.is_some() {
            destroy_active(api, manager, &mut guard);
        } else {
            guard.effect = INVALID_EFFECT;
            guard.active_mode = None;
            ACTIVE_EFFECT_ID.store(INVALID_EFFECT, Ordering::Relaxed);
        }
        ACTIVE_3D.store(false, Ordering::Relaxed);
        return;
    }

    if guard.active_mode != Some(mode) {
        if guard
            .last_attempt
            .is_some_and(|previous| previous.elapsed() < INSTALL_RETRY)
        {
            ACTIVE_3D.store(false, Ordering::Relaxed);
            return;
        }
        guard.last_attempt = Some(Instant::now());
        destroy_active(api, manager, &mut guard);
        let path_bytes = path_for_mode(mode);
        let path_key = std::str::from_utf8(&path_bytes[..path_bytes.len() - 1]).unwrap_or("");
        unsafe {
            if !guard.precached.contains(&path_key) {
                let mut buf = PathBuffer::zeroed();
                (api.init_path)(&mut buf, path_bytes.as_ptr() as *const c_char);
                buf.set_vpcf_tag();
                (api.precache)(
                    api.resource_system,
                    &mut buf,
                    b"\0".as_ptr() as *const c_char,
                );
                guard.precached.push(path_key);
            }
            let mut effect = INVALID_EFFECT;
            (api.create_effect)(
                manager,
                &mut effect,
                path_bytes.as_ptr() as *const c_char,
                8,
                0,
                0,
                0,
                0,
            );
            guard.effect = effect;
            guard.active_mode = (effect != INVALID_EFFECT).then_some(mode);
            ACTIVE_EFFECT_ID.store(effect, Ordering::Relaxed);
        }
    }

    if guard.effect == INVALID_EFFECT {
        ACTIVE_3D.store(false, Ordering::Relaxed);
        return;
    }

    let seconds = guard.started_at.elapsed().as_secs_f32();
    let particles = controls(
        mode,
        color,
        particle_density,
        particle_speed,
        wind_clamped,
        seconds,
    );
    let rgb = Vec3::new(particles.tint[0], particles.tint[1], particles.tint[2]);
    unsafe {
        if let Some(tf) = api.transform {
            let quat = if particles.wind.abs() > 0.01 {
                wind_tilt_quaternion(particles.wind, seconds)
            } else {
                [0.0, 0.0, 0.0, 1.0]
            };
            let packed = PackedTransform {
                position: [origin.x, origin.y, origin.z, 0.0],
                rotation: quat,
            };
            tf(manager, guard.effect, 0, &packed, 0);
        } else {
            (api.control_point)(manager, guard.effect, 0, &origin, 0);
        }
        (api.control_point)(manager, guard.effect, 1, &rgb, 0);
        let density = particles.density;
        let speed = particles.speed;
        (api.control_point)(manager, guard.effect, 2, &Vec3::new(density, 0.0, 0.0), 0);
        (api.control_point)(manager, guard.effect, 3, &Vec3::new(speed, speed, speed), 0);
        (api.control_point)(
            manager,
            guard.effect,
            4,
            &Vec3::new(speed * speed, speed * speed, speed * speed),
            0,
        );
    }
    let resource_bit = match mode {
        1 => 2,
        2 => 4,
        _ => 1,
    };
    let delivered = DELIVERED_RESOURCES.load(Ordering::Acquire) & resource_bit != 0;
    ACTIVE_3D.store(delivered, Ordering::Relaxed);
    if !delivered
        && guard.retry_count < 2
        && guard
            .last_attempt
            .is_some_and(|at| at.elapsed() >= INSTALL_RETRY)
    {
        guard.retry_count += 1;
        destroy_active(api, manager, &mut guard);
        guard.precached.clear();
        guard.last_attempt = Some(Instant::now());
    }
}

pub fn request_shutdown() {
    STOPPING.store(true, Ordering::Release);
    ACTIVE_3D.store(false, Ordering::SeqCst);
    RAIN_WETNESS.store(false, Ordering::SeqCst);
    WIND_ACTIVE.store(false, Ordering::SeqCst);
}

/// Client-thread only: destroy native effects and restore observed shader values.
pub fn shutdown() {
    request_shutdown();
    crate::misc::bullet_tracers::native_shutdown();
    sync_shader_epoch();
    restore_shader_state();
    if let Some(api) = API.get().and_then(Option::as_ref) {
        let manager = unsafe { memory::read_ptr_unchecked(api.manager_global).unwrap_or(0) };
        let mut guard = state_lock().lock();
        destroy_active(api, manager, &mut guard);
    }
    if let Some(hook) = SERVICE_HOOK.lock().take() {
        unsafe { hook.restore() };
    }
    SHADER_HOOKS.lock().clear();
}

fn destroy_active(api: &ParticleApi, manager: usize, state: &mut WeatherState) {
    if state.effect != INVALID_EFFECT && manager != 0 && manager == state.last_manager {
        unsafe { (api.destroy)(manager, state.effect, true, true) };
    }
    state.effect = INVALID_EFFECT;
    state.active_mode = None;
    ACTIVE_EFFECT_ID.store(INVALID_EFFECT, Ordering::Relaxed);
}

fn path_for_mode(mode: usize) -> &'static [u8] {
    match mode {
        1 => PATH_RAIN,
        2 => PATH_STARS,
        _ => PATH_SNOW,
    }
}

pub(crate) fn manager_token() -> usize {
    API.get()
        .and_then(Option::as_ref)
        .and_then(|api| unsafe { memory::read_ptr_unchecked(api.manager_global) })
        .unwrap_or(0)
}

pub(crate) fn lightning_beam(from: Vec3, to: Vec3, color: Vec3, width: f32) -> Option<u32> {
    let api = API.get().and_then(Option::as_ref)?;
    let manager = manager_token();
    if manager == 0 || STOPPING.load(Ordering::Acquire) || !yandere_core::mutation::is_allowed() {
        return None;
    }
    let key = "particles/embedded/tracer.vpcf";
    unsafe {
        {
            let mut state = state_lock().lock();
            if !state.precached.contains(&key) {
                let mut path = PathBuffer::zeroed();
                (api.init_path)(&mut path, PATH_TRACER.as_ptr().cast());
                path.set_vpcf_tag();
                (api.precache)(api.resource_system, &mut path, c"".as_ptr());
                state.precached.push(key);
            }
        }
        let mut effect = INVALID_EFFECT;
        (api.create_effect)(
            manager,
            &mut effect,
            PATH_TRACER.as_ptr().cast(),
            8,
            0,
            0,
            0,
            0,
        );
        if effect == INVALID_EFFECT {
            return None;
        }
        (api.control_point)(manager, effect, 0, &from, 0);
        if let Some(transform) = api.transform {
            let packed = PackedTransform {
                position: [from.x, from.y, from.z, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
            };
            transform(manager, effect, 0, &packed, 0);
        }
        (api.control_point)(manager, effect, 1, &to, 0);
        (api.control_point)(manager, effect, 2, &color, 0);
        // The resource maps CP3.x to radius (field 1), not lifetime.
        (api.control_point)(manager, effect, 3, &Vec3::new(width, 0.0, 0.0), 0);
        Some(effect)
    }
}

pub(crate) fn destroy_lightning(effect: u32) {
    let Some(api) = API.get().and_then(Option::as_ref) else {
        return;
    };
    let manager = manager_token();
    if manager != 0 && effect != INVALID_EFFECT {
        unsafe {
            (api.destroy)(manager, effect, true, true);
        }
    }
}

fn embedded_resource(name: &str) -> Option<(u32, &'static [u8])> {
    let (_, filename) = name.rsplit_once("particles/embedded/")?;
    let filename = filename.trim_end_matches('\0');
    if matches!(filename, "snow.vpcf" | "snow.vpcf_c") {
        Some((1, SNOW_VPCF))
    } else if matches!(filename, "rain.vpcf" | "rain.vpcf_c") {
        Some((2, RAIN_VPCF))
    } else if matches!(filename, "stars.vpcf" | "stars.vpcf_c") {
        Some((4, STARS_VPCF))
    } else if matches!(filename, "tracer.vpcf" | "tracer.vpcf_c") {
        Some((8, LIGHTNING_TRACER_VPCF))
    } else {
        None
    }
}

const CUSTOM_SKY_PREFIX: &str = "materials/embedded/yandere_sky_";
const CUSTOM_SKY_SUFFIX: &str = ".vtex_c";
const MAX_CUSTOM_SKY_BYTES: u64 = 64 * 1024 * 1024;
/// Registered local sky files: `(embedded resource name, absolute path)`. Each
/// file gets a unique resource name because the resource system caches by
/// name — reusing one name would keep the first loaded texture resident.
static CUSTOM_SKY_FILES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// True for compiled cubemap file names (`x.vtex_c`). `Path::extension` only
/// yields `c` for those names, so match the full suffix instead.
fn compiled_sky_file_name(name: &str) -> bool {
    let suffix = ".vtex_c";
    name.len() > suffix.len()
        && name
            .get(name.len() - suffix.len()..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
}

/// Registers a local compiled cubemap served through the existing
/// resource-system file hook under a per-file resource name; returns the
/// resource path to preload (`...vtex`, without the compiled `_c` tag).
/// The bytes are copied into Source 2's allocator at request time; no helper
/// binary or permanent game-file write is required.
pub(crate) fn register_custom_sky_file(path: &str) -> Option<String> {
    let trimmed = path.trim();
    let file = std::path::Path::new(trimmed);
    let valid_ext = file
        .file_name()
        .and_then(|value| value.to_str())
        .is_some_and(compiled_sky_file_name);
    let valid = valid_ext
        && std::fs::metadata(file)
            .is_ok_and(|meta| meta.is_file() && (64..=MAX_CUSTOM_SKY_BYTES).contains(&meta.len()));
    if !valid {
        return None;
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&trimmed.to_ascii_lowercase(), &mut hasher);
    let id = std::hash::Hasher::finish(&hasher);
    let name = format!("{CUSTOM_SKY_PREFIX}{id:x}{CUSTOM_SKY_SUFFIX}");
    let mut files = CUSTOM_SKY_FILES.lock();
    if !files.iter().any(|(key, _)| key == &name) {
        files.push((name.clone(), trimmed.to_owned()));
    }
    // Resource names keep the `.vtex` extension; only the compiled `_c` tag is
    // dropped (`..._sky_<id>.vtex_c` -> `..._sky_<id>.vtex`).
    Some(name[..name.len() - 2].to_owned())
}

fn custom_sky_blob(name: &str) -> Option<Vec<u8>> {
    if !(name.starts_with(CUSTOM_SKY_PREFIX) && name.ends_with(CUSTOM_SKY_SUFFIX)) {
        return None;
    }
    let path = CUSTOM_SKY_FILES
        .lock()
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, path)| path.clone())?;
    let bytes = std::fs::read(path).ok()?;
    (bytes.len() >= 64 && bytes.len() as u64 <= MAX_CUSTOM_SKY_BYTES).then_some(bytes)
}
#[cfg(test)]
fn embedded_blob(name: &str) -> Option<&'static [u8]> {
    embedded_resource(name).map(|(_, blob)| blob)
}

fn wind_tilt_quaternion(wind: f32, t: f32) -> [f32; 4] {
    let mag = (wind.abs() * 0.5).clamp(0.0, 1.0);
    let tilt = (mag * 45.0).to_radians();
    let heading = (t * 0.25).sin() * 0.35;
    let half = tilt * 0.5;
    let s = half.sin() * wind.signum();
    [heading.sin() * s, -heading.cos() * s, 0.0, half.cos()]
}

unsafe extern "system" fn hk_service_read(request: usize) -> usize {
    SERVICE_CALLS.fetch_add(1, Ordering::Relaxed);
    let orig = SERVICE_ORIGINAL.load(Ordering::Acquire);
    if orig == 0 {
        return 0;
    }
    let call: ServiceReadFn = std::mem::transmute(orig);
    let Some(api) = API.get().and_then(Option::as_ref) else {
        return call(request);
    };
    if !memory::is_plausible_ptr(request) || request < 224 {
        return call(request);
    }
    let Some(flags) = memory::read_unchecked::<u32>(request - 212) else {
        return call(request);
    };
    let length = (flags & 0x3FFF_FFFF) as usize;
    if length == 0 || length >= 512 {
        return call(request);
    }
    let mut name_buf = [0u8; 512];
    let text_ptr = if flags & 0x4000_0000 != 0 {
        request - 208
    } else {
        let Some(pointer) = memory::read_ptr_unchecked(request - 208) else {
            return call(request);
        };
        pointer
    };
    let Some(name_bytes) = memory::read_bytes(text_ptr, length) else {
        return call(request);
    };
    for (to, from) in name_buf[..length].iter_mut().zip(name_bytes) {
        *to = if from == b'\\' {
            b'/'
        } else {
            from.to_ascii_lowercase()
        };
    }
    let nul = name_buf[..length]
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(length);
    let Ok(name) = std::str::from_utf8(&name_buf[..nul]) else {
        return call(request);
    };
    let custom = custom_sky_blob(name);
    let (resource_bit, blob): (u32, &[u8]) = if let Some(ref bytes) = custom {
        (16, bytes.as_slice())
    } else if let Some((bit, bytes)) = embedded_resource(name) {
        (bit, bytes)
    } else {
        return call(request);
    };
    let Some(filesystem) = memory::read_ptr_unchecked(request + 24) else {
        return call(request);
    };
    let Some(vtable) = memory::read_ptr_unchecked(filesystem) else {
        return call(request);
    };
    let Some(alloc_ptr) = memory::read_ptr_unchecked(vtable + 22 * std::mem::size_of::<usize>())
    else {
        return call(request);
    };
    let allocate: FsAllocFn = std::mem::transmute(alloc_ptr);
    let buffer = allocate(filesystem, blob.len(), name_buf.as_ptr() as *const c_char);
    if !memory::is_plausible_ptr(buffer) {
        return call(request);
    }
    std::ptr::copy_nonoverlapping(blob.as_ptr(), buffer as *mut u8, blob.len());
    std::ptr::write_unaligned((request + 56) as *mut usize, buffer);
    std::ptr::write_unaligned((request + 64) as *mut usize, blob.len());
    std::ptr::write_unaligned((request + 72) as *mut usize, blob.len());
    (api.fs_close)(request - 224, 0);
    EMBEDDED_READS.fetch_add(1, Ordering::Relaxed);
    DELIVERED_RESOURCES.fetch_or(resource_bit, Ordering::Release);
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    static WEATHER_TEST_LOCK: Mutex<()> = Mutex::new(());
    static OBSERVED_SHADER: Mutex<[f32; 4]> = Mutex::new([0.0; 4]);
    static OBSERVED_CALLS: Mutex<Vec<(u32, [f32; 4])>> = Mutex::new(Vec::new());

    unsafe extern "system" fn shader_original(
        map: usize,
        hash: u32,
        value: *mut [f32; 4],
    ) -> usize {
        *OBSERVED_SHADER.lock() = std::ptr::read_unaligned(value);
        OBSERVED_CALLS
            .lock()
            .push((hash, std::ptr::read_unaligned(value)));
        map ^ hash as usize
    }

    #[test]
    fn wetness_callback_overrides_rain_and_forwards_unrelated_values() {
        let _serial = WEATHER_TEST_LOCK.lock();
        OBSERVED_CALLS.lock().clear();
        SHADER_MAPS.lock().clear();
        let original =
            SHADER_ORIGINAL.swap(shader_original as *const () as usize, Ordering::AcqRel);
        RAIN_DENSITY_BITS.store(2.5f32.to_bits(), Ordering::Relaxed);
        RAIN_SPEED_BITS.store(1.25f32.to_bits(), Ordering::Relaxed);
        RAIN_TIME_BITS.store(12.0f32.to_bits(), Ordering::Relaxed);
        RAIN_WETNESS.store(true, Ordering::Release);
        let mut map_store = [0u8; 16];
        let map = map_store.as_mut_ptr() as usize;
        let mut input = [9.0f32; 4];
        unsafe {
            assert_eq!(
                hk_set_shader_param(map, shader_hash::RAIN_WETNESS, &mut input),
                map ^ shader_hash::RAIN_WETNESS as usize
            );
            assert_eq!(*OBSERVED_SHADER.lock(), [2.5; 4]);
            hk_set_shader_param(map, shader_hash::RAIN_TIMER, &mut input);
            assert_eq!(*OBSERVED_SHADER.lock(), [15.0; 4]);
            hk_set_shader_param(map, 0x12345678, &mut input);
            assert!(OBSERVED_CALLS.lock().contains(&(0x12345678, input)));
            assert_eq!(SHADER_MAPS.lock().len(), 1);
            assert_eq!(*OBSERVED_SHADER.lock(), input);
            RAIN_WETNESS.store(false, Ordering::Release);
            restore_shader_state();
            hk_set_shader_param(map, shader_hash::RAIN_WETNESS, &mut input);
            assert!(OBSERVED_CALLS
                .lock()
                .contains(&(shader_hash::RAIN_WETNESS, input)));
            assert!(SHADER_MAPS.lock().is_empty());
            assert_eq!(*OBSERVED_SHADER.lock(), input);
        }
        SHADER_ORIGINAL.store(original, Ordering::Release);
    }

    #[test]
    fn particle_path_resource_tag_does_not_overwrite_inline_path() {
        let mut path = PathBuffer::zeroed();
        let name = b"particles/embedded/rain.vpcf\0";
        path.bytes[8..8 + name.len()].copy_from_slice(name);
        path.set_vpcf_tag();
        assert_eq!(&path.bytes[8..8 + name.len()], name);
        assert_eq!(
            u32::from_le_bytes(path.bytes[4..8].try_into().unwrap()),
            PATH_INLINE_FLAGS
        );
        assert_eq!(
            &path.bytes[PATH_RESOURCE_TAG_OFFSET..PATH_RESOURCE_TAG_OFFSET + 8],
            b"vpcf\0\0\0\0"
        );
    }

    #[test]
    fn embedded_weather_blobs_match_paths_and_are_non_empty() {
        assert_eq!(
            embedded_blob("particles/embedded/rain.vpcf_c").map(|b| b.len()),
            Some(RAIN_VPCF.len())
        );
        assert_eq!(
            embedded_blob("particles/embedded/snow.vpcf_c").map(|b| b.len()),
            Some(SNOW_VPCF.len())
        );
        assert_eq!(
            embedded_blob("particles/embedded/stars.vpcf_c").map(|b| b.len()),
            Some(STARS_VPCF.len())
        );
        assert!(embedded_blob("particles/other/rain.vpcf_c").is_none());
        assert!(RAIN_VPCF.len() > 1000 && SNOW_VPCF.len() > 1000 && STARS_VPCF.len() > 1000);
    }

    #[test]
    fn embedded_names_do_not_match_unrelated_or_backup_resources() {
        assert!(embedded_blob("particles/embedded/rain_backup.vpcf_c").is_none());
        assert!(embedded_blob("particles/embedded/tracer_extra.vpcf_c").is_none());
        assert!(embedded_blob("particles/embedded/rain.vpcf_c\0").is_some());
        assert!(embedded_blob("csgo/particles/embedded/snow.vpcf_c").is_some());
        assert_eq!(
            embedded_resource("particles/embedded/rain.vpcf_c")
                .unwrap()
                .0,
            2
        );
    }

    #[test]
    fn wind_tilt_quaternion_is_unit_length() {
        let q = wind_tilt_quaternion(1.0, 2.5);
        let reverse = wind_tilt_quaternion(-1.0, 2.5);
        assert_eq!(reverse, [-q[0], -q[1], 0.0, q[3]]);
        let len_sq = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
        assert!((len_sq - 1.0).abs() < 1e-5, "non-unit quaternion: {len_sq}");
    }

    #[test]
    fn rain_wetness_shader_params_gate_on_rain_state() {
        let _serial = WEATHER_TEST_LOCK.lock();
        RAIN_WETNESS.store(false, Ordering::SeqCst);
        assert!(rain_wetness_shader_param(shader_hash::RAIN_WETNESS, 1.0, 1.0).is_none());
        RAIN_WETNESS.store(true, Ordering::SeqCst);
        assert_eq!(
            rain_wetness_shader_param(shader_hash::RAIN_EXPOSURE_TO_SKY, 1.0, 1.0),
            Some([1.0, 1.0, 1.0, 1.0])
        );
        assert!(rain_wetness_shader_param(shader_hash::RAIN_WETNESS, 1.0, 1.0).is_some());
        assert!(rain_wetness_shader_param(shader_hash::RAIN_TIMER, 2.0, 1.5).is_some());
        RAIN_WETNESS.store(false, Ordering::SeqCst);
    }

    #[test]
    fn compiled_sky_file_name_accepts_only_vtex_c_files() {
        assert!(compiled_sky_file_name("alps_cubemap_exr_1a2b3c4d.vtex_c"));
        assert!(compiled_sky_file_name("x.VTEX_C"));
        assert!(!compiled_sky_file_name("x.vtex"));
        assert!(!compiled_sky_file_name("x.vmdl_c"));
        assert!(!compiled_sky_file_name(".vtex_c"));
        assert!(!compiled_sky_file_name(""));
    }
}
