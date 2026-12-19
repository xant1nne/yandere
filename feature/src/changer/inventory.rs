// Config: Build 14201 Inventory Changer (`CCSPlayerInventory` / `CEconItem`)
// using verified build 14201 patterns (`patterns.rs`) and `CEconItem` layout.
// Runs only on the engine FrameStageNotify thread.
use parking_lot::Mutex;
use std::ffi::CString;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use yandere_config::offsets::{
    ECON_ITEM, ENTITY_IDENTITY, ENTITY_SUBCLASS, IDENTITY_FLAGS, IDENTITY_HANDLE, ITEM_DEFINITION,
    ITEM_ID_HIGH, ITEM_ID_LOW, ITEM_INITIALIZED, PAWN_ECON_GLOVES, PAWN_REAPPLY_GLOVES,
    PAWN_SCENE_NODE, PAWN_WEAPON_SERVICES, WEAPON_SERVICE_ACTIVE,
};
use yandere_config::settings::{AppliedSkin, SkinSettings};
use yandere_config::signatures::{
    SIG_CREATE_BASE_TYPE_CACHE, SIG_CREATE_ECON_ITEM, SIG_EQUIP_ITEM_IN_LOADOUT, SIG_FIND_SO_CACHE,
    SIG_GET_ATTR_DEF_INTERFACE, SIG_GET_CLIENT_SYSTEM, SIG_GET_ITEM_IN_LOADOUT,
    SIG_GET_ITEM_SCHEMA, SIG_INV_MANAGER_GET, SIG_REGENERATE_SKIN, SIG_SET_DYNAMIC_ATTR_VALUE,
    SIG_SET_MESH_GROUP, SIG_SET_MODEL, SIG_UPDATE_SUBCLASS,
};
use yandere_config::skin_catalog;
use yandere_core::entity::EntityList;
use yandere_core::mutation::MutationGuard;
use yandere_core::pawn::Pawn;
use yandere_core::skin_status as status;
use yandere_core::state::GameState;
use yandere_core::{memory, modules, mutation, pattern};

const FRAME_STAGE_NET_UPDATE_END: i32 = 7;
const UNSAFE_ENTITY_FLAGS: u32 = 0x2 | 0x4 | 0x8 | 0x10 | 0x200 | 0x400;
// Build 14201 RTTI: C_BaseModelEntity -> CCompositeMaterialOwner at +0x610.
const COMPOSITE_OWNER: usize = 0x610;

// Verified build 14201 `CEconItem` layout (`include/schemas/server_dll.hpp:14229-14242`).
const ECON_ITEM_ID: usize = 0x10;
const ECON_ITEM_ORIGINAL_ID: usize = 0x18;
const ECON_ITEM_ACCOUNT_ID: usize = 0x28;
const ECON_ITEM_INVENTORY: usize = 0x2C;
const ECON_ITEM_DEF_INDEX: usize = 0x30;
const ECON_ITEM_PACKED_META: usize = 0x32;
const ECON_ITEM_FLAGS: usize = 0x3C;

// Runtime offsets & vtable slots (validated against `client.dll` bounds before call).
const GC_CLIENT_OFFSET: usize = 0xB8;
const INV_OWNER_OFFSET: usize = 0x10;
const INV_SO_CACHE_OFFSET: usize = 0x68;
const TYPE_CACHE_VEC_SIZE: usize = 0x08;
const TYPE_CACHE_VEC_DATA: usize = 0x10;
const MAX_SO_OBJECTS: usize = 8192;

const VFUNC_INV_MGR_GET_LOCAL_INVENTORY: usize = 69;
const VFUNC_INV_SO_CREATED: usize = 0;
const VFUNC_INV_SO_DESTROYED: usize = 2;
const VFUNC_TYPE_CACHE_ADD_OBJECT: usize = 1;
const VFUNC_TYPE_CACHE_REMOVE_OBJECT: usize = 3;
const VFUNC_ECON_ITEM_DESTRUCT: usize = 1;

const SO_CLASS_ID_ECON_ITEM: i32 = 1;
const SO_CACHE_EVENT_INCREMENTAL: i32 = 4;

// Dynamic attribute indices (`CEconItem`).
const ATTR_PAINT_KIT: i32 = 6;
const ATTR_PAINT_SEED: i32 = 7;
const ATTR_PAINT_WEAR: i32 = 8;
const ATTR_STATTRAK_KILLS: i32 = 80;
const ATTR_STATTRAK_TYPE: i32 = 81;

const TEAM_T: i32 = 2;
const TEAM_CT: i32 = 3;
const SLOT_KNIFE: i32 = 0;
const SLOT_AGENT: i32 = 38;
const SLOT_GLOVES: i32 = 41;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SoId {
    id: u64,
    kind: u32,
    padding: u32,
}

