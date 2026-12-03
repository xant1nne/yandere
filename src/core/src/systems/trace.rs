// Config block: MASK_SOLID, TRACE_SURFACE_STRIDE, TRACE_SURFACE_LIMIT; вся геометрия —
// 1:1 порт Celerity `src/features/shared/world_trace.hpp`.
//
// Только чтение мира: вызываются игровые trace-функции, никаких записей.
use crate::math::Vec3;
use crate::modules;
use crate::pattern::Pattern;
use std::sync::OnceLock;
use yandere_config::signatures::{
    SIG_TRACE_CREATE, SIG_TRACE_GET_INFO, SIG_TRACE_INIT_DATA, SIG_TRACE_INIT_FILTER,
    SIG_TRACE_INIT_INFO,
};

/// MASK_SOLID из Celerity: solid world + players + windows.
pub const MASK_SOLID: u64 = 0x2014003;
pub const MASK_SHOT: u64 = 0x1c3003;
const BULLET_EVALUATE_RVA: usize = 0x8859b0;
type FnBullet = unsafe extern "system" fn(*mut TraceData, f32, f32, f32, i32, i32, usize);
// Store an address rather than native raw pointers in the Send mutex state.
// One stable allocation is retained for the payload lifetime; no static TLS.
static BULLET_STORAGE: std::sync::Mutex<Option<(usize, bool)>> = std::sync::Mutex::new(None);

