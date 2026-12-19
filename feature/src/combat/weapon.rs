// Config: native accuracy functions verified against build 14202 patterns and local PE.
// Schema field offsets resolve by class/name, never by a guessed numeric fallback.
use super::math::{Ballistics, Spread};
use parking_lot::Mutex;
use std::ffi::CString;
use std::sync::atomic::{AtomicI32, AtomicU8, Ordering};
use yandere_config::offsets::{
    PAWN_WEAPON_SERVICES, WEAPON_CLIP1, WEAPON_DEF_INDEX, WEAPON_SERVICE_ACTIVE, WEAPON_VDATA,
};
use yandere_core::{entity::EntityList, math::QAngle, memory, modules, pawn::Pawn};
const GET_SPREAD_RVA: usize = 0x80D1E0;
pub fn penetration_parameters() -> Option<(u32, f32, f32, f32, f32)> {
    unsafe {
        let pawn = Pawn::local().filter(|p| p.alive())?;
        let services = memory::read_ptr(pawn.address + PAWN_WEAPON_SERVICES)?;
        let handle = memory::read::<u32>(services + WEAPON_SERVICE_ACTIVE)?;
        if handle == 0 || handle == u32::MAX {
            return None;
        }
        let weapon = EntityList::slot((handle & 0x7fff) as usize)?;
        let definition = memory::read::<i16>(weapon + WEAPON_DEF_INDEX)?;
        if !(1..=64).contains(&definition) || matches!(definition, 31 | 42 | 43..=49 | 59) {
            return None;
        }
        let data = memory::read_ptr(weapon + WEAPON_VDATA)?;
        let f = |name| memory::read::<f32>(data + field("CCSWeaponBaseVData", name)?);
        Some((
            handle,
            memory::read::<i32>(data + field("CCSWeaponBaseVData", "m_nDamage")?)? as f32,
            f("m_flPenetration")?,
            f("m_flRangeModifier")?,
            f("m_flRange")?,
        ))
    }
}
const GET_INACCURACY_RVA: usize = 0x80BEB0;
const GET_SEED_RVA: usize = 0xD20E60;
const GET_AIM_PUNCH_RVA: usize = 0x853020;
const CALCULATE_SPREAD_RVA: usize = 0xD21720;
const SCHEMA_SCOPE_SLOT: usize = 13;
const SCHEMA_CLASS_SLOT: usize = 2;
const SCHEMA_FIELD_COUNT: usize = 0x24;
const SCHEMA_FIELD_ARRAY: usize = 0x30;
const SCHEMA_FIELD_STRIDE: usize = 0x20;
const SCHEMA_FIELD_OFFSET: usize = 0x10;
const MAX_SCHEMA_FIELDS: usize = 2048;
const MAX_SCHEMA_OFFSET: usize = 0x10000;
const MAX_ACCURACY_STATE: usize = 256;
const MAX_SPREAD_SEARCH: usize = 720;
const MAX_SPREAD_SEARCH_TIME: std::time::Duration = std::time::Duration::from_millis(2);
const SCHEMA_RETRY: std::time::Duration = std::time::Duration::from_secs(2);
type CachedField = (
    &'static str,
    &'static str,
    Option<usize>,
    std::time::Instant,
);
static FIELDS: Mutex<Vec<CachedField>> = Mutex::new(Vec::new());
static READ_STAGE: AtomicU8 = AtomicU8::new(0);
static TICK_BASE: AtomicI32 = AtomicI32::new(0);

/// Reject stale hard-coded native RVAs before turning them into function pointers.
/// The exact build guard remains authoritative; this additionally catches a bad
/// or truncated module image and turns NoSpread into a clean unavailable result.
fn native_client_rva(client: usize, rva: usize) -> Option<usize> {
    let size = modules::module_size("client.dll")?;
    let end = rva.checked_add(8)?;
    if end > size {
        return None;
    }
    let address = client.checked_add(rva)?;
    let prefix = unsafe { memory::read::<[u8; 8]>(address) }?;
    (!prefix.iter().all(|&byte| matches!(byte, 0x00 | 0xCC))).then_some(address)
}
static COMMAND_TICK: AtomicI32 = AtomicI32::new(0);
static NEXT_PRIMARY: AtomicI32 = AtomicI32::new(0);
static AMMO: AtomicI32 = AtomicI32::new(0);
pub fn diagnostics() -> String {
    let missing = FIELDS
        .lock()
        .iter()
        .filter(|(_, _, offset, _)| offset.is_none())
        .map(|(class, name, _, _)| format!("{class}.{name}"))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "weapon_stage={} cmd_tick={} tick_base={} next={} clip={} missing=[{}]",
        READ_STAGE.load(Ordering::Relaxed),
        COMMAND_TICK.load(Ordering::Relaxed),
        TICK_BASE.load(Ordering::Relaxed),
        NEXT_PRIMARY.load(Ordering::Relaxed),
        AMMO.load(Ordering::Relaxed),
        missing
    )
}