type FnInvManagerGet = unsafe extern "system" fn() -> usize;
type FnGetClientSystem = unsafe extern "system" fn() -> usize;
type FnGetItemSchema = unsafe extern "system" fn() -> usize;
type FnCreateEconItem = unsafe extern "system" fn() -> usize;
type FnCreateBaseTypeCache = unsafe extern "system" fn(usize, i32) -> usize;
type FnFindSoCache = unsafe extern "system" fn(usize, SoId, bool) -> usize;
type FnGetAttrDef = unsafe extern "system" fn(usize, i32) -> usize;
type FnSetDynamicAttr = unsafe extern "system" fn(usize, usize, *const core::ffi::c_void) -> i64;
type FnEquipItemInLoadout = unsafe extern "system" fn(usize, i32, i32, u64) -> bool;
type FnGetItemInLoadout = unsafe extern "system" fn(usize, i32, i32) -> usize;

#[derive(Clone, Copy)]
struct Backend {
    inv_manager_get: usize,
    create_base_type_cache: usize,
    create_econ_item: usize,
    find_so_cache: usize,
    get_client_system: usize,
    get_item_schema: usize,
    get_attr_def: usize,
    set_dynamic_attr: usize,
    equip_in_loadout: usize,
    get_item_in_loadout: usize,
    set_model: Option<usize>,
    set_mesh: Option<usize>,
    update_subclass: Option<usize>,
    regenerate: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
struct AddedItem {
    ptr: usize,
    def_index: u16,
    paint_kit_id: u32,
    slot: i32,
}

#[derive(Default)]
struct InventoryState {
    fingerprint: u64,
    added: Vec<AddedItem>,
    last_gloves_id: u64,
}

// A failed pattern scan is recoverable after client.dll finishes loading.
// Do not cache the first None forever.
static BACKEND: Mutex<Option<Backend>> = Mutex::new(None);
static STATE: OnceLock<Mutex<InventoryState>> = OnceLock::new();
static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_COMPLETE: AtomicBool = AtomicBool::new(false);
static STAT_ADDED: AtomicU64 = AtomicU64::new(0);
static STAT_EQUIPPED: AtomicU64 = AtomicU64::new(0);
static STAT_REMOVED: AtomicU64 = AtomicU64::new(0);
static STAT_ERRORS: AtomicU64 = AtomicU64::new(0);
static LAST_STAGE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static LAST_DESIRED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static LAST_EQUIP_SLOT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(usize::MAX);

const STAGE_DISABLED: u8 = 1;
const STAGE_WRITES_BLOCKED: u8 = 2;
const STAGE_NO_MGR: u8 = 3;
const STAGE_NO_LOCAL_INV: u8 = 4;
const STAGE_NO_TYPE_CACHE: u8 = 5;
const STAGE_NO_SCHEMA: u8 = 6;
const STAGE_OK: u8 = 7;

fn stage_name(code: u8) -> &'static str {
    match code {
        STAGE_DISABLED => "disabled",
        STAGE_WRITES_BLOCKED => "writes_blocked",
        STAGE_NO_MGR => "no_mgr",
        STAGE_NO_LOCAL_INV => "no_local_inv",
        STAGE_NO_TYPE_CACHE => "no_type_cache",
        STAGE_NO_SCHEMA => "no_schema",
        STAGE_OK => "ok",
        _ => "init",
    }
}

fn inv_state() -> &'static Mutex<InventoryState> {
    STATE.get_or_init(|| Mutex::new(InventoryState::default()))
}

pub fn initialize() -> bool {
    if modules::build_supported() != Some(true) {
        status::update(status::BUILD_MISMATCH, 0, 0, 0);
        return false;
    }
    let mut backend = BACKEND.lock();
    if backend.is_none() {
        let scan = |sig| pattern::scan_module("client.dll", sig);
        *backend = Some(Backend {
            inv_manager_get: match scan(SIG_INV_MANAGER_GET) {
                Some(v) => v,
                None => 0,
            },
            create_base_type_cache: match scan(SIG_CREATE_BASE_TYPE_CACHE) {
                Some(v) => v,
                None => 0,
            },
            create_econ_item: match scan(SIG_CREATE_ECON_ITEM) {
                Some(v) => v,
                None => 0,
            },
            find_so_cache: match scan(SIG_FIND_SO_CACHE) {
                Some(v) => v,
                None => 0,
            },
            get_client_system: match scan(SIG_GET_CLIENT_SYSTEM) {
                Some(v) => v,
                None => 0,
            },
            get_item_schema: match scan(SIG_GET_ITEM_SCHEMA) {
                Some(v) => v,
                None => 0,
            },
            get_attr_def: match scan(SIG_GET_ATTR_DEF_INTERFACE) {
                Some(v) => v,
                None => 0,
            },
            set_dynamic_attr: match scan(SIG_SET_DYNAMIC_ATTR_VALUE) {
                Some(v) => v,
                None => 0,
            },
            equip_in_loadout: match scan(SIG_EQUIP_ITEM_IN_LOADOUT) {
                Some(v) => v,
                None => 0,
            },
            get_item_in_loadout: match scan(SIG_GET_ITEM_IN_LOADOUT) {
                Some(v) => v,
                None => 0,
            },
            set_model: scan(SIG_SET_MODEL),
            set_mesh: scan(SIG_SET_MESH_GROUP),
            update_subclass: scan(SIG_UPDATE_SUBCLASS),
            regenerate: scan(SIG_REGENERATE_SKIN),
        });
        if backend.as_ref().is_some_and(|b| {
            b.inv_manager_get == 0
                || b.create_base_type_cache == 0
                || b.create_econ_item == 0
                || b.find_so_cache == 0
                || b.get_client_system == 0
                || b.get_item_schema == 0
                || b.get_attr_def == 0
                || b.set_dynamic_attr == 0
                || b.equip_in_loadout == 0
                || b.get_item_in_loadout == 0
        }) {
            *backend = None;
        }
    }
    let ok = backend.is_some();
    drop(backend);
    if !ok {
        status::update(status::BACKEND_MISSING, 0, 0, 0);
    }
    ok
}

