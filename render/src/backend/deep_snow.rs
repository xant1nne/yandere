// 3D volumetric ground snow D3D11 mid-frame renderer.
// Hooks OMSetRenderTargets (33), OMSetRenderTargetsAndUnorderedAccessViews (34),
// and RSSetViewports (44) on the immediate device context so snow tiles render
// directly into CS2's scene HDR render target + depth buffer (any MSAA / FSR)
// with real map lighting sampled from a resolved scene copy.

use core::ffi::c_void;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;
use windows::core::{Interface, PCSTR};
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use yandere_core::hooks::VTableHook;

const DEEP_SNOW_VS_BC: &[u8] = include_bytes!("../shaders/deep_snow_vs.cso");
const DEEP_SNOW_PS_BC: &[u8] = include_bytes!("../shaders/deep_snow_ps.cso");
const OM_SET_RENDER_TARGETS_SLOT: usize = 33;
const OM_SET_RENDER_TARGETS_AND_UAVS_SLOT: usize = 34;
const RS_SET_VIEWPORTS_SLOT: usize = 44;
const MAX_UPLOADS_PER_FRAME: usize = 16;
const SRV_SAVE_SLOTS: usize = 16;
const MAX_HOOK_VTABLES: usize = 8;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SnowVertex {
    pub pos: [f32; 3],
    pub nrm: [i8; 4],
    pub dat: [u8; 4],
}

pub struct SnowTileMesh {
    pub key: u64,
    pub vertices: Vec<SnowVertex>,
    pub indices: Vec<u32>,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DeepSnowCb {
    row0: [f32; 4],
    row1: [f32; 4],
    depth: [f32; 4], // x=depth_a, y=depth_b, z=inv_w, w=inv_h
    row3: [f32; 4],
    eye: [f32; 4],
    color: [f32; 4],
    params: [f32; 4], // x=time, y=max_dist, z=night_factor, w=has_scene_srv
}

#[derive(Clone, Copy)]
struct FrameParams {
    enabled: bool,
    width: u32,
    height: u32,
    matrix: [f32; 16],
    eye: [f32; 3],
    color: [f32; 4],
    sparkle: f32,
    max_dist: f32,
    night_factor: f32,
    time_sec: f32,
    reversed_z: bool,
}

impl Default for FrameParams {
    fn default() -> Self {
        Self {
            enabled: false,
            width: 0,
            height: 0,
            matrix: [0.0; 16],
            eye: [0.0; 3],
            color: [0.91, 0.94, 0.99, 1.0],
            sparkle: 0.65,
            max_dist: 2560.0,
            night_factor: 0.0,
            time_sec: 0.0,
            reversed_z: true,
        }
    }
}

struct PendingQueue {
    uploads: Vec<SnowTileMesh>,
    removes: Vec<u64>,
    clear_all: bool,
}

impl PendingQueue {
    const fn new() -> Self {
        Self {
            uploads: Vec::new(),
            removes: Vec::new(),
            clear_all: false,
        }
    }
}

struct GpuTile {
    vb: ID3D11Buffer,
    ib: ID3D11Buffer,
    index_count: u32,
    bounds_min: [f32; 3],
    bounds_max: [f32; 3],
}

struct GpuPipeline {
    device_ptr: usize,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    layout: ID3D11InputLayout,
    cb: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blend: ID3D11BlendState,
    ds_reversed: ID3D11DepthStencilState,
    ds_standard: ID3D11DepthStencilState,
    rs: ID3D11RasterizerState,
    scene_copy: Option<ID3D11Texture2D>,
    scene_srv: Option<ID3D11ShaderResourceView>,
    scene_w: u32,
    scene_h: u32,
    scene_fmt: DXGI_FORMAT,
    tiles: HashMap<u64, GpuTile>,
}

unsafe impl Send for GpuPipeline {}

struct SceneTracker {
    main_dsv: usize,
    binds: u32,
    scene_dsv_bound: bool,
    vp_min: f32,
    vp_max: f32,
    vp_w: f32,
    vp_h: f32,
    dsv_match_cache: [(usize, bool); 16],
    cache_cursor: usize,
}

impl SceneTracker {
    const fn new() -> Self {
        Self {
            main_dsv: 0,
            binds: 0,
            scene_dsv_bound: false,
            vp_min: 0.0,
            vp_max: 1.0,
            vp_w: 0.0,
            vp_h: 0.0,
            dsv_match_cache: [(0, false); 16],
            cache_cursor: 0,
        }
    }

    fn reset_frame(&mut self) {
        self.main_dsv = 0;
        self.binds = 0;
        self.scene_dsv_bound = false;
    }

    fn invalidate_cache(&mut self) {
        self.dsv_match_cache = [(0, false); 16];
        self.cache_cursor = 0;
    }

    fn lookup_cache(&self, ptr: usize) -> Option<bool> {
        self.dsv_match_cache
            .iter()
            .find(|(p, _)| *p == ptr && *p != 0)
            .map(|(_, ok)| *ok)
    }

    fn store_cache(&mut self, ptr: usize, ok: bool) {
        self.dsv_match_cache[self.cache_cursor] = (ptr, ok);
        self.cache_cursor = (self.cache_cursor + 1) % self.dsv_match_cache.len();
    }
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static DRAWN_THIS_FRAME: AtomicBool = AtomicBool::new(false);
static IN_HOOK: AtomicBool = AtomicBool::new(false);
static OM_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static OM_UAV_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static RS_VP_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static LAST_DRAWN_TILES: AtomicU32 = AtomicU32::new(0);
static SCENE_PASSES: AtomicU32 = AtomicU32::new(0);
static START_TIME: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);

// Reason-specific counters for the mid-frame hook path. The game can use a
// derived ID3D11DeviceContext1..4 vtable (or a different immediate context), so
// "hooks=true" alone does not prove our detour was reached or that a scene
// transition was recognized. These counters are cumulative since process start.
static OM_HOOK_CALLS: AtomicU64 = AtomicU64::new(0);
static OM_UAV_HOOK_CALLS: AtomicU64 = AtomicU64::new(0);
static VP_HOOK_CALLS: AtomicU64 = AtomicU64::new(0);
static TRANSITION_CALLS: AtomicU64 = AtomicU64::new(0);
static TRANSITION_SKIPS: AtomicU64 = AtomicU64::new(0);
static SCENE_BINDS: AtomicU64 = AtomicU64::new(0);
static TRIGGERS: AtomicU64 = AtomicU64::new(0);
static DRAW_CALLS: AtomicU64 = AtomicU64::new(0);
static DRAW_BUSY: AtomicU64 = AtomicU64::new(0);
static DRAW_FRAME_SKIPS: AtomicU64 = AtomicU64::new(0);
static DRAW_NO_DEVICE: AtomicU64 = AtomicU64::new(0);
static DRAW_GPU_FAILS: AtomicU64 = AtomicU64::new(0);
static DRAW_NO_TILES: AtomicU64 = AtomicU64::new(0);
static DRAW_NO_RTS: AtomicU64 = AtomicU64::new(0);
static UPLOAD_FAILS: AtomicU64 = AtomicU64::new(0);
static DRAINED_TILES: AtomicU64 = AtomicU64::new(0);

static OM_HOOKS: Mutex<Vec<VTableHook>> = Mutex::new(Vec::new());
static OM_UAV_HOOKS: Mutex<Vec<VTableHook>> = Mutex::new(Vec::new());
static RS_VP_HOOKS: Mutex<Vec<VTableHook>> = Mutex::new(Vec::new());

/// Maps each patched context vtable to its original slot target. Derived
/// interfaces can expose a distinct vtable with a different thunk, so the
/// detour must dispatch through the original that belongs to `this`.
struct HookOriginals {
    vtables: [AtomicUsize; MAX_HOOK_VTABLES],
    originals: [AtomicUsize; MAX_HOOK_VTABLES],
}

impl HookOriginals {
    const fn new() -> Self {
        Self {
            vtables: [const { AtomicUsize::new(0) }; MAX_HOOK_VTABLES],
            originals: [const { AtomicUsize::new(0) }; MAX_HOOK_VTABLES],
        }
    }

