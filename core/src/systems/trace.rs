// Config block: MASK_SOLID, TRACE_SURFACE_STRIDE, TRACE_SURFACE_LIMIT; вся геометрия —
// Source 2 world trace wrapper.
//
// Только чтение мира: вызываются игровые trace-функции, никаких записей.
use crate::math::Vec3;
use crate::pattern::Pattern;
use crate::{memory, modules};
use parking_lot::Mutex;
use std::sync::OnceLock;
use yandere_config::offsets::{ENTITY_IDENTITY, IDENTITY_FLAGS, IDENTITY_HANDLE};
use yandere_config::signatures::{
    SIG_TRACE_CREATE, SIG_TRACE_GET_INFO, SIG_TRACE_INIT_DATA, SIG_TRACE_INIT_FILTER,
    SIG_TRACE_INIT_INFO,
};

/// MASK_SOLID: solid world + players + windows.
pub const MASK_SOLID: u64 = 0x2014003;
pub const MASK_SHOT: u64 = 0x1c3003;
const BULLET_EVALUATE_RVA: usize = 0x8859b0;
const TRACE_DESTROY_RVA: usize = 0x87FE10;
const MAX_NATIVE_TRACE_ENTRIES: i32 = 512;
type FnBullet = unsafe extern "system" fn(*mut TraceData, f32, f32, f32, i32, i32, usize);
// Store an address rather than native raw pointers in the Send mutex state.
// One stable allocation is retained for the payload lifetime; no static TLS.
static BULLET_STORAGE: std::sync::Mutex<Option<usize>> = std::sync::Mutex::new(None);

// Native caller 0x88819F constructs the object; 0x8896E8 destroys it with this ABI.
// Drop executes on every return, including failed traces and grown native buffers.
struct TraceLifetime(*mut TraceData, unsafe extern "system" fn(*mut TraceData));
impl Drop for TraceLifetime {
    fn drop(&mut self) {
        unsafe { (self.1)(self.0) }
    }
}
fn trace_destructor() -> Option<unsafe extern "system" fn(*mut TraceData)> {
    if modules::build_supported() != Some(true) {
        return None;
    }
    let at = modules::module_base("client.dll")? + TRACE_DESTROY_RVA;
    unsafe {
        (crate::memory::read::<[u8; 15]>(at)?
            == [
                0x48, 0x89, 0x5c, 0x24, 8, 0x48, 0x89, 0x74, 0x24, 0x10, 0x57, 0x48, 0x83, 0xec,
                0x20,
            ])
        .then(|| std::mem::transmute(at))
    }
}
fn valid_trace_records(data: &TraceData) -> bool {
    data.hit_count >= 0
        && data.hit_count <= data.hit_capacity
        && data.hit_capacity <= MAX_NATIVE_TRACE_ENTRIES
        && data.surface_count >= 0
        && data.surface_count <= MAX_NATIVE_TRACE_ENTRIES
        && (data.hit_count == 0
            || unsafe {
                crate::memory::validate_range(
                    data.trace_info as usize,
                    data.hit_count as usize * std::mem::size_of::<TraceInfo>(),
                )
            })
        && (data.surface_count == 0
            || unsafe {
                crate::memory::validate_range(
                    data.array_ptr as usize,
                    data.surface_count as usize * TRACE_SURFACE_STRIDE,
                )
            })
}

// A bounded snapshot of the last target-penetration attempt. Formatting belongs
// to the periodic diagnostic reader, never to the native trace callback.
#[derive(Clone, Copy, Debug)]
struct AutowallDiagnostic {
    stage: &'static str,
    eye: Vec3,
    direction: Vec3,
    range: f32,
    skip: usize,
    target: usize,
    team: i32,
    damage: f32,
    power: f32,
    modifier: f32,
    // array_ptr, trace_info, hit_count, hit_capacity before/after BulletEvaluate.
    layouts: [(usize, usize, i32, i32); 2],
    // damage, end fraction, surface index, record handle, flags.
    records: [(f32, f32, u16, u16, u8); 8],
    contact: Option<usize>,
    hit_handle: Option<u32>,
    hit_entity: Option<usize>,
    result: Option<f32>,
}

static AUTOWALL_DIAGNOSTIC: std::sync::Mutex<Option<AutowallDiagnostic>> =
    std::sync::Mutex::new(None);

pub fn autowall_diagnostics() -> String {
    let snapshot = match AUTOWALL_DIAGNOSTIC.try_lock() {
        Ok(snapshot) => *snapshot,
        Err(_) => return "aw_last=busy".into(),
    };
    let Some(d) = snapshot else {
        return "aw_last=not_called".into();
    };
    format!(
        "aw_last={} eye={:?} direction={:?} range={} skip=0x{:x} target=0x{:x} team={} damage={} power={} modifier={} layouts(array,info,count,capacity)={:?} records(damage,end,surface,handle,flags)={:?} contact={:?} hit_handle={:?} hit_slot={:?} hit_entity={:?} result={:?}",
        d.stage, d.eye, d.direction, d.range, d.skip, d.target, d.team,
        d.damage, d.power, d.modifier, d.layouts, d.records, d.contact, d.hit_handle,
        d.hit_handle.filter(|&handle| handle != u32::MAX).map(|handle| handle & 0x7fff),
        d.hit_entity, d.result
    )
}

fn bullet_layout(data: &TraceData) -> (usize, usize, i32, i32) {
    (
        data.array_ptr as usize,
        data.trace_info as usize,
        data.hit_count,
        data.hit_capacity,
    )
}