pub fn request_shutdown() {
    SHUTDOWN_REQUESTED.store(true, Ordering::Release);
    if BACKEND.lock().is_none() || inv_state().lock().added.is_empty() {
        SHUTDOWN_COMPLETE.store(true, Ordering::Release);
    }
}

pub fn shutdown_complete() -> bool {
    SHUTDOWN_COMPLETE.load(Ordering::Acquire)
}

pub fn take_profile() -> String {
    let ready = BACKEND.lock().is_some();
    let live = inv_state().try_lock().map_or(0, |s| s.added.len());
    let slot = LAST_EQUIP_SLOT.load(Ordering::Relaxed);
    format!(
        "inv_changer ready={} stage={} equip_slot={} desired={} live={} added={} equipped={} removed={} errors={}",
        ready,
        stage_name(LAST_STAGE.load(Ordering::Relaxed)),
        if slot == usize::MAX { -1i64 } else { slot as i64 },
        LAST_DESIRED.load(Ordering::Relaxed),
        live,
        STAT_ADDED.load(Ordering::Relaxed),
        STAT_EQUIPPED.load(Ordering::Relaxed),
        STAT_REMOVED.load(Ordering::Relaxed),
        STAT_ERRORS.load(Ordering::Relaxed)
    )
}

unsafe fn vfunc_in_client(object: usize, slot: usize) -> Option<usize> {
    if !memory::is_plausible_ptr(object) {
        return None;
    }
    let table = memory::read_ptr(object)?;
    let addr = memory::read_ptr(table + slot * 8)?;
    let base = modules::module_base("client.dll")?;
    let size = modules::module_size("client.dll")?;
    (addr >= base && addr < base + size).then_some(addr)
}

unsafe fn local_inventory(backend: &Backend) -> Option<(usize, usize)> {
    let get_mgr: FnInvManagerGet = std::mem::transmute(backend.inv_manager_get);
    let manager = get_mgr();
    if !memory::is_plausible_ptr(manager) {
        LAST_STAGE.store(STAGE_NO_MGR, Ordering::Relaxed);
        return None;
    }
    let mut local_inv_slot = VFUNC_INV_MGR_GET_LOCAL_INVENTORY;
    if let Some(vtable) = memory::read_ptr(manager) {
        for slot in 0..83usize {
            if memory::read_ptr(vtable + slot * 8) == Some(backend.equip_in_loadout) {
                LAST_EQUIP_SLOT.store(slot, Ordering::Relaxed);
                local_inv_slot = slot + 3;
                break;
            }
        }
    }
    let Some(get_inv_addr) = vfunc_in_client(manager, local_inv_slot) else {
        LAST_STAGE.store(STAGE_NO_LOCAL_INV, Ordering::Relaxed);
        return None;
    };
    let get_inv: unsafe extern "system" fn(usize) -> usize = std::mem::transmute(get_inv_addr);
    let inventory = get_inv(manager);
    if !memory::is_plausible_ptr(inventory) {
        LAST_STAGE.store(STAGE_NO_LOCAL_INV, Ordering::Relaxed);
        return None;
    }
    Some((manager, inventory))
}

unsafe fn resolve_type_cache(backend: &Backend, inventory: usize) -> Option<(SoId, usize)> {
    let owner = memory::read::<SoId>(inventory + INV_OWNER_OFFSET)?;
    if owner.id == 0 {
        return None;
    }
    let mut so_cache = memory::read_ptr(inventory + INV_SO_CACHE_OFFSET).unwrap_or(0);
    if !memory::is_plausible_ptr(so_cache) {
        let get_sys: FnGetClientSystem = std::mem::transmute(backend.get_client_system);
        let client_sys = get_sys();
        if memory::is_plausible_ptr(client_sys) {
            let find: FnFindSoCache = std::mem::transmute(backend.find_so_cache);
            so_cache = find(client_sys + GC_CLIENT_OFFSET, owner, true);
        }
    }
    if !memory::is_plausible_ptr(so_cache) {
        return None;
    }
    let create_cache: FnCreateBaseTypeCache = std::mem::transmute(backend.create_base_type_cache);
    let type_cache = create_cache(so_cache, SO_CLASS_ID_ECON_ITEM);
    memory::is_plausible_ptr(type_cache).then_some((owner, type_cache))
}

