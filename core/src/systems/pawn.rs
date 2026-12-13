// Config block: DW_LOCAL_PLAYER_PAWN/LOCAL_CONTROLLER, PAWN_*/schema-офсеты.
use crate::{entity::EntityList, math::Vec3, memory, modules, weapons};
use std::sync::Arc;
use yandere_config::offsets::{
    COLLISION_MINS, CONTROLLER_MONEY_SERVICES, CONTROLLER_PLAYER_NAME, DW_LOCAL_PLAYER_CONTROLLER,
    DW_LOCAL_PLAYER_PAWN, ITEM_SERVICES_DEFUSER, ITEM_SERVICES_HELMET, MAX_OWNED_WEAPONS,
    MONEY_ACCOUNT, NET_VECTOR_DATA, NET_VECTOR_SIZE, PAWN_ABS_ORIGIN, PAWN_ABS_VELOCITY,
    PAWN_ACTUAL_MOVE_TYPE, PAWN_ARMOR, PAWN_COLLISION, PAWN_CONTROLLER_HANDLE, PAWN_FLAGS,
    PAWN_HEALTH, PAWN_ITEM_SERVICES, PAWN_LIFE_STATE, PAWN_SCENE_NODE, PAWN_SCOPED,
    PAWN_SIMULATION_TICK, PAWN_SIMULATION_TIME, PAWN_SPOTTED, PAWN_TEAM, PAWN_VELOCITY,
    PAWN_VIEW_OFFSET, PAWN_WEAPON_SERVICES, VDATA_MAX_CLIP1, VDATA_WEAPON_NAME,
    WEAPON_C4_DEF_INDEX, WEAPON_CLIP1, WEAPON_DEF_INDEX, WEAPON_SERVICES_WEAPONS,
    WEAPON_SERVICE_ACTIVE, WEAPON_VDATA,
};

/// Font atlas is printable ASCII only, so player names are folded to that
/// alphabet before they enter the snapshot. Anything else becomes '?'.
pub const MAX_NAME_CHARS: usize = 24;
/// Minimal plausible user-mode address; anything below is not dereferenced.
const MIN_USER_ADDRESS: usize = 0x10000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pawn {
    pub address: usize,
}

/// Hot snapshot of the fields used by `GameState::refresh()`. Validating one
/// contiguous range once per pawn removes ~10 VirtualQuery syscalls per player.
#[derive(Clone, Copy, Debug, Default)]
pub struct PawnFields {
    pub simulation_tick: i32,
    pub simulation_time: f32,
    pub health: i32,
    pub armor: i32,
    pub team: i32,
    pub life_state: u8,
    pub flags: u32,
    pub spotted: bool,
    pub scoped: bool,
    pub velocity: Vec3,
    pub view_offset: Vec3,
    pub origin: Vec3,
    /// World-space AABB from `m_pCollision`; zeroed when the pawn has no
    /// collision property yet.
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
}

/// Active weapon data used by player ESP. Everything numeric, plus the display
/// text resolved from `CCSWeaponBaseVData::m_szName` (shared `Arc`, so the
/// snapshot clones stay cheap).
#[derive(Clone, Debug, Default)]
pub struct WeaponFields {
    pub def_index: u16,
    pub clip: i32,
    pub max_clip: i32,
    pub name: Option<Arc<str>>,
}

impl Pawn {
    /// Local collision hull; follows crouch/model changes instead of guessed dimensions.
    pub fn collision_bounds(self) -> Option<(Vec3, Vec3)> {
        unsafe {
            let collision = memory::read_ptr(self.address + PAWN_COLLISION)?;
            let b = memory::read::<[f32; 6]>(collision + COLLISION_MINS)?;
            if !b.iter().all(|v| v.is_finite()) || b[0] >= b[3] || b[1] >= b[4] || b[2] >= b[5] {
                return None;
            }
            Some((Vec3::new(b[0], b[1], b[2]), Vec3::new(b[3], b[4], b[5])))
        }
    }
    #[inline]
    pub const fn new(address: usize) -> Self {
        Self { address }
    }

