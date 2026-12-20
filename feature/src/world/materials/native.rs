// Config block: build 14201 only; no automatic installation or injection.
//
// World material ("Plastic"/"Metallic") follows the `subtick` world-theme design
// (material_clone.hpp + world_theme.cpp): every world material seen at the
// scene-object draw is cloned with the SAME shader as its source and only its
// metalness/roughness parameters overridden. The clone replaces the primitive
// material for the duration of the draw and the original is restored right
// after. Clone creation runs on the game thread (frame stage NET_UPDATE_END);
// the render-thread draw path only looks the clone up in a lock-free table.
use parking_lot::Mutex;
use std::ffi::{c_char, CString};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicU8, AtomicUsize, Ordering};

use yandere_config::signatures::SIG_CREATE_MATERIAL;
use yandere_core::memory;
use yandere_core::modules::{module_base, module_size};
use yandere_core::pattern::scan_module;
use yandere_core::state::GameState;

// Shared engine ABI/offset definitions. The GeneratePrimitives helpers below
// remain for the chams draw path (`chams::generate`), which is currently
// dormant, so they are annotated rather than removed.
#[allow(dead_code)]
type GeneratePrimitivesFn = unsafe extern "system" fn(usize, usize, usize, usize);
#[allow(dead_code)]
type GetMaterialForModeFn = unsafe extern "system" fn(usize, usize) -> usize;
type GetMaterialNameFn = unsafe extern "system" fn(usize) -> *const c_char;
type CreateMaterialFn =
    unsafe extern "system" fn(usize, *mut usize, *const c_char, usize, i32, i32);

// Verified from scenesystem.dll build 14201 (`sub_18007D7C0` / `CMeshPrimitiveOutputBuffer::Next`):
#[allow(dead_code)]
const PRIM_BUF_FIXED_PTR: usize = 0x00;
#[allow(dead_code)]
const PRIM_BUF_FIXED_CAP: usize = 0x08;
#[allow(dead_code)]
const PRIM_BUF_FIXED_COUNT: usize = 0x0C;
#[allow(dead_code)]
const PRIM_BUF_OVERFLOW_COUNT: usize = 0x10;
#[allow(dead_code)]
const PRIM_BUF_OVERFLOW_PTR: usize = 0x18;
#[allow(dead_code)]
const PRIM_BUF_DUP_VEC_PTR: usize = 0x8E8;
#[allow(dead_code)]
const UTL_VEC_COUNT: usize = 0x00;
#[allow(dead_code)]
const UTL_VEC_DATA_PTR: usize = 0x08;

const PRIMITIVE_STRIDE: usize = 0x70;
const PRIMITIVE_SCENE_OBJECT: usize = 0x18;
const PRIMITIVE_MATERIAL: usize = 0x20;
const PRIMITIVE_MATERIAL_FOR_MODE: usize = 0x28;
const PRIMITIVE_COLOR: usize = 0x50;

#[allow(dead_code)]
const SCENE_VIEW_LAYER_PTR: usize = 0x10;
#[allow(dead_code)]
const SCENE_LAYER_MODE_OFFSET: usize = 0x30;
#[allow(dead_code)]
const MATERIAL_GET_FOR_MODE_VTABLE_OFFSET: usize = 0x30;
const SCENE_OWNER_HANDLE: usize = 0xC0;
#[allow(dead_code)]
const SCENE_FLAGS_OFFSET: usize = 0x78;
#[allow(dead_code)]
const ORIGINAL_MATERIAL_FLAG: u8 = 0x08;
const INVALID_HANDLE: u32 = u32::MAX;
#[allow(dead_code)]
const MAX_PRIM_RANGE: usize = 4096;
#[allow(dead_code)]
const MAX_BUFFER_COUNT: usize = 1 << 20;

use super::{Config, Material};
#[path = "chams.rs"]
mod chams;

// ── world-material clone table (Command pipeline: layout) ─────────────

/// Material parameter table: count at `+0x18`, array pointer at `+0x20`, entry
/// stride 0x40, parameter name at `+0x28`, texture handle at `+0x10`.
const KV_COUNT: usize = 0x18;
const KV_ARRAY: usize = 0x20;
const KV_STRIDE: usize = 0x40;
const KV_NAME: usize = 0x28;
const KV_TEXTURE_HANDLE: usize = 0x10;

const KV3_HEADER: &str = "<!-- kv3 encoding:text:version{e21c7f3c-8a33-41c5-9977-a76d3a32aa0d} format:generic:version{7412167c-06e9-4698-aff2-e63eb59037e7} -->\n{\n";

const FAMILY_NONE: u8 = 0;
const FAMILY_ENV: u8 = 1;
const FAMILY_ENV_BLEND: u8 = 2;
const FAMILY_LMG: u8 = 3;
const FAMILY_COMPLEX: u8 = 4;
const FAMILY_VLG: u8 = 5;

const MODE_COUNT: usize = 2;
const MAX_BATCH: usize = 8192;
const MAX_BUILDS_PER_TICK: usize = 24;

const TABLE_BITS: usize = 14;
const TABLE_SIZE: usize = 1 << TABLE_BITS;
const TABLE_MASK: usize = TABLE_SIZE - 1;
const TABLE_LIMIT: usize = 12000;
const MAX_PROBE: usize = 64;

const SLOT_COUNT: usize = 4096;
const NONE: u16 = 0xFFFF;