unsafe fn highest_ids(type_cache: usize) -> (u64, u32) {
    let mut max_item_id = 0u64;
    let mut max_inv_id = 0u32;
    let count = memory::read::<i32>(type_cache + TYPE_CACHE_VEC_SIZE).unwrap_or(0);
    if count <= 0 || count as usize > MAX_SO_OBJECTS {
        return (max_item_id, max_inv_id);
    }
    let Some(data) = memory::read_ptr(type_cache + TYPE_CACHE_VEC_DATA) else {
        return (max_item_id, max_inv_id);
    };
    for i in 0..count as usize {
        let Some(item) = memory::read_ptr(data + i * 8) else {
            continue;
        };
        let Some(id) = memory::read::<u64>(item + ECON_ITEM_ID) else {
            continue;
        };
        if id & 0xF000_0000_0000_0000 != 0 {
            continue;
        }
        let inv = memory::read::<u32>(item + ECON_ITEM_INVENTORY).unwrap_or(0);
        max_item_id = max_item_id.max(id);
        max_inv_id = max_inv_id.max(inv);
    }
    (max_item_id, max_inv_id)
}

unsafe fn type_cache_contains(type_cache: usize, target_item: usize) -> bool {
    let count = memory::read::<i32>(type_cache + TYPE_CACHE_VEC_SIZE).unwrap_or(0);
    if count <= 0 || count as usize > MAX_SO_OBJECTS {
        return false;
    }
    let Some(data) = memory::read_ptr(type_cache + TYPE_CACHE_VEC_DATA) else {
        return false;
    };
    for i in 0..count as usize {
        if memory::read_ptr(data + i * 8) == Some(target_item) {
            return true;
        }
    }
    false
}

unsafe fn set_dynamic_attr<T: Copy>(
    backend: &Backend,
    schema: usize,
    item: usize,
    attr_index: i32,
    value: T,
) -> bool {
    let get_def: FnGetAttrDef = std::mem::transmute(backend.get_attr_def);
    let attr_def = get_def(schema, attr_index);
    if !memory::is_plausible_ptr(attr_def) {
        return false;
    }
    let set_val: FnSetDynamicAttr = std::mem::transmute(backend.set_dynamic_attr);
    set_val(
        item,
        attr_def,
        &value as *const T as *const core::ffi::c_void,
    );
    true
}

/// Packs `m_unOrigin:5 | m_nQuality:4 | m_unLevel:2 | m_nRarity:4 | m_dirtybitInUse:1`.
fn pack_econ_meta(origin: u16, quality: u16, level: u16, rarity: u16) -> u16 {
    (origin & 0x1F) | ((quality & 0x0F) << 5) | ((level & 0x03) << 9) | ((rarity & 0x0F) << 11)
}

/// Returns `(loadout_slot, &[teams])` for a CS2 weapon/knife/glove/agent definition index.
pub fn loadout_targets(def_index: u16) -> Option<(i32, &'static [i32])> {
    const BOTH: &[i32] = &[TEAM_T, TEAM_CT];
    const T_ONLY: &[i32] = &[TEAM_T];
    const CT_ONLY: &[i32] = &[TEAM_CT];
    match def_index {
        // Knives
        500 | 503 | 505..=509 | 512 | 514..=526 => Some((SLOT_KNIFE, BOTH)),
        // Gloves
        4725 | 5027..=5035 => Some((SLOT_GLOVES, BOTH)),
        // Agents (T / CT custom player models)
        4613 | 4619 | 4680 | 4711..=4718 | 4726..=4736 | 4749..=4781 | 5105..=5604 => {
            Some((SLOT_AGENT, BOTH))
        }
        // Pistols (slots 2..=6)
        4 => Some((2, T_ONLY)),        // Glock-18
        32 | 61 => Some((2, CT_ONLY)), // P2000 / USP-S
        2 => Some((3, BOTH)),          // Dual Berettas
        36 => Some((4, BOTH)),         // P250
        30 => Some((5, T_ONLY)),       // Tec-9
        3 => Some((5, CT_ONLY)),       // Five-SeveN
        63 => Some((5, BOTH)),         // CZ75-Auto
        1 | 64 => Some((6, BOTH)),     // Desert Eagle / R8 Revolver
        // Mid-tier (slots 8..=12)
        17 => Some((8, T_ONLY)),               // MAC-10
        34 => Some((8, CT_ONLY)),              // MP9
        33 => Some((9, BOTH)),                 // MP7
        23 => Some((9, BOTH)),                 // MP5-SD
        24 => Some((10, BOTH)),                // UMP-45
        19 => Some((11, BOTH)),                // P90
        26 => Some((12, BOTH)),                // PP-Bizon
        35 | 25 | 27 | 29 => Some((12, BOTH)), // Shotguns
        14 | 28 => Some((12, BOTH)),           // M249 / Negev
        // Rifles (slots 14..=18)
        13 => Some((14, T_ONLY)),       // Galil AR
        10 => Some((14, CT_ONLY)),      // FAMAS
        7 => Some((15, T_ONLY)),        // AK-47
        16 | 60 => Some((15, CT_ONLY)), // M4A4 / M4A1-S
        40 => Some((16, BOTH)),         // SSG 08
        39 => Some((17, T_ONLY)),       // SG 553
        8 => Some((17, CT_ONLY)),       // AUG
        9 => Some((18, BOTH)),          // AWP
        11 => Some((18, T_ONLY)),       // G3SG1
        38 => Some((18, CT_ONLY)),      // SCAR-20
        _ => None,
    }
}