/// Native post-surface damage. Native reallocation is supported and cleaned up.
pub fn penetration_damage(
    eye: Vec3,
    delta: Vec3,
    pawn: usize,
    team: i32,
    damage: f32,
    power: f32,
    modifier: f32,
) -> Option<f32> {
    if modules::build_supported() != Some(true)
        || !is_live_trace_context(pawn)
        || ![
            eye.x, eye.y, eye.z, delta.x, delta.y, delta.z, damage, power, modifier,
        ]
        .iter()
        .all(|v| v.is_finite())
        || damage <= 0.0
        || power <= 0.0
        || modifier <= 0.0
        || modifier > 1.0
        || delta.length_sqr() < 0.0001
        || !delta.length_sqr().is_finite()
    {
        return None;
    }
    let base = modules::module_base("client.dll")?;
    if unsafe { crate::memory::read::<[u8; 5]>(base + BULLET_EVALUATE_RVA) }
        != Some([0x40, 0x53, 0x57, 0x41, 0x56])
    {
        return None;
    }
    let fns = functions();
    let (init, filter, create) = (fns.init_data?, fns.init_filter?, fns.create?);
    let destroy = trace_destructor()?;
    {
        let mut storage = BULLET_STORAGE.try_lock().ok()?;
        let pointer = storage.get_or_insert_with(|| {
            Box::into_raw(Box::new(unsafe { std::mem::zeroed::<TraceData>() })) as usize
        });
        unsafe {
            let data = &mut *(*pointer as *mut TraceData);
            init(data);
            let _lifetime = TraceLifetime(data, destroy);
            let mut trace_filter: TraceFilter = std::mem::zeroed();
            filter(&mut trace_filter, pawn, 0x1c300b, 3, 15);
            create(data, eye, delta, &mut trace_filter, 4, true);
            if !valid_trace_records(data) || data.hit_count == 0 {
                return None;
            }
            let call: FnBullet = std::mem::transmute(base + BULLET_EVALUATE_RVA);
            call(data, damage, power, modifier, 4, team, 0);
            if !valid_trace_records(data) || data.hit_count == 0 {
                return None;
            }
            remaining_surface_damage(std::slice::from_raw_parts(
                data.trace_info,
                data.hit_count as usize,
            ))
        }
    }
}

/// Multi-surface target autowall: traces full weapon `range` from `eye` along
/// `direction` and walks `BulletEvaluate` records until `target_pawn` is hit.
pub fn autowall_damage(
    eye: Vec3,
    direction: Vec3,
    range: f32,
    skip_pawn: usize,
    target_pawn: usize,
    team: i32,
    damage: f32,
    power: f32,
    modifier: f32,
) -> Option<f32> {
    let mut diagnostic = AutowallDiagnostic {
        stage: "invalid_input_or_build",
        eye,
        direction,
        range,
        skip: skip_pawn,
        target: target_pawn,
        team,
        damage,
        power,
        modifier,
        layouts: [(0, 0, 0, 0); 2],
        records: [(0.0, 0.0, 0, 0, 0); 8],
        contact: None,
        hit_handle: None,
        hit_entity: None,
        result: None,
    };
    let result = (|| {
        if modules::build_supported() != Some(true)
            || target_pawn == 0
            || ![
                eye.x,
                eye.y,
                eye.z,
                direction.x,
                direction.y,
                direction.z,
                range,
                damage,
                power,
                modifier,
            ]
            .iter()
            .all(|v| v.is_finite())
            || range <= 1.0
            || damage <= 0.0
            || power <= 0.0
            || modifier <= 0.0
            || modifier > 1.0
            || direction.length_sqr() < 0.0001
            || !direction.length_sqr().is_finite()
        {
            return None;
        }
        diagnostic.stage = "map_or_skip_invalid";
        if !is_live_trace_context(skip_pawn) {
            return None;
        }
        let trace_delta = direction.normalized().scale(range);
        diagnostic.stage = "client_unavailable";
        let base = modules::module_base("client.dll")?;
        diagnostic.stage = "bullet_signature_mismatch";
        if unsafe { crate::memory::read::<[u8; 5]>(base + BULLET_EVALUATE_RVA) }
            != Some([0x40, 0x53, 0x57, 0x41, 0x56])
        {
            return None;
        }
        let fns = functions();
        diagnostic.stage = "trace_functions_unavailable";
        let (init, filter, create, init_info, get_info) = (
            fns.init_data?,
            fns.init_filter?,
            fns.create?,
            fns.init_info?,
            fns.get_info?,
        );
        let destroy = trace_destructor()?;
        {
            diagnostic.stage = "storage_busy_or_poisoned";
            let mut storage = BULLET_STORAGE.try_lock().ok()?;
            let pointer = storage.get_or_insert_with(|| {
                Box::into_raw(Box::new(unsafe { std::mem::zeroed::<TraceData>() })) as usize
            });
            unsafe {
                let data = &mut *(*pointer as *mut TraceData);
                init(data);
                let _lifetime = TraceLifetime(data, destroy);
                let mut trace_filter: TraceFilter = std::mem::zeroed();
                filter(&mut trace_filter, skip_pawn, 0x1c300b, 3, 15);
                create(data, eye, trace_delta, &mut trace_filter, 4, true);
                diagnostic.layouts[0] = bullet_layout(data);
                diagnostic.stage = "trace_storage_changed";
                if !valid_trace_records(data) || data.hit_count == 0 {
                    diagnostic.stage = "trace_contact_count_invalid";
                    return None;
                }
                let call: FnBullet = std::mem::transmute(base + BULLET_EVALUATE_RVA);
                call(data, damage, power, modifier, 4, team, 0);
                diagnostic.layouts[1] = bullet_layout(data);
                diagnostic.stage = "bullet_storage_changed";
                if !valid_trace_records(data) || data.hit_count == 0 {
                    diagnostic.stage = "bullet_contact_count_invalid";
                    return None;
                }
                let records = std::slice::from_raw_parts(data.trace_info, data.hit_count as usize);
                for (out, entry) in diagnostic.records.iter_mut().zip(records) {
                    *out = (
                        entry.damage,
                        entry.end_frac,
                        entry.surf_start,
                        entry.handle,
                        entry.flags,
                    );
                }
                let (damage, stage) = target_record_damage(records, |entry| {
                    let contact_ix = entry.handle as usize;
                    diagnostic.contact = Some(contact_ix);
                    diagnostic.hit_handle = None;
                    diagnostic.hit_entity = None;
                    if contact_ix >= data.surface_count as usize {
                        return false;
                    }
                    let hit_entity = decoded_contact_entity(data, entry, init_info, get_info);
                    diagnostic.hit_entity = hit_entity;
                    hit_entity == Some(target_pawn)
                });
                diagnostic.stage = stage;
                Some(damage)
            }
        }
    })();
    diagnostic.result = result;
    if let Ok(mut snapshot) = AUTOWALL_DIAGNOSTIC.try_lock() {
        *snapshot = Some(diagnostic);
    }
    result
}
fn target_record_damage(
    records: &[TraceInfo],
    mut is_target_contact: impl FnMut(&TraceInfo) -> bool,
) -> (f32, &'static str) {
    for entry in records {
        // Exit records are not entity contacts; their damage must not terminate
        // the search before the next entry. Only entry damage can hit a target.
        if entry.flags & 1 != 0 {
            continue;
        }
        if !entry.damage.is_finite() || entry.damage <= 0.0 {
            return (0.0, "record_damage_invalid_or_exhausted");
        }
        // Native reader 0x8891E1 uses the full u16 at +0x12 as array index.
        // The 0x7fff mask belongs to entity handles, not this contact index.
        if is_target_contact(entry) {
            return (entry.damage, "target_hit");
        }
    }
    (0.0, "target_not_in_records")
}

