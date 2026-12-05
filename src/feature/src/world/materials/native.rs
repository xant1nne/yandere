// Config block: build 14201 only; no automatic installation or injection.
use parking_lot::Mutex;
use std::ffi::{c_char, CString};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;

use yandere_config::signatures::{
    AGGREGATE_GENERATE_PRIMITIVES_RVA, AGGREGATE_GENERATE_PRIMITIVES_SLOT_RVA,
    BASE_SCENE_GENERATE_PRIMITIVES_SLOT_RVA, GENERATE_PRIMITIVES_RVA, SIG_CREATE_MATERIAL,
};
use yandere_core::hooks::VTableHook;
use yandere_core::memory;
use yandere_core::modules::module_base;
use yandere_core::pattern::scan_module;
use yandere_core::state::GameState;

type GeneratePrimitivesFn = unsafe extern "system" fn(usize, usize, usize, usize);
type GetMaterialForModeFn = unsafe extern "system" fn(usize, usize) -> usize;
type GetMaterialNameFn = unsafe extern "system" fn(usize) -> *const c_char;
type CreateMaterialFn =
    unsafe extern "system" fn(usize, *mut usize, *const c_char, usize, i32, i32);

// Verified from scenesystem.dll build 14201 (`sub_18007D7C0` / `CMeshPrimitiveOutputBuffer::Next`):
const PRIM_BUF_FIXED_PTR: usize = 0x00;
const PRIM_BUF_FIXED_CAP: usize = 0x08;
const PRIM_BUF_FIXED_COUNT: usize = 0x0C;
const PRIM_BUF_OVERFLOW_COUNT: usize = 0x10;
const PRIM_BUF_OVERFLOW_PTR: usize = 0x18;
const PRIM_BUF_DUP_VEC_PTR: usize = 0x8E8;
const UTL_VEC_COUNT: usize = 0x00;
const UTL_VEC_DATA_PTR: usize = 0x08;

const PRIMITIVE_STRIDE: usize = 0x70;
const PRIMITIVE_SCENE_OBJECT: usize = 0x18;
const PRIMITIVE_MATERIAL: usize = 0x20;
const PRIMITIVE_MATERIAL_FOR_MODE: usize = 0x28;
const PRIMITIVE_COLOR: usize = 0x50;

const SCENE_VIEW_LAYER_PTR: usize = 0x10;
const SCENE_LAYER_MODE_OFFSET: usize = 0x30;
const MATERIAL_GET_FOR_MODE_VTABLE_OFFSET: usize = 0x30;
const SCENE_OWNER_HANDLE: usize = 0xC0;
const SCENE_FLAGS_OFFSET: usize = 0x78;
const ORIGINAL_MATERIAL_FLAG: u8 = 0x08;
const INVALID_HANDLE: u32 = u32::MAX;
const MAX_PRIM_RANGE: usize = 4096;
const MAX_BUFFER_COUNT: usize = 1 << 20;
use super::{Config, Material, MATERIAL_COUNT};
#[path = "chams.rs"]
mod chams;

const VMAT_PLASTIC: &str = include_str!("kv3/plastic.kv3");
const VMAT_FLAT: &str = include_str!("kv3/flat.kv3");
const VMAT_METALLIC: &str = include_str!("kv3/metallic.kv3");

struct MaterialBackend {
    _bindings: [usize; MATERIAL_COUNT],
    materials: [usize; MATERIAL_COUNT],
}

unsafe impl Send for MaterialBackend {}
unsafe impl Sync for MaterialBackend {}

#[derive(Clone, Copy, Default)]
struct BufferCounts {
    fixed: usize,
    overflow: usize,
    duplicate: usize,
}

struct SceneMaterialGuard {
    flags: *mut u8,
    original: u8,
}

impl SceneMaterialGuard {
    unsafe fn begin(scene: usize) -> Self {
        let flags = (scene + SCENE_FLAGS_OFFSET) as *mut u8;
        let original = std::ptr::read_unaligned(flags) & ORIGINAL_MATERIAL_FLAG;
        std::ptr::write_unaligned(
            flags,
            std::ptr::read_unaligned(flags) & !ORIGINAL_MATERIAL_FLAG,
        );
        Self { flags, original }
    }
}

impl Drop for SceneMaterialGuard {
    fn drop(&mut self) {
        unsafe {
            let current = std::ptr::read_unaligned(self.flags);
            std::ptr::write_unaligned(
                self.flags,
                (current & !ORIGINAL_MATERIAL_FLAG) | self.original,
            );
        }
    }
}

static HOOK: Mutex<Option<VTableHook>> = Mutex::new(None);
static AGG_HOOK: Mutex<Option<VTableHook>> = Mutex::new(None);
static CONTROL: Mutex<()> = Mutex::new(());
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static AGG_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static CONFIG: AtomicU64 = AtomicU64::new(0);
static BACKEND: OnceLock<Option<MaterialBackend>> = OnceLock::new();
static HITS: AtomicUsize = AtomicUsize::new(0);
static AGG_HITS: AtomicUsize = AtomicUsize::new(0);
static OVERRIDDEN: AtomicUsize = AtomicUsize::new(0);
static WORLD_SKIPPED: AtomicUsize = AtomicUsize::new(0);
const INIT_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
static LAST_INIT: Mutex<Option<std::time::Instant>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateError {
    UnsupportedBuild,
    SceneSystemMissing,
    SlotMismatch,
    SymbolsNotReady,
    RetryPending,
    MaterialCreationFailed,
    HookInstallFailed,
    UnsupportedMode(usize),
}

