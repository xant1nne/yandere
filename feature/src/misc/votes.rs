// Config: client.dll build 14201, offline verified vtable entry and event accessors.
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use yandere_core::{entity::EntityList, hooks::VTableHook, memory, modules, pattern, pawn::Pawn};
const FIRE_SLOT_RVA: usize = 0x1C32038;
const FIRE_RVA: usize = 0x9E22C0;
const ADD_LISTENER_SLOT: usize = 3;
const ADD_LISTENER_RVA: usize = 0x9C97D0;
const REMOVE_LISTENER_SLOT: usize = 5;
const REMOVE_LISTENER_RVA: usize = 0xA00C50;
// Command pipeline: — verified unique in local client.dll 14201 (RVA 0x9B07D6 -> target 0x2221B70).
const SIG_GAME_EVENT_MANAGER: &str = "48 8B 0D ? ? ? ? 48 8B 01 FF 50 ? FF C3";
const GET_NAME_RVA: usize = 0x9E7650;
const GET_INT_RVA: usize = 0x9E6920;
const NAME_SLOT: usize = 1;
const INT_SLOT: usize = 7;
// Local PE event vtable RVA 0x1C31D50; slot 16 ABI verified by disassembly.
const CONTROLLER_SLOT: usize = 16;
const GET_CONTROLLER_RVA: usize = 0x9E78D0;
// Local PE event vtable +0x48 -> sub_1809E6680 -> sub_1819BD360:
// key is a 16-byte Token, float default in xmm2, float result in xmm0.
const FLOAT_SLOT: usize = 9;
const GET_FLOAT_RVA: usize = 0x9E6680;
static HOOK: Mutex<Option<VTableHook>> = Mutex::new(None);
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static LISTENER_REGISTERED: AtomicBool = AtomicBool::new(false);
static REGISTERED_COUNT: AtomicUsize = AtomicUsize::new(0);
static EVENTS_FIRED: AtomicUsize = AtomicUsize::new(0);
static IMPACTS_SEEN: AtomicUsize = AtomicUsize::new(0);
static EVENT_MANAGER_ADDR: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
struct ListenerVtable {
    dtor: *const core::ffi::c_void,
    fire_event: unsafe extern "system" fn(usize, usize),
    get_debug_id: unsafe extern "system" fn(usize) -> i32,
}
unsafe impl Sync for ListenerVtable {}

#[repr(C)]
struct EventListener {
    vtable: *const ListenerVtable,
    debug_id: i32,
}
unsafe impl Sync for EventListener {}

static LISTENER_VTABLE: ListenerVtable = ListenerVtable {
    dtor: core::ptr::null(),
    fire_event: listener_fire_event,
    get_debug_id: listener_get_debug_id,
};
static EVENT_LISTENER: EventListener = EventListener {
    vtable: &LISTENER_VTABLE,
    debug_id: 42,
};

unsafe extern "system" fn listener_fire_event(_self: usize, event: usize) {
    let state = yandere_core::state();
    let wanted = state.try_settings().is_some_and(|s| {
        s.misc.vote_revealer
            || s.misc.hit_log
            || s.misc.miss_log
            || s.misc.audio.hit_sound
            || s.misc.audio.death_sound
            || s.visual.tracers.bullet_tracers
            || s.visual.tracers.bullet_impacts
            || s.visual.tracers.hit_marker
            || s.visual.tracers.hit_effect
            || s.visual.tracers.kill_effect
            || s.visual.tracers.fortnite_damage
    });
    if event != 0 && wanted {
        EVENTS_FIRED.fetch_add(1, Ordering::Relaxed);
        reveal(event);
    }
}

unsafe extern "system" fn listener_get_debug_id(_self: usize) -> i32 {
    42
}

pub fn diag_summary() -> String {
    format!(
        "events: listeners={} fired={} impacts={}",
        REGISTERED_COUNT.load(Ordering::Relaxed),
        EVENTS_FIRED.load(Ordering::Relaxed),
        IMPACTS_SEEN.load(Ordering::Relaxed),
    )
}