unsafe fn vfunc(object: usize, slot: usize) -> Option<usize> {
    memory::read_ptr(memory::read_ptr(object)?.checked_add(slot * 8)?)
}
pub(crate) fn field(class: &'static str, name: &'static str) -> Option<usize> {
    let mut cache = FIELDS.lock();
    if let Some((_, _, offset, when)) = cache.iter().find(|(c, n, _, _)| *c == class && *n == name)
    {
        if offset.is_some() || when.elapsed() < SCHEMA_RETRY {
            return *offset;
        }
    }
    let result = resolve_field(class, name);
    cache.retain(|(c, n, _, _)| *c != class || *n != name);
    cache.push((class, name, result, std::time::Instant::now()));
    result
}
/// Native services integrator, not the stale base-angle field. Output already
/// includes the game's recoil scale; do not multiply by two again.
pub fn aim_punch() -> Option<(usize, i32, QAngle)> {
    if modules::build_supported() != Some(true) || !yandere_core::engine::is_in_map() {
        return None;
    }
    unsafe {
        let pawn = Pawn::local().filter(|p| p.alive())?;
        // During map teardown / connect, the local pawn can momentarily outlive
        // its controller or its aim-punch service internals.
        pawn.controller()?;
        let shots = memory::read::<i32>(pawn.address + yandere_config::offsets::PAWN_SHOTS_FIRED)?;
        let services = field("C_CSPlayerPawn", "m_pAimPunchServices")
            .and_then(|offset| memory::read_ptr(pawn.address + offset));
        let Some(services) = services else {
            // No shots and no service: a fresh spawn has no recoil to integrate.
            return (shots == 0).then_some((pawn.address, shots, QAngle::default()));
        };
        // Validate the service vtable and the pointer chain dereferenced by
        // client.dll+0x853020 -> client.dll+0xA7FB90 ([rcx+0x38] -> [+0x10] -> [+0x38])
        // via safe ReadProcessMemory before invoking native code.
        memory::read_ptr(services)?;
        let inner = memory::read_ptr(services.checked_add(0x38)?)?;
        let owner = memory::read_ptr(inner.checked_add(0x10)?)?;
        memory::read::<u32>(owner.checked_add(0x38)?)?;
        let at = modules::module_base("client.dll")? + GET_AIM_PUNCH_RVA;
        if memory::read::<[u8; 8]>(at)? != [0x48, 0x89, 0x5c, 0x24, 0x08, 0x55, 0x56, 0x57] {
            return None;
        }
        let get: unsafe extern "system" fn(usize, *mut QAngle) -> usize = std::mem::transmute(at);
        let mut punch = QAngle::default();
        get(services, &mut punch);
        (punch.pitch.is_finite()
            && punch.yaw.is_finite()
            && punch.pitch.abs() <= 90.0
            && punch.yaw.abs() <= 180.0)
            .then_some((pawn.address, shots, punch))
    }
}

/// Unspread bullet axis. The punch integrator already applies the recoil scale.
pub(crate) fn ballistic_view(view: QAngle, punch: QAngle) -> Option<QAngle> {
    [view.pitch, view.yaw, punch.pitch, punch.yaw]
        .iter()
        .all(|v| v.is_finite())
        .then(|| QAngle::new(view.pitch + punch.pitch, view.yaw + punch.yaw, 0.0).normalized())
}
fn resolve_field(class: &'static str, name: &'static str) -> Option<usize> {
    if modules::build_supported() != Some(true) {
        return None;
    }
    unsafe {
        let schema = modules::create_interface("schemasystem.dll", "SchemaSystem_001")?;
        let get_scope: unsafe extern "system" fn(usize, *const i8, usize) -> usize =
            std::mem::transmute(vfunc(schema, SCHEMA_SCOPE_SLOT)?);
        let scope = get_scope(schema, b"client.dll\0".as_ptr().cast(), 0);
        let get_class: unsafe extern "system" fn(usize, *mut usize, *const i8) =
            std::mem::transmute(vfunc(scope, SCHEMA_CLASS_SLOT)?);
        let mut info = 0usize;
        let class_name = CString::new(class).ok()?;
        get_class(scope, &mut info, class_name.as_ptr());
        let count = memory::read::<u16>(info.checked_add(SCHEMA_FIELD_COUNT)?)? as usize;
        let array = memory::read_ptr(info.checked_add(SCHEMA_FIELD_ARRAY)?)?;
        if count == 0 || count > MAX_SCHEMA_FIELDS {
            return None;
        }
        for index in 0..count {
            let at = array.checked_add(index * SCHEMA_FIELD_STRIDE)?;
            let text = memory::read_cstr_unchecked(memory::read_ptr(at)?, 128)?;
            if text == name {
                let offset = memory::read::<u32>(at + SCHEMA_FIELD_OFFSET)? as usize;
                if offset == 0 || offset > MAX_SCHEMA_OFFSET {
                    return None;
                }
                return Some(offset);
            }
        }
    }
    None
}
#[derive(Clone, Copy, Debug)]
pub struct RevolverState {
    pub tick: i32,
    pub next_primary_tick: i32,
    pub postpone_ready_tick: i32,
    pub clip: i32,
    pub in_reload: bool,
}