fn fingerprint_settings(s: &SkinSettings) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    };
    mix(u64::from(s.enabled));
    mix(s.apply_revision);
    mix(u64::from(s.agent_enabled));
    mix(s.agent_def_index as u16 as u64);
    for skin in s
        .applied
        .iter()
        .chain(std::iter::once(&s.knife))
        .chain(std::iter::once(&s.gloves))
    {
        mix(skin.def_index as u16 as u64);
        mix(skin.paint_kit_id as u64);
        mix(skin.seed as u32 as u64);
        mix(skin.wear.to_bits() as u64);
        mix(u64::from(skin.stattrak));
    }
    h
}

unsafe fn remove_all_added(backend: &Backend, inventory: usize, state: &mut InventoryState) {
    if state.added.is_empty() {
        return;
    }
    let Some((owner, type_cache)) = resolve_type_cache(backend, inventory) else {
        state.added.clear();
        return;
    };
    let so_destroyed = vfunc_in_client(inventory, VFUNC_INV_SO_DESTROYED);
    let remove_obj = vfunc_in_client(type_cache, VFUNC_TYPE_CACHE_REMOVE_OBJECT);
    for item in state.added.drain(..) {
        if !memory::is_plausible_ptr(item.ptr) || !type_cache_contains(type_cache, item.ptr) {
            continue;
        }
        if let Some(f) = so_destroyed {
            let call: unsafe extern "system" fn(usize, SoId, usize, i32) = std::mem::transmute(f);
            call(inventory, owner, item.ptr, SO_CACHE_EVENT_INCREMENTAL);
        }
        if let Some(f) = remove_obj {
            let call: unsafe extern "system" fn(usize, usize) -> usize = std::mem::transmute(f);
            call(type_cache, item.ptr);
        }
        if let Some(f) = vfunc_in_client(item.ptr, VFUNC_ECON_ITEM_DESTRUCT) {
            let call: unsafe extern "system" fn(usize, bool) = std::mem::transmute(f);
            call(item.ptr, true);
        }
        STAT_REMOVED.fetch_add(1, Ordering::Relaxed);
    }
    state.last_gloves_id = 0;
}

unsafe fn add_and_equip(
    backend: &Backend,
    manager: usize,
    inventory: usize,
    owner: SoId,
    type_cache: usize,
    schema: usize,
    skin: &AppliedSkin,
    next_id: &mut u64,
    next_inv: &mut u32,
    guard: &MutationGuard,
) -> Option<AddedItem> {
    if skin.def_index <= 0 {
        return None;
    }
    let def_index = skin.def_index as u16;
    let (slot, teams) = loadout_targets(def_index)?;

    let create_item: FnCreateEconItem = std::mem::transmute(backend.create_econ_item);
    let item = create_item();
    if !memory::is_plausible_ptr(item) {
        STAT_ERRORS.fetch_add(1, Ordering::Relaxed);
        return None;
    }

    *next_id = next_id.saturating_add(1);
    *next_inv = next_inv.saturating_add(1);
    let item_id = *next_id;
    let inv_id = *next_inv;

    let quality = if skin.stattrak { 9 } else { 4 };
    let meta = pack_econ_meta(8, quality, 1, 6);

    let ok = guard.write(item + ECON_ITEM_ID, item_id)
        && guard.write(item + ECON_ITEM_ORIGINAL_ID, item_id)
        && guard.write(item + ECON_ITEM_ACCOUNT_ID, owner.id as u32)
        && guard.write(item + ECON_ITEM_INVENTORY, inv_id)
        && guard.write(item + ECON_ITEM_DEF_INDEX, def_index)
        && guard.write(item + ECON_ITEM_PACKED_META, meta)
        && guard.write(item + ECON_ITEM_FLAGS, 0u8);
    if !ok {
        STAT_ERRORS.fetch_add(1, Ordering::Relaxed);
        return None;
    }

    let mut attributes_ok = true;
    if skin.paint_kit_id > 0 {
        attributes_ok &= set_dynamic_attr(
            backend,
            schema,
            item,
            ATTR_PAINT_KIT,
            skin.paint_kit_id as f32,
        );
        let seed = skin.seed.clamp(0, 1000);
        attributes_ok &= set_dynamic_attr(backend, schema, item, ATTR_PAINT_SEED, seed as f32);
    }
    let wear = if skin.wear.is_finite() {
        skin.wear.clamp(0.0001, 1.0)
    } else {
        0.01
    };
    attributes_ok &= set_dynamic_attr(backend, schema, item, ATTR_PAINT_WEAR, wear);
    if skin.stattrak {
        attributes_ok &= set_dynamic_attr(backend, schema, item, ATTR_STATTRAK_KILLS, 0i32);
        attributes_ok &= set_dynamic_attr(backend, schema, item, ATTR_STATTRAK_TYPE, 0i32);
    }
    if !attributes_ok {
        if let Some(d) = vfunc_in_client(item, VFUNC_ECON_ITEM_DESTRUCT) {
            let destruct: unsafe extern "system" fn(usize, bool) = std::mem::transmute(d);
            destruct(item, true);
        }
        STAT_ERRORS.fetch_add(1, Ordering::Relaxed);
        return None;
    }

    let add_obj_addr = vfunc_in_client(type_cache, VFUNC_TYPE_CACHE_ADD_OBJECT)?;
    let add_obj: unsafe extern "system" fn(usize, usize) -> bool =
        std::mem::transmute(add_obj_addr);
    if !add_obj(type_cache, item) {
        if let Some(d) = vfunc_in_client(item, VFUNC_ECON_ITEM_DESTRUCT) {
            let destruct: unsafe extern "system" fn(usize, bool) = std::mem::transmute(d);
            destruct(item, true);
        }
        STAT_ERRORS.fetch_add(1, Ordering::Relaxed);
        return None;
    }

    if let Some(so_created_addr) = vfunc_in_client(inventory, VFUNC_INV_SO_CREATED) {
        let so_created: unsafe extern "system" fn(usize, SoId, usize, i32) =
            std::mem::transmute(so_created_addr);
        so_created(inventory, owner, item, SO_CACHE_EVENT_INCREMENTAL);
    }
    STAT_ADDED.fetch_add(1, Ordering::Relaxed);

    let equip: FnEquipItemInLoadout = std::mem::transmute(backend.equip_in_loadout);
    for &team in teams {
        if equip(manager, team, slot, item_id) {
            STAT_EQUIPPED.fetch_add(1, Ordering::Relaxed);
        }
    }

    Some(AddedItem {
        ptr: item,
        def_index,
        paint_kit_id: skin.paint_kit_id,
        slot,
    })
}