    #[inline]
    pub unsafe fn local() -> Option<Self> {
        let client = modules::module_base("client.dll")?;
        let address = memory::read_ptr_unchecked(client + DW_LOCAL_PLAYER_PAWN)?;
        Some(Self::new(address))
    }

    #[inline]
    pub unsafe fn local_controller() -> Option<usize> {
        let client = modules::module_base("client.dll")?;
        memory::read_ptr_unchecked(client + DW_LOCAL_PLAYER_CONTROLLER)
    }

    /// Snapshot fields are copied through ReadProcessMemory in batched chunks.
    /// Entity-list membership does not guarantee a pawn's lifetime or type; each failed copy returns None.
    #[inline]
    pub unsafe fn fields(self) -> Option<PawnFields> {
        if self.address < MIN_USER_ADDRESS {
            return None;
        }
        // Single batched read covering 0x330..0x43C (scene node, collision, health, life_state, team, velocity).
        const BASE: usize = PAWN_SCENE_NODE;
        const SPAN: usize = (PAWN_VELOCITY - BASE) + 12;
        let block = memory::read_unchecked::<[u8; SPAN]>(self.address + BASE)?;
        let health = i32::from_ne_bytes(
            block[PAWN_HEALTH - BASE..PAWN_HEALTH - BASE + 4]
                .try_into()
                .ok()?,
        );
        if health <= 0 {
            return None;
        }
        let life_state = block[PAWN_LIFE_STATE - BASE];
        if life_state != 0 {
            return None;
        }
        let team = block[PAWN_TEAM - BASE] as i32;
        if !(2..=3).contains(&team) {
            return None;
        }
        let node = usize::from_ne_bytes(block[0..std::mem::size_of::<usize>()].try_into().ok()?);
        let origin = if node >= MIN_USER_ADDRESS {
            let v = memory::read_unchecked::<[f32; 3]>(node + PAWN_ABS_ORIGIN)?;
            Vec3::new(v[0], v[1], v[2])
        } else {
            Vec3::default()
        };
        let vel_off = PAWN_VELOCITY - BASE;
        let vel = [
            f32::from_ne_bytes(block[vel_off..vel_off + 4].try_into().ok()?),
            f32::from_ne_bytes(block[vel_off + 4..vel_off + 8].try_into().ok()?),
            f32::from_ne_bytes(block[vel_off + 8..vel_off + 12].try_into().ok()?),
        ];
        let view = memory::read_unchecked::<[f32; 3]>(self.address + PAWN_VIEW_OFFSET)
            .unwrap_or([0.0, 0.0, 64.0]);
        // AABB из CCollisionProperty: crouch/jump/ragdoll позы уже учтены движком,
        // в отличие от жёсткого origin±72. mins/maxs — в локальных координатах.
        let collision = usize::from_ne_bytes(
            block[PAWN_COLLISION - BASE..PAWN_COLLISION - BASE + std::mem::size_of::<usize>()]
                .try_into()
                .ok()?,
        );
        let (bounds_min, bounds_max) = if collision >= MIN_USER_ADDRESS {
            if let Some(b) = memory::read_unchecked::<[f32; 6]>(collision + COLLISION_MINS) {
                (
                    Vec3::new(origin.x + b[0], origin.y + b[1], origin.z + b[2]),
                    Vec3::new(origin.x + b[3], origin.y + b[4], origin.z + b[5]),
                )
            } else {
                (Vec3::default(), Vec3::default())
            }
        } else {
            (Vec3::default(), Vec3::default())
        };
        // Single batched read covering 0x1EC0..0x1F04 (spotted, scoped, armor).
        const TAIL_BASE: usize = PAWN_SPOTTED;
        const TAIL_SPAN: usize = (PAWN_ARMOR - TAIL_BASE) + 4;
        let (spotted, scoped, armor) = if let Some(tail) =
            memory::read_unchecked::<[u8; TAIL_SPAN]>(self.address + TAIL_BASE)
        {
            (
                tail[0] != 0,
                tail[PAWN_SCOPED - TAIL_BASE] != 0,
                i32::from_ne_bytes(
                    tail[PAWN_ARMOR - TAIL_BASE..PAWN_ARMOR - TAIL_BASE + 4]
                        .try_into()
                        .unwrap_or([0; 4]),
                ),
            )
        } else {
            (false, false, 0)
        };
        Some(PawnFields {
            simulation_tick: i32::from_ne_bytes(
                block[PAWN_SIMULATION_TICK - BASE..PAWN_SIMULATION_TICK - BASE + 4]
                    .try_into()
                    .ok()?,
            ),
            simulation_time: f32::from_ne_bytes(
                block[PAWN_SIMULATION_TIME - BASE..PAWN_SIMULATION_TIME - BASE + 4]
                    .try_into()
                    .ok()?,
            ),
            health,
            armor,
            team,
            life_state,
            flags: u32::from_ne_bytes(
                block[PAWN_FLAGS - BASE..PAWN_FLAGS - BASE + 4]
                    .try_into()
                    .ok()?,
            ),
            spotted,
            scoped,
            velocity: Vec3::new(vel[0], vel[1], vel[2]),
            view_offset: Vec3::new(view[0], view[1], view[2]),
            origin,
            bounds_min,
            bounds_max,
        })
    }