/// Called by the future host on its render/game thread, outside GeneratePrimitives.
/// Disabled configs only publish the off switch and never install hooks.
///
/// # Safety
/// Requires the project's initialized in-process Source 2 host, build 14201,
/// and engine module lifetimes covering every callback. Do not run beside the
/// production materials module. The DLL must remain resident until rendering
/// is quiescent after shutdown; this crate supplies no injector or unload worker.
pub unsafe fn update(config: Config) -> Result<(), UpdateError> {
    if (!config.enabled && !chams::active()) || !config.allow_writes {
        CONFIG.store(0, Ordering::Release);
        return Ok(());
    }
    if CONFIG.load(Ordering::Acquire) == config.pack() && HOOK.lock().is_some() {
        return Ok(());
    }
    let _control = CONTROL.lock();
    CONFIG.store(0, Ordering::Release);
    if yandere_core::modules::build_supported() != Some(true) {
        return Err(UpdateError::UnsupportedBuild);
    }
    let base = module_base("scenesystem.dll").ok_or(UpdateError::SceneSystemMissing)?;
    let base_slot = base + BASE_SCENE_GENERATE_PRIMITIVES_SLOT_RVA;
    let agg_slot = base + AGGREGATE_GENERATE_PRIMITIVES_SLOT_RVA;
    let expected = base + GENERATE_PRIMITIVES_RVA;
    let agg_expected = base + AGGREGATE_GENERATE_PRIMITIVES_RVA;
    let base_target = if HOOK.lock().is_some() {
        hk_generate_primitives as *const () as usize
    } else {
        expected
    };
    let agg_target = if AGG_HOOK.lock().is_some() {
        hk_aggregate_generate_primitives as *const () as usize
    } else {
        agg_expected
    };
    if memory::read_ptr(base_slot) != Some(base_target)
        || memory::read_ptr(agg_slot) != Some(agg_target)
    {
        return Err(UpdateError::SlotMismatch);
    }
    if config.enabled && BACKEND.get().is_none() {
        let now = std::time::Instant::now();
        let mut last = LAST_INIT.lock();
        if last.is_some_and(|time| now.duration_since(time) < INIT_RETRY_INTERVAL) {
            return Err(UpdateError::RetryPending);
        }
        *last = Some(now);
        // Missing startup modules/symbols do not poison the OnceLock.
        if !symbols_ready() {
            return Err(UpdateError::SymbolsNotReady);
        }
        // Native parse/create failure is terminal for this process. Retrying a
        // partially constructed engine resource without its destructor is unsafe.
        BACKEND.get_or_init(initialize_backend);
    }
    if config.enabled && BACKEND.get().and_then(Option::as_ref).is_none() {
        return Err(UpdateError::MaterialCreationFailed);
    }
    if HOOK.lock().is_none() {
        // Publish original before making the detour visible to other threads.
        ORIGINAL.store(expected, Ordering::Release);
        let hook =
            VTableHook::install_slot(base_slot, hk_generate_primitives as *const () as usize)
                .ok_or(UpdateError::HookInstallFailed)?;
        *HOOK.lock() = Some(hook);
    }
    if AGG_HOOK.lock().is_none() {
        AGG_ORIGINAL.store(agg_expected, Ordering::Release);
        let Some(hook) = VTableHook::install_slot(
            agg_slot,
            hk_aggregate_generate_primitives as *const () as usize,
        ) else {
            // Keep the first hook tracked so shutdown can retry restoration if needed.
            if let Some(hook) = HOOK.lock().as_ref() {
                hook.restore();
            }
            if memory::read_ptr(base_slot) == Some(expected) {
                HOOK.lock().take();
            }
            return Err(UpdateError::HookInstallFailed);
        };
        *AGG_HOOK.lock() = Some(hook);
    }
    CONFIG.store(config.pack(), Ordering::Release);
    Ok(())
}

/// Adapter for the existing menu/settings layout, without linking it into src.
/// # Safety
/// Same host/thread/lifetime requirements as update().
pub unsafe fn sync_settings(state: &GameState) -> Result<(), UpdateError> {
    let settings = state.settings();
    let ambience = &settings.visual.ambience;
    let material = match Material::try_from(ambience.world_material_type) {
        Ok(material) => material,
        Err(mode) if ambience.world_material && settings.misc.allow_writes => {
            CONFIG.store(0, Ordering::Release);
            chams::disable();
            return Err(UpdateError::UnsupportedMode(mode));
        }
        Err(_) => Material::Plastic,
    };
    let config = Config {
        enabled: ambience.world_material,
        allow_writes: settings.misc.allow_writes,
        material,
        color: ambience.world_material_color,
    };
    let chams_settings = settings.visual.chams.clone();
    drop(settings);
    chams::sync(state, chams_settings, config.allow_writes);
    update(config)
}

pub fn installed() -> bool {
    HOOK.lock().is_some() && AGG_HOOK.lock().is_some()
}

pub fn diag_summary() -> String {
    let (enabled, mode, color) = Config::unpack(CONFIG.load(Ordering::Acquire));
    format!("beta enabled={enabled} hooks={} ready={} mode={mode} rgba={:08X} base_hits={} aggregate_hits={} overridden={} world_skipped={} {}",
        installed(), BACKEND.get().is_some_and(Option::is_some), color,
        HITS.load(Ordering::Relaxed), AGG_HITS.load(Ordering::Relaxed), OVERRIDDEN.load(Ordering::Relaxed), WORLD_SKIPPED.load(Ordering::Relaxed), chams::diagnostics())
}