unsafe fn resolve_handle(handle: u32) -> Option<usize> {
    if handle == u32::MAX {
        return None;
    }
    let entity = EntityList::slot((handle & 0x7FFF) as usize)?;
    let identity = memory::read_ptr(entity + ENTITY_IDENTITY)?;
    let flags = memory::read::<u32>(identity + IDENTITY_FLAGS)?;
    if flags & UNSAFE_ENTITY_FLAGS != 0 {
        return None;
    }
    let raw = memory::read::<u32>(identity + IDENTITY_HANDLE)?;
    let serial = (raw >> 15).wrapping_sub(flags & 1);
    ((raw & 0x7FFF) | (serial << 15) == handle).then_some(entity)
}

fn is_knife_def(def: u16) -> bool {
    def == 42 || def == 59 || matches!(def, 500 | 503 | 505..=509 | 512 | 514..=526)
}

fn token_hash(text: &str) -> u32 {
    let data = text.as_bytes();
    let mut hash = 0x31415926u32 ^ data.len() as u32;
    let mut chunks = data.chunks_exact(4);
    for chunk in &mut chunks {
        let mut word = u32::from_le_bytes(chunk.try_into().unwrap()).wrapping_mul(0x5BD1E995);
        word ^= word >> 24;
        hash = hash.wrapping_mul(0x5BD1E995) ^ word.wrapping_mul(0x5BD1E995);
    }
    let tail = chunks.remainder();
    for (i, byte) in tail.iter().enumerate() {
        hash ^= (*byte as u32) << (i * 8);
    }
    if !tail.is_empty() {
        hash = hash.wrapping_mul(0x5BD1E995);
    }
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(0x5BD1E995);
    hash ^ (hash >> 15)
}