    /// Resolves `m_hActiveWeapon` through the entity list and reads the numeric
    /// weapon fields needed by ESP. `with_name` gates the `m_szName` string read
    /// (it costs a validation + a cstr copy, so it only runs when weapon text is
    /// actually enabled). Uses the same low 15 bits as the game's handle decoder.
    #[inline]
    pub unsafe fn weapon(self, with_name: bool) -> Option<WeaponFields> {
        let services = memory::read_ptr_unchecked(self.address + PAWN_WEAPON_SERVICES)?;
        let handle = memory::read_unchecked::<u32>(services + WEAPON_SERVICE_ACTIVE)?;
        if handle == 0 || handle == u32::MAX {
            return None;
        }
        let weapon = EntityList::slot((handle & 0x7FFF) as usize)?;
        let vdata = memory::read_ptr_unchecked(weapon + WEAPON_VDATA).unwrap_or(0);
        let max_clip = if vdata >= MIN_USER_ADDRESS {
            memory::read_unchecked::<i32>(vdata + VDATA_MAX_CLIP1).unwrap_or(0)
        } else {
            0
        };
        let name = if with_name && vdata >= MIN_USER_ADDRESS {
            memory::read_ptr_unchecked(vdata + VDATA_WEAPON_NAME)
                .and_then(|pointer| memory::read_cstr_unchecked(pointer, 64))
                .and_then(|raw| weapons::display_for_raw(&raw))
        } else {
            None
        };
        Some(WeaponFields {
            def_index: memory::read_unchecked::<u16>(weapon + WEAPON_DEF_INDEX).unwrap_or(0),
            clip: memory::read_unchecked::<i32>(weapon + WEAPON_CLIP1).unwrap_or(0),
            max_clip,
            name,
        })
    }

    #[inline]
    pub fn health(self) -> Option<i32> {
        unsafe { memory::read_unchecked::<i32>(self.address + PAWN_HEALTH) }
    }

    #[inline]
    pub fn team(self) -> Option<i32> {
        unsafe { memory::read_unchecked::<u8>(self.address + PAWN_TEAM).map(|v| v as i32) }
    }

    #[inline]
    pub fn flags(self) -> Option<u32> {
        unsafe { memory::read_unchecked::<u32>(self.address + PAWN_FLAGS) }
    }

    /// `m_nActualMoveType` (MOVETYPE_*). Movement-фичи отключаются на ladder/noclip/observer.
    #[inline]
    pub fn move_type(self) -> Option<u8> {
        unsafe { memory::read_unchecked::<u8>(self.address + PAWN_ACTUAL_MOVE_TYPE) }
    }