// Surface storage is opaque. Resolve its contact through the same native decoder
// as ordinary shot traces instead of interpreting +0x2C as an entity handle.
unsafe fn decoded_contact_entity(
    data: *mut TraceData,
    entry: &TraceInfo,
    init_info: FnInitInfo,
    get_info: FnGetInfo,
) -> Option<usize> {
    let index = entry.handle as usize;
    if (*data).array_ptr.is_null()
        || (*data).surface_count <= 0
        || index >= (*data).surface_count as usize
        || !entry.start_frac.is_finite()
        || !(0.0..=1.0).contains(&entry.start_frac)
    {
        return None;
    }
    let mut result = GameTrace::empty();
    init_info(&mut result);
    get_info(
        data,
        &mut result,
        entry.start_frac,
        (*data).array_ptr.add(index * TRACE_SURFACE_STRIDE),
    );
    (result.hit_entity as usize != 0).then_some(result.hit_entity as usize)
}
fn remaining_surface_damage(records: &[TraceInfo]) -> Option<f32> {
    for entry in records {
        if !entry.damage.is_finite()
            || !entry.end_frac.is_finite()
            || !(0.0..=1.0).contains(&entry.end_frac)
        {
            return None;
        }
        if entry.damage <= 0.0 {
            return Some(0.0);
        }
        if entry.flags & 1 != 0 {
            return Some(if entry.end_frac < 1.0 {
                entry.damage
            } else {
                0.0
            });
        }
    }
    Some(0.0)
}

#[repr(C)]
struct Ray {
    mins: Vec3,
    maxs: Vec3,
    padding: [u8; 0x10],
    kind: u8,
    tail: [u8; 7],
}
type FnShape = unsafe extern "system" fn(
    usize,
    *const Ray,
    *const Vec3,
    *const Vec3,
    *mut TraceFilter,
    *mut GameTrace,
);
#[repr(C)]
struct BboxCollision {
    mins: Vec3,
    maxs: Vec3,
}
type FnTracePlayerBbox = unsafe extern "system" fn(
    usize,
    *mut GameTrace,
    *const Vec3,
    *const Vec3,
    *const BboxCollision,
    *const TraceFilter,
);
type FnSetCollisionFilter = unsafe extern "system" fn(*mut TraceFilter, usize, u64, i32);
static SHOT_FNS: OnceLock<(FnShape, FnInitFilter)> = OnceLock::new();
static BBOX_FNS: OnceLock<(FnTracePlayerBbox, FnSetCollisionFilter, usize)> = OnceLock::new();

/// Bind on initialization worker; never scan DLLs on an interactive trace call.
pub fn initialize_shot_trace() -> bool {
    if modules::build_supported() != Some(true) {
        return false;
    }
    if SHOT_FNS.get().is_none() {
        let Some(shape) =
            crate::pattern::scan_module("client.dll", yandere_config::signatures::SIG_TRACE_SHAPE)
        else {
            return false;
        };
        let Some(filter) = crate::pattern::scan_module("client.dll", SIG_TRACE_INIT_FILTER) else {
            return false;
        };
        let _ = SHOT_FNS.set(unsafe { (std::mem::transmute(shape), std::mem::transmute(filter)) });
    }
    if BBOX_FNS.get().is_none() {
        if let (Some(bbox), Some(filter_call), Some(ctx_site)) = (
            crate::pattern::scan_module(
                "client.dll",
                yandere_config::signatures::SIG_TRACE_PLAYER_BBOX,
            ),
            crate::pattern::scan_module(
                "client.dll",
                yandere_config::signatures::SIG_TRACE_FILTER_SET_COLLISION,
            ),
            crate::pattern::scan_module(
                "client.dll",
                yandere_config::signatures::SIG_TRACE_PLAYER_BBOX_CTX,
            ),
        ) {
            if let (Some(rel), Some(ctx_off)) = (
                unsafe { crate::memory::read::<i32>(filter_call + 9) },
                unsafe { crate::memory::read::<u32>(ctx_site + 3) },
            ) {
                let set_filter = (filter_call + 13).wrapping_add(rel as isize as usize);
                let ctx_off = ctx_off as usize;
                if crate::memory::is_plausible_ptr(set_filter)
                    && (0x100..=0x2000).contains(&ctx_off)
                {
                    let _ = BBOX_FNS.set(unsafe {
                        (
                            std::mem::transmute(bbox),
                            std::mem::transmute(set_filter),
                            ctx_off,
                        )
                    });
                }
            }
        }
    }
    true
}

/// Closest-hit ray query including entities. The old penetration/world collector
/// is retained for existing movement callers; it is not a visibility query.
pub fn shot_trace_checked(from: Vec3, delta: Vec3, skip_pawn: usize) -> Option<TraceResult> {
    if modules::build_supported() != Some(true) || !is_live_trace_context(skip_pawn) {
        return None;
    }
    let &(shape, filter) = SHOT_FNS.get()?;
    let manager = unsafe {
        crate::memory::read_ptr(
            modules::module_base("client.dll")? + yandere_config::offsets::DW_GAME_TRACE_MANAGER,
        )?
    };
    if !crate::memory::is_plausible_ptr(manager) {
        return None;
    }
    shape_with(shape, filter, manager, from, delta, skip_pawn)
}