/// Syncs live in-game active weapon, knife, and gloves `C_EconItemView` with the equipped
/// `CCSPlayerInventory` loadout item (matching CondomInvChanger `skins.cpp`).
unsafe fn sync_live_entities(
    backend: &Backend,
    inventory: usize,
    owner_account: u32,
    state: &mut InventoryState,
    guard: &MutationGuard,
) {
    let Some(pawn) = Pawn::local().filter(|p| p.alive()) else {
        return;
    };
    let Some(team) = pawn.team().filter(|&t| t == TEAM_T || t == TEAM_CT) else {
        return;
    };
    let get_loadout: FnGetItemInLoadout = std::mem::transmute(backend.get_item_in_loadout);
    let item_id_off = crate::combat::weapon::field("C_EconItemView", "m_iItemID");
    let account_off = crate::combat::weapon::field("C_EconItemView", "m_iAccountID");
    let disallow_soc_off = crate::combat::weapon::field("C_EconItemView", "m_bDisallowSOC");

    // 1. Gloves sync (slot 41)
    if state.added.iter().any(|it| it.slot == SLOT_GLOVES) {
        let target_gloves = get_loadout(inventory, team, SLOT_GLOVES);
        if memory::is_plausible_ptr(target_gloves) {
            if let (Some(id_off), Some(target_def)) = (
                item_id_off,
                memory::read::<u16>(target_gloves + ITEM_DEFINITION),
            ) {
                let target_id = memory::read::<u64>(target_gloves + id_off).unwrap_or(0);
                let gloves_view = pawn.address + PAWN_ECON_GLOVES;
                let current_id = memory::read::<u64>(gloves_view + id_off).unwrap_or(0);
                if target_id != 0 && (current_id != target_id || state.last_gloves_id != target_id)
                {
                    let high = (target_id >> 32) as u32;
                    let low = target_id as u32;
                    guard.write(gloves_view + ITEM_DEFINITION, target_def);
                    guard.write(gloves_view + id_off, target_id);
                    guard.write(gloves_view + ITEM_ID_HIGH, high);
                    guard.write(gloves_view + ITEM_ID_LOW, low);
                    if let Some(acc) = account_off {
                        guard.write(gloves_view + acc, owner_account);
                    }
                    guard.write(gloves_view + ITEM_INITIALIZED, 1u8);
                    guard.write(pawn.address + PAWN_REAPPLY_GLOVES, 1u8);
                    state.last_gloves_id = target_id;
                }
            }
        }
    }

    // 2. Active weapon & knife sync
    let Some(services) = memory::read_ptr(pawn.address + PAWN_WEAPON_SERVICES) else {
        return;
    };
    let Some(active_handle) = memory::read::<u32>(services + WEAPON_SERVICE_ACTIVE) else {
        return;
    };
    let Some(weapon) = resolve_handle(active_handle) else {
        return;
    };
    let item_view = weapon + ECON_ITEM;
    let Some(def_index) = memory::read::<u16>(item_view + ITEM_DEFINITION) else {
        return;
    };
    let holding_knife = is_knife_def(def_index);
    let Some(added) = (if holding_knife {
        state.added.iter().find(|it| it.slot == SLOT_KNIFE)
    } else {
        state.added.iter().find(|it| it.def_index == def_index)
    }) else {
        return;
    };
    let loadout_view = get_loadout(inventory, team, added.slot);
    if !memory::is_plausible_ptr(loadout_view) {
        return;
    }
    let Some(id_off) = item_id_off else {
        return;
    };
    let Some(target_id) = memory::read::<u64>(loadout_view + id_off) else {
        return;
    };
    let current_id = memory::read::<u64>(item_view + id_off).unwrap_or(0);
    if target_id != 0 && (current_id != target_id || def_index != added.def_index) {
        let high = (target_id >> 32) as u32;
        let low = target_id as u32;
        if def_index != added.def_index {
            guard.write(item_view + ITEM_DEFINITION, added.def_index);
        }
        guard.write(item_view + id_off, target_id);
        guard.write(item_view + ITEM_ID_HIGH, high);
        guard.write(item_view + ITEM_ID_LOW, low);
        if let Some(acc) = account_off {
            guard.write(item_view + acc, owner_account);
        }
        if let Some(soc) = disallow_soc_off {
            guard.write(item_view + soc, 0u8);
        }
        guard.write(item_view + ITEM_INITIALIZED, 1u8);

        if holding_knife && def_index != added.def_index {
            if let (Some(model), Some(set_model_fn)) = (
                skin_catalog::model(added.def_index as i16),
                backend.set_model,
            ) {
                if let Ok(path) = CString::new(model) {
                    let call: unsafe extern "system" fn(usize, *const i8) =
                        std::mem::transmute(set_model_fn);
                    call(weapon, path.as_ptr());
                }
            }
            guard.write(
                weapon + ENTITY_SUBCLASS,
                token_hash(&added.def_index.to_string()),
            );
            if let Some(subclass_fn) = backend.update_subclass {
                let call: unsafe extern "system" fn(usize) = std::mem::transmute(subclass_fn);
                call(weapon);
            }
        }

        let mask: u64 = if !holding_knife
            && skin_catalog::paint_kit(added.paint_kit_id).is_some_and(|k| k.legacy_model)
        {
            2
        } else {
            1
        };
        if let (Some(mesh_fn), Some(node)) =
            (backend.set_mesh, memory::read_ptr(weapon + PAWN_SCENE_NODE))
        {
            let call: unsafe extern "system" fn(usize, u64) = std::mem::transmute(mesh_fn);
            call(node, mask);
        }
        if let Some(regen_fn) = backend.regenerate {
            let call: unsafe extern "system" fn(usize, bool) = std::mem::transmute(regen_fn);
            call(weapon + COMPOSITE_OWNER, true);
        }
    }
}