/// Reads live R8 Revolver (def_index == 64) cocking state via schema fields.
/// Returns `None` if not holding R8 or if `m_nPostponeFireReadyTicks` is unresolved.
pub fn revolver_state(command_tick: i32) -> Option<RevolverState> {
    if modules::build_supported() != Some(true) {
        return None;
    }
    unsafe {
        let pawn = Pawn::local().filter(|p| p.alive())?;
        let services = memory::read_ptr(pawn.address + PAWN_WEAPON_SERVICES)?;
        let handle = memory::read::<u32>(services + WEAPON_SERVICE_ACTIVE)?;
        if handle == 0 || handle == u32::MAX {
            return None;
        }
        let weapon = EntityList::slot((handle & 0x7fff) as usize)?;
        let definition = memory::read::<i16>(weapon + WEAPON_DEF_INDEX)?;
        if definition != 64 {
            return None;
        }
        let tick_base = field("C_BasePlayerPawn", "m_hController")
            .and_then(|off| memory::read::<u32>(pawn.address + off))
            .and_then(|h| EntityList::slot((h & 0x7fff) as usize))
            .and_then(|ctrl| {
                memory::read::<i32>(ctrl + field("CBasePlayerController", "m_nTickBase")?)
            })
            .unwrap_or(0);
        let tick = if tick_base > 0 {
            tick_base
        } else {
            command_tick
        };
        let next_primary_tick =
            memory::read::<i32>(weapon + field("C_BasePlayerWeapon", "m_nNextPrimaryAttackTick")?)?;
        let postpone_ready_tick =
            memory::read::<i32>(weapon + field("C_CSWeaponBase", "m_nPostponeFireReadyTicks")?)?;
        let clip = memory::read::<i32>(weapon + WEAPON_CLIP1)?;
        let in_reload = memory::read::<u8>(weapon + field("C_CSWeaponBase", "m_bInReload")?)? != 0;
        Some(RevolverState {
            tick,
            next_primary_tick,
            postpone_ready_tick,
            clip,
            in_reload,
        })
    }
}

#[derive(Clone, Copy)]
pub struct Weapon {
    spread: Option<Spread>,
    pub ballistics: Ballistics,
    pub ready: bool,
    pub(crate) identity: u32,
    pub(crate) cycling: bool,
    pub tick: i32,
    recoil: f32,
    definition: i16,
    bullets: i32,
    client: usize,
}
impl Weapon {
    /// Called on the command thread, after the engine has constructed its command.
    pub fn read(command_tick: i32) -> Option<Self> {
        Self::read_for_scan(command_tick, true)
    }