/// Swept axis-aligned box, using the same native TraceShape ABI as shot rays.
/// Ray kind 2 and local mins/maxs match the supplied build-14201 SDK.
pub fn hull_trace_checked(
    from: Vec3,
    delta: Vec3,
    mins: Vec3,
    maxs: Vec3,
    skip_pawn: usize,
    mask: u64,
) -> Option<TraceResult> {
    if modules::build_supported() != Some(true) || !is_live_trace_context(skip_pawn) {
        return None;
    }
    let &(shape, init_filter) = SHOT_FNS.get()?;
    let end = from.add(delta);
    if ![from, end, mins, maxs]
        .iter()
        .all(|v| v.x.is_finite() && v.y.is_finite() && v.z.is_finite())
        || mins.x >= maxs.x
        || mins.y >= maxs.y
        || mins.z >= maxs.z
    {
        return None;
    }
    let manager = unsafe {
        memory::read_ptr(
            modules::module_base("client.dll")? + yandere_config::offsets::DW_GAME_TRACE_MANAGER,
        )?
    };
    unsafe {
        let ray = Ray {
            mins,
            maxs,
            kind: 2,
            padding: [0; 0x10],
            tail: [0; 7],
        };
        let mut filter: TraceFilter = std::mem::zeroed();
        let mut result: GameTrace = std::mem::zeroed();
        init_filter(&mut filter, skip_pawn, mask, 4, 7);
        shape(manager, &ray, &from, &end, &mut filter, &mut result);
        let fraction = result.fraction;
        (fraction.is_finite() && (0.0..=1.0).contains(&fraction)).then_some(TraceResult {
            fraction,
            normal: result.normal,
            hit_entity: result.hit_entity as usize,
            all_solid: result.all_solid,
        })
    }
}

/// Native `CPlayer_MovementServices::TracePlayerBBox` (build 14201, `wallbang-main` ABI):
/// uses the scanned movement-services context, schema collision mask, and collision group 11.
/// Falls back to `hull_trace_checked` if `BBOX_FNS` or `movement_services` is unavailable.
pub fn player_bbox_trace_checked(
    from: Vec3,
    delta: Vec3,
    mins: Vec3,
    maxs: Vec3,
    pawn: usize,
) -> Option<TraceResult> {
    player_bbox_trace_with_mask(from, delta, mins, maxs, pawn, None)
}

/// Calls CS2's own `TracePlayerBBox` using the verified `services + context_offset`
/// (`0x7B0` on build 14201) and schema-resolved `m_nInteractsWith` mask (fallback `0x20`).
pub fn player_bbox_trace_with_mask(
    from: Vec3,
    delta: Vec3,
    mins: Vec3,
    maxs: Vec3,
    pawn: usize,
    interact_mask: Option<u64>,
) -> Option<TraceResult> {
    if modules::build_supported() != Some(true) || !is_live_trace_context(pawn) {
        return None;
    }
    let end = from.add(delta);
    if ![from, end, mins, maxs]
        .iter()
        .all(|v| v.x.is_finite() && v.y.is_finite() && v.z.is_finite())
        || mins.x >= maxs.x
        || mins.y >= maxs.y
        || mins.z >= maxs.z
    {
        return None;
    }
    if let Some(&(trace_bbox, set_filter, ctx_offset)) = BBOX_FNS.get() {
        let services =
            unsafe { memory::read_ptr(pawn + yandere_config::offsets::PAWN_MOVEMENT_SERVICES) };
        if let Some(services) = services.filter(|&p| memory::is_plausible_ptr(p)) {
            let mut mask = interact_mask.filter(|&m| m != 0).unwrap_or(0x20);
            let flags = unsafe { memory::read::<u32>(pawn + yandere_config::offsets::PAWN_FLAGS) }
                .unwrap_or(0);
            if flags & 0x10 != 0 {
                mask |= 0x20;
            }
            unsafe {
                let bbox = BboxCollision { mins, maxs };
                let mut filter: TraceFilter = std::mem::zeroed();
                // The cached native path compares candidate hits against the incoming
                // fraction (client 14201, RVA 0x8E0CD0); zero rejects every later hit.
                let mut result = GameTrace::empty();
                set_filter(&mut filter, pawn, mask, 11);
                trace_bbox(
                    services + ctx_offset,
                    &mut result,
                    &from,
                    &end,
                    &bbox,
                    &filter,
                );
                let fraction = result.fraction;
                return (fraction.is_finite() && (0.0..=1.0).contains(&fraction)).then_some(
                    TraceResult {
                        fraction,
                        normal: result.normal,
                        hit_entity: result.hit_entity as usize,
                        all_solid: result.all_solid,
                    },
                );
            }
        }
    }
    hull_trace_checked(from, delta, mins, maxs, pawn, MASK_SOLID)
}

fn shape_with(
    shape: FnShape,
    init_filter: FnInitFilter,
    manager: usize,
    from: Vec3,
    delta: Vec3,
    skip_pawn: usize,
) -> Option<TraceResult> {
    let end = from.add(delta);
    if ![from.x, from.y, from.z, end.x, end.y, end.z]
        .iter()
        .all(|v| v.is_finite())
    {
        return None;
    }
    unsafe {
        let ray: Ray = std::mem::zeroed();
        let mut filter: TraceFilter = std::mem::zeroed();
        let mut result: GameTrace = std::mem::zeroed();
        init_filter(&mut filter, skip_pawn, MASK_SHOT, 4, 7);
        shape(manager, &ray, &from, &end, &mut filter, &mut result);
        let fraction = result.fraction;
        (fraction.is_finite() && (0.0..=1.0).contains(&fraction)).then_some(TraceResult {
            fraction,
            normal: result.normal,
            hit_entity: result.hit_entity as usize,
            all_solid: result.all_solid,
        })
    }
}
/// Размер одной записи поверхности внутри trace-массива.
const TRACE_SURFACE_STRIDE: usize = 0x38;
/// Индекс поверхности должен быть меньше этого значения.
const TRACE_SURFACE_LIMIT: usize = 0x80;
/// Максимальное количество слотов в массиве трассы (как в C++ вызове create(..., 4, true)).
const TRACE_MAX_SURFACES: usize = 4;