    fn add(&self, vtable: usize, original: usize) {
        if vtable == 0 || original == 0 {
            return;
        }
        for i in 0..MAX_HOOK_VTABLES {
            if self.vtables[i].load(Ordering::Acquire) == vtable {
                self.originals[i].store(original, Ordering::Release);
                return;
            }
        }
        for i in 0..MAX_HOOK_VTABLES {
            if self.vtables[i].load(Ordering::Acquire) == 0 {
                self.originals[i].store(original, Ordering::Release);
                self.vtables[i].store(vtable, Ordering::Release);
                return;
            }
        }
    }

    unsafe fn lookup(&self, this: *mut c_void, fallback: &AtomicUsize) -> usize {
        if !this.is_null() {
            let vtable = *(this as *const usize);
            for i in 0..MAX_HOOK_VTABLES {
                if self.vtables[i].load(Ordering::Acquire) == vtable {
                    let original = self.originals[i].load(Ordering::Acquire);
                    if original != 0 {
                        return original;
                    }
                }
            }
        }
        fallback.load(Ordering::Acquire)
    }
}

static OM_ORIGINALS: HookOriginals = HookOriginals::new();
static OM_UAV_ORIGINALS: HookOriginals = HookOriginals::new();
static RS_VP_ORIGINALS: HookOriginals = HookOriginals::new();
static FRAME: Mutex<FrameParams> = Mutex::new(FrameParams {
    enabled: false,
    width: 0,
    height: 0,
    matrix: [0.0; 16],
    eye: [0.0; 3],
    color: [0.91, 0.94, 0.99, 1.0],
    sparkle: 0.65,
    max_dist: 2560.0,
    night_factor: 0.0,
    time_sec: 0.0,
    reversed_z: true,
});
static QUEUE: Mutex<PendingQueue> = Mutex::new(PendingQueue::new());
static GPU: Mutex<Option<GpuPipeline>> = Mutex::new(None);
static TRACKER: Mutex<SceneTracker> = Mutex::new(SceneTracker::new());

type OmSetRenderTargetsFn =
    unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *mut c_void);
type OmSetRenderTargetsAndUavsFn = unsafe extern "system" fn(
    *mut c_void,
    u32,
    *const *mut c_void,
    *mut c_void,
    u32,
    u32,
    *const *mut c_void,
    *const u32,
);
type RsSetViewportsFn = unsafe extern "system" fn(*mut c_void, u32, *const D3D11_VIEWPORT);

pub fn push_tile(mesh: SnowTileMesh) {
    let mut q = QUEUE.lock();
    q.uploads.retain(|existing| existing.key != mesh.key);
    q.uploads.push(mesh);
}

pub fn remove_tile(key: u64) {
    let mut q = QUEUE.lock();
    q.uploads.retain(|existing| existing.key != key);
    q.removes.push(key);
}

pub fn clear_tiles() {
    let mut q = QUEUE.lock();
    q.uploads.clear();
    q.removes.clear();
    q.clear_all = true;
}

pub fn diag_summary() -> String {
    let pending = QUEUE.try_lock().map_or(0, |q| q.uploads.len());
    let gpu_tiles = GPU
        .try_lock()
        .map_or(0, |g| g.as_ref().map_or(0, |p| p.tiles.len()));
    let drawn = LAST_DRAWN_TILES.load(Ordering::Relaxed);
    let passes = SCENE_PASSES.load(Ordering::Relaxed);
    let hooked =
        OM_ORIGINAL.load(Ordering::Relaxed) != 0 && OM_UAV_ORIGINAL.load(Ordering::Relaxed) != 0;
    format!(
        "hooks={hooked} pending={pending} tiles={gpu_tiles} drawn={drawn} passes={passes} om={} uav={} vp={} trans={} tskip={} binds={} trig={} dcalls={} dbusy={} fskip={} nodev={} gpufail={} notiles={} norte={} upfail={} drained={}",
        OM_HOOK_CALLS.load(Ordering::Relaxed),
        OM_UAV_HOOK_CALLS.load(Ordering::Relaxed),
        VP_HOOK_CALLS.load(Ordering::Relaxed),
        TRANSITION_CALLS.load(Ordering::Relaxed),
        TRANSITION_SKIPS.load(Ordering::Relaxed),
        SCENE_BINDS.load(Ordering::Relaxed),
        TRIGGERS.load(Ordering::Relaxed),
        DRAW_CALLS.load(Ordering::Relaxed),
        DRAW_BUSY.load(Ordering::Relaxed),
        DRAW_FRAME_SKIPS.load(Ordering::Relaxed),
        DRAW_NO_DEVICE.load(Ordering::Relaxed),
        DRAW_GPU_FAILS.load(Ordering::Relaxed),
        DRAW_NO_TILES.load(Ordering::Relaxed),
        DRAW_NO_RTS.load(Ordering::Relaxed),
        UPLOAD_FAILS.load(Ordering::Relaxed),
        DRAINED_TILES.load(Ordering::Relaxed),
    )
}

fn extract_depth_ab(m: &[f32; 16]) -> (f32, f32, bool) {
    // CS2 Source 2 uses reversed-Z (d = a + b / w, ClearDepth = 0.0, near ~ 7.0).
    let q2 = [m[12] as f64, m[13] as f64, m[14] as f64];
    let len_sq = q2[0] * q2[0] + q2[1] * q2[1] + q2[2] * q2[2];
    if len_sq > 1e-12 {
        let a_m = (m[8] as f64 * q2[0] + m[9] as f64 * q2[1] + m[10] as f64 * q2[2]) / len_sq;
        let b_m = m[11] as f64 - a_m * m[15] as f64;
        if a_m.is_finite() && b_m.is_finite() && b_m.abs() > 1e-6 {
            let reversed = b_m > 0.0;
            let near_w = if reversed {
                b_m / (1.0 - a_m)
            } else if a_m.abs() > 1e-9 {
                -b_m / a_m
            } else {
                0.0
            };
            if near_w > 0.5 && near_w < 200.0 {
                return (0.0, near_w as f32, true);
            }
        }
    }
    (0.0, 7.0, true)
}