    /// Visible aim with no HC/NoSpread needs ballistics, not native accuracy
    /// evaluation and its backup/restore mutations on every command.
    pub(crate) fn read_for_scan(command_tick: i32, needs_accuracy: bool) -> Option<Self> {
        READ_STAGE.store(1, Ordering::Relaxed);
        COMMAND_TICK.store(command_tick, Ordering::Relaxed);
        if modules::build_supported() != Some(true) || !yandere_core::engine::is_in_map() {
            return None;
        }
        let guard = yandere_core::mutation::acquire()?;
        unsafe {
            let client = modules::module_base("client.dll")?;
            let pawn = Pawn::local().filter(|p| p.alive())?;
            let controller = pawn.controller()?;
            let services = memory::read_ptr(pawn.address + PAWN_WEAPON_SERVICES)?;
            let handle = memory::read::<u32>(services + WEAPON_SERVICE_ACTIVE)?;
            if handle == 0 || handle == u32::MAX {
                return None;
            }
            let weapon = EntityList::slot((handle & 0x7fff) as usize)?;
            memory::read_ptr(weapon)?;
            READ_STAGE.store(2, Ordering::Relaxed);
            let vdata = memory::read_ptr(weapon + WEAPON_VDATA)?;
            let f = |name| memory::read::<f32>(vdata + field("CCSWeaponBaseVData", name)?);
            let i = |name| memory::read::<i32>(vdata + field("CCSWeaponBaseVData", name)?);
            let definition = memory::read::<i16>(weapon + WEAPON_DEF_INDEX)?;
            let bullets = i("m_nNumBullets")?;
            let damage = i("m_nDamage")?;
            // Knife/grenade/taser and multi-pellet weapons need their own shot rules.
            // R8 Revolver (64) is supported and uses m_nPostponeFireReadyTicks for readiness.
            if !(1..=64).contains(&definition)
                || matches!(definition, 31 | 42 | 43..=49 | 59)
                || bullets != 1
                || !(1..=1000).contains(&damage)
            {
                return None;
            }
            let ballistics = Ballistics {
                base_damage: damage as f32,
                range: f("m_flRange")?,
                range_modifier: f("m_flRangeModifier")?,
                armor_ratio: f("m_flArmorRatio")?,
                head_multiplier: f("m_flHeadshotMultiplier")?,
            };
            READ_STAGE.store(3, Ordering::Relaxed);
            let (spread, recoil) = if needs_accuracy {
                let begin = field("C_CSWeaponBase", "m_flTurningInaccuracyDelta")?;
                let end = field("C_CSWeaponBase", "m_flRecoilIndex")?;
                let size = end.checked_sub(begin)?.checked_add(4)?;
                if size > MAX_ACCURACY_STATE || size % 4 != 0 {
                    return None;
                }
                let backup = memory::read_bytes(weapon + begin, size)?;
                let spread_fn: unsafe extern "system" fn(usize) -> f32 =
                    std::mem::transmute(native_client_rva(client, GET_SPREAD_RVA)?);
                let accuracy_fn: unsafe extern "system" fn(usize, *mut f32, *mut f32) -> f32 =
                    std::mem::transmute(native_client_rva(client, GET_INACCURACY_RVA)?);
                let mut acc_x = 0.0f32;
                let mut acc_y = 0.0f32;
                let spread = Spread {
                    spread: spread_fn(weapon),
                    inaccuracy: accuracy_fn(weapon, &mut acc_x, &mut acc_y),
                };
                READ_STAGE.store(4, Ordering::Relaxed);
                let mut restored = true;
                for (index, chunk) in backup.chunks_exact(4).enumerate() {
                    restored &=
                        guard.write(weapon + begin + index * 4, <[u8; 4]>::try_from(chunk).ok()?);
                }
                if !restored || !spread.valid() {
                    return None;
                }
                let recoil = memory::read::<f32>(weapon + end)?;
                if !recoil.is_finite() {
                    return None;
                }
                (Some(spread), recoil)
            } else {
                (None, 0.0)
            };
            let tick_base =
                memory::read::<i32>(controller + field("CBasePlayerController", "m_nTickBase")?)?;
            let next = memory::read::<i32>(
                weapon + field("C_BasePlayerWeapon", "m_nNextPrimaryAttackTick")?,
            )?;
            let clip = memory::read::<i32>(weapon + WEAPON_CLIP1)?;
            let reload = memory::read::<u8>(weapon + field("C_CSWeaponBase", "m_bInReload")?)? != 0;
            TICK_BASE.store(tick_base, Ordering::Relaxed);
            NEXT_PRIMARY.store(next, Ordering::Relaxed);
            AMMO.store(clip, Ordering::Relaxed);
            READ_STAGE.store(5, Ordering::Relaxed);
            // CS2 ComputeRandomSeed hashes m_nTickBase (not cmd.client_tick()).
            let tick = if tick_base > 0 {
                tick_base
            } else {
                command_tick
            };
            let base_ready = tick >= next && tick > 0 && next >= 0 && clip > 0 && !reload;
            let ready = if definition == 64 {
                if !base_ready {
                    false
                } else if let Some(postpone_off) =
                    field("C_CSWeaponBase", "m_nPostponeFireReadyTicks")
                {
                    let postpone = memory::read::<i32>(weapon + postpone_off).unwrap_or(i32::MAX);
                    postpone > 0 && postpone < i32::MAX / 2 && tick >= postpone.saturating_sub(1)
                } else {
                    false
                }
            } else {
                base_ready
            };
            Some(Self {
                spread,
                ballistics,
                ready,
                identity: handle,
                cycling: clip > 0 && !reload,
                tick,
                recoil,
                definition,
                bullets,
                client,
            })
        }
    }
    pub fn spread_cone(self) -> Option<f32> {
        self.spread
            .filter(|s| s.valid())
            .map(|s| s.inaccuracy + s.spread)
    }