/// Native post-surface damage; None means unavailable/invalid/reallocated storage.
/// Reallocated buffers are retained and the backend stops on that thread, avoiding
/// repeated allocation leaks until the engine destructor ABI is established.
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
    {
        let mut storage = BULLET_STORAGE.try_lock().ok()?;
        let (pointer, poisoned) = storage.get_or_insert_with(|| {
            (
                Box::into_raw(Box::new(unsafe { std::mem::zeroed::<TraceData>() })) as usize,
                false,
            )
        });
        if *poisoned {
            return None;
        }
        unsafe {
            let data = &mut *(*pointer as *mut TraceData);
            init(data);
            let mut trace_filter: TraceFilter = std::mem::zeroed();
            filter(&mut trace_filter, pawn, 0x1c300b, 3, 15);
            create(data, eye, delta, &mut trace_filter, 4, true);
            let address = (data as *const TraceData) as usize;
            if data.hit_capacity != 8
                || data.array_ptr as usize != address + 0x18
                || data.trace_info as usize != address + 0x1c38
            {
                *poisoned = true;
                return None;
            }
            if data.hit_count <= 0 || data.hit_count > 8 || data.trace_info.is_null() {
                return None;
            }
            let call: FnBullet = std::mem::transmute(base + BULLET_EVALUATE_RVA);
            call(data, damage, power, modifier, 4, team, 0);
            if data.hit_capacity != 8
                || data.array_ptr as usize != address + 0x18
                || data.trace_info as usize != address + 0x1c38
            {
                *poisoned = true;
                return None;
            }
            if data.hit_count <= 0 || data.hit_count > 8 {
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
    if modules::build_supported() != Some(true)
        || target_pawn == 0
        || ![
            eye.x, eye.y, eye.z, direction.x, direction.y, direction.z, range, damage, power,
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
    {
        return None;
    }
    let trace_delta = direction.normalized().scale(range);
    let base = modules::module_base("client.dll")?;
    if unsafe { crate::memory::read::<[u8; 5]>(base + BULLET_EVALUATE_RVA) }
        != Some([0x40, 0x53, 0x57, 0x41, 0x56])
    {
        return None;
    }
    let fns = functions();
    let (init, filter, create) = (fns.init_data?, fns.init_filter?, fns.create?);
    {
        let mut storage = BULLET_STORAGE.try_lock().ok()?;
        let (pointer, poisoned) = storage.get_or_insert_with(|| {
            (
                Box::into_raw(Box::new(unsafe { std::mem::zeroed::<TraceData>() })) as usize,
                false,
            )
        });
        if *poisoned {
            return None;
        }
        unsafe {
            let data = &mut *(*pointer as *mut TraceData);
            init(data);
            let mut trace_filter: TraceFilter = std::mem::zeroed();
            filter(&mut trace_filter, skip_pawn, 0x1c300b, 3, 15);
            create(data, eye, trace_delta, &mut trace_filter, 4, true);
            let address = (data as *const TraceData) as usize;
            if data.hit_capacity != 8
                || data.array_ptr as usize != address + 0x18
                || data.trace_info as usize != address + 0x1c38
            {
                *poisoned = true;
                return None;
            }
            if data.hit_count <= 0 || data.hit_count > 8 || data.trace_info.is_null() {
                return None;
            }
            let call: FnBullet = std::mem::transmute(base + BULLET_EVALUATE_RVA);
            call(data, damage, power, modifier, 4, team, 0);
            if data.hit_capacity != 8
                || data.array_ptr as usize != address + 0x18
                || data.trace_info as usize != address + 0x1c38
            {
                *poisoned = true;
                return None;
            }
            if data.hit_count <= 0 || data.hit_count > 8 {
                return None;
            }
            let records = std::slice::from_raw_parts(data.trace_info, data.hit_count as usize);
            let surface_array = data.array_ptr as usize;
            for entry in records {
                if !entry.damage.is_finite() || entry.damage <= 0.0 {
                    return Some(0.0);
                }
                if entry.flags & 1 != 0 {
                    if entry.end_frac >= 1.0 {
                        break;
                    }
                    continue;
                }
                let contact_ix = (entry.surf_start & 0x7FFF) as usize;
                if contact_ix >= TRACE_SURFACE_LIMIT {
                    continue;
                }
                let holder = surface_array + TRACE_SURFACE_STRIDE * contact_ix;
                let hit_handle = crate::memory::read::<u32>(holder + 0x2C).unwrap_or(u32::MAX);
                if hit_handle != u32::MAX
                    && crate::entity::EntityList::slot((hit_handle & 0x7FFF) as usize)
                        == Some(target_pawn)
                {
                    return Some(entry.damage);
                }
            }
            Some(0.0)
        }
    }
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
static SHOT_FNS: OnceLock<(FnShape, FnInitFilter)> = OnceLock::new();

/// Bind on initialization worker; never scan DLLs on an interactive trace call.
pub fn initialize_shot_trace() -> bool {
    if modules::build_supported() != Some(true) {
        return false;
    }
    if SHOT_FNS.get().is_some() {
        return true;
    }
    let Some(shape) =
        crate::pattern::scan_module("client.dll", yandere_config::signatures::SIG_TRACE_SHAPE)
    else {
        return false;
    };
    let Some(filter) = crate::pattern::scan_module("client.dll", SIG_TRACE_INIT_FILTER) else {
        return false;
    };
    let _ = SHOT_FNS.set(unsafe { (std::mem::transmute(shape), std::mem::transmute(filter)) });
    true
}

/// Closest-hit ray query including entities. The old penetration/world collector
/// is retained for existing movement callers; it is not a visibility query.
pub fn shot_trace_checked(from: Vec3, delta: Vec3, skip_pawn: usize) -> Option<TraceResult> {
    if modules::build_supported() != Some(true) {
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
    _pad0: [u8; 0x8],
    array_ptr: *mut u8,
    _pad10: [u8; 0x1C10],
    hit_count: i32,
    _pad1c24: [u8; 0x4],
    trace_info: *mut TraceInfo,
    hit_capacity: i32,
    _pad_rest: [u8; 0x12C],
}

#[repr(C, align(16))]
struct TraceFilter {
    data: [u8; 164],
}

#[repr(C, align(16))]
struct GameTrace {
    surface: *mut u8,
    hit_entity: *mut u8,
    hitbox_data: *mut u8,
    _pad1: [u8; 0x38],
    contents: u32,
    _pad2: [u8; 0x24],
    start_pos: Vec3,
    end_pos: Vec3,
    normal: Vec3,
    _pad3: [u8; 0x10],
    fraction: f32,
    _pad4: [u8; 0x0B],
    all_solid: bool,
    _pad5: [u8; 0x4],
}

type FnInitData = unsafe extern "system" fn(*mut TraceData);
type FnInitInfo = unsafe extern "system" fn(*mut GameTrace);
type FnInitFilter = unsafe extern "system" fn(*mut TraceFilter, usize, u64, i32, i32) -> *mut u8;
// Local RVA 0x883380 has no boolean return contract; use the output hit count.
type FnCreate = unsafe extern "system" fn(*mut TraceData, Vec3, Vec3, *mut TraceFilter, i32, bool);
type FnGetInfo = unsafe extern "system" fn(*mut TraceData, *mut GameTrace, f32, *mut u8);

#[derive(Clone, Copy, Default)]
struct TraceFns {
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
static FNS: OnceLock<TraceFns> = OnceLock::new();
fn functions() -> TraceFns {
    FNS.get().copied().unwrap_or_default()
}
pub fn initialize_world_trace() -> bool {
    bind_world_trace();
    available()
}
fn bind_world_trace() -> TraceFns {
    if let Some(fns) = FNS.get() {
        return *fns;
    }
    // Missing modules during startup are transient, not a permanent failed binding.
    let Some(base) = modules::module_base("client.dll") else {
        return TraceFns::default();
    };
    let Some(size) = modules::module_size("client.dll") else {
        return TraceFns::default();
    };
    *FNS.get_or_init(|| {
        let resolve = |text: &str| -> usize {
            Pattern::parse(text)
                .and_then(|pattern| pattern.scan(base, size))
                .unwrap_or(0)
        };
        let fns = TraceFns {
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
        fns
    })
}

/// Порт `world_trace::get()`: все пять функций обязательны.
#[inline]
pub fn available() -> bool {
    let fns = functions();
    fns.init_data.is_some()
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

/// Checked variant: unavailable functions, invalid surfaces and failed creation are unknown.
pub fn trace_checked(from: Vec3, delta: Vec3, skip_pawn: usize, mask: u64) -> Option<TraceResult> {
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
    unsafe {
        let mut data: TraceData = std::mem::zeroed();
        let mut filter: TraceFilter = std::mem::zeroed();
        let mut game_trace: GameTrace = std::mem::zeroed();
        init_data(&mut data);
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