const PENDING_SIZE: usize = 4096;

fn family_shader(family: u8) -> &'static str {
    match family {
        FAMILY_ENV => "csgo_environment.vfx",
        FAMILY_ENV_BLEND => "csgo_environment_blend.vfx",
        FAMILY_LMG => "csgo_lightmappedgeneric.vfx",
        FAMILY_COMPLEX => "csgo_complex.vfx",
        FAMILY_VLG => "csgo_vertexlitgeneric.vfx",
        _ => "",
    }
}

#[inline]
fn mix_pointer(pointer: usize) -> usize {
    let mut h = pointer as u64;
    h ^= h >> 33;
    h = h.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    h ^= h >> 33;
    h as usize
}

struct TableEntry {
    key: AtomicUsize,
    value: AtomicU16,
}

static TABLE: [TableEntry; TABLE_SIZE] = [const {
    TableEntry {
        key: AtomicUsize::new(0),
        value: AtomicU16::new(NONE),
    }
}; TABLE_SIZE];
static TABLE_USED: AtomicUsize = AtomicUsize::new(0);
static TABLE_FULL: AtomicBool = AtomicBool::new(false);

struct Slot {
    original: AtomicUsize,
    family: AtomicU8,
    failed: AtomicU8,
    clones: [AtomicUsize; MODE_COUNT],
    bindings: [AtomicUsize; MODE_COUNT],
}

static SLOTS: [Slot; SLOT_COUNT] = [const {
    Slot {
        original: AtomicUsize::new(0),
        family: AtomicU8::new(FAMILY_NONE),
        failed: AtomicU8::new(0),
        clones: [AtomicUsize::new(0), AtomicUsize::new(0)],
        bindings: [AtomicUsize::new(0), AtomicUsize::new(0)],
    }
}; SLOT_COUNT];
static SLOT_TAKEN: AtomicUsize = AtomicUsize::new(0);

static PENDING: [AtomicUsize; PENDING_SIZE] = [const { AtomicUsize::new(0) }; PENDING_SIZE];
static PENDING_DIRTY: AtomicBool = AtomicBool::new(false);

static ENABLED: AtomicBool = AtomicBool::new(false);
static CONFIG: AtomicU64 = AtomicU64::new(0);
static CREATED: AtomicUsize = AtomicUsize::new(0);
static FAILED: AtomicUsize = AtomicUsize::new(0);
static DRAW_PATCHED: AtomicUsize = AtomicUsize::new(0);

// Diagnostics: how many clones actually differ from their source. A clone with
// zero applied overrides is byte-identical to the original, so a world material
// that "does nothing" almost always means the override parameters do not exist
// on the shaders the map uses.
static BUILD_IDENTICAL: AtomicUsize = AtomicUsize::new(0);
static OVERRIDES_TOTAL: AtomicUsize = AtomicUsize::new(0);
static PARAM_FAIL: AtomicUsize = AtomicUsize::new(0);
static FAMILY_COUNTS: [AtomicUsize; 6] = [const { AtomicUsize::new(0) }; 6];

/// Saved primitive state for the current world draw. A plain lock (not a
/// thread-local) is used because a `#[thread_local]` static emits a static PE
/// TLS template, which the manual-mapping loader rejects. Scene draws are
/// single-threaded and this is only held briefly around the engine call.
static SAVED: Mutex<Vec<(usize, usize, usize, u32)>> = Mutex::new(Vec::new());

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

// ── shared engine helpers (also used by the chams draw path) ────────────────

#[allow(dead_code)]
#[derive(Clone, Copy, Default)]
struct BufferCounts {
    fixed: usize,
    overflow: usize,
    duplicate: usize,
}

#[allow(dead_code)]
struct SceneMaterialGuard {
    flags: *mut u8,
    original: u8,
}