/// # Safety
/// Stop host update calls first. Engine modules must still be mapped. Before
/// unloading the host, the caller must quiesce rendering/in-flight callbacks.
pub unsafe fn shutdown() -> Result<(), UpdateError> {
    let _control = CONTROL.lock();
    CONFIG.store(0, Ordering::Release);
    chams::disable();
    let base = match module_base("scenesystem.dll") {
        Some(base) => base,
        None if HOOK.lock().is_none() && AGG_HOOK.lock().is_none() => return Ok(()),
        None => return Err(UpdateError::SceneSystemMissing),
    };
    for (storage, rva) in [
        (&HOOK, BASE_SCENE_GENERATE_PRIMITIVES_SLOT_RVA),
        (&AGG_HOOK, AGGREGATE_GENERATE_PRIMITIVES_SLOT_RVA),
    ] {
        let mut guard = storage.lock();
        if let Some(hook) = guard.as_ref() {
            let slot = base + rva;
            if memory::read_ptr(slot) != Some(hook.detour()) {
                return Err(UpdateError::SlotMismatch);
            }
            hook.restore();
            if memory::read_ptr(slot) != Some(hook.original()) {
                return Err(UpdateError::HookInstallFailed);
            }
            *guard = None;
        }
    }
    // Original addresses and native resources stay alive for in-flight callbacks.
    Ok(())
}

fn symbols_ready() -> bool {
    (unsafe { super::kv3::Api::resolve().is_ok() })
        && scan_module("materialsystem2.dll", SIG_CREATE_MATERIAL).is_some()
}

unsafe extern "system" fn hk_aggregate_generate_primitives(
    this: usize,
    scene_object: usize,
    scene_view: usize,
    prim_buf: usize,
) {
    let original = AGG_ORIGINAL.load(Ordering::Relaxed);
    if original == 0 {
        return;
    }
    let call: GeneratePrimitivesFn = std::mem::transmute(original);
    let (enabled, selected_mode, tint) = Config::unpack(CONFIG.load(Ordering::Acquire));
    if !enabled {
        call(this, scene_object, scene_view, prim_buf);
        return;
    }
    AGG_HITS.fetch_add(1, Ordering::Relaxed);
    if !memory::is_plausible_ptr(scene_object) || !memory::is_plausible_ptr(prim_buf) {
        call(this, scene_object, scene_view, prim_buf);
        return;
    }
    let Some(backend) = BACKEND.get().and_then(Option::as_ref) else {
        call(this, scene_object, scene_view, prim_buf);
        return;
    };
    let material = backend.materials[selected_mode.min(MATERIAL_COUNT - 1)];
    if !memory::is_plausible_ptr(material) {
        call(this, scene_object, scene_view, prim_buf);
        return;
    }
    let before = read_buffer_counts(prim_buf);
    let scene_material = SceneMaterialGuard::begin(scene_object);
    call(this, scene_object, scene_view, prim_buf);
    drop(scene_material);
    let Some(before) = before else {
        return;
    };
    let mode_material = resolve_material_for_mode(material, scene_view);
    if mode_material == 0 {
        return;
    }
    let patched = patch_new_primitives_filtered(
        prim_buf,
        before,
        scene_object,
        material,
        mode_material,
        tint,
        true,
    );
    if patched > 0 {
        OVERRIDDEN.fetch_add(patched, Ordering::Relaxed);
    }
}

unsafe extern "system" fn hk_generate_primitives(
    this: usize,
    scene_object: usize,
    scene_view: usize,
    prim_buf: usize,
) {
    let original = ORIGINAL.load(Ordering::Relaxed);
    if original == 0 {
        return;
    }
    let call: GeneratePrimitivesFn = std::mem::transmute(original);
    if chams::generate(call, this, scene_object, scene_view, prim_buf) {
        return;
    }
    let (enabled, selected_mode, tint) = Config::unpack(CONFIG.load(Ordering::Acquire));
    if !enabled {
        call(this, scene_object, scene_view, prim_buf);
        return;
    }
    HITS.fetch_add(1, Ordering::Relaxed);
    if !memory::is_plausible_ptr(scene_object)
        || !memory::is_plausible_ptr(prim_buf)
        || !is_world_scene_object(scene_object)
    {
        call(this, scene_object, scene_view, prim_buf);
        return;
    }
    let Some(backend) = BACKEND.get().and_then(Option::as_ref) else {
        call(this, scene_object, scene_view, prim_buf);
        return;
    };
    let material = backend.materials[selected_mode.min(MATERIAL_COUNT - 1)];
    if !memory::is_plausible_ptr(material) {
        call(this, scene_object, scene_view, prim_buf);
        return;
    }
    let before = read_buffer_counts(prim_buf);
    let scene_material = SceneMaterialGuard::begin(scene_object);
    call(this, scene_object, scene_view, prim_buf);
    drop(scene_material);
    let Some(before) = before else {
        return;
    };
    let mode_material = resolve_material_for_mode(material, scene_view);
    if mode_material == 0 {
        return;
    }
    let patched = patch_new_primitives_filtered(
        prim_buf,
        before,
        scene_object,
        material,
        mode_material,
        tint,
        true,
    );
    if patched > 0 {
        OVERRIDDEN.fetch_add(patched, Ordering::Relaxed);
    }
}

// These helpers run exclusively inside the engine callback. Every address must
// belong to its live frame-owned output/material/view; this is not a general
// reader for untrusted addresses. VirtualQuery here scales with scene draws.
unsafe fn read_engine<T: Copy>(address: usize) -> Option<T> {
    let last = address.checked_add(std::mem::size_of::<T>().checked_sub(1)?)?;
    if !memory::is_plausible_ptr(address) || !memory::is_plausible_ptr(last) {
        return None;
    }
    Some(std::ptr::read_unaligned(address as *const T))
}