#[repr(C)]
struct TraceInfo {
    start_frac: f32,
    end_frac: f32,
    damage: f32,
    max_secondary_traces: i32,
    surf_start: u16,
    handle: u16,
    flags: u8,
    _pad: [u8; 3],
}

#[repr(C, align(16))]
struct TraceData {
    surface_count: i32,
    _pad4: [u8; 4],
    array_ptr: *mut u8,
    _pad10: [u8; 0x1C10],
    hit_count: i32,
    _pad1c24: [u8; 0x4],
    trace_info: *mut TraceInfo,
    hit_capacity: i32,
    _pad_rest: [u8; 0x12C],
}

const _: () = {
    // Native trace_data layout (amphs systems.hpp): embedded surface array at
    // +0x18 and hit array at +0x1C38, record count at +0x1C20.
    assert!(std::mem::offset_of!(TraceData, array_ptr) == 0x08);
    assert!(std::mem::offset_of!(TraceData, hit_count) == 0x1C20);
    assert!(std::mem::offset_of!(TraceData, trace_info) == 0x1C28);
    assert!(std::mem::offset_of!(TraceData, hit_capacity) == 0x1C30);
    assert!(std::mem::size_of::<TraceData>() == 0x1D60);
};

#[repr(C, align(16))]
struct TraceFilter {
    data: [u8; 164],
}

/// Build-14201 native layout: `fraction` at +0xAC, `all_solid` at +0xBB.
/// Verified in TracePlayerBBox at RVA 0x8E0CD0 / 0x8E0CF1.
/// Retain 0x110 bytes for native output and 16-byte alignment.
#[repr(C, align(16))]
struct GameTrace {
    surface: *mut u8,
    hit_entity: *mut u8,
    hitbox_data: *mut u8,
    _pad1: [u8; 0x38],
    contents: u64,
    _pad2: [u8; 0x20],
    start_pos: Vec3,
    end_pos: Vec3,
    normal: Vec3,
    position: Vec3,
    _pad3: [u8; 0x04],
    fraction: f32,
    _pad4: [u8; 0x0B],
    all_solid: bool,
    _pad5: [u8; 0x4C],
}

impl GameTrace {
    fn empty() -> Self {
        let mut trace: Self = unsafe { std::mem::zeroed() };
        trace.fraction = 1.0;
        trace
    }
}

const _: () = {
    assert!(std::mem::offset_of!(GameTrace, contents) == 0x50);
    assert!(std::mem::offset_of!(GameTrace, start_pos) == 0x78);
    assert!(std::mem::offset_of!(GameTrace, normal) == 0x90);
    assert!(std::mem::offset_of!(GameTrace, fraction) == 0xAC);
    assert!(std::mem::offset_of!(GameTrace, all_solid) == 0xBB);
    assert!(std::mem::size_of::<GameTrace>() >= 0x108);
};

type FnInitData = unsafe extern "system" fn(*mut TraceData);
type FnInitInfo = unsafe extern "system" fn(*mut GameTrace);
type FnInitFilter = unsafe extern "system" fn(*mut TraceFilter, usize, u64, i32, i32) -> *mut u8;
// Local RVA 0x883380 has no boolean return contract; use the output hit count.
type FnCreate = unsafe extern "system" fn(*mut TraceData, Vec3, Vec3, *mut TraceFilter, i32, bool);
type FnGetInfo = unsafe extern "system" fn(*mut TraceData, *mut GameTrace, f32, *mut u8);

#[derive(Clone, Copy, Default)]
struct TraceFns {
    destroy: Option<unsafe extern "system" fn(*mut TraceData)>,
    init_data: Option<FnInitData>,
    init_info: Option<FnInitInfo>,
    init_filter: Option<FnInitFilter>,
    create: Option<FnCreate>,
    get_info: Option<FnGetInfo>,
}

#[derive(Clone, Copy, Debug)]
pub struct TraceResult {
    pub fraction: f32,
    pub normal: Vec3,
    pub hit_entity: usize,
    pub all_solid: bool,
}

impl Default for TraceResult {
    fn default() -> Self {
        Self {
            fraction: 1.0,
            normal: Vec3::default(),
            hit_entity: 0,
            all_solid: false,
        }
    }
}

/// Резолвит пять trace-функций один раз; `None`-поля означают, что подпись не
/// нашлась и трассировка недоступна (edgejump/jumpbug тогда просто не работают).
static FNS: Mutex<Option<TraceFns>> = Mutex::new(None);
fn functions() -> TraceFns {
    if let Some(fns) = *FNS.lock() {
        return fns;
    }
    bind_world_trace()
}
pub fn initialize_world_trace() -> bool {
    bind_world_trace();
    available()
}
fn bind_world_trace() -> TraceFns {
    if let Some(fns) = *FNS.lock() {
        return fns;
    }
    // Missing modules during startup are transient, not a permanent failed binding.
    let Some(base) = modules::module_base("client.dll") else {
        return TraceFns::default();
    };
    let Some(size) = modules::module_size("client.dll") else {
        return TraceFns::default();
    };
    let resolve = |text: &str| -> usize {
        Pattern::parse(text)
            .and_then(|pattern| pattern.scan(base, size))
            .unwrap_or(0)
    };
    let fns = TraceFns {
        destroy: trace_destructor(),
        init_data: unsafe {
            std::mem::transmute::<usize, Option<FnInitData>>(resolve(SIG_TRACE_INIT_DATA))
        },
        init_info: unsafe {
            std::mem::transmute::<usize, Option<FnInitInfo>>(resolve(SIG_TRACE_INIT_INFO))
        },
        init_filter: unsafe {
            std::mem::transmute::<usize, Option<FnInitFilter>>(resolve(SIG_TRACE_INIT_FILTER))
        },
        create: unsafe {
            std::mem::transmute::<usize, Option<FnCreate>>(resolve(SIG_TRACE_CREATE))
        },
        get_info: unsafe {
            std::mem::transmute::<usize, Option<FnGetInfo>>(resolve(SIG_TRACE_GET_INFO))
        },
    };
    if fns.destroy.is_some()
        && fns.init_data.is_some()
        && fns.init_info.is_some()
        && fns.init_filter.is_some()
        && fns.create.is_some()
        && fns.get_info.is_some()
    {
        *FNS.lock() = Some(fns);
    }
    fns
}