    pub fn offset(self, seed: u32) -> Option<(f32, f32)> {
        let spread = self.spread?;
        let mut x = 0.0;
        let mut y = 0.0;
        let call: unsafe extern "system" fn(i16, i32, i32, u32, f32, f32, f32, *mut f32, *mut f32) =
            unsafe { std::mem::transmute(native_client_rva(self.client, CALCULATE_SPREAD_RVA)?) };
        unsafe {
            call(
                self.definition,
                self.bullets,
                0,
                seed.wrapping_add(1),
                spread.inaccuracy,
                spread.spread,
                self.recoil,
                &mut x,
                &mut y,
            );
        }
        (x.is_finite() && y.is_finite()).then_some((x, y))
    }
    pub fn seeded_direction(
        self,
        seed_angles: QAngle,
        aim: QAngle,
    ) -> Option<yandere_core::math::Vec3> {
        self.seeded_direction_at(seed_angles, aim, self.tick)
    }

    pub fn seeded_direction_at(
        self,
        seed_angles: QAngle,
        aim: QAngle,
        shot_tick: i32,
    ) -> Option<yandere_core::math::Vec3> {
        self.spread?;
        if shot_tick <= 0 {
            return None;
        }
        let get: unsafe extern "system" fn(usize, *const QAngle, i32) -> u32 =
            unsafe { std::mem::transmute(native_client_rva(self.client, GET_SEED_RVA)?) };
        let seed = unsafe { get(0, &seed_angles, shot_tick) };
        let (x, y) = self.offset(seed)?;
        super::math::spread_direction(aim, x, y)
    }
    /// Same angle/seed fixed-point search as His C++ source; failure never fires.
    pub fn correct_spread(self, aim: QAngle) -> Option<QAngle> {
        self.spread?;
        let seed_fn: unsafe extern "system" fn(usize, *const QAngle, i32) -> u32 =
            unsafe { std::mem::transmute(native_client_rva(self.client, GET_SEED_RVA)?) };
        let seed = |angle: &QAngle| unsafe { seed_fn(0, angle, self.tick) };
        let started = std::time::Instant::now();
        for index in 0..MAX_SPREAD_SEARCH {
            if started.elapsed() >= MAX_SPREAD_SEARCH_TIME {
                return None;
            }
            let test = QAngle::new(index as f32 * 0.5, aim.yaw, 0.0);
            let candidate_seed = seed(&test);
            let (x, y) = self.offset(candidate_seed)?;
            let corrected = QAngle::new(
                aim.pitch + x.hypot(y).atan().to_degrees(),
                aim.yaw,
                -x.atan2(y).to_degrees(),
            );
            if seed(&corrected) == candidate_seed {
                return Some(corrected);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bullet_axis_adds_scaled_punch_once_and_rejects_unknown_angles() {
        let view = QAngle::new(3.0, 179.0, 0.0);
        let shot = ballistic_view(view, QAngle::new(2.0, 4.0, 0.0)).unwrap();
        assert_eq!(shot, QAngle::new(5.0, -177.0, 0.0));
        assert_eq!(ballistic_view(view, QAngle::default()), Some(view));
        assert!(ballistic_view(view, QAngle::new(f32::NAN, 0.0, 0.0)).is_none());
    }

    #[test]
    fn ballistic_only_weapon_cannot_call_native_spread_or_seed_functions() {
        let weapon = Weapon {
            spread: None,
            ballistics: Ballistics {
                base_damage: 30.0,
                range: 1000.0,
                range_modifier: 0.98,
                armor_ratio: 1.0,
                head_multiplier: 4.0,
            },
            ready: true,
            tick: 1,
            recoil: 0.0,
            definition: 7,
            bullets: 1,
            // No native entry point is callable in this test.
            client: 0,
            identity: 1,
            cycling: true,
        };
        assert!(weapon.offset(0).is_none());
        assert!(weapon
            .seeded_direction(QAngle::default(), QAngle::default())
            .is_none());
        assert!(weapon.correct_spread(QAngle::default()).is_none());
    }
}