/// Called from `FrameStageNotify` on the engine thread.
pub fn on_frame_stage(stage: i32, state: &GameState) {
    if stage != FRAME_STAGE_NET_UPDATE_END {
        return;
    }
    if SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
        if let Some(backend) = BACKEND.lock().as_ref().copied() {
            let mut st = inv_state().lock();
            if let Some((_, inventory)) = unsafe { local_inventory(&backend) } {
                unsafe { remove_all_added(&backend, inventory, &mut st) };
            } else {
                st.added.clear();
            }
            st.fingerprint = 0;
        }
        SHUTDOWN_COMPLETE.store(true, Ordering::Release);
        return;
    }

    if BACKEND.lock().is_none() {
        // client.dll and its schema may become ready after the first frame.
        // Retry here instead of leaving the changer dead until process restart.
        let _ = initialize();
    }
    let Some(backend) = BACKEND.lock().as_ref().copied() else {
        status::update(status::BACKEND_MISSING, 0, 0, 0);
        return;
    };
    let Some((allow_writes, skins_cfg)) = state
        .try_settings()
        .map(|s| (s.misc.allow_writes, s.skins.clone()))
    else {
        return;
    };
    if !allow_writes || !mutation::is_allowed() {
        LAST_STAGE.store(STAGE_WRITES_BLOCKED, Ordering::Relaxed);
        status::update(status::WRITES_BLOCKED, 0, 0, 0);
        return;
    }
    let Some(guard) = mutation::acquire() else {
        return;
    };
    let Some((manager, inventory)) = (unsafe { local_inventory(&backend) }) else {
        status::update(status::BACKEND_MISSING, 0, 0, 0);
        return;
    };
    let mut st = inv_state().lock();

    if !skins_cfg.enabled {
        if !st.added.is_empty() {
            unsafe { remove_all_added(&backend, inventory, &mut st) };
            st.fingerprint = 0;
        }
        LAST_STAGE.store(STAGE_DISABLED, Ordering::Relaxed);
        status::update(status::DISABLED, 0, 0, 0);
        return;
    }

    let fp = fingerprint_settings(&skins_cfg);
    if fp != st.fingerprint {
        status::update(status::APPLYING, skins_cfg.applied.len(), st.added.len(), 0);
        unsafe {
            remove_all_added(&backend, inventory, &mut st);
            let Some((owner, type_cache)) = resolve_type_cache(&backend, inventory) else {
                LAST_STAGE.store(STAGE_NO_TYPE_CACHE, Ordering::Relaxed);
                status::update(status::BACKEND_MISSING, 0, 0, 0);
                return;
            };
            let get_schema: FnGetItemSchema = std::mem::transmute(backend.get_item_schema);
            let schema = get_schema();
            if !memory::is_plausible_ptr(schema) {
                LAST_STAGE.store(STAGE_NO_SCHEMA, Ordering::Relaxed);
                status::update(status::BACKEND_MISSING, 0, 0, 0);
                return;
            }
            let (mut next_id, mut next_inv) = highest_ids(type_cache);
            if next_id < 20_000 {
                next_id = 20_000;
            }
            if next_inv < 1 {
                next_inv = 1;
            }

            let mut desired: Vec<AppliedSkin> = skins_cfg.applied.clone();
            if skins_cfg.knife.def_index > 0 {
                desired.push(skins_cfg.knife.clone());
            }
            if skins_cfg.gloves.def_index > 0 {
                desired.push(skins_cfg.gloves.clone());
            }
            if skins_cfg.agent_enabled && skins_cfg.agent_def_index > 0 {
                desired.push(AppliedSkin {
                    def_index: skins_cfg.agent_def_index,
                    ..AppliedSkin::default()
                });
            }
            LAST_DESIRED.store(desired.len(), Ordering::Relaxed);

            for skin in &desired {
                if let Some(added) = add_and_equip(
                    &backend,
                    manager,
                    inventory,
                    owner,
                    type_cache,
                    schema,
                    skin,
                    &mut next_id,
                    &mut next_inv,
                    &guard,
                ) {
                    st.added.push(added);
                }
            }
            st.fingerprint = fp;
        }
    }

    LAST_STAGE.store(STAGE_OK, Ordering::Relaxed);

    if !st.added.is_empty() {
        status::update(
            status::FIELDS_MATCH,
            st.added.len(),
            st.added.len(),
            STAT_EQUIPPED.load(Ordering::Relaxed) as usize,
        );
        if let Some(owner) = unsafe { memory::read::<SoId>(inventory + INV_OWNER_OFFSET) } {
            unsafe {
                sync_live_entities(&backend, inventory, owner.id as u32, &mut st, &guard);
            }
        }
    } else {
        status::update(status::NO_TARGETS, 0, 0, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn econ_meta_bitfield_packs_origin_quality_level_and_rarity() {
        let packed = pack_econ_meta(8, 9, 1, 6);
        assert_eq!(packed & 0x1F, 8);
        assert_eq!((packed >> 5) & 0x0F, 9);
        assert_eq!((packed >> 9) & 0x03, 1);
        assert_eq!((packed >> 11) & 0x0F, 6);
        assert_eq!((packed >> 15) & 0x01, 0);
    }

    #[test]
    fn loadout_targets_map_weapons_knives_gloves_and_agents() {
        assert_eq!(loadout_targets(7), Some((15, &[TEAM_T][..])));
        assert_eq!(loadout_targets(16), Some((15, &[TEAM_CT][..])));
        assert_eq!(loadout_targets(9), Some((18, &[TEAM_T, TEAM_CT][..])));
        assert_eq!(
            loadout_targets(507),
            Some((SLOT_KNIFE, &[TEAM_T, TEAM_CT][..]))
        );
        assert_eq!(
            loadout_targets(5030),
            Some((SLOT_GLOVES, &[TEAM_T, TEAM_CT][..]))
        );
        assert_eq!(
            loadout_targets(4726),
            Some((SLOT_AGENT, &[TEAM_T, TEAM_CT][..]))
        );
        assert_eq!(loadout_targets(0), None);
    }
}