pub fn sync_frame(
    enabled: bool,
    width: u32,
    height: u32,
    matrix: [f32; 16],
    eye: [f32; 3],
    color: [u8; 4],
    sparkle: f32,
    max_dist: f32,
    night_factor: f32,
) {
    let prev_dims = {
        let mut frame = FRAME.lock();
        let changed = frame.width != width || frame.height != height;
        frame.enabled = enabled;
        frame.width = width;
        frame.height = height;
        frame.matrix = matrix;
        frame.eye = eye;
        frame.color = [
            (color[0] as f32 / 255.0).powf(2.2),
            (color[1] as f32 / 255.0).powf(2.2),
            (color[2] as f32 / 255.0).powf(2.2),
            1.0,
        ];
        frame.sparkle = sparkle.clamp(0.0, 1.0);
        frame.max_dist = max_dist.clamp(512.0, 7680.0);
        frame.night_factor = night_factor.clamp(0.0, 1.0);
        frame.time_sec = START_TIME.elapsed().as_secs_f32();
        frame.reversed_z = extract_depth_ab(&matrix).2;
        changed
    };

    if let Some(mut tracker) = TRACKER.try_lock() {
        tracker.reset_frame();
        if prev_dims {
            tracker.invalidate_cache();
        }
    }

    if !enabled {
        ACTIVE.store(false, Ordering::Release);
        LAST_DRAWN_TILES.store(0, Ordering::Relaxed);
        // A missing frame snapshot is transient. Only clear_tiles invalidates
        // geometry, otherwise the producer still considers these tiles built.
        if QUEUE.try_lock().is_some_and(|q| q.clear_all) {
            if let Some(mut gpu) = GPU.try_lock() {
                if let Some(pipe) = gpu.as_mut() {
                    pipe.tiles.clear();
                }
            }
        }
        return;
    }

    DRAWN_THIS_FRAME.store(false, Ordering::Release);
    ACTIVE.store(true, Ordering::Release);
}

unsafe fn install_context_slot(
    instances: &[usize],
    slot: usize,
    detour: usize,
    primary: &AtomicUsize,
    originals: &HookOriginals,
    hooks: &Mutex<Vec<VTableHook>>,
) -> bool {
    let mut seen = [0usize; MAX_HOOK_VTABLES];
    let mut seen_count = 0usize;
    let mut installed_any = false;
    for &raw in instances {
        if raw == 0 {
            continue;
        }
        let Some(vtable) = yandere_core::memory::read_ptr(raw) else {
            continue;
        };
        if seen[..seen_count].contains(&vtable) {
            continue;
        }
        if seen_count < seen.len() {
            seen[seen_count] = vtable;
            seen_count += 1;
        }
        let slot_address = vtable + slot * std::mem::size_of::<usize>();
        let current = yandere_core::memory::read::<usize>(slot_address);
        if current == Some(detour) {
            continue;
        }
        // Publish the original before patching the slot: a game thread that
        // reaches the detour inside the install window must find a valid
        // original to dispatch through instead of dropping the call.
        if let Some(original) = current.filter(|&value| value != 0) {
            if primary.load(Ordering::Acquire) == 0 {
                primary.store(original, Ordering::Release);
            }
            originals.add(vtable, original);
        }
        if let Some(hook) = VTableHook::install(raw, slot, detour) {
            hooks.lock().push(hook);
            installed_any = true;
        }
    }
    installed_any
}

pub unsafe fn install_hook(context: &ID3D11DeviceContext) {
    let raw = context.as_raw() as usize;
    if raw == 0 {
        return;
    }
    if let Some(vtable) = yandere_core::memory::read_ptr(raw) {
        let installed = [
            (
                OM_SET_RENDER_TARGETS_SLOT,
                hk_om_set_render_targets as *const () as usize,
            ),
            (
                OM_SET_RENDER_TARGETS_AND_UAVS_SLOT,
                hk_om_set_render_targets_and_uavs as *const () as usize,
            ),
            (
                RS_SET_VIEWPORTS_SLOT,
                hk_rs_set_viewports as *const () as usize,
            ),
        ]
        .iter()
        .all(|&(slot, detour)| {
            yandere_core::memory::read::<usize>(vtable + slot * std::mem::size_of::<usize>())
                == Some(detour)
        });
        if installed {
            return;
        }
    }
    // The game may dispatch through ID3D11DeviceContext1..4. They usually share
    // the base vtable, but some runtimes expose distinct derived vtables; patch
    // every distinct vtable reachable from this immediate context.
    let mut instances = [0usize; 5];
    let mut count = 1usize;
    instances[0] = raw;
    if let Ok(ctx) = context.cast::<ID3D11DeviceContext1>() {
        instances[count] = ctx.as_raw() as usize;
        count += 1;
    }
    if let Ok(ctx) = context.cast::<ID3D11DeviceContext2>() {
        instances[count] = ctx.as_raw() as usize;
        count += 1;
    }
    if let Ok(ctx) = context.cast::<ID3D11DeviceContext3>() {
        instances[count] = ctx.as_raw() as usize;
        count += 1;
    }
    if let Ok(ctx) = context.cast::<ID3D11DeviceContext4>() {
        instances[count] = ctx.as_raw() as usize;
        count += 1;
    }
    let instances = &instances[..count];
    if install_context_slot(
        instances,
        OM_SET_RENDER_TARGETS_SLOT,
        hk_om_set_render_targets as *const () as usize,
        &OM_ORIGINAL,
        &OM_ORIGINALS,
        &OM_HOOKS,
    ) {
        crate::trace("deep_snow: OMSetRenderTargets hook installed");
    }
    if install_context_slot(
        instances,
        OM_SET_RENDER_TARGETS_AND_UAVS_SLOT,
        hk_om_set_render_targets_and_uavs as *const () as usize,
        &OM_UAV_ORIGINAL,
        &OM_UAV_ORIGINALS,
        &OM_UAV_HOOKS,
    ) {
        crate::trace("deep_snow: OMSetRenderTargetsAndUAVs hook installed");
    }
    if install_context_slot(
        instances,
        RS_SET_VIEWPORTS_SLOT,
        hk_rs_set_viewports as *const () as usize,
        &RS_VP_ORIGINAL,
        &RS_VP_ORIGINALS,
        &RS_VP_HOOKS,
    ) {
        crate::trace("deep_snow: RSSetViewports hook installed");
    }
}

pub unsafe fn shutdown() {
    ACTIVE.store(false, Ordering::Release);
    OM_ORIGINAL.store(0, Ordering::Release);
    OM_UAV_ORIGINAL.store(0, Ordering::Release);
    RS_VP_ORIGINAL.store(0, Ordering::Release);
    for hook in OM_HOOKS.lock().drain(..) {
        hook.restore();
    }
    for hook in OM_UAV_HOOKS.lock().drain(..) {
        hook.restore();
    }
    for hook in RS_VP_HOOKS.lock().drain(..) {
        hook.restore();
    }
    GPU.lock().take();
    clear_tiles();
}