impl SceneMaterialGuard {
    #[allow(dead_code)]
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

/// Called by the host on its game thread (frame stage NET_UPDATE_END).
/// Disabled configs only publish the off switch and never touch engine state.
///
/// # Safety
/// Requires the project's initialized in-process Source 2 host, build 14201,
/// and engine module lifetimes covering every callback. Do not run beside the
/// production materials module.
pub unsafe fn update(config: Config) -> Result<(), UpdateError> {
    if !config.enabled || !config.allow_writes {
        ENABLED.store(false, Ordering::Release);
        CONFIG.store(0, Ordering::Release);
        return Ok(());
    }
    if yandere_core::modules::build_supported() != Some(true) {
        return Err(UpdateError::UnsupportedBuild);
    }
    CONFIG.store(config.pack(), Ordering::Release);
    ENABLED.store(true, Ordering::Release);
    Ok(())
}

/// Adapter for the existing menu/settings layout, without linking it into src.
/// # Safety
/// Same host/thread/lifetime requirements as update().
pub unsafe fn sync_settings(state: &GameState) -> Result<(), UpdateError> {
    let Some(settings) = state.try_settings() else {
        return Ok(());
    };
    let ambience = &settings.visual.ambience;
    let material = Material::try_from(ambience.world_material_type).unwrap_or(Material::Plastic);
    let config = Config {
        enabled: ambience.world_material,
        allow_writes: settings.misc.allow_writes,
        material,
        color: ambience.world_material_color,
    };
    let chams_settings = settings.visual.chams.clone();
    let allow_writes = config.allow_writes;
    drop(settings);
    chams::sync(state, chams_settings, allow_writes);
    let result = update(config);
    chams::ensure_materials();
    if is_active() {
        // The game thread owns every material read and clone creation.
        process_game_thread();
    }
    result
}

pub fn installed() -> bool {
    is_active()
}

/// Render-thread gate: whether the world-material swap should run this frame.
pub fn is_active() -> bool {
    ENABLED.load(Ordering::Acquire)
}

pub fn diag_summary() -> String {
    let (enabled, mode, color) = Config::unpack(CONFIG.load(Ordering::Acquire));
    let identical = BUILD_IDENTICAL.swap(0, Ordering::Relaxed);
    let overrides = OVERRIDES_TOTAL.swap(0, Ordering::Relaxed);
    let param_fail = PARAM_FAIL.swap(0, Ordering::Relaxed);
    let fam = |index: usize| FAMILY_COUNTS[index].swap(0, Ordering::Relaxed);
    format!(
        "beta enabled={enabled} active={} mode={mode} rgba={:08X} slots={} created={} failed={} draw_patched={} table_full={} ident={identical} ovr={overrides} pfail={param_fail} fam=[env{} envb{} lmg{} cplx{} vlg{}] {}",
        is_active(),
        color,
        SLOT_TAKEN.load(Ordering::Relaxed),
        CREATED.load(Ordering::Relaxed),
        FAILED.load(Ordering::Relaxed),
        DRAW_PATCHED.load(Ordering::Relaxed),
        TABLE_FULL.load(Ordering::Relaxed),
        fam(1),
        fam(2),
        fam(3),
        fam(4),
        fam(5),
        chams::diagnostics()
    )
}

/// # Safety
/// Stop host update calls first. Engine modules must still be mapped. Before
/// unloading the host, the caller must quiesce rendering/in-flight callbacks.
pub unsafe fn shutdown() -> Result<(), UpdateError> {
    ENABLED.store(false, Ordering::Release);
    CONFIG.store(0, Ordering::Release);
    super::clear_scene_kinds();
    chams::shutdown();
    Ok(())
}

fn create_material_fn() -> Option<CreateMaterialFn> {
    let address = scan_module("materialsystem2.dll", SIG_CREATE_MATERIAL)?;
    Some(unsafe { std::mem::transmute::<usize, CreateMaterialFn>(address) })
}

fn symbols_ready() -> bool {
    (unsafe { super::kv3::Api::resolve().is_ok() }) && create_material_fn().is_some()
}

// ── world-material draw path (render thread) ────────────────────────────────

/// Registers and looks up one material, then swaps its clone into the batch and
/// returns the number of patched primitives. Pair with [`end_batch`].
///
/// # Safety
/// `batch` must be the engine scene-object primitive array for this draw.
pub unsafe fn begin_batch(batch: usize, count: usize) -> usize {
    if !is_active() || !yandere_core::mutation::is_allowed() || !memory::is_plausible_ptr(batch) {
        return 0;
    }
    if count == 0 || count > MAX_BATCH {
        return 0;
    }
    let (_, mode, color) = Config::unpack(CONFIG.load(Ordering::Acquire));
    let mode = mode.min(MODE_COUNT - 1);
    let rgb = color & 0x00FF_FFFF;
    let mut patched = 0usize;
    let mut stack = SAVED.lock();
    for index in 0..count {
        let entry = batch + index * PRIMITIVE_STRIDE;
        let Some(material) = read_engine::<usize>(entry + PRIMITIVE_MATERIAL) else {
            continue;
        };
        if material == 0 {
            continue;
        }
        let clone = clone_for(material, mode);
        if clone == 0 || !memory::is_plausible_ptr(clone) {
            continue;
        }
        let Some(scene) = read_engine::<usize>(entry + PRIMITIVE_SCENE_OBJECT) else {
            continue;
        };
        // Only world geometry: entity-owned meshes keep the engine material.
        if !is_world_scene_object(scene) {
            continue;
        }
        let original_mode =
            read_engine::<usize>(entry + PRIMITIVE_MATERIAL_FOR_MODE).unwrap_or(material);
        let original_color = read_engine::<u32>(entry + PRIMITIVE_COLOR).unwrap_or(0xFFFF_FFFF);
        stack.push((entry, material, original_mode, original_color));
        std::ptr::write_unaligned((entry + PRIMITIVE_MATERIAL) as *mut usize, clone);
        std::ptr::write_unaligned((entry + PRIMITIVE_MATERIAL_FOR_MODE) as *mut usize, clone);
        let alpha = (original_color >> 24) & 0xFF;
        std::ptr::write_unaligned((entry + PRIMITIVE_COLOR) as *mut u32, (alpha << 24) | rgb);
        patched += 1;
    }
    DRAW_PATCHED.fetch_add(patched, Ordering::Relaxed);
    patched
}

/// Restores the primitives patched by the matching [`begin_batch`].
///
/// # Safety
/// Must be called with the same `patched` value, before the batch is reused.
pub unsafe fn end_batch(patched: usize) {
    if patched == 0 {
        return;
    }
    let mut stack = SAVED.lock();
    for _ in 0..patched {
        let Some((entry, material, mode, color)) = stack.pop() else {
            break;
        };
        std::ptr::write_unaligned((entry + PRIMITIVE_MATERIAL) as *mut usize, material);
        std::ptr::write_unaligned((entry + PRIMITIVE_MATERIAL_FOR_MODE) as *mut usize, mode);
        std::ptr::write_unaligned((entry + PRIMITIVE_COLOR) as *mut u32, color);
    }
}

fn clone_for(material: usize, mode: usize) -> usize {
    let Some(index) = table_find(material) else {
        if !TABLE_FULL.load(Ordering::Relaxed) {
            enqueue(material);
        }
        return 0;
    };
    if index == NONE {
        return 0;
    }
    let index = index as usize;
    if index >= SLOT_TAKEN.load(Ordering::Acquire) {
        return 0;
    }
    let slot = &SLOTS[index];
    if slot.original.load(Ordering::Acquire) != material {
        return 0;
    }
    slot.clones[mode & (MODE_COUNT - 1)].load(Ordering::Acquire)
}

fn enqueue(material: usize) {
    let index = mix_pointer(material) & (PENDING_SIZE - 1);
    PENDING[index].store(material, Ordering::Relaxed);
    PENDING_DIRTY.store(true, Ordering::Release);
}

fn table_find(key: usize) -> Option<u16> {
    let mut index = mix_pointer(key) & TABLE_MASK;
    for _ in 0..MAX_PROBE {
        let entry = &TABLE[index];
        let stored = entry.key.load(Ordering::Acquire);
        if stored == key {
            return Some(entry.value.load(Ordering::Relaxed));
        }
        if stored == 0 {
            return None;
        }
        index = (index + 1) & TABLE_MASK;
    }
    None
}

fn table_insert(key: usize, value: u16) -> bool {
    if TABLE_USED.load(Ordering::Relaxed) >= TABLE_LIMIT {
        TABLE_FULL.store(true, Ordering::Relaxed);
        return false;
    }
    let mut index = mix_pointer(key) & TABLE_MASK;
    for _ in 0..MAX_PROBE {
        let entry = &TABLE[index];
        let stored = entry.key.load(Ordering::Relaxed);
        if stored == key {
            return true;
        }
        if stored == 0 {
            entry.value.store(value, Ordering::Relaxed);
            entry.key.store(key, Ordering::Release);
            TABLE_USED.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        index = (index + 1) & TABLE_MASK;
    }
    false
}

// ── world-material clone creation (game thread) ─────────────────────────────

unsafe fn process_game_thread() {
    if !is_active() {
        return;
    }
    if PENDING_DIRTY.swap(false, Ordering::Acquire) {
        for entry in PENDING.iter() {
            let material = entry.swap(0, Ordering::Relaxed);
            if material != 0 {
                register(material);
            }
        }
    }
    let (_, mode, _) = Config::unpack(CONFIG.load(Ordering::Acquire));
    let mode = mode.min(MODE_COUNT - 1);
    let metallic = mode == Material::Metallic as usize;
    let Some(create) = create_material_fn() else {
        return;
    };
    let Ok(kv3) = super::kv3::Api::resolve() else {
        return;
    };
    let taken = SLOT_TAKEN.load(Ordering::Acquire).min(SLOT_COUNT);
    let bit = 1u8 << mode;
    let mut built = 0usize;
    for slot in SLOTS.iter().take(taken) {
        if built >= MAX_BUILDS_PER_TICK {
            break;
        }
        let original = slot.original.load(Ordering::Acquire);
        if original == 0 || slot.clones[mode].load(Ordering::Relaxed) != 0 {
            continue;
        }
        if slot.failed.load(Ordering::Relaxed) & bit != 0 {
            continue;
        }
        let family = slot.family.load(Ordering::Relaxed);
        match build_clone(original, family, metallic, create, kv3) {
            Some((binding, clone)) => {
                slot.bindings[mode].store(binding, Ordering::Relaxed);
                slot.clones[mode].store(clone, Ordering::Release);
                CREATED.fetch_add(1, Ordering::Relaxed);
                built += 1;
            }
            None => {
                slot.failed.fetch_or(bit, Ordering::Relaxed);
                FAILED.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

fn register(material: usize) {
    if TABLE_FULL.load(Ordering::Relaxed) || table_find(material).is_some() {
        return;
    }
    let Some(name) = (unsafe { material_name(material) }) else {
        return;
    };
    if vetoed(&name) {
        table_insert(material, NONE);
        return;
    }
    let Some(family) = (unsafe { shader_family(material) }) else {
        table_insert(material, NONE);
        return;
    };
    let index = SLOT_TAKEN.fetch_add(1, Ordering::Relaxed);
    if index >= SLOT_COUNT {
        table_insert(material, NONE);
        return;
    }
    let slot = &SLOTS[index];
    slot.failed.store(0, Ordering::Relaxed);
    slot.clones[0].store(0, Ordering::Relaxed);
    slot.clones[1].store(0, Ordering::Relaxed);
    slot.bindings[0].store(0, Ordering::Relaxed);
    slot.bindings[1].store(0, Ordering::Relaxed);
    slot.family.store(family, Ordering::Relaxed);
    slot.original.store(material, Ordering::Release);
    table_insert(material, index as u16);
}

unsafe fn material_name(material: usize) -> Option<String> {
    if !memory::is_plausible_ptr(material) {
        return None;
    }
    let function = memory::vfunc::<usize>(material, 0)?;
    if !in_image(function) {
        return None;
    }
    let get_name: GetMaterialNameFn = std::mem::transmute(function);
    let pointer = get_name(material) as usize;
    if !memory::is_plausible_ptr(pointer) {
        return None;
    }
    let mut name = memory::read_cstr(pointer, 192)?;
    if name.is_empty() {
        return None;
    }
    name.make_ascii_lowercase();
    for suffix in [".vmat_c", ".vmat"] {
        if let Some(stripped) = name.strip_suffix(suffix) {
            return Some(stripped.to_string());
        }
    }
    Some(name)
}

fn in_image(address: usize) -> bool {
    ["materialsystem2.dll", "scenesystem.dll"]
        .iter()
        .any(|name| match (module_base(name), module_size(name)) {
            (Some(base), Some(size)) => address >= base && address < base + size,
            _ => false,
        })
}

pub(crate) const SCENE_PAINT: u8 = 0;
pub(crate) const SCENE_SKIP: u8 = 1;
pub(crate) const SCENE_CLOUD: u8 = 2;
pub(crate) const SCENE_SUN: u8 = 3;

/// Per-material verdict for the night shader / world tint on the primitive
/// draw path. Mirrors the amphs classification (exact cloud and sun resource
/// names, then the skip token list, everything else is paintable world).
static SCENE_KINDS: std::sync::LazyLock<Mutex<std::collections::HashMap<usize, u8>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

pub(crate) fn clear_scene_kinds() {
    SCENE_KINDS.lock().clear();
}

pub(crate) fn scene_material_kind(material: usize) -> u8 {
    if !memory::is_plausible_ptr(material) {
        return SCENE_SKIP;
    }
    if let Some(&kind) = SCENE_KINDS.lock().get(&material) {
        return kind;
    }
    let kind = unsafe { classify_scene_material(material) };
    let mut cache = SCENE_KINDS.lock();
    if cache.len() >= 4096 {
        cache.clear();
    }
    cache.insert(material, kind);
    kind
}

unsafe fn classify_scene_material(material: usize) -> u8 {
    const CLOUD: &[&str] = &[
        "materials/effects/clouds_001",
        "materials/de_vertigo/vertigo_clouds_001",
        "materials/models/props/de_nuke/hr_nuke/nuke_skydome_001/nuke_clouds_003",
        "materials/models/props/de_nuke/hr_nuke/nuke_skydome_001/nuke_clouds_002",
        "materials/models/props/de_nuke/hr_nuke/nuke_skydome_001/nuke_clouds_001",
    ];
    const SUN: &[&str] = &[
        "materials/sun/overlay",
        "materials/effects/glows/sun_glow_001",
        "materials/effects/glows/sun_001",
        "materials/effects/glows/sun_disc_glow_001",
        "materials/effects/glows/sun_disc_glow_002",
        "materials/effects/glows/sun_disc_glow_003",
        "materials/effects/glows/sun_disc_glow_004",
        "materials/de_train/hr_train_s2/effects/sun_disc_glow_01_clouded",
    ];
    const SKIP: &[&str] = &[
        "sprays",
        "stickers",
        "patches",
        "blood",
        "weapons",
        "characters/models",
        "bombsite_",
        "compmat_",
        "_ignorez",
        "skybox",
        "skydome",
        "/sky_",
        "/sky/",
        "_sky_",
        "3dsky",
    ];
    let Some(raw) = material_name(material) else {
        return SCENE_SKIP;
    };
    let name = raw.replace('\\', "/");
    let name = name.as_str();
    if CLOUD.contains(&name) {
        return SCENE_CLOUD;
    }
    if SUN.contains(&name) {
        return SCENE_SUN;
    }
    if SKIP.iter().any(|token| name.contains(token)) {
        return SCENE_SKIP;
    }
    SCENE_PAINT
}

fn vetoed(name: &str) -> bool {
    const PATH_VETO: &[&str] = &[
        "characters/",
        "weapons/",
        "sticker",
        "skybox",
        "/sky_",
        "3dsky",
        "/effects/",
        "/particle",
        "/decals/",
        "/overlays/",
        "/tools/",
        "/dev/",
        "panorama",
        "/ui/",
        "/spray",
        "/blood",
        "models/player",
        "models/chicken",
        "models/hostage",
        "models/inventory",
        "viewmodel",
        "/glass/",
        "/water",
        "/nature/",
        "/foliage",
        "/vegetation",
        "/trees",
    ];
    if PATH_VETO.iter().any(|token| name.contains(token)) {
        return true;
    }
    let leaf = name.rsplit('/').next().unwrap_or(name);
    if leaf.is_empty() {
        return true;
    }
    const LEAF_VETO: &[&str] = &[
        "glass", "window", "water", "liquid", "puddle", "caustic", "foliage", "leaf", "leaves",
        "tree_", "_tree", "trees", "bush", "ivy", "vine", "plant", "flower", "sky", "light",
        "lamp", "glow", "emit", "neon", "sign", "logo", "poster", "banner", "decal", "overlay",
        "graffiti", "mural", "stripe", "marking", "tape", "_arrow", "arrow_", "wire", "cable",
        "chain", "rope", "fence", "grate", "grating", "mesh", "shadow", "monitor", "screen", "tv_",
        "_tv", "fire", "flame", "smoke", "cloud", "fog", "fx_", "_fx", "cubemap", "reflect",
        "nodraw", "clip",
    ];
    if leaf == "black"
        || leaf.starts_with("black_")
        || leaf.contains("black_simple")
        || leaf.contains("black_unlit")
    {
        return true;
    }
    LEAF_VETO.iter().any(|token| leaf.contains(token))
}

unsafe fn shader_family(material: usize) -> Option<u8> {
    let count = memory::read::<i32>(material + KV_COUNT)?;
    if count <= 0 || count > 4096 {
        return None;
    }
    let array = memory::read_ptr(material + KV_ARRAY)?;
    if !memory::is_plausible_ptr(array) {
        return None;
    }
    for index in 0..count as usize {
        let entry = array + index * KV_STRIDE;
        let Some(name) = kv_name(entry) else {
            continue;
        };
        if name != "shader" {
            continue;
        }
        return match probe_shader(entry)?.as_str() {
            "csgo_environment.vfx" => Some(FAMILY_ENV),
            "csgo_environment_blend.vfx" => Some(FAMILY_ENV_BLEND),
            "csgo_lightmappedgeneric.vfx" => Some(FAMILY_LMG),
            "csgo_complex.vfx" => Some(FAMILY_COMPLEX),
            "csgo_vertexlitgeneric.vfx" => Some(FAMILY_VLG),
            _ => None,
        };
    }
    None
}

unsafe fn kv_name(entry: usize) -> Option<String> {
    let pointer = memory::read_ptr(entry + KV_NAME)?;
    let name = memory::read_cstr(pointer, 128)?;
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

unsafe fn probe_shader(entry: usize) -> Option<String> {
    // The field holding the shader char* inside a "shader" param is not fixed;
    // probe the qwords of the entry, skipping the parameter-name slot.
    for offset in (0..0x40).step_by(8) {
        if offset == KV_NAME {
            continue;
        }
        let Some(pointer) = memory::read_ptr(entry + offset) else {
            continue;
        };
        let Some(text) = memory::read_cstr(pointer, 96) else {
            continue;
        };
        let lower = text.to_ascii_lowercase();
        if !lower.ends_with(".vfx") {
            continue;
        }
        let base = lower.rsplit(['/', '\\']).next().unwrap_or(&lower);
        return Some(base.to_string());
    }
    None
}

enum Kind {
    Texture,
    Int,
    Scalar,
    Vector,
}

struct Param {
    name: String,
    kind: Kind,
    texture: String,
    int: i32,
    vector: [f32; 4],
}

unsafe fn read_params(material: usize) -> Option<Vec<Param>> {
    let count = memory::read::<i32>(material + KV_COUNT)?;
    if count <= 0 || count > 4096 {
        return None;
    }
    let array = memory::read_ptr(material + KV_ARRAY)?;
    if !memory::is_plausible_ptr(array) {
        return None;
    }
    let mut params = Vec::with_capacity(count as usize);
    for index in 0..count as usize {
        let entry = array + index * KV_STRIDE;
        let Some(name) = kv_name(entry) else {
            continue;
        };
        if name == "shader" || is_derived(&name) {
            continue;
        }
        if name.starts_with("g_t") {
            let Some(texture) = texture_path(entry) else {
                continue;
            };
            if !safe_resource_path(&texture) {
                continue;
            }
            params.push(Param {
                name,
                kind: Kind::Texture,
                texture,
                int: 0,
                vector: [0.0; 4],
            });
        } else if name.starts_with("F_") || name.starts_with("g_n") || name.starts_with("g_b") {
            let Some(value) = read_int_param(entry) else {
                continue;
            };
            let int = if name.starts_with("g_b") {
                i32::from(value != 0)
            } else {
                value
            };
            params.push(Param {
                name,
                kind: Kind::Int,
                texture: String::new(),
                int,
                vector: [0.0; 4],
            });
        } else if name.starts_with("g_f") {
            let Some(value) = memory::read::<f32>(entry) else {
                continue;
            };
            if !value.is_finite() {
                continue;
            }
            params.push(Param {
                name,
                kind: Kind::Scalar,
                texture: String::new(),
                int: 0,
                vector: [value, 0.0, 0.0, 0.0],
            });
        } else if name.starts_with("g_v") {
            let Some(value) = memory::read::<[f32; 4]>(entry) else {
                continue;
            };
            if !value.iter().all(|v| v.is_finite()) {
                continue;
            }
            params.push(Param {
                name,
                kind: Kind::Vector,
                texture: String::new(),
                int: 0,
                vector: value,
            });
        }
    }
    if params.is_empty() {
        None
    } else {
        Some(params)
    }
}

unsafe fn read_int_param(entry: usize) -> Option<i32> {
    let raw = memory::read::<u32>(entry)?;
    let as_float = f32::from_bits(raw);
    if as_float.is_finite() && as_float.abs() <= 1.0e6 && as_float == as_float.floor() {
        return Some(as_float as i32);
    }
    let as_int = raw as i32;
    if (-65536..=65536).contains(&as_int) {
        Some(as_int)
    } else {
        None
    }
}

fn is_derived(name: &str) -> bool {
    if name.starts_with("g_m") || name.contains("Xform") || name.contains("ScaleByModel") {
        return true;
    }
    matches!(
        name,
        "g_bWetness"
            | "g_flReflectance"
            | "g_nVisualization"
            | "g_vBiplanarTexCoordScale"
            | "g_bRenderBackfaceNormals"
            | "g_bDontFlipBackfaceNormals"
    )
}

unsafe fn texture_path(entry: usize) -> Option<String> {
    let handle = memory::read_ptr(entry + KV_TEXTURE_HANDLE)?;
    let resource = memory::read_ptr(handle + 0x08)?;
    let path = memory::read_ptr(resource)?;
    let text = memory::read_cstr(path, 512)?;
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn safe_resource_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 400
        && !path
            .bytes()
            .any(|c| c < 0x20 || c == b'"' || c == b'\'' || c == b'\\')
}

fn has_param(params: &[Param], name: &str) -> bool {
    params.iter().any(|param| param.name == name)
}

fn override_set(overrides: &mut Vec<(String, String)>, name: &str, text: String) {
    if let Some(entry) = overrides.iter_mut().find(|(key, _)| key == name) {
        entry.1 = text;
    } else {
        overrides.push((name.to_string(), text));
    }
}

fn collect_overrides(family: u8, params: &[Param], metallic: bool) -> Vec<(String, String)> {
    let mut overrides = Vec::new();
    if has_param(params, "F_METALNESS_TEXTURE") {
        override_set(&mut overrides, "F_METALNESS_TEXTURE", "0".to_string());
    }
    let metal = if metallic { "1.000000" } else { "0.000000" };
    if has_param(params, "g_flMetalness") {
        override_set(&mut overrides, "g_flMetalness", metal.to_string());
    }
    let roughness = if metallic { 0.30f32 } else { 0.60f32 };
    match family {
        FAMILY_ENV | FAMILY_ENV_BLEND => {
            for layer in 1..=3 {
                let metal_layer = format!("g_bMetalness{layer}");
                if has_param(params, &metal_layer) {
                    override_set(
                        &mut overrides,
                        &metal_layer,
                        if metallic { "1" } else { "0" }.to_string(),
                    );
                }
                let rough_layer = format!("g_fTextureRoughnessBrightness{layer}");
                if has_param(params, &rough_layer) {
                    override_set(&mut overrides, &rough_layer, format!("{roughness:.6}"));
                }
            }
        }
        FAMILY_LMG if has_param(params, "g_vLayer1RoughnessBrightnessContrast") => {
            override_set(
                &mut overrides,
                "g_vLayer1RoughnessBrightnessContrast",
                format!("[{roughness:.6}, 1.000000, 0.000000, 0.000000]"),
            );
        }
        FAMILY_COMPLEX if has_param(params, "g_flRoughnessScaleFactor") => {
            override_set(
                &mut overrides,
                "g_flRoughnessScaleFactor",
                format!("{roughness:.6}"),
            );
        }
        FAMILY_VLG if has_param(params, "g_vRoughnessAdjustBrightnessContrast") => {
            override_set(
                &mut overrides,
                "g_vRoughnessAdjustBrightnessContrast",
                format!("[{roughness:.6}, 1.000000, 0.000000, 0.000000]"),
            );
        }
        _ => {}
    }
    overrides
}

fn build_kv(params: &[Param], shader: &str, overrides: &[(String, String)]) -> String {
    let overridden = |name: &str| overrides.iter().any(|(key, _)| key == name);
    let mut kv = String::from(KV3_HEADER);
    kv.push_str("shader = \"");
    kv.push_str(shader);
    kv.push_str("\"\n");
    for param in params {
        if overridden(&param.name) {
            continue;
        }
        match param.kind {
            Kind::Texture => {
                kv.push_str(&param.name);
                kv.push_str(" = resource:\"");
                kv.push_str(&param.texture);
                kv.push_str("\"\n");
            }
            Kind::Int => {
                kv.push_str(&format!("{} = {}\n", param.name, param.int));
            }
            Kind::Scalar => {
                kv.push_str(&format!("{} = {:.6}\n", param.name, param.vector[0]));
            }
            Kind::Vector => {
                kv.push_str(&format!(
                    "{} = [{:.6}, {:.6}, {:.6}, {:.6}]\n",
                    param.name, param.vector[0], param.vector[1], param.vector[2], param.vector[3]
                ));
            }
        }
    }
    for (name, value) in overrides {
        kv.push_str(name);
        kv.push_str(" = ");
        kv.push_str(value);
        kv.push('\n');
    }
    kv.push_str("}\n");
    kv
}

unsafe fn build_clone(
    material: usize,
    family: u8,
    metallic: bool,
    create: CreateMaterialFn,
    kv3: super::kv3::Api,
) -> Option<(usize, usize)> {
    let shader = family_shader(family);
    if shader.is_empty() {
        return None;
    }
    let params = match read_params(material) {
        Some(params) => params,
        None => {
            PARAM_FAIL.fetch_add(1, Ordering::Relaxed);
            return None;
        }
    };
    let overrides = collect_overrides(family, &params, metallic);
    let kv = build_kv(&params, shader, &overrides);
    let name = format!(
        "materials/yandere/world_{material:x}_{}.vmat",
        if metallic { "m" } else { "p" }
    );
    let result = create_one_material(&name, &kv, kv3, create);
    if result.is_some() {
        let family_index = (family as usize).min(FAMILY_COUNTS.len() - 1);
        FAMILY_COUNTS[family_index].fetch_add(1, Ordering::Relaxed);
        OVERRIDES_TOTAL.fetch_add(overrides.len(), Ordering::Relaxed);
        if overrides.is_empty() {
            BUILD_IDENTICAL.fetch_add(1, Ordering::Relaxed);
        }
    }
    result
}

// ── shared engine helpers ───────────────────────────────────────────────────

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

#[allow(dead_code)]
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

#[allow(dead_code)]
unsafe fn read_count(address: usize) -> Option<usize> {
    let count = read_engine::<i32>(address)?;
    (count >= 0 && count as usize <= MAX_BUFFER_COUNT).then_some(count as usize)
}

#[allow(dead_code)]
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

#[allow(dead_code)]
unsafe fn patch_new_primitives(
    prim_buf: usize,
    before: BufferCounts,
    scene_object: usize,
    material: usize,
    mode_material: usize,
    tint: u32,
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
    );
    patched += patch_primitive_slice(
        overflow_ptr,
        before.overflow,
        after.overflow,
        scene_object,
        material,
        mode_material,
        tint,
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
            );
        }
    }
    patched
}

#[allow(dead_code)]
unsafe fn patch_primitive_slice(
    base_ptr: usize,
    start: usize,
    end: usize,
    scene_object: usize,
    material: usize,
    mode_material: usize,
    tint: u32,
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

pub(crate) unsafe fn create_vmat(name: &str, source: &str) -> Option<(usize, usize)> {
    let create_material: CreateMaterialFn = create_material_fn()?;
    let kv3 = super::kv3::Api::resolve().ok()?;
    create_one_material(name, source, kv3, create_material)
}

unsafe fn create_one_material(
    name: &str,
    source: &str,
    kv3: super::kv3::Api,
    create_material: CreateMaterialFn,
) -> Option<(usize, usize)> {
    let source = CString::new(source).ok()?;
    let mut tree = kv3.parse(&source).ok()?;
    // The engine may retain resource names. Only clone names are allocated;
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

    fn texture(name: &str, path: &str) -> Param {
        Param {
            name: name.to_string(),
            kind: Kind::Texture,
            texture: path.to_string(),
            int: 0,
            vector: [0.0; 4],
        }
    }

    fn scalar(name: &str, value: f32) -> Param {
        Param {
            name: name.to_string(),
            kind: Kind::Scalar,
            texture: String::new(),
            int: 0,
            vector: [value, 0.0, 0.0, 0.0],
        }
    }

    fn integer(name: &str, value: i32) -> Param {
        Param {
            name: name.to_string(),
            kind: Kind::Int,
            texture: String::new(),
            int: value,
            vector: [0.0; 4],
        }
    }

    #[test]
    fn name_veto_keeps_world_surfaces_and_rejects_entities_and_effects() {
        assert!(!vetoed("materials/de_dust2/brick_wall"));
        assert!(!vetoed("materials/de_mirage/floor_tile_01"));
        assert!(vetoed("materials/models/player/ctm_fbi_body"));
        assert!(vetoed("materials/models/weapons/ak47/ak47_body"));
        assert!(vetoed("materials/effects/sparks"));
        assert!(vetoed("materials/de_dust2/glass_window"));
    }

    #[test]
    fn metallic_and_plastic_only_override_existing_parameters() {
        let params = [
            integer("F_METALNESS_TEXTURE", 1),
            scalar("g_flMetalness", 0.0),
            scalar("g_flRoughnessScaleFactor", 0.5),
            texture("g_tColor", "materials/map/c.vtex"),
        ];
        let plastic = collect_overrides(FAMILY_COMPLEX, &params, false);
        let metallic = collect_overrides(FAMILY_COMPLEX, &params, true);
        assert!(plastic
            .iter()
            .any(|(k, v)| k == "g_flMetalness" && v == "0.000000"));
        assert!(metallic
            .iter()
            .any(|(k, v)| k == "g_flMetalness" && v == "1.000000"));
        assert!(metallic
            .iter()
            .any(|(k, v)| k == "F_METALNESS_TEXTURE" && v == "0"));
        let env_params = [scalar("g_flReflectance", 0.5)];
        assert!(
            collect_overrides(FAMILY_ENV, &env_params, true)
                .iter()
                .all(|(k, _)| k != "g_flMetalness"),
            "family without g_flMetalness must not be given one"
        );
    }

    #[test]
    fn clone_kv_copies_source_and_appends_overrides_after_it() {
        let params = [
            texture("g_tColor", "materials/map/c.vtex"),
            scalar("g_flMetalness", 0.0),
            integer("F_SOMETHING", 3),
        ];
        let overrides = collect_overrides(FAMILY_COMPLEX, &params, true);
        let kv = build_kv(&params, "csgo_complex.vfx", &overrides);
        assert!(kv.contains("shader = \"csgo_complex.vfx\""));
        assert!(kv.contains("g_tColor = resource:\"materials/map/c.vtex\""));
        assert!(kv.contains("F_SOMETHING = 3"));
        // The overridden scalar is not emitted twice from the copied set.
        assert_eq!(kv.matches("g_flMetalness").count(), 1);
        assert!(kv.trim_end().ends_with('}'));
    }

    #[test]
    fn pointer_table_round_trips_and_reports_misses_for_unknown_keys() {
        let key = 0x0000_7FF0_1234_5000usize;
        assert!(table_find(key).is_none());
        assert!(table_insert(key, 7));
        assert_eq!(table_find(key), Some(7));
    }

    #[test]
    fn disabled_update_does_not_need_game_modules_or_install_hooks() {
        unsafe {
            assert_eq!(update(Config::default()), Ok(()));
        }
        assert!(!installed());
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
}