unsafe fn read_engine_ptr(address: usize) -> Option<usize> {
    let pointer = read_engine::<usize>(address)?;
    memory::is_plausible_ptr(pointer).then_some(pointer)
}

unsafe fn read_buffer_counts(prim_buf: usize) -> Option<BufferCounts> {
    prim_buf.checked_add(PRIM_BUF_DUP_VEC_PTR + std::mem::size_of::<usize>())?;
    if !memory::is_plausible_ptr(prim_buf) {
        return None;
    }
    let fixed = read_count(prim_buf + PRIM_BUF_FIXED_COUNT)?;
    let capacity = read_count(prim_buf + PRIM_BUF_FIXED_CAP)?;
    if fixed > capacity {
        return None;
    }
    let overflow = read_count(prim_buf + PRIM_BUF_OVERFLOW_COUNT)?;
    let dup_vec = read_engine::<usize>(prim_buf + PRIM_BUF_DUP_VEC_PTR)?;
    let duplicate = if dup_vec == 0 {
        0
    } else {
        read_count(dup_vec.checked_add(UTL_VEC_COUNT)?)?
    };
    Some(BufferCounts {
        fixed,
        overflow,
        duplicate,
    })
}

unsafe fn read_count(address: usize) -> Option<usize> {
    let count = read_engine::<i32>(address)?;
    (count >= 0 && count as usize <= MAX_BUFFER_COUNT).then_some(count as usize)
}

unsafe fn resolve_material_for_mode(material: usize, scene_view: usize) -> usize {
    let Some(scene_layer) = scene_view
        .checked_add(SCENE_VIEW_LAYER_PTR)
        .and_then(|address| read_engine_ptr(address))
    else {
        return 0;
    };
    let Some(mode) = scene_layer.checked_add(SCENE_LAYER_MODE_OFFSET) else {
        return 0;
    };
    if !memory::is_plausible_ptr(mode) {
        return 0;
    }
    let Some(vtable) = read_engine_ptr(material) else {
        return 0;
    };
    let Some(function) = vtable
        .checked_add(MATERIAL_GET_FOR_MODE_VTABLE_OFFSET)
        .and_then(|address| read_engine_ptr(address))
    else {
        return 0;
    };
    let get_for_mode: GetMaterialForModeFn = std::mem::transmute(function);
    let resolved = get_for_mode(material, mode);
    if memory::is_plausible_ptr(resolved) {
        resolved
    } else {
        0
    }
}
fn is_world_material_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("materials/") else {
        return false;
    };
    const EXCLUDED_PREFIXES: &[&str] = &[
        "models/",
        "characters/",
        "weapons/",
        "skybox/",
        "effects/",
        "particles/",
        "particle/",
        "decals/",
        "tools/",
        "water/",
    ];
    if EXCLUDED_PREFIXES.iter().any(|p| rest.starts_with(p)) {
        return false;
    }
    !name.contains("water")
        && !name.contains("glass")
        && !name.contains("cloud")
        && !name.contains("sky")
        && !name.contains("nodraw")
}

unsafe fn is_world_material_ptr(material: usize) -> bool {
    if !memory::is_plausible_ptr(material) {
        return false;
    }
    let Some(vtable) = read_engine_ptr(material) else {
        return false;
    };
    let Some(get_name_addr) = read_engine_ptr(vtable) else {
        return false;
    };
    let get_name: GetMaterialNameFn = std::mem::transmute(get_name_addr);
    let ptr = get_name(material) as usize;
    if !memory::is_plausible_ptr(ptr) {
        return false;
    }
    let Some(name) = memory::read_cstr_unchecked(ptr, 160) else {
        return false;
    };
    is_world_material_name(&name)
}

unsafe fn patch_new_primitives(
    prim_buf: usize,
    before: BufferCounts,
    scene_object: usize,
    material: usize,
    mode_material: usize,
    tint: u32,
) -> usize {
    patch_new_primitives_filtered(
        prim_buf,
        before,
        scene_object,
        material,
        mode_material,
        tint,
        false,
    )
}