/// Accepts full-res and FSR/scaled scene DSVs (>= 45% width, matching aspect ratio,
/// single slice, non-square shadowmaps rejected).
unsafe fn is_scene_dsv(dsv_ptr: *mut c_void, target_w: u32, target_h: u32) -> bool {
    if dsv_ptr.is_null() || target_w == 0 || target_h == 0 {
        return false;
    }
    let Some(dsv) = ID3D11DepthStencilView::from_raw_borrowed(&dsv_ptr) else {
        return false;
    };
    let Ok(res) = dsv.GetResource() else {
        return false;
    };
    let Ok(tex) = res.cast::<ID3D11Texture2D>() else {
        return false;
    };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    tex.GetDesc(&mut desc);
    if desc.ArraySize != 1 || desc.Width == 0 || desc.Height == 0 {
        return false;
    }
    let min_w = (target_w * 45) / 100;
    let min_h = (target_h * 45) / 100;
    if desc.Width < min_w || desc.Height < min_h {
        return false;
    }
    let bb_aspect = target_w as f32 / target_h as f32;
    let dsv_aspect = desc.Width as f32 / desc.Height as f32;
    (dsv_aspect - bb_aspect).abs() <= bb_aspect * 0.15
}

fn srv_format_for_color(fmt: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    match fmt {
        DXGI_FORMAT_R16G16B16A16_FLOAT
        | DXGI_FORMAT_R11G11B10_FLOAT
        | DXGI_FORMAT_R32G32B32A32_FLOAT
        | DXGI_FORMAT_R8G8B8A8_UNORM
        | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
        | DXGI_FORMAT_B8G8R8A8_UNORM
        | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
        | DXGI_FORMAT_R10G10B10A2_UNORM => Some(fmt),
        DXGI_FORMAT_R16G16B16A16_TYPELESS => Some(DXGI_FORMAT_R16G16B16A16_FLOAT),
        DXGI_FORMAT_R8G8B8A8_TYPELESS => Some(DXGI_FORMAT_R8G8B8A8_UNORM),
        DXGI_FORMAT_B8G8R8A8_TYPELESS => Some(DXGI_FORMAT_B8G8R8A8_UNORM),
        DXGI_FORMAT_R10G10B10A2_TYPELESS => Some(DXGI_FORMAT_R10G10B10A2_UNORM),
        _ => None,
    }
}

fn is_hdr_format(fmt: DXGI_FORMAT) -> bool {
    matches!(
        fmt,
        DXGI_FORMAT_R16G16B16A16_FLOAT
            | DXGI_FORMAT_R16G16B16A16_TYPELESS
            | DXGI_FORMAT_R11G11B10_FLOAT
            | DXGI_FORMAT_R32G32B32A32_FLOAT
            | DXGI_FORMAT_R32G32B32_FLOAT
    )
}

impl GpuPipeline {
    unsafe fn create(device: &ID3D11Device) -> Option<Self> {
        let mut vs = None;
        device
            .CreateVertexShader(DEEP_SNOW_VS_BC, None, Some(&mut vs))
            .ok()?;
        let mut ps = None;
        device
            .CreatePixelShader(DEEP_SNOW_PS_BC, None, Some(&mut ps))
            .ok()?;

        let elements = [
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(b"POSITION\0".as_ptr()),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 0,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(b"NORMAL\0".as_ptr()),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R8G8B8A8_SNORM,
                InputSlot: 0,
                AlignedByteOffset: 12,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(b"TEXCOORD\0".as_ptr()),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                InputSlot: 0,
                AlignedByteOffset: 16,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
        ];
        let mut layout = None;
        device
            .CreateInputLayout(&elements, DEEP_SNOW_VS_BC, Some(&mut layout))
            .ok()?;

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: core::mem::size_of::<DeepSnowCb>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        let mut cb = None;
        device.CreateBuffer(&cb_desc, None, Some(&mut cb)).ok()?;

        let samp_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let mut sampler = None;
        device
            .CreateSamplerState(&samp_desc, Some(&mut sampler))
            .ok()?;

        let mut blend_desc = D3D11_BLEND_DESC::default();
        blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_SRC_ALPHA,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let mut blend = None;
        device
            .CreateBlendState(&blend_desc, Some(&mut blend))
            .ok()?;

        let make_ds = |func| -> Option<ID3D11DepthStencilState> {
            let desc = D3D11_DEPTH_STENCIL_DESC {
                DepthEnable: true.into(),
                DepthWriteMask: D3D11_DEPTH_WRITE_MASK_ALL,
                DepthFunc: func,
                StencilEnable: false.into(),
                ..Default::default()
            };
            let mut out = None;
            device.CreateDepthStencilState(&desc, Some(&mut out)).ok()?;
            out
        };
        let ds_reversed = make_ds(D3D11_COMPARISON_GREATER_EQUAL)?;
        let ds_standard = make_ds(D3D11_COMPARISON_LESS_EQUAL)?;

        let rs_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            DepthClipEnable: true.into(),
            ..Default::default()
        };
        let mut rs = None;
        device.CreateRasterizerState(&rs_desc, Some(&mut rs)).ok()?;