/// Порт `world_trace::get()`: все пять функций обязательны.
#[inline]
pub fn available() -> bool {
    let fns = functions();
    fns.destroy.is_some()
        && fns.init_data.is_some()
        && fns.init_info.is_some()
        && fns.init_filter.is_some()
        && fns.create.is_some()
        && fns.get_info.is_some()
}

/// 1:1 порт `world_trace::trace`: трассирует отрезок `from -> from+delta`,
/// пропуская `skip_pawn`. Возвращает fraction и нормаль поверхности.
pub fn trace(from: Vec3, delta: Vec3, skip_pawn: usize, mask: u64) -> TraceResult {
    trace_checked(from, delta, skip_pawn, mask).unwrap_or_default()
}

fn is_live_trace_context(skip_pawn: usize) -> bool {
    if !crate::engine::is_in_map() {
        return false;
    }
    if skip_pawn == 0 {
        return true;
    }
    checked_trace_entity(skip_pawn, |index| unsafe {
        crate::entity::EntityList::slot(index)
    })
}

fn checked_trace_entity(entity: usize, resolve_slot: impl FnOnce(usize) -> Option<usize>) -> bool {
    if !memory::is_plausible_ptr(entity) {
        return false;
    }
    unsafe {
        if !memory::read::<usize>(entity).is_some_and(memory::is_plausible_ptr) {
            return false;
        }
        let Some(identity) = memory::read::<usize>(entity + ENTITY_IDENTITY)
            .filter(|&identity| memory::is_plausible_ptr(identity))
        else {
            return false;
        };
        // Native InitTraceFilter calls GetEntityHandle (client 14201 RVA 0x9DCF60):
        // it dereferences identity+0x10/+0x30 even when a stale entity's vtable is valid.
        let Some(handle) = memory::read::<u32>(identity + IDENTITY_HANDLE) else {
            return false;
        };
        if handle == u32::MAX
            || memory::read::<u32>(identity + IDENTITY_FLAGS).is_none()
            || memory::read::<usize>(identity) != Some(entity)
            || resolve_slot((handle & 0x7fff) as usize) != Some(entity)
        {
            return false;
        }
        // Reject a changed/recycled identity immediately before entering native code.
        memory::read::<usize>(entity + ENTITY_IDENTITY) == Some(identity)
            && memory::read::<u32>(identity + IDENTITY_HANDLE) == Some(handle)
            && memory::read::<usize>(identity) == Some(entity)
    }
}

/// Checked variant: unavailable functions, invalid surfaces and failed creation are unknown.
pub fn trace_checked(from: Vec3, delta: Vec3, skip_pawn: usize, mask: u64) -> Option<TraceResult> {
    if !is_live_trace_context(skip_pawn) {
        return None;
    }
    trace_with(functions(), from, delta, skip_pawn, mask)
}

fn trace_with(
    fns: TraceFns,
    from: Vec3,
    delta: Vec3,
    skip_pawn: usize,
    mask: u64,
) -> Option<TraceResult> {
    let (Some(init_data), Some(init_info), Some(init_filter), Some(create), Some(get_info)) = (
        fns.init_data,
        fns.init_info,
        fns.init_filter,
        fns.create,
        fns.get_info,
    ) else {
        return None;
    };
    let destroy = fns.destroy?;
    unsafe {
        let mut data: TraceData = std::mem::zeroed();
        let mut filter: TraceFilter = std::mem::zeroed();
        let mut game_trace: GameTrace = std::mem::zeroed();
        // `TraceData` embeds its surface and hit arrays (amphs systems.hpp):
        // the caller presets those pointers and the default scalar fields
        // before the native init call, otherwise the trace creator sees null
        // buffers and reports no hits for every world contact.
        let base = std::ptr::addr_of_mut!(data).cast::<u8>();
        let defaults = 52.0f32.to_ne_bytes();
        data._pad4.copy_from_slice(&defaults);
        data._pad10[0..4].copy_from_slice(&128i32.to_ne_bytes());
        data._pad10[4..8].copy_from_slice(&(0x80000000u32 as i32).to_ne_bytes());
        data.array_ptr = base.add(0x18);
        data.hit_capacity = 8;
        data._pad_rest[0..4].copy_from_slice(&(0x80000000u32 as i32).to_ne_bytes());
        data.trace_info = base.add(0x1c38).cast::<TraceInfo>();
        init_data(&mut data);
        let _lifetime = TraceLifetime(&mut data, destroy);
        init_filter(&mut filter, skip_pawn, mask, TRACE_MAX_SURFACES as i32, 7);
        create(
            &mut data,
            from,
            delta,
            &mut filter,
            TRACE_MAX_SURFACES as i32,
            true,
        );
        if data.hit_count < 0 || data.hit_count > data.hit_capacity || data.hit_capacity > 128 {
            return None;
        }
        init_info(&mut game_trace);
        if data.hit_count > 0 && !data.trace_info.is_null() {
            let entry = data.trace_info;
            let start_frac = (*entry).start_frac;
            let surface_index = ((*entry).handle & 0x7FFF) as usize;
            if surface_index < TRACE_SURFACE_LIMIT && !data.array_ptr.is_null() {
                let surface_entry = data.array_ptr.add(surface_index * TRACE_SURFACE_STRIDE);
                get_info(&mut data, &mut game_trace, start_frac, surface_entry);
                let fraction = game_trace.fraction;
                if fraction.is_finite() && (0.0..=1.0).contains(&fraction) {
                    return Some(TraceResult {
                        fraction,
                        normal: game_trace.normal,
                        hit_entity: game_trace.hit_entity as usize,
                        all_solid: game_trace.all_solid,
                    });
                }
            }
        }
        if data.hit_count == 0 {
            return Some(TraceResult::default());
        }
    }
    None
}