unsafe fn resolve_game_event_manager() -> Option<usize> {
    let site = pattern::scan_module("client.dll", SIG_GAME_EVENT_MANAGER)?;
    let disp = memory::read_unchecked::<i32>(site + 3)?;
    let global = (site + 7).wrapping_add(disp as isize as usize);
    let manager = memory::read_ptr(global)?;
    let vtable = memory::read_ptr(manager)?;
    let base = modules::module_base("client.dll")?;
    if memory::read_ptr(vtable + ADD_LISTENER_SLOT * 8) != Some(base + ADD_LISTENER_RVA)
        || memory::read_ptr(vtable + REMOVE_LISTENER_SLOT * 8) != Some(base + REMOVE_LISTENER_RVA)
    {
        return None;
    }
    Some(manager)
}

unsafe fn register_listeners() -> usize {
    let Some(manager) = resolve_game_event_manager() else {
        return 0;
    };
    let Some(base) = modules::module_base("client.dll") else {
        return 0;
    };
    let add_listener: unsafe extern "system" fn(
        usize,
        *const EventListener,
        *const u8,
        bool,
    ) -> i32 = std::mem::transmute(base + ADD_LISTENER_RVA);
    let names: [&[u8]; 5] = [
        b"bullet_impact\0",
        b"weapon_fire\0",
        b"player_hurt\0",
        b"vote_cast\0",
        b"vote_started\0",
    ];
    let mut ok = 0usize;
    for name in names {
        let id = add_listener(manager, &EVENT_LISTENER, name.as_ptr(), false);
        if id != -1 {
            ok += 1;
        }
    }
    EVENT_MANAGER_ADDR.store(manager, Ordering::Release);
    REGISTERED_COUNT.store(ok, Ordering::Release);
    LISTENER_REGISTERED.store(ok > 0, Ordering::Release);
    ok
}
#[repr(C)]
struct Token {
    hash: u32,
    padding: u32,
    text: *const u8,
}
fn token(text: &'static [u8]) -> Token {
    let bytes = &text[..text.len() - 1];
    let mut h = 0x31415926u32 ^ bytes.len() as u32;
    let mut chunks = bytes.chunks_exact(4);
    for block in &mut chunks {
        let mut k = u32::from_le_bytes(block.try_into().unwrap()).wrapping_mul(0x5BD1E995);
        k ^= k >> 24;
        k = k.wrapping_mul(0x5BD1E995);
        h = h.wrapping_mul(0x5BD1E995) ^ k;
    }
    let tail = chunks.remainder();
    for (i, b) in tail.iter().enumerate() {
        h ^= (*b as u32) << (i * 8);
    }
    if !tail.is_empty() {
        h = h.wrapping_mul(0x5BD1E995);
    }
    h ^= h >> 13;
    h = h.wrapping_mul(0x5BD1E995);
    h ^= h >> 15;
    Token {
        hash: h,
        padding: u32::MAX,
        text: text.as_ptr(),
    }
}
pub fn install() -> bool {
    if modules::build_supported() != Some(true) {
        return false;
    }
    let Some(base) = modules::module_base("client.dll") else {
        return false;
    };
    let listeners = unsafe { register_listeners() };
    let mut ready = listeners > 0;
    if unsafe { memory::read_ptr(base + FIRE_SLOT_RVA) } == Some(base + FIRE_RVA) {
        ORIGINAL.store(base + FIRE_RVA, Ordering::Release);
        let hook =
            unsafe { VTableHook::install_slot(base + FIRE_SLOT_RVA, fire as *const () as usize) };
        ready |= hook.is_some();
        *HOOK.lock() = hook;
    }
    ready
}
pub fn shutdown() {
    super::bullet_tracers::clear();
    let manager = EVENT_MANAGER_ADDR.swap(0, Ordering::AcqRel);
    if LISTENER_REGISTERED.swap(false, Ordering::AcqRel) && manager != 0 {
        if let Some(base) = modules::module_base("client.dll") {
            unsafe {
                let remove_listener: unsafe extern "system" fn(usize, *const EventListener) =
                    std::mem::transmute(base + REMOVE_LISTENER_RVA);
                remove_listener(manager, &EVENT_LISTENER);
            }
        }
    }
    REGISTERED_COUNT.store(0, Ordering::Release);
    if let Some(hook) = HOOK.lock().take() {
        unsafe {
            hook.restore();
        }
    }
}
unsafe extern "system" fn fire(manager: usize, event: usize) -> bool {
    if !LISTENER_REGISTERED.load(Ordering::Acquire) {
        let state = yandere_core::state();
        let wanted = state.try_settings().is_some_and(|s| {
            s.misc.vote_revealer
                || s.misc.hit_log
                || s.misc.miss_log
                || s.misc.audio.hit_sound
                || s.misc.audio.death_sound
                || s.visual.tracers.bullet_tracers
                || s.visual.tracers.bullet_impacts
                || s.visual.tracers.hit_marker
                || s.visual.tracers.hit_effect
                || s.visual.tracers.kill_effect
                || s.visual.tracers.fortnite_damage
        });
        if event != 0 && wanted {
            EVENTS_FIRED.fetch_add(1, Ordering::Relaxed);
            reveal(event);
        }
    }
    let original = ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return false;
    }
    let call: unsafe extern "system" fn(usize, usize) -> bool = std::mem::transmute(original);
    call(manager, event)
}
unsafe fn reveal(event: usize) {
    let Some(base) = modules::module_base("client.dll") else {
        return;
    };
    let Some(table) = memory::read_ptr(event) else {
        return;
    };
    if memory::read_ptr(table + NAME_SLOT * 8) != Some(base + GET_NAME_RVA)
        || memory::read_ptr(table + INT_SLOT * 8) != Some(base + GET_INT_RVA)
    {
        return;
    }
    let name: unsafe extern "system" fn(usize) -> usize = std::mem::transmute(base + GET_NAME_RVA);
    let Some(name) = memory::read_cstr(name(event), 64) else {
        return;
    };
    let get: unsafe extern "system" fn(usize, *const Token, i32) -> i32 =
        std::mem::transmute(base + GET_INT_RVA);
    let state = yandere_core::state();
    let Some(settings) = state.try_settings() else {
        return;
    };
    let vote_on = settings.misc.vote_revealer;
    let hit_on = settings.misc.hit_log;
    let miss_on = settings.misc.miss_log;
    let audio = settings.misc.audio.clone();
    let tr = &settings.visual.tracers;
    let hit_visuals = tr.hit_marker || tr.hit_effect || tr.kill_effect || tr.fortnite_damage;
    let combat_logs = hit_on || miss_on || audio.hit_sound || audio.death_sound || hit_visuals;
    let tracers_on = tr.bullet_tracers;
    let impacts_on = tr.bullet_impacts || tracers_on;
    let trigger_observer = settings.combat.legit.enabled;
    drop(settings);
    match name.as_str() {
        "weapon_fire" | "player_hurt" | "bullet_impact"
            if combat_logs || impacts_on || (trigger_observer && name == "weapon_fire") =>
        {
            if memory::read_ptr(table + CONTROLLER_SLOT * 8) != Some(base + GET_CONTROLLER_RVA) {
                return;
            }
            let controller: unsafe extern "system" fn(usize, *const Token) -> usize =
                std::mem::transmute(base + GET_CONTROLLER_RVA);
            let Some(local_controller) = Pawn::local_controller() else {
                return;
            };
            let Some(local_pawn) = Pawn::local() else {
                return;
            };
            if name == "weapon_fire" {
                if controller(event, &token(b"userid\0")) == local_controller {
                    crate::combat::legit::observe_local_fire();
                    if hit_on || miss_on {
                        super::event_feed::observe_fire(local_pawn.address);
                    }
                    if tracers_on {
                        super::bullet_tracers::observe_fire(
                            local_pawn.address,
                            local_pawn.eye_position(),
                        );
                    }
                }
            } else if name == "bullet_impact" && impacts_on {
                if controller(event, &token(b"userid\0")) != local_controller
                    || memory::read_ptr(table + FLOAT_SLOT * 8) != Some(base + GET_FLOAT_RVA)
                {
                    return;
                }
                let get_float: unsafe extern "system" fn(usize, *const Token, f32) -> f32 =
                    std::mem::transmute(base + GET_FLOAT_RVA);
                let point = yandere_core::math::Vec3::new(
                    get_float(event, &token(b"x\0"), f32::NAN),
                    get_float(event, &token(b"y\0"), f32::NAN),
                    get_float(event, &token(b"z\0"), f32::NAN),
                );
                IMPACTS_SEEN.fetch_add(1, Ordering::Relaxed);
                super::bullet_tracers::observe_impact(
                    local_pawn.address,
                    local_pawn.eye_position(),
                    point,
                );
            } else if name == "player_hurt"
                && controller(event, &token(b"attacker\0")) == local_controller
            {
                let victim = controller(event, &token(b"userid\0"));
                if victim == 0 || victim == local_controller {
                    return;
                }
                let hitgroup = get(event, &token(b"hitgroup\0"), -1);
                let dmg_health = get(event, &token(b"dmg_health\0"), 0);
                let dmg_armor = get(event, &token(b"dmg_armor\0"), 0);
                let rem_health = get(event, &token(b"health\0"), -1);
                let headshot = hitgroup == 1;
                let killed = rem_health == 0;

                if killed && audio.death_sound {
                    super::hit_audio::play_hit(
                        audio.death_sound_type,
                        audio.death_sound_volume,
                        &audio.custom_death_sound,
                        headshot,
                        true,
                    );
                } else if audio.hit_sound {
                    super::hit_audio::play_hit(
                        audio.hit_sound_type,
                        audio.hit_sound_volume,
                        &audio.custom_hit_sound,
                        headshot,
                        killed,
                    );
                }

                if hit_visuals {
                    let world_pos = resolve_victim_hit_pos(victim, hitgroup);
                    super::bullet_tracers::observe_hit(
                        local_pawn.address,
                        world_pos,
                        dmg_health,
                        dmg_armor > 0,
                        headshot,
                        killed,
                    );
                }

                if !(hit_on || miss_on) {
                    return;
                }
                let target_name = Pawn::player_name(victim).unwrap_or_else(|| "target".into());
                super::event_feed::observe_hurt(
                    local_pawn.address,
                    victim,
                    &target_name,
                    hitgroup,
                    dmg_health,
                    rem_health,
                    hit_on,
                );
            }
        }
        "vote_cast" if vote_on => {
            let choice = get(event, &token(b"vote_option\0"), -1);
            if !(0..=1).contains(&choice) {
                return;
            }
            let id = get(event, &token(b"entityid\0"), -1);
            if !(1..=64).contains(&id) {
                return;
            }
            let voter = EntityList::slot(id as usize)
                .and_then(Pawn::player_name)
                .unwrap_or_else(|| format!("player #{id}"));
            yandere_core::event_log::push_vote(&voter, if choice == 0 { "YES" } else { "NO" });
        }
        "vote_started" if vote_on => yandere_core::event_log::push_vote_started(),
        _ => {}
    }
}

unsafe fn resolve_victim_hit_pos(
    victim_controller: usize,
    hitgroup: i32,
) -> Option<yandere_core::math::Vec3> {
    let handle =
        memory::read::<u32>(victim_controller + yandere_config::offsets::CONTROLLER_PLAYER_PAWN)?;
    let pawn_addr = EntityList::slot((handle & 0x7FFF) as usize)?;
    // Prefer exact bone world position matching the hitgroup (head=6, chest=4, pelvis=0).
    let bone_idx = match hitgroup {
        1 => 6,
        2 | 4 | 5 => 4,
        3 | 6 | 7 => 0,
        _ => 4,
    };
    if let Some(bones) = yandere_core::bone::BoneArray::from_pawn(pawn_addr) {
        let positions = bones.read_positions::<8>();
        if let Some(Some(pos)) = positions.get(bone_idx) {
            if [pos.x, pos.y, pos.z].iter().all(|v| v.is_finite()) {
                return Some(*pos);
            }
        }
    }
    let origin = Pawn { address: pawn_addr }.origin()?;
    let z_off = if hitgroup == 1 { 62.0 } else { 44.0 };
    Some(yandere_core::math::Vec3::new(
        origin.x,
        origin.y,
        origin.z + z_off,
    ))
}