        Some(Self {
            device_ptr: device.as_raw() as usize,
            vs: vs?,
            ps: ps?,
            layout: layout?,
            cb: cb?,
            sampler: sampler?,
            blend: blend?,
            ds_reversed,
            ds_standard,
            rs: rs?,
            scene_copy: None,
            scene_srv: None,
            scene_w: 0,
            scene_h: 0,
            scene_fmt: DXGI_FORMAT_UNKNOWN,
            tiles: HashMap::new(),
        })
    }

    unsafe fn capture_scene_copy(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        rtv: &ID3D11RenderTargetView,
    ) -> Option<(ID3D11ShaderResourceView, u32, u32, bool)> {
        let res = rtv.GetResource().ok()?;
        let src_tex = res.cast::<ID3D11Texture2D>().ok()?;
        let mut src_desc = D3D11_TEXTURE2D_DESC::default();
        src_tex.GetDesc(&mut src_desc);
        let mut rtv_desc = D3D11_RENDER_TARGET_VIEW_DESC::default();
        rtv.GetDesc(&mut rtv_desc);
        let resolved_fmt = srv_format_for_color(rtv_desc.Format)
            .or_else(|| srv_format_for_color(src_desc.Format))?;
        let is_hdr = is_hdr_format(resolved_fmt);

        if self.scene_copy.is_none()
            || self.scene_w != src_desc.Width
            || self.scene_h != src_desc.Height
            || self.scene_fmt != resolved_fmt
        {
            self.scene_copy = None;
            self.scene_srv = None;
            let dst_desc = D3D11_TEXTURE2D_DESC {
                Width: src_desc.Width,
                Height: src_desc.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: resolved_fmt,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut copy = None;
            if device
                .CreateTexture2D(&dst_desc, None, Some(&mut copy))
                .is_err()
            {
                return None;
            }
            let copy = copy?;
            let mut srv = None;
            if device
                .CreateShaderResourceView(&copy, None, Some(&mut srv))
                .is_err()
            {
                return None;
            }
            self.scene_copy = Some(copy);
            self.scene_srv = srv;
            self.scene_w = src_desc.Width;
            self.scene_h = src_desc.Height;
            self.scene_fmt = resolved_fmt;
        }

        let copy = self.scene_copy.as_ref()?;
        if src_desc.SampleDesc.Count > 1 {
            context.ResolveSubresource(copy, 0, &src_tex, 0, resolved_fmt);
        } else if src_desc.Format == resolved_fmt {
            context.CopyResource(copy, &src_tex);
        } else {
            return None;
        }
        Some((
            self.scene_srv.clone()?,
            src_desc.Width,
            src_desc.Height,
            is_hdr,
        ))
    }

    unsafe fn drain_uploads(&mut self, device: &ID3D11Device) {
        let (clear_all, removes, uploads) = {
            let Some(mut q) = QUEUE.try_lock() else {
                return;
            };
            let clear = q.clear_all;
            q.clear_all = false;
            let removes = std::mem::take(&mut q.removes);
            let take_n = q.uploads.len().min(MAX_UPLOADS_PER_FRAME);
            let uploads: Vec<SnowTileMesh> = q.uploads.drain(..take_n).collect();
            (clear, removes, uploads)
        };

        if clear_all {
            self.tiles.clear();
        }
        for key in removes {
            self.tiles.remove(&key);
        }
        for mesh in uploads {
            if mesh.vertices.is_empty() || mesh.indices.is_empty() {
                self.tiles.remove(&mesh.key);
                continue;
            }
            let vb_desc = D3D11_BUFFER_DESC {
                ByteWidth: (mesh.vertices.len() * core::mem::size_of::<SnowVertex>()) as u32,
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_VERTEX_BUFFER.0 as u32,
                ..Default::default()
            };
            let vb_data = D3D11_SUBRESOURCE_DATA {
                pSysMem: mesh.vertices.as_ptr().cast(),
                ..Default::default()
            };
            let mut vb = None;
            if device
                .CreateBuffer(&vb_desc, Some(&vb_data), Some(&mut vb))
                .is_err()
            {
                UPLOAD_FAILS.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let ib_desc = D3D11_BUFFER_DESC {
                ByteWidth: (mesh.indices.len() * core::mem::size_of::<u32>()) as u32,
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_INDEX_BUFFER.0 as u32,
                ..Default::default()
            };
            let ib_data = D3D11_SUBRESOURCE_DATA {
                pSysMem: mesh.indices.as_ptr().cast(),
                ..Default::default()
            };
            let mut ib = None;
            if device
                .CreateBuffer(&ib_desc, Some(&ib_data), Some(&mut ib))
                .is_err()
            {
                UPLOAD_FAILS.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            if let (Some(vb), Some(ib)) = (vb, ib) {
                self.tiles.insert(
                    mesh.key,
                    GpuTile {
                        vb,
                        ib,
                        index_count: mesh.indices.len() as u32,
                        bounds_min: mesh.bounds_min,
                        bounds_max: mesh.bounds_max,
                    },
                );
                DRAINED_TILES.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

fn aabb_visible(m: &[f32; 16], lo: [f32; 3], hi: [f32; 3]) -> bool {
    let mut all_left = true;
    let mut all_right = true;
    let mut all_bottom = true;
    let mut all_top = true;
    let mut all_behind = true;
    for &x in &[lo[0], hi[0]] {
        for &y in &[lo[1], hi[1]] {
            for &z in &[lo[2], hi[2]] {
                let cx = m[0] * x + m[1] * y + m[2] * z + m[3];
                let cy = m[4] * x + m[5] * y + m[6] * z + m[7];
                let cw = m[12] * x + m[13] * y + m[14] * z + m[15];
                if cw > 0.1 {
                    all_behind = false;
                }
                if cx >= -cw {
                    all_left = false;
                }
                if cx <= cw {
                    all_right = false;
                }
                if cy >= -cw {
                    all_bottom = false;
                }
                if cy <= cw {
                    all_top = false;
                }
            }
        }
    }
    !(all_behind || all_left || all_right || all_bottom || all_top)
}

// Some renderers keep the same targets bound for the whole frame. Finish
// those frames before sync_frame resets the served flag for the next one.
pub(crate) unsafe fn finish_frame(
    context: &ID3D11DeviceContext,
    backbuffer: &ID3D11RenderTargetView,
) {
    if !ACTIVE.load(Ordering::Acquire) || DRAWN_THIS_FRAME.load(Ordering::Acquire) {
        return;
    }
    let mut targets = [None, None];
    let mut depth = None;
    context.OMGetRenderTargets(Some(&mut targets), Some(&mut depth));
    let ([Some(color), None], Some(depth)) = (targets, depth) else {
        DRAW_NO_RTS.fetch_add(1, Ordering::Relaxed);
        return;
    };
    let (Ok(current), Ok(expected)) = (color.GetResource(), backbuffer.GetResource()) else {
        return;
    };
    if current.as_raw() != expected.as_raw() {
        return;
    }
    let Some(frame) = FRAME.try_lock().map(|f| *f) else {
        return;
    };
    if !is_scene_dsv(depth.as_raw(), frame.width, frame.height) {
        return;
    }
    let mut count = 1;
    let mut vp = D3D11_VIEWPORT::default();
    context.RSGetViewports(&mut count, Some(&mut vp));
    if count != 1
        || vp.TopLeftX != 0.0
        || vp.TopLeftY != 0.0
        || vp.Width != frame.width as f32
        || vp.Height != frame.height as f32
        || vp.MaxDepth <= vp.MinDepth
    {
        return;
    }
    if IN_HOOK
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    if !DRAWN_THIS_FRAME.load(Ordering::Acquire)
        && draw_snow_pass(context, vp.MinDepth, vp.MaxDepth)
    {
        DRAWN_THIS_FRAME.store(true, Ordering::Release);
    }
    IN_HOOK.store(false, Ordering::Release);
}

unsafe fn draw_snow_pass(context: &ID3D11DeviceContext, vp_min: f32, vp_max: f32) -> bool {
    DRAW_CALLS.fetch_add(1, Ordering::Relaxed);
    let frame = match FRAME.try_lock() {
        Some(f) if f.enabled && f.width > 0 && f.height > 0 => *f,
        Some(_) => {
            DRAW_FRAME_SKIPS.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        None => {
            DRAW_BUSY.fetch_add(1, Ordering::Relaxed);
            return false;
        }
    };

    let Ok(device) = context.GetDevice() else {
        DRAW_NO_DEVICE.fetch_add(1, Ordering::Relaxed);
        return false;
    };

    let mut gpu_guard = match GPU.try_lock() {
        Some(g) => g,
        None => {
            DRAW_BUSY.fetch_add(1, Ordering::Relaxed);
            return false;
        }
    };
    let device_ptr = device.as_raw() as usize;
    if gpu_guard
        .as_ref()
        .is_some_and(|p| p.device_ptr != device_ptr)
    {
        gpu_guard.take();
    }
    if gpu_guard.is_none() {
        *gpu_guard = GpuPipeline::create(&device);
        if gpu_guard.is_none() {
            DRAW_GPU_FAILS.fetch_add(1, Ordering::Relaxed);
            return false;
        }
    }
    let Some(pipe) = gpu_guard.as_mut() else {
        DRAW_GPU_FAILS.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    pipe.drain_uploads(&device);
    if pipe.tiles.is_empty() {
        DRAW_NO_TILES.fetch_add(1, Ordering::Relaxed);
        LAST_DRAWN_TILES.store(0, Ordering::Relaxed);
        return false;
    }

    // Query currently bound scene RTV + DSV.
    let mut rtvs: [Option<ID3D11RenderTargetView>; 1] = [None];
    let mut dsv: Option<ID3D11DepthStencilView> = None;
    context.OMGetRenderTargets(Some(&mut rtvs), Some(&mut dsv));
    let (Some(scene_rtv), Some(scene_dsv)) = (rtvs[0].as_ref(), dsv.as_ref()) else {
        DRAW_NO_RTS.fetch_add(1, Ordering::Relaxed);
        return false;
    };

    // Resolve/copy the current scene HDR target for real map shadows & sunlight.
    let captured = pipe.capture_scene_copy(&device, context, scene_rtv);
    let (scene_srv, rt_w, rt_h, is_hdr) = match captured {
        Some((srv, w, h, hdr)) => (Some(srv), w, h, hdr),
        None => {
            let mut rtv_desc = D3D11_RENDER_TARGET_VIEW_DESC::default();
            scene_rtv.GetDesc(&mut rtv_desc);
            (
                None,
                frame.width,
                frame.height,
                is_hdr_format(rtv_desc.Format),
            )
        }
    };
    let hdr_gain = if is_hdr { 2.4 } else { 0.95 };

    // Save D3D11 pipeline state including SRV slots across VS/PS/CS.
    let prev_vs = {
        let mut vs = None;
        context.VSGetShader(&mut vs, None, None);
        vs
    };
    let prev_ps = {
        let mut ps = None;
        context.PSGetShader(&mut ps, None, None);
        ps
    };
    let prev_gs = {
        let mut gs = None;
        context.GSGetShader(&mut gs, None, None);
        gs
    };
    let prev_hs = {
        let mut hs = None;
        context.HSGetShader(&mut hs, None, None);
        hs
    };
    let prev_ds_shader = {
        let mut ds = None;
        context.DSGetShader(&mut ds, None, None);
        ds
    };
    let mut prev_vs_srvs: [Option<ID3D11ShaderResourceView>; SRV_SAVE_SLOTS] = Default::default();
    let mut prev_ps_srvs: [Option<ID3D11ShaderResourceView>; SRV_SAVE_SLOTS] = Default::default();
    let mut prev_cs_srvs: [Option<ID3D11ShaderResourceView>; SRV_SAVE_SLOTS] = Default::default();
    context.VSGetShaderResources(0, Some(&mut prev_vs_srvs));
    context.PSGetShaderResources(0, Some(&mut prev_ps_srvs));
    context.CSGetShaderResources(0, Some(&mut prev_cs_srvs));
    let mut prev_ps_samp: [Option<ID3D11SamplerState>; 1] = [None];
    context.PSGetSamplers(0, Some(&mut prev_ps_samp));

    let mut prev_vp_count = 1u32;
    let mut prev_vp = [D3D11_VIEWPORT::default(); 1];
    context.RSGetViewports(&mut prev_vp_count, Some(prev_vp.as_mut_ptr()));

    let prev_layout = context.IAGetInputLayout().ok();
    let prev_topology = context.IAGetPrimitiveTopology();
    let mut prev_vb: [Option<ID3D11Buffer>; 1] = [None];
    let mut prev_stride = [0u32; 1];
    let mut prev_offset = [0u32; 1];
    context.IAGetVertexBuffers(
        0,
        1,
        Some(prev_vb.as_mut_ptr()),
        Some(prev_stride.as_mut_ptr()),
        Some(prev_offset.as_mut_ptr()),
    );
    let mut prev_ib = None;
    let mut prev_ib_fmt = DXGI_FORMAT_UNKNOWN;
    let mut prev_ib_off = 0u32;
    context.IAGetIndexBuffer(
        Some(&mut prev_ib),
        Some(&mut prev_ib_fmt),
        Some(&mut prev_ib_off),
    );
    let mut prev_vs_cb: [Option<ID3D11Buffer>; 1] = [None];
    context.VSGetConstantBuffers(0, Some(&mut prev_vs_cb));
    let mut prev_ps_cb: [Option<ID3D11Buffer>; 1] = [None];
    context.PSGetConstantBuffers(0, Some(&mut prev_ps_cb));
    let mut prev_blend = None;
    let mut prev_blend_factor = [0.0f32; 4];
    let mut prev_sample_mask = 0u32;
    context.OMGetBlendState(
        Some(&mut prev_blend),
        Some(&mut prev_blend_factor),
        Some(&mut prev_sample_mask),
    );
    let mut prev_ds = None;
    let mut prev_stencil_ref = 0u32;
    context.OMGetDepthStencilState(Some(&mut prev_ds), Some(&mut prev_stencil_ref));
    let prev_rs = context.RSGetState().ok();

    // Clear all shader resource bindings before rebinding the scene DSV as writable,
    // preventing D3D11 from silently unbinding DSV on a read/write resource hazard.
    let null_srvs: [Option<ID3D11ShaderResourceView>; SRV_SAVE_SLOTS] = Default::default();
    context.VSSetShaderResources(0, Some(&null_srvs));
    context.PSSetShaderResources(0, Some(&null_srvs));
    context.CSSetShaderResources(0, Some(&null_srvs));
    context.OMSetRenderTargets(Some(&[Some(scene_rtv.clone())]), Some(scene_dsv));

    // Fold tracked viewport depth range [vp_min, vp_max] into calibrated depth_a/depth_b.
    let (raw_a, raw_b, _) = extract_depth_ab(&frame.matrix);
    let vp_span = (vp_max - vp_min).max(0.01);
    let depth_a = vp_min + vp_span * raw_a;
    let depth_b = vp_span * raw_b;

    let full_vp = D3D11_VIEWPORT {
        TopLeftX: 0.0,
        TopLeftY: 0.0,
        Width: rt_w as f32,
        Height: rt_h as f32,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    };

    let cb = DeepSnowCb {
        row0: [
            frame.matrix[0],
            frame.matrix[1],
            frame.matrix[2],
            frame.matrix[3],
        ],
        row1: [
            frame.matrix[4],
            frame.matrix[5],
            frame.matrix[6],
            frame.matrix[7],
        ],
        depth: [
            depth_a,
            depth_b,
            1.0 / rt_w.max(1) as f32,
            1.0 / rt_h.max(1) as f32,
        ],
        row3: [
            frame.matrix[12],
            frame.matrix[13],
            frame.matrix[14],
            frame.matrix[15],
        ],
        eye: [frame.eye[0], frame.eye[1], frame.eye[2], hdr_gain],
        color: [
            frame.color[0],
            frame.color[1],
            frame.color[2],
            frame.sparkle,
        ],
        params: [
            frame.time_sec,
            frame.max_dist,
            frame.night_factor,
            if scene_srv.is_some() { 1.0 } else { 0.0 },
        ],
    };
    context.UpdateSubresource(&pipe.cb, 0, None, (&cb as *const DeepSnowCb).cast(), 0, 0);

    context.IASetInputLayout(&pipe.layout);
    context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    context.VSSetShader(&pipe.vs, None);
    context.PSSetShader(&pipe.ps, None);
    context.GSSetShader(None, None);
    context.HSSetShader(None, None);
    context.DSSetShader(None, None);
    context.RSSetViewports(Some(&[full_vp]));
    let cb_arr = [Some(pipe.cb.clone())];
    context.VSSetConstantBuffers(0, Some(&cb_arr));
    context.PSSetConstantBuffers(0, Some(&cb_arr));
    if let Some(srv) = scene_srv.as_ref() {
        context.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
        context.PSSetSamplers(0, Some(&[Some(pipe.sampler.clone())]));
    }
    context.OMSetBlendState(&pipe.blend, Some(&[0.0, 0.0, 0.0, 0.0]), 0xFFFF_FFFF);
    let ds = if frame.reversed_z {
        &pipe.ds_reversed
    } else {
        &pipe.ds_standard
    };
    context.OMSetDepthStencilState(ds, 0);
    context.RSSetState(&pipe.rs);

    let stride = core::mem::size_of::<SnowVertex>() as u32;
    let offset = 0u32;
    let mut drawn = 0u32;
    for tile in pipe.tiles.values() {
        if !aabb_visible(&frame.matrix, tile.bounds_min, tile.bounds_max) {
            continue;
        }
        context.IASetVertexBuffers(
            0,
            1,
            Some(&Some(tile.vb.clone())),
            Some(&stride),
            Some(&offset),
        );
        context.IASetIndexBuffer(&tile.ib, DXGI_FORMAT_R32_UINT, 0);
        context.DrawIndexed(tile.index_count, 0, 0);
        drawn += 1;
    }
    LAST_DRAWN_TILES.store(drawn, Ordering::Relaxed);
    SCENE_PASSES.fetch_add(1, Ordering::Relaxed);

    // Restore D3D11 state cleanly.
    context.VSSetShader(prev_vs.as_ref(), None);
    context.PSSetShader(prev_ps.as_ref(), None);
    context.GSSetShader(prev_gs.as_ref(), None);
    context.HSSetShader(prev_hs.as_ref(), None);
    context.DSSetShader(prev_ds_shader.as_ref(), None);
    context.VSSetShaderResources(0, Some(&prev_vs_srvs));
    context.PSSetShaderResources(0, Some(&prev_ps_srvs));
    context.CSSetShaderResources(0, Some(&prev_cs_srvs));
    context.PSSetSamplers(0, Some(&prev_ps_samp));
    if prev_vp_count > 0 {
        context.RSSetViewports(Some(&prev_vp));
    }
    context.IASetInputLayout(prev_layout.as_ref());
    context.IASetPrimitiveTopology(prev_topology);
    context.IASetVertexBuffers(
        0,
        1,
        Some(prev_vb.as_ptr()),
        Some(prev_stride.as_ptr()),
        Some(prev_offset.as_ptr()),
    );
    context.IASetIndexBuffer(prev_ib.as_ref(), prev_ib_fmt, prev_ib_off);
    context.VSSetConstantBuffers(0, Some(&prev_vs_cb));
    context.PSSetConstantBuffers(0, Some(&prev_ps_cb));
    context.OMSetBlendState(
        prev_blend.as_ref(),
        Some(&prev_blend_factor),
        prev_sample_mask,
    );
    context.OMSetDepthStencilState(prev_ds.as_ref(), prev_stencil_ref);
    context.RSSetState(prev_rs.as_ref());
    true
}

unsafe fn handle_om_transition(
    this: *mut c_void,
    num_views: u32,
    rtvs: *const *mut c_void,
    dsv: *mut c_void,
) {
    TRANSITION_CALLS.fetch_add(1, Ordering::Relaxed);
    if !ACTIVE.load(Ordering::Acquire)
        || DRAWN_THIS_FRAME.load(Ordering::Acquire)
        || IN_HOOK.load(Ordering::Acquire)
    {
        TRANSITION_SKIPS.fetch_add(1, Ordering::Relaxed);
        return;
    }

    let dsv_ptr = dsv as usize;
    let has_rtv = num_views >= 1 && !rtvs.is_null() && !(*rtvs).is_null();
    let (target_w, target_h) = FRAME.try_lock().map_or((0, 0), |f| (f.width, f.height));

    let draw_vp = if let Some(mut tracker) = TRACKER.try_lock() {
        let is_scene = if dsv_ptr != 0 && has_rtv && target_w != 0 {
            if let Some(cached) = tracker.lookup_cache(dsv_ptr) {
                cached
            } else {
                let ok = is_scene_dsv(dsv, target_w, target_h);
                tracker.store_cache(dsv_ptr, ok);
                ok
            }
        } else {
            // An unreadable FRAME (render thread inside sync_frame) yields no
            // size to validate against; skip classification entirely so a
            // false "not scene" verdict is never cached.
            false
        };

        if is_scene {
            SCENE_BINDS.fetch_add(1, Ordering::Relaxed);
            if tracker.main_dsv == 0 || tracker.main_dsv == dsv_ptr {
                tracker.main_dsv = dsv_ptr;
                tracker.binds = tracker.binds.saturating_add(1);
                tracker.scene_dsv_bound = true;
            }
            None
        } else {
            let trigger =
                tracker.main_dsv != 0 && dsv_ptr != tracker.main_dsv && tracker.binds >= 1;
            tracker.scene_dsv_bound = false;
            if trigger {
                Some((tracker.vp_min, tracker.vp_max))
            } else {
                None
            }
        }
    } else {
        DRAW_BUSY.fetch_add(1, Ordering::Relaxed);
        None
    };

    if let Some((vp_min, vp_max)) = draw_vp {
        TRIGGERS.fetch_add(1, Ordering::Relaxed);
        IN_HOOK.store(true, Ordering::Release);
        let drew = if let Some(context) = ID3D11DeviceContext::from_raw_borrowed(&this) {
            draw_snow_pass(&context, vp_min, vp_max)
        } else {
            false
        };
        if drew {
            // Mark the frame as served before releasing the reentrancy guard,
            // so a concurrent transition cannot slip through the gap.
            DRAWN_THIS_FRAME.store(true, Ordering::Release);
        }
        IN_HOOK.store(false, Ordering::Release);
    }
}

unsafe extern "system" fn hk_om_set_render_targets(
    this: *mut c_void,
    num_views: u32,
    rtvs: *const *mut c_void,
    dsv: *mut c_void,
) {
    OM_HOOK_CALLS.fetch_add(1, Ordering::Relaxed);
    let orig = OM_ORIGINALS.lookup(this, &OM_ORIGINAL);
    if orig == 0 {
        return;
    }
    let call: OmSetRenderTargetsFn = std::mem::transmute(orig);
    handle_om_transition(this, num_views, rtvs, dsv);
    call(this, num_views, rtvs, dsv);
}

unsafe extern "system" fn hk_om_set_render_targets_and_uavs(
    this: *mut c_void,
    num_views: u32,
    rtvs: *const *mut c_void,
    dsv: *mut c_void,
    uav_start: u32,
    num_uavs: u32,
    uavs: *const *mut c_void,
    uav_counts: *const u32,
) {
    OM_UAV_HOOK_CALLS.fetch_add(1, Ordering::Relaxed);
    let orig = OM_UAV_ORIGINALS.lookup(this, &OM_UAV_ORIGINAL);
    if orig == 0 {
        return;
    }
    let call: OmSetRenderTargetsAndUavsFn = std::mem::transmute(orig);
    handle_om_transition(this, num_views, rtvs, dsv);
    call(
        this, num_views, rtvs, dsv, uav_start, num_uavs, uavs, uav_counts,
    );
}

unsafe extern "system" fn hk_rs_set_viewports(
    this: *mut c_void,
    num_viewports: u32,
    viewports: *const D3D11_VIEWPORT,
) {
    VP_HOOK_CALLS.fetch_add(1, Ordering::Relaxed);
    let orig = RS_VP_ORIGINALS.lookup(this, &RS_VP_ORIGINAL);
    if orig == 0 {
        return;
    }
    let call: RsSetViewportsFn = std::mem::transmute(orig);
    if !IN_HOOK.load(Ordering::Acquire) && num_viewports >= 1 && !viewports.is_null() {
        let vp = *viewports;
        if vp.Width >= 256.0
            && vp.Height >= 256.0
            && vp.MaxDepth > vp.MinDepth
            && vp.MinDepth >= 0.0
            && vp.MaxDepth <= 1.0
        {
            if let Some(mut tracker) = TRACKER.try_lock() {
                if tracker.scene_dsv_bound {
                    tracker.vp_min = vp.MinDepth;
                    tracker.vp_max = vp.MaxDepth;
                    tracker.vp_w = vp.Width;
                    tracker.vp_h = vp.Height;
                }
            }
        }
    }
    call(this, num_viewports, viewports);
}

#[cfg(test)]
mod context_tests {
    use super::*;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0};

    static GPU_TEST: Mutex<()> = Mutex::new(());

    #[test]
    fn stable_targets_draw_snow_once_and_require_depth() {
        let _guard = GPU_TEST.lock();
        unsafe {
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .unwrap();
            let (device, context) = (device.unwrap(), context.unwrap());
            let texture = |format, flags| {
                let mut tex = None;
                device
                    .CreateTexture2D(
                        &D3D11_TEXTURE2D_DESC {
                            Width: 64,
                            Height: 64,
                            MipLevels: 1,
                            ArraySize: 1,
                            Format: format,
                            SampleDesc: DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            BindFlags: flags,
                            ..Default::default()
                        },
                        None,
                        Some(&mut tex),
                    )
                    .unwrap();
                tex.unwrap()
            };
            let color = texture(
                DXGI_FORMAT_R8G8B8A8_UNORM,
                D3D11_BIND_RENDER_TARGET.0 as u32,
            );
            let depth = texture(DXGI_FORMAT_D32_FLOAT, D3D11_BIND_DEPTH_STENCIL.0 as u32);
            let (mut rtv, mut dsv) = (None, None);
            device
                .CreateRenderTargetView(&color, None, Some(&mut rtv))
                .unwrap();
            device
                .CreateDepthStencilView(&depth, None, Some(&mut dsv))
                .unwrap();
            let (rtv, dsv) = (rtv.unwrap(), dsv.unwrap());
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: 64.0,
                Height: 64.0,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            let matrix = [
                1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 0., 7., 0., 0., 0., 10.,
            ];
            let sync = |on| sync_frame(on, 64, 64, matrix, [0., 0., 10.], [255; 4], 0., 1024., 0.);
            sync(true);
            let vertex = |x, y| SnowVertex {
                pos: [x, y, 0.],
                nrm: [0, 0, 127, 0],
                dat: [255, 128, 0, 0],
            };
            push_tile(SnowTileMesh {
                key: 1,
                vertices: vec![vertex(-9., -9.), vertex(0., 9.), vertex(9., -9.)],
                indices: vec![0, 1, 2],
                bounds_min: [-9., -9., 0.],
                bounds_max: [9., 9., 0.],
            });
            let before = SCENE_PASSES.load(Ordering::Relaxed);
            context.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None::<&ID3D11DepthStencilView>);
            finish_frame(&context, &rtv);
            assert_eq!(SCENE_PASSES.load(Ordering::Relaxed), before);
            context.OMSetRenderTargets(Some(&[Some(rtv.clone())]), Some(&dsv));
            context.ClearRenderTargetView(&rtv, &[0.0; 4]);
            context.ClearDepthStencilView(&dsv, D3D11_CLEAR_DEPTH.0 as u32, 0.0, 0);
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            color.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut staging = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .unwrap();
            let staging = staging.unwrap();
            let center_rgb = || {
                context.CopyResource(&staging, &color);
                let mut data = D3D11_MAPPED_SUBRESOURCE::default();
                context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut data))
                    .unwrap();
                let offset = 32 * data.RowPitch as usize + 32 * 4;
                let rgb = data.pData.cast::<u8>().add(offset).cast::<[u8; 3]>().read();
                context.Unmap(&staging, 0);
                rgb
            };
            finish_frame(&context, &rtv);
            finish_frame(&context, &rtv);
            assert_eq!(SCENE_PASSES.load(Ordering::Relaxed), before + 1);
            assert_eq!(LAST_DRAWN_TILES.load(Ordering::Relaxed), 1);
            assert_ne!(center_rgb(), [0; 3]);
            sync(false);
            sync(true);
            context.ClearRenderTargetView(&rtv, &[0.0; 4]);
            context.ClearDepthStencilView(&dsv, D3D11_CLEAR_DEPTH.0 as u32, 1.0, 0);
            finish_frame(&context, &rtv);
            assert_eq!(LAST_DRAWN_TILES.load(Ordering::Relaxed), 1);
            assert_eq!(center_rgb(), [0; 3]);
            shutdown();
        }
    }

    #[test]
    fn snow_hooks_follow_restored_d3d11_context_state() {
        let _guard = GPU_TEST.lock();
        unsafe {
            let mut device = None;
            let mut context = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .unwrap();
            let device = device.unwrap();
            let context = context.unwrap();
            let device1: ID3D11Device1 = device.cast().unwrap();
            let context1: ID3D11DeviceContext1 = context.cast().unwrap();
            let mut state = None;
            device1
                .CreateDeviceContextState(
                    0,
                    &[D3D_FEATURE_LEVEL_11_0],
                    D3D11_SDK_VERSION,
                    &ID3D11Device::IID,
                    None,
                    Some(&mut state),
                )
                .unwrap();
            let before = OM_HOOK_CALLS.load(Ordering::Relaxed);
            install_hook(&context);
            context.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
            let mut previous = None;
            context1.SwapDeviceContextState(state.as_ref().unwrap(), Some(&mut previous));
            install_hook(&context);
            context.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
            context1.SwapDeviceContextState(previous.as_ref().unwrap(), None);
            install_hook(&context);
            context.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
            let observed = OM_HOOK_CALLS.load(Ordering::Relaxed) - before;
            shutdown();
            assert!(
                observed >= 3,
                "OM calls bypassed snow after context-state restore: {observed}"
            );
        }
    }
}