/// Порт `world_trace::trace_fraction`.
#[inline]
pub fn trace_fraction(from: Vec3, delta: Vec3, skip_pawn: usize, mask: u64) -> f32 {
    trace(from, delta, skip_pawn, mask).fraction
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_filter_rejects_stale_identity_despite_readable_entity_vtable() {
        let mut entity = [0usize; 8];
        let entity_address = entity.as_mut_ptr() as usize;
        entity[0] = entity_address;
        std::hint::black_box(&entity);
        unsafe {
            memory::write(entity_address + ENTITY_IDENTITY, 0x280000040usize);
        }
        assert!(!checked_trace_entity(entity_address, |_| panic!(
            "invalid identity reached slot lookup"
        )));

        let mut identity = [0usize; 8];
        identity[0] = entity_address;
        unsafe {
            memory::write(
                entity_address + ENTITY_IDENTITY,
                identity.as_mut_ptr() as usize,
            );
        }
        unsafe {
            std::ptr::write_unaligned(
                (identity.as_mut_ptr() as *mut u8)
                    .add(IDENTITY_HANDLE)
                    .cast::<u32>(),
                535,
            );
        }
        assert!(checked_trace_entity(entity_address, |index| (index == 535)
            .then_some(entity_address)));
        assert!(!checked_trace_entity(entity_address, |_| Some(
            entity_address + 0x1000
        )));
        unsafe {
            memory::write(identity.as_mut_ptr() as usize, 0usize);
        }
        assert!(!checked_trace_entity(entity_address, |_| Some(
            entity_address
        )));
    }
    #[test]
    fn player_bbox_result_starts_unobstructed_and_reads_native_solid_byte() {
        let mut result = GameTrace::empty();
        assert_eq!(result.fraction, 1.0);
        assert!(!result.all_solid);
        // +0xB6 is opaque native data, not a Rust bool. A nonzero value
        // there must not discard a valid predicted landing as all-solid.
        unsafe {
            let raw = (&mut result as *mut GameTrace).cast::<u8>();
            raw.add(0xB6).write(0xFF);
            raw.add(0xAC).cast::<f32>().write_unaligned(0.5);
        }
        assert_eq!(result.fraction, 0.5);
        assert!(!result.all_solid);
        unsafe {
            (&mut result as *mut GameTrace)
                .cast::<u8>()
                .add(0xBB)
                .write(1);
        }
        assert!(result.all_solid);
    }

    #[test]
    fn autowall_decodes_contact_with_native_reader_not_opaque_handle_bytes() {
        unsafe extern "system" fn decode(
            data: *mut TraceData,
            result: *mut GameTrace,
            fraction: f32,
            surface: *mut u8,
        ) {
            assert_eq!(surface, (*data).array_ptr.add(TRACE_SURFACE_STRIDE));
            assert_eq!(fraction, 0.25);
            (*result).hit_entity = 0x12345000usize as *mut u8;
        }
        let mut data: TraceData = unsafe { std::mem::zeroed() };
        let mut surfaces = vec![0u8; 2 * TRACE_SURFACE_STRIDE];
        // The old reader interpreted these unrelated bytes as world slot zero.
        surfaces[TRACE_SURFACE_STRIDE + 0x2C..TRACE_SURFACE_STRIDE + 0x30]
            .copy_from_slice(&32768u32.to_ne_bytes());
        data.array_ptr = surfaces.as_mut_ptr();
        data.surface_count = 2;
        let mut entry: TraceInfo = unsafe { std::mem::zeroed() };
        entry.handle = 1;
        entry.start_frac = 0.25;
        unsafe {
            assert_eq!(
                decoded_contact_entity(&mut data, &entry, init_info, decode),
                Some(0x12345000)
            );
            entry.handle = 2;
            assert_eq!(
                decoded_contact_entity(&mut data, &entry, init_info, decode),
                None
            );
            entry.handle = 1;
            entry.start_frac = f32::NAN;
            assert_eq!(
                decoded_contact_entity(&mut data, &entry, init_info, decode),
                None
            );
        }
    }

    #[test]
    fn exit_record_does_not_hide_later_target_or_mask_contact_index() {
        let record = |damage, flags, handle| TraceInfo {
            start_frac: 0.2,
            end_frac: 0.3,
            damage,
            max_secondary_traces: 0,
            surf_start: 0,
            handle,
            flags,
            _pad: [0; 3],
        };
        let records = [
            record(80.0, 0, 1),
            record(0.0, 1, 2),
            record(34.0, 0, 0x8003),
        ];
        let mut contacts = Vec::new();
        assert_eq!(
            target_record_damage(&records, |i| {
                contacts.push(i.handle);
                i.handle == 0x8003
            }),
            (34.0, "target_hit")
        );
        assert_eq!(contacts, [1, 0x8003]);
        let records = [record(0.0, 0, 1), record(34.0, 0, 3)];
        assert_eq!(
            target_record_damage(&records, |_| true),
            (0.0, "record_damage_invalid_or_exhausted")
        );
    }
    #[test]
    fn grown_native_records_are_accepted_and_cleanup_runs_on_early_return() {
        let mut data: TraceData = unsafe { std::mem::zeroed() };
        let mut records: Vec<TraceInfo> = (0..16).map(|_| unsafe { std::mem::zeroed() }).collect();
        let mut surfaces = vec![0u8; 160 * TRACE_SURFACE_STRIDE];
        data.surface_count = 160;
        data.array_ptr = surfaces.as_mut_ptr();
        data.hit_count = 12;
        data.hit_capacity = 16;
        data.trace_info = records.as_mut_ptr();
        assert!(valid_trace_records(&data));
        data.hit_count = 17;
        assert!(!valid_trace_records(&data));
        unsafe extern "system" fn cleanup(data: *mut TraceData) {
            (*data).hit_count = 0;
        }
        fn fail(data: &mut TraceData) -> Option<()> {
            let _lifetime = TraceLifetime(data, cleanup);
            None
        }
        assert!(fail(&mut data).is_none());
        assert_eq!(data.hit_count, 0);
        assert_eq!(std::mem::offset_of!(TraceInfo, handle), 0x12);
        assert_eq!(std::mem::offset_of!(TraceInfo, surf_start), 0x10);
    }
    #[test]
    fn penetration_record_distinguishes_exit_blocked_spent_and_unknown() {
        let mut record = TraceInfo {
            start_frac: 0.2,
            end_frac: 0.3,
            damage: 28.0,
            max_secondary_traces: 0,
            surf_start: 0,
            handle: 0,
            flags: 1,
            _pad: [0; 3],
        };
        assert_eq!(std::mem::size_of::<TraceInfo>(), 0x18);
        assert_eq!(std::mem::offset_of!(TraceInfo, flags), 0x14);
        assert_eq!(
            remaining_surface_damage(std::slice::from_ref(&record)),
            Some(28.0)
        );
        record.end_frac = 1.0;
        assert_eq!(
            remaining_surface_damage(std::slice::from_ref(&record)),
            Some(0.0)
        );
        record.end_frac = 0.4;
        record.damage = 0.0;
        assert_eq!(
            remaining_surface_damage(std::slice::from_ref(&record)),
            Some(0.0)
        );
        record.damage = f32::NAN;
        assert_eq!(
            remaining_surface_damage(std::slice::from_ref(&record)),
            None
        );
    }
    unsafe extern "system" fn shot_filter(
        filter: *mut TraceFilter,
        skip: usize,
        mask: u64,
        _: i32,
        _: i32,
    ) -> *mut u8 {
        std::ptr::write_unaligned((*filter).data.as_mut_ptr().cast::<usize>(), skip);
        std::ptr::write_unaligned((*filter).data.as_mut_ptr().add(8).cast::<u64>(), mask);
        filter.cast()
    }
    unsafe extern "system" fn shape(
        manager: usize,
        ray: *const Ray,
        _: *const Vec3,
        end: *const Vec3,
        filter: *mut TraceFilter,
        result: *mut GameTrace,
    ) {
        let skip = std::ptr::read_unaligned((*filter).data.as_ptr().cast::<usize>());
        let mask = std::ptr::read_unaligned((*filter).data.as_ptr().add(8).cast::<u64>());
        (*result).fraction = 0.5;
        (*result).normal = *end;
        (*result).hit_entity = manager as *mut u8;
        (*result).all_solid = (*ray).kind != 0 || skip != 0xdead || mask != MASK_SHOT;
    }
    #[test]
    fn entity_ray_uses_endpoint_shot_mask_and_skip_entity() {
        assert_eq!(std::mem::size_of::<Ray>(), 0x30);
        assert_eq!(std::mem::offset_of!(Ray, kind), 0x28);
        let result = shape_with(
            shape,
            shot_filter,
            0xf00,
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(4.0, 5.0, 6.0),
            0xdead,
        )
        .unwrap();
        assert_eq!(result.hit_entity, 0xf00);
        assert_eq!(result.fraction, 0.5);
        assert!(!result.all_solid);
        assert_eq!(
            [result.normal.x, result.normal.y, result.normal.z],
            [5.0, 7.0, 9.0]
        );
        assert!(shape_with(
            shape,
            shot_filter,
            0xf00,
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::default(),
            0xdead
        )
        .is_none());
    }
    unsafe extern "system" fn init_data(data: *mut TraceData) {
        (*data).hit_capacity = 8;
        (*data).array_ptr = data.cast::<u8>().add(0x18);
        (*data).trace_info = data.cast::<u8>().add(0x1c38).cast();
    }
    unsafe extern "system" fn destroy_test(_: *mut TraceData) {}
    unsafe extern "system" fn init_info(_: *mut GameTrace) {}
    unsafe extern "system" fn filter(
        _: *mut TraceFilter,
        _: usize,
        _: u64,
        _: i32,
        _: i32,
    ) -> *mut u8 {
        std::ptr::null_mut()
    }
    unsafe extern "system" fn empty(
        _: *mut TraceData,
        _: Vec3,
        _: Vec3,
        _: *mut TraceFilter,
        _: i32,
        _: bool,
    ) {
    }
    unsafe extern "system" fn hit(
        data: *mut TraceData,
        _: Vec3,
        _: Vec3,
        _: *mut TraceFilter,
        _: i32,
        _: bool,
    ) {
        (*data).hit_count = 1;
        (*(*data).trace_info).handle = 0;
    }
    unsafe extern "system" fn info(_: *mut TraceData, result: *mut GameTrace, _: f32, _: *mut u8) {
        (*result).fraction = 0.25;
        (*result).hit_entity = 0x12345000usize as *mut u8;
    }
    #[test]
    fn native_trace_uses_hit_count_not_capacity_or_return_register() {
        assert_eq!(std::mem::offset_of!(TraceData, hit_count), 0x1c20);
        assert_eq!(std::mem::offset_of!(TraceData, hit_capacity), 0x1c30);
        assert_eq!(std::mem::offset_of!(GameTrace, fraction), 0xac);
        assert_eq!(std::mem::offset_of!(GameTrace, all_solid), 0xbb);
        let mut fns = TraceFns {
            destroy: Some(destroy_test),
            init_data: Some(init_data),
            init_info: Some(init_info),
            init_filter: Some(filter),
            create: Some(empty),
            get_info: Some(info),
        };
        let result = trace_with(fns, Vec3::default(), Vec3::default(), 0, MASK_SOLID).unwrap();
        assert_eq!(result.fraction, 1.0);
        assert_eq!(result.hit_entity, 0);
        fns.create = Some(hit);
        let result = trace_with(fns, Vec3::default(), Vec3::default(), 0, MASK_SOLID).unwrap();
        assert_eq!(result.fraction, 0.25);
        assert_eq!(result.hit_entity, 0x12345000);
    }
}