unsafe fn patch_new_primitives_filtered(
    prim_buf: usize,
    before: BufferCounts,
    scene_object: usize,
    material: usize,
    mode_material: usize,
    tint: u32,
    filter_world: bool,
) -> usize {
    let Some(after) = read_buffer_counts(prim_buf) else {
        return 0;
    };
    // A reset/reused output buffer cannot be interpreted as an append.
    if after.fixed < before.fixed
        || after.overflow < before.overflow
        || after.duplicate < before.duplicate
    {
        return 0;
    }
    let Some(fixed_ptr) = read_engine::<usize>(prim_buf + PRIM_BUF_FIXED_PTR) else {
        return 0;
    };
    let Some(overflow_ptr) = read_engine::<usize>(prim_buf + PRIM_BUF_OVERFLOW_PTR) else {
        return 0;
    };
    let mut patched = patch_primitive_slice(
        fixed_ptr,
        before.fixed,
        after.fixed,
        scene_object,
        material,
        mode_material,
        tint,
        filter_world,
    );
    patched += patch_primitive_slice(
        overflow_ptr,
        before.overflow,
        after.overflow,
        scene_object,
        material,
        mode_material,
        tint,
        filter_world,
    );
    if after.duplicate > before.duplicate {
        if let Some(dup_ptr) = read_engine::<usize>(prim_buf + PRIM_BUF_DUP_VEC_PTR)
            .and_then(|vector| vector.checked_add(UTL_VEC_DATA_PTR))
            .and_then(|address| read_engine::<usize>(address))
        {
            patched += patch_primitive_slice(
                dup_ptr,
                before.duplicate,
                after.duplicate,
                scene_object,
                material,
                mode_material,
                tint,
                filter_world,
            );
        }
    }
    patched
}
unsafe fn patch_primitive_slice(
    base_ptr: usize,
    start: usize,
    end: usize,
    scene_object: usize,
    material: usize,
    mode_material: usize,
    tint: u32,
    filter_world: bool,
) -> usize {
    if !memory::is_plausible_ptr(base_ptr)
        || end <= start
        || end > MAX_BUFFER_COUNT
        || end - start > MAX_PRIM_RANGE
    {
        return 0;
    }
    let count = end - start;
    let Some(begin) = start
        .checked_mul(PRIMITIVE_STRIDE)
        .and_then(|offset| base_ptr.checked_add(offset))
    else {
        return 0;
    };
    let Some(bytes) = count.checked_mul(PRIMITIVE_STRIDE) else {
        return 0;
    };
    if begin
        .checked_add(bytes)
        .is_none_or(|end| !memory::is_plausible_ptr(end))
    {
        return 0;
    }
    let mut patched = 0usize;
    for index in start..(start + count) {
        let entry = base_ptr + index * PRIMITIVE_STRIDE;
        let entry_scene =
            std::ptr::read_unaligned((entry + PRIMITIVE_SCENE_OBJECT) as *const usize);
        if entry_scene != scene_object {
            continue;
        }
        if filter_world {
            let orig_mat = std::ptr::read_unaligned((entry + PRIMITIVE_MATERIAL) as *const usize);
            if !is_world_material_ptr(orig_mat) {
                WORLD_SKIPPED.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        }
        std::ptr::write_unaligned((entry + PRIMITIVE_MATERIAL) as *mut usize, material);
        std::ptr::write_unaligned(
            (entry + PRIMITIVE_MATERIAL_FOR_MODE) as *mut usize,
            mode_material,
        );
        let original_color = std::ptr::read_unaligned((entry + PRIMITIVE_COLOR) as *const u32);
        std::ptr::write_unaligned(
            (entry + PRIMITIVE_COLOR) as *mut u32,
            (original_color & 0xFF00_0000) | (tint & 0x00FF_FFFF),
        );
        patched += 1;
    }
    patched
}

unsafe fn is_world_scene_object(scene_object: usize) -> bool {
    let Some(address) = scene_object.checked_add(SCENE_OWNER_HANDLE) else {
        return false;
    };
    let Some(owner) = read_engine::<u32>(address) else {
        return false;
    };
    owner == INVALID_HANDLE || owner & 0x7FFF == 0x7FFF
}

fn initialize_backend() -> Option<MaterialBackend> {
    unsafe {
        let create_material: CreateMaterialFn =
            std::mem::transmute(scan_module("materialsystem2.dll", SIG_CREATE_MATERIAL)?);
        let kv3 = super::kv3::Api::resolve().ok()?;
        let specs = [
            ("materials/dev/leek_beta_world_flat.vmat", VMAT_FLAT),
            ("materials/dev/leek_beta_world_plastic.vmat", VMAT_PLASTIC),
            ("materials/dev/leek_beta_world_metal.vmat", VMAT_METALLIC),
        ];
        let mut bindings = [0usize; MATERIAL_COUNT];
        let mut materials = [0usize; MATERIAL_COUNT];
        for (index, (name, body)) in specs.iter().enumerate() {
            let (binding, material) = create_one_material(name, body, kv3, create_material)?;
            bindings[index] = binding;
            materials[index] = material;
        }
        Some(MaterialBackend {
            _bindings: bindings,
            materials,
        })
    }
}

unsafe fn create_one_material(
    name: &str,
    source: &str,
    kv3: super::kv3::Api,
    create_material: CreateMaterialFn,
) -> Option<(usize, usize)> {
    let source = CString::new(source).ok()?;
    let mut tree = kv3.parse(&source).ok()?;
    // The engine may retain resource names. Only three names are allocated;
    // KeyValues3 and all its child data are destroyed after synchronous creation.
    let name = CString::new(name).ok()?.into_raw();
    let mut binding = 0usize;
    create_material(0, &mut binding, name, tree.address(), 0, 1);
    drop(tree);
    let material = memory::read_ptr(binding)?;
    Some((binding, material))
}
#[cfg(test)]
mod tests {
    use super::*;
    static TEST_CONTROL: Mutex<()> = Mutex::new(());
    static ORIGINAL_CALLS: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn original_material_scene_bit_is_cleared_only_during_generation() {
        let mut scene = [0u8; 0xd0];
        scene[SCENE_FLAGS_OFFSET] = 0x29;
        unsafe {
            let material_guard = SceneMaterialGuard::begin(scene.as_mut_ptr() as usize);
            assert_eq!(scene[SCENE_FLAGS_OFFSET], 0x21);
            scene[SCENE_FLAGS_OFFSET] |= 0x40;
            drop(material_guard);
            assert_eq!(scene[SCENE_FLAGS_OFFSET], 0x69);
        }
    }

    #[test]
    fn global_buffer_counts_above_4096_allow_small_appends() {
        let mut output = [0u8; 0x900];
        let start = MAX_PRIM_RANGE + 128;
        let end = start + 1;
        let mut primitives = vec![0u8; PRIMITIVE_STRIDE * end];
        unsafe {
            let buffer = output.as_mut_ptr() as usize;
            let data = primitives.as_mut_ptr() as usize;
            std::ptr::write_unaligned((buffer + PRIM_BUF_FIXED_PTR) as *mut usize, data);
            std::ptr::write_unaligned(
                (buffer + PRIM_BUF_FIXED_CAP) as *mut i32,
                (end + 1024) as i32,
            );
            std::ptr::write_unaligned((buffer + PRIM_BUF_FIXED_COUNT) as *mut i32, start as i32);
            let before = read_buffer_counts(buffer).expect("global capacity may exceed 4096");
            let appended = data + start * PRIMITIVE_STRIDE;
            std::ptr::write_unaligned((appended + PRIMITIVE_SCENE_OBJECT) as *mut usize, 123);
            std::ptr::write_unaligned((buffer + PRIM_BUF_FIXED_COUNT) as *mut i32, end as i32);
            assert_eq!(
                patch_new_primitives(buffer, before, 123, 456, 789, 0xff12_3456),
                1
            );
            assert_eq!(
                std::ptr::read_unaligned((appended + PRIMITIVE_MATERIAL) as *const usize),
                456
            );
            assert!(primitives[..start * PRIMITIVE_STRIDE]
                .iter()
                .all(|&byte| byte == 0));
        }
    }

    unsafe extern "system" fn fake_world_material_name(_: usize) -> *const c_char {
        b"materials/de_mirage/brick_wall.vmat\0".as_ptr() as *const c_char
    }

    fn fake_world_material() -> usize {
        static FAKE_WORLD_MAT: OnceLock<usize> = OnceLock::new();
        *FAKE_WORLD_MAT.get_or_init(|| {
            let vt = Box::leak(Box::new([fake_world_material_name as *const () as usize])).as_ptr()
                as usize;
            Box::leak(Box::new([vt])).as_ptr() as usize
        })
    }

    unsafe extern "system" fn fake_generate(_: usize, scene: usize, _: usize, output: usize) {
        let fake_mat = fake_world_material();
        ORIGINAL_CALLS.fetch_add(1, Ordering::Relaxed);
        let data = std::ptr::read_unaligned((output + PRIM_BUF_FIXED_PTR) as *const usize);
        let count = std::ptr::read_unaligned((output + PRIM_BUF_FIXED_COUNT) as *const i32);
        let entry = data + count as usize * PRIMITIVE_STRIDE;
        std::ptr::write_unaligned((entry + PRIMITIVE_SCENE_OBJECT) as *mut usize, scene);
        std::ptr::write_unaligned((entry + PRIMITIVE_MATERIAL) as *mut usize, fake_mat);
        std::ptr::write_unaligned((entry + PRIMITIVE_COLOR) as *mut u32, 0x7f00_0000);
        std::ptr::write_unaligned((output + PRIM_BUF_FIXED_COUNT) as *mut i32, count + 1);
    }

    unsafe extern "system" fn fake_material_mode(material: usize, _: usize) -> usize {
        material + std::mem::size_of::<usize>()
    }

    #[test]
    fn complete_callbacks_call_original_once_and_switch_all_three_materials() {
        let _serial = TEST_CONTROL.lock();
        let mut vtable = Box::new([0usize; 7]);
        vtable[MATERIAL_GET_FOR_MODE_VTABLE_OFFSET / 8] = fake_material_mode as *const () as usize;
        let table_address = Box::leak(vtable).as_ptr() as usize;
        let materials =
            std::array::from_fn(|_| Box::leak(Box::new([table_address, 0usize])).as_ptr() as usize);
        // The test backend lives only in this unit-test process. No module,
        // material resource or engine vtable is loaded or patched by this test.
        assert!(BACKEND
            .set(Some(MaterialBackend {
                _bindings: [0; MATERIAL_COUNT],
                materials
            }))
            .is_ok());
        ORIGINAL.store(fake_generate as *const () as usize, Ordering::Release);
        AGG_ORIGINAL.store(fake_generate as *const () as usize, Ordering::Release);
        ORIGINAL_CALLS.store(0, Ordering::Relaxed);
        for callback in [
            hk_generate_primitives as GeneratePrimitivesFn,
            hk_aggregate_generate_primitives,
        ] {
            for selected in [
                None,
                Some(Material::Plastic),
                Some(Material::Flat),
                Some(Material::Metallic),
            ] {
                let mut output = [0u8; 0x900];
                let mut primitives = [0u8; PRIMITIVE_STRIDE * 2];
                let mut scene = [0u8; 0xd0];
                let layer = [0u8; 0x40];
                let mut view = [0u8; 0x20];
                unsafe {
                    let buffer = output.as_mut_ptr() as usize;
                    let data = primitives.as_mut_ptr() as usize;
                    let object = scene.as_mut_ptr() as usize;
                    let view_address = view.as_mut_ptr() as usize;
                    std::ptr::write_unaligned((buffer + PRIM_BUF_FIXED_PTR) as *mut usize, data);
                    std::ptr::write_unaligned((buffer + PRIM_BUF_FIXED_CAP) as *mut i32, 2);
                    std::ptr::write_unaligned((buffer + PRIM_BUF_FIXED_COUNT) as *mut i32, 1);
                    std::ptr::write_unaligned(
                        (data + PRIMITIVE_SCENE_OBJECT) as *mut usize,
                        object,
                    );
                    std::ptr::write_unaligned((data + PRIMITIVE_MATERIAL) as *mut usize, 0x5678);
                    std::ptr::write_unaligned(
                        (object + SCENE_OWNER_HANDLE) as *mut u32,
                        INVALID_HANDLE,
                    );
                    std::ptr::write_unaligned(
                        (view_address + SCENE_VIEW_LAYER_PTR) as *mut usize,
                        layer.as_ptr() as usize,
                    );
                    CONFIG.store(
                        Config {
                            enabled: selected.is_some(),
                            allow_writes: true,
                            material: selected.unwrap_or_default(),
                            color: [12, 34, 56, 255],
                        }
                        .pack(),
                        Ordering::Release,
                    );
                    let before_calls = ORIGINAL_CALLS.load(Ordering::Relaxed);
                    callback(0, object, view_address, buffer);
                    assert_eq!(ORIGINAL_CALLS.load(Ordering::Relaxed), before_calls + 1);
                    assert_eq!(
                        std::ptr::read_unaligned((data + PRIMITIVE_MATERIAL) as *const usize),
                        0x5678
                    );
                    let appended = data + PRIMITIVE_STRIDE;
                    let expected = selected
                        .map(|mode| materials[mode as usize])
                        .unwrap_or_else(fake_world_material);
                    assert_eq!(
                        std::ptr::read_unaligned((appended + PRIMITIVE_MATERIAL) as *const usize),
                        expected
                    );
                    if selected.is_some() {
                        assert_eq!(
                            std::ptr::read_unaligned(
                                (appended + PRIMITIVE_MATERIAL_FOR_MODE) as *const usize
                            ),
                            expected + 8
                        );
                        assert_eq!(
                            std::ptr::read_unaligned((appended + PRIMITIVE_COLOR) as *const u32),
                            0x7f38_220c
                        );
                    } else {
                        assert_eq!(
                            std::ptr::read_unaligned((appended + PRIMITIVE_COLOR) as *const u32),
                            0x7f00_0000
                        );
                    }
                }
            }
        }
        CONFIG.store(0, Ordering::Release);
    }

    #[test]
    fn disabled_update_does_not_need_game_modules_or_install_hooks() {
        let _serial = TEST_CONTROL.lock();
        unsafe {
            assert_eq!(update(Config::default()), Ok(()));
        }
        assert!(!installed());
    }

    #[test]
    fn invalid_ranges_are_rejected_before_pointer_arithmetic_or_writes() {
        unsafe {
            assert!(read_buffer_counts(0).is_none());
            assert!(read_buffer_counts(usize::MAX).is_none());
            assert!(!is_world_scene_object(usize::MAX));
            assert_eq!(
                patch_primitive_slice(0x10000, usize::MAX, usize::MAX, 1, 2, 3, 4, false),
                0
            );
            assert_eq!(
                patch_primitive_slice(usize::MAX, 0, 1, 1, 2, 3, 4, false),
                0
            );
            assert_eq!(
                patch_primitive_slice(0x10000, 0, MAX_PRIM_RANGE + 1, 1, 2, 3, 4, false),
                0
            );
            assert_eq!(resolve_material_for_mode(0, 0), 0);
        }
    }

    #[test]
    fn corrupt_counts_and_reset_buffers_do_not_modify_geometry() {
        let mut output = [0u8; 0x900];
        let mut primitive = [0u8; PRIMITIVE_STRIDE];
        unsafe {
            let buffer = output.as_mut_ptr() as usize;
            let entry = primitive.as_mut_ptr() as usize;
            std::ptr::write_unaligned((buffer + PRIM_BUF_FIXED_PTR) as *mut usize, entry);
            std::ptr::write_unaligned((buffer + PRIM_BUF_FIXED_CAP) as *mut i32, 1);
            std::ptr::write_unaligned((buffer + PRIM_BUF_FIXED_COUNT) as *mut i32, -1);
            assert!(read_buffer_counts(buffer).is_none());
            std::ptr::write_unaligned((buffer + PRIM_BUF_FIXED_COUNT) as *mut i32, 2);
            assert!(read_buffer_counts(buffer).is_none());
            std::ptr::write_unaligned((buffer + PRIM_BUF_FIXED_COUNT) as *mut i32, 0);
            let before = BufferCounts {
                fixed: 1,
                ..BufferCounts::default()
            };
            assert_eq!(patch_new_primitives(buffer, before, 1, 2, 3, 4), 0);
            assert_eq!(primitive, [0; PRIMITIVE_STRIDE]);
        }
    }

    #[test]
    fn rgb_change_preserves_primitive_alpha_for_all_material_slots() {
        for material in 0..MATERIAL_COUNT {
            let mut primitive = [0u8; PRIMITIVE_STRIDE];
            unsafe {
                let entry = primitive.as_mut_ptr() as usize;
                std::ptr::write_unaligned((entry + PRIMITIVE_SCENE_OBJECT) as *mut usize, 123);
                std::ptr::write_unaligned((entry + PRIMITIVE_COLOR) as *mut u32, 0x7f00_0000);
                assert_eq!(
                    patch_primitive_slice(
                        entry,
                        0,
                        1,
                        123,
                        100 + material,
                        200 + material,
                        0xff56_3412,
                        false,
                    ),
                    1
                );
                assert_eq!(
                    std::ptr::read_unaligned((entry + PRIMITIVE_COLOR) as *const u32),
                    0x7f56_3412
                );
                assert_eq!(
                    std::ptr::read_unaligned((entry + PRIMITIVE_MATERIAL) as *const usize),
                    100 + material
                );
                assert_eq!(
                    std::ptr::read_unaligned((entry + PRIMITIVE_MATERIAL_FOR_MODE) as *const usize),
                    200 + material
                );
            }
        }
    }

    #[test]
    fn scene_owner_filter_keeps_entities_out_of_world_override() {
        let mut scene = [0u8; 0xD0];
        unsafe {
            std::ptr::write_unaligned(
                (scene.as_mut_ptr() as usize + SCENE_OWNER_HANDLE) as *mut u32,
                123,
            );
            assert!(!is_world_scene_object(scene.as_ptr() as usize));
            std::ptr::write_unaligned(
                (scene.as_mut_ptr() as usize + SCENE_OWNER_HANDLE) as *mut u32,
                INVALID_HANDLE,
            );
            assert!(is_world_scene_object(scene.as_ptr() as usize));
        }
    }

    #[test]
    fn primitive_buffer_patches_only_new_matching_primitives() {
        let mut prim_buf = [0u8; 0x900];
        let mut fixed = [0u8; PRIMITIVE_STRIDE * 3];
        let mut overflow = [0u8; PRIMITIVE_STRIDE * 2];
        let mut dup_vec = [0u8; 0x20];
        let mut dup_data = [0u8; PRIMITIVE_STRIDE * 2];
        let target_scene = 0x0000_7FF0_0000_1000usize;
        let other_scene = 0x0000_7FF0_0000_2000usize;
        let new_mat = 0x0000_7FF0_0000_3000usize;
        let new_mode_mat = 0x0000_7FF0_0000_4000usize;
        let new_tint = 0x0011_2233u32;

        unsafe {
            let buf = prim_buf.as_mut_ptr() as usize;
            std::ptr::write_unaligned(
                (buf + PRIM_BUF_FIXED_PTR) as *mut usize,
                fixed.as_mut_ptr() as usize,
            );
            std::ptr::write_unaligned((buf + PRIM_BUF_FIXED_CAP) as *mut i32, 3);
            std::ptr::write_unaligned((buf + PRIM_BUF_FIXED_COUNT) as *mut i32, 1);
            std::ptr::write_unaligned((buf + PRIM_BUF_OVERFLOW_COUNT) as *mut i32, 1);
            std::ptr::write_unaligned(
                (buf + PRIM_BUF_OVERFLOW_PTR) as *mut usize,
                overflow.as_mut_ptr() as usize,
            );
            std::ptr::write_unaligned(
                (buf + PRIM_BUF_DUP_VEC_PTR) as *mut usize,
                dup_vec.as_mut_ptr() as usize,
            );
            std::ptr::write_unaligned(
                (dup_vec.as_mut_ptr() as usize + UTL_VEC_COUNT) as *mut i32,
                0,
            );
            std::ptr::write_unaligned(
                (dup_vec.as_mut_ptr() as usize + UTL_VEC_DATA_PTR) as *mut usize,
                dup_data.as_mut_ptr() as usize,
            );

            // Pre-existing primitive 0 (must not be touched).
            let f0 = fixed.as_mut_ptr() as usize;
            std::ptr::write_unaligned((f0 + PRIMITIVE_SCENE_OBJECT) as *mut usize, target_scene);
            std::ptr::write_unaligned((f0 + PRIMITIVE_MATERIAL) as *mut usize, 0x1111);

            let before = read_buffer_counts(buf).unwrap();

            // Simulated GeneratePrimitives appends: fixed[1] (target), fixed[2] (other),
            // overflow[1] (target), dup[0] (target).
            let f1 = f0 + PRIMITIVE_STRIDE;
            std::ptr::write_unaligned((f1 + PRIMITIVE_SCENE_OBJECT) as *mut usize, target_scene);
            let f2 = f0 + PRIMITIVE_STRIDE * 2;
            std::ptr::write_unaligned((f2 + PRIMITIVE_SCENE_OBJECT) as *mut usize, other_scene);
            std::ptr::write_unaligned((buf + PRIM_BUF_FIXED_COUNT) as *mut i32, 3);

            let o1 = overflow.as_mut_ptr() as usize + PRIMITIVE_STRIDE;
            std::ptr::write_unaligned((o1 + PRIMITIVE_SCENE_OBJECT) as *mut usize, target_scene);
            std::ptr::write_unaligned((buf + PRIM_BUF_OVERFLOW_COUNT) as *mut i32, 2);

            let d0 = dup_data.as_mut_ptr() as usize;
            std::ptr::write_unaligned((d0 + PRIMITIVE_SCENE_OBJECT) as *mut usize, target_scene);
            std::ptr::write_unaligned(
                (dup_vec.as_mut_ptr() as usize + UTL_VEC_COUNT) as *mut i32,
                1,
            );

            let patched =
                patch_new_primitives(buf, before, target_scene, new_mat, new_mode_mat, new_tint);
            assert_eq!(patched, 3);
            assert_eq!(
                std::ptr::read_unaligned((f0 + PRIMITIVE_MATERIAL) as *const usize),
                0x1111
            );
            assert_eq!(
                std::ptr::read_unaligned((f1 + PRIMITIVE_MATERIAL) as *const usize),
                new_mat
            );
            assert_eq!(
                std::ptr::read_unaligned((f1 + PRIMITIVE_MATERIAL_FOR_MODE) as *const usize),
                new_mode_mat
            );
            assert_eq!(
                std::ptr::read_unaligned((f1 + PRIMITIVE_COLOR) as *const u32),
                new_tint
            );
            assert_eq!(
                std::ptr::read_unaligned((f2 + PRIMITIVE_MATERIAL) as *const usize),
                0
            );
            assert_eq!(
                std::ptr::read_unaligned((o1 + PRIMITIVE_MATERIAL) as *const usize),
                new_mat
            );
            assert_eq!(
                std::ptr::read_unaligned((d0 + PRIMITIVE_MATERIAL) as *const usize),
                new_mat
            );
        }
    }
}