    /// `m_vecAbsVelocity` — world-space absolute velocity (physics/world effects/HUD).
    #[inline]
    pub fn abs_velocity(self) -> Option<Vec3> {
        unsafe { memory::read_unchecked::<[f32; 3]>(self.address + PAWN_ABS_VELOCITY) }
            .map(|v| Vec3::new(v[0], v[1], v[2]))
    }

    #[inline]
    pub fn armor(self) -> i32 {
        unsafe { memory::read_unchecked::<i32>(self.address + PAWN_ARMOR).unwrap_or(0) }
    }

    #[inline]
    pub fn life_state(self) -> Option<u8> {
        unsafe { memory::read_unchecked::<u8>(self.address + PAWN_LIFE_STATE) }
    }

    /// `m_vecVelocity` (networked) — the velocity the movement system integrates;
    /// the reference `prestate.networked_velocity` used by all movement features.
    #[inline]
    pub fn velocity(self) -> Option<Vec3> {
        unsafe { memory::read_unchecked::<[f32; 3]>(self.address + PAWN_VELOCITY) }
            .map(|v| Vec3::new(v[0], v[1], v[2]))
    }

    #[inline]
    pub fn eye_position(self) -> Option<Vec3> {
        let origin = self.origin()?;
        let offset = self
            .view_offset_value()
            .unwrap_or(Vec3::new(0.0, 0.0, 64.0));
        Some(origin.add(offset))
    }

    /// `m_vecViewOffset` (CNetworkViewOffsetVector, xyz) как Vec3.
    #[inline]
    pub fn view_offset_value(self) -> Option<Vec3> {
        unsafe { memory::read_unchecked::<[f32; 3]>(self.address + PAWN_VIEW_OFFSET) }
            .map(|v| Vec3::new(v[0], v[1], v[2]))
    }

    #[inline]
    pub fn spotted(self) -> bool {
        unsafe { memory::read_unchecked::<u8>(self.address + PAWN_SPOTTED).unwrap_or(0) != 0 }
    }

    /// `m_bIsScoped` (камера/FOV используют это каждый кадр).
    #[inline]
    pub fn scoped(self) -> bool {
        unsafe { memory::read_unchecked::<u8>(self.address + PAWN_SCOPED).unwrap_or(0) != 0 }
    }

    #[inline]
    pub fn alive(self) -> bool {
        self.health().unwrap_or(0) > 0
    }

    #[inline]
    pub fn origin(self) -> Option<Vec3> {
        let node = unsafe { memory::read_ptr_unchecked(self.address + PAWN_SCENE_NODE) }?;
        unsafe { memory::read_unchecked::<[f32; 3]>(node + PAWN_ABS_ORIGIN) }
            .map(|v| Vec3::new(v[0], v[1], v[2]))
    }

    #[inline]
    pub fn is_enemy(self, local_team: i32) -> bool {
        match self.team() {
            Some(team) => team != local_team,
            None => true,
        }
    }

    pub fn player_name(controller: usize) -> Option<String> {
        unsafe {
            let string = memory::read_ptr_unchecked(controller + CONTROLLER_PLAYER_NAME)?;
            memory::read_cstr_unchecked(string, 128)
        }
    }

    /// Resolves `m_hController` through the entity list. `CHandle` keeps the
    /// entity index in the low 15 bits, exactly like `m_hActiveWeapon`.
    #[inline]
    pub unsafe fn controller(self) -> Option<usize> {
        let handle = memory::read_unchecked::<u32>(self.address + PAWN_CONTROLLER_HANDLE)?;
        if handle == 0 || handle == u32::MAX {
            return None;
        }
        EntityList::slot((handle & 0x7FFF) as usize)
    }

    /// Sanitized `m_sSanitizedPlayerName` for this pawn's controller.
    #[inline]
    pub unsafe fn name(self) -> Option<String> {
        let controller = self.controller()?;
        Self::player_name(controller)
    }

    /// `m_pInGameMoneyServices → m_iAccount` (ESP cash flag).
    #[inline]
    pub unsafe fn money(self) -> Option<i32> {
        let controller = self.controller()?;
        let services = memory::read_ptr_unchecked(controller + CONTROLLER_MONEY_SERVICES)?;
        memory::read_unchecked::<i32>(services + MONEY_ACCOUNT)
    }

    /// `(has_helmet, has_defuser)` from `CCSPlayer_ItemServices`.
    #[inline]
    pub unsafe fn item_services(self) -> Option<(bool, bool)> {
        let services = memory::read_ptr_unchecked(self.address + PAWN_ITEM_SERVICES)?;
        let helmet =
            memory::read_unchecked::<u8>(services + ITEM_SERVICES_HELMET).unwrap_or(0) != 0;
        let defuser =
            memory::read_unchecked::<u8>(services + ITEM_SERVICES_DEFUSER).unwrap_or(0) != 0;
        Some((helmet, defuser))
    }

    /// Walks `m_hMyWeapons` (`C_NetworkUtlVectorBase<CHandle>`) looking for C4.
    #[inline]
    pub unsafe fn has_c4(self) -> bool {
        let Some(services) = memory::read_ptr_unchecked(self.address + PAWN_WEAPON_SERVICES) else {
            return false;
        };
        let size =
            memory::read_unchecked::<u32>(services + WEAPON_SERVICES_WEAPONS + NET_VECTOR_SIZE)
                .unwrap_or(0) as usize;
        if size == 0 || size > MAX_OWNED_WEAPONS {
            return false;
        }
        let Some(data) =
            memory::read_ptr_unchecked(services + WEAPON_SERVICES_WEAPONS + NET_VECTOR_DATA)
        else {
            return false;
        };
        for index in 0..size {
            let handle = memory::read_unchecked::<u32>(data + index * 4).unwrap_or(0);
            if handle == 0 || handle == u32::MAX {
                continue;
            }
            let Some(weapon) = EntityList::slot((handle & 0x7FFF) as usize) else {
                continue;
            };
            let def_index =
                memory::read_unchecked::<u16>(weapon + WEAPON_DEF_INDEX).unwrap_or(0) as i16;
            if def_index == WEAPON_C4_DEF_INDEX {
                return true;
            }
        }
        false
    }
}

/// Folds a raw server-side name into the ASCII alphabet the font atlas can
/// draw: control bytes and non-ASCII run `?`, runs of `?` collapse, the result
/// is trimmed and capped at [`MAX_NAME_CHARS`]. Empty names yield `None`.
pub fn sanitize_player_name(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(MAX_NAME_CHARS);
    let mut previous_question = false;
    for ch in raw.chars() {
        let folded = if ch.is_ascii_graphic() || ch == ' ' {
            ch
        } else {
            '?'
        };
        if folded == '?' {
            if previous_question {
                continue;
            }
            previous_question = true;
        } else {
            previous_question = false;
        }
        if out.len() >= MAX_NAME_CHARS {
            break;
        }
        out.push(folded);
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{sanitize_player_name, MAX_NAME_CHARS};

    #[test]
    fn name_is_folded_to_font_alphabet() {
        assert_eq!(sanitize_player_name("Leek").as_deref(), Some("Leek"));
        assert_eq!(
            sanitize_player_name("  spaced  ").as_deref(),
            Some("spaced")
        );
        assert_eq!(sanitize_player_name("").as_deref(), None);
        assert_eq!(sanitize_player_name("   ").as_deref(), None);
        assert_eq!(
            sanitize_player_name("\u{0301}\u{0301}").as_deref(),
            Some("?")
        );
    }

    #[test]
    fn name_is_capped_and_control_bytes_folded() {
        let long = "A".repeat(80);
        assert_eq!(
            sanitize_player_name(&long).map(|name| name.len()),
            Some(MAX_NAME_CHARS)
        );
        assert_eq!(
            sanitize_player_name("a\nb\tc\u{0}d").as_deref(),
            Some("a?b?c?d")
        );
        assert_eq!(
            sanitize_player_name("line\n\nbreak").as_deref(),
            Some("line?break")
        );
    }
}
