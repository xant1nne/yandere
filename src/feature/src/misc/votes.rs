// Config: client.dll build 14201, offline verified vtable entry and event accessors.
use parking_lot::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use yandere_core::{entity::EntityList, hooks::VTableHook, memory, modules, pawn::Pawn};
const FIRE_SLOT_RVA: usize = 0x1C32038;
const FIRE_RVA: usize = 0x9E22C0;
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
    if unsafe { memory::read_ptr(base + FIRE_SLOT_RVA) } != Some(base + FIRE_RVA) {
        return false;
    }
    ORIGINAL.store(base + FIRE_RVA, Ordering::Release);
    let hook =
        unsafe { VTableHook::install_slot(base + FIRE_SLOT_RVA, fire as *const () as usize) };
    let ready = hook.is_some();
    *HOOK.lock() = hook;
    ready
}
pub fn shutdown() {
    super::bullet_tracers::clear();
    if let Some(hook) = HOOK.lock().take() {
        unsafe {
            hook.restore();
        }
    }
}
unsafe extern "system" fn fire(manager: usize, event: usize) -> bool {
    let state = yandere_core::state();
    let wanted = state.try_settings().is_some_and(|s| {
        s.misc.vote_revealer || s.misc.hit_log || s.misc.miss_log || s.visual.tracers.bullet_tracers
    });
    if event != 0 && wanted {
        reveal(event);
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
    let combat_logs = hit_on || settings.misc.miss_log;
    let tracers_on = settings.visual.tracers.bullet_tracers;
    drop(settings);
    match name.as_str() {
        "weapon_fire" | "player_hurt" | "bullet_impact" if combat_logs || tracers_on => {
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
                    if combat_logs {
                        super::event_feed::observe_fire(local_pawn.address);
                    }
                    if tracers_on {
                        super::bullet_tracers::observe_fire(
                            local_pawn.address,
                            local_pawn.eye_position(),
                        );
                    }
                }
            } else if name == "bullet_impact" && tracers_on {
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
                super::bullet_tracers::observe_impact(
                    local_pawn.address,
                    local_pawn.eye_position(),
                    point,
                );
            } else if name == "player_hurt"
                && combat_logs
                && controller(event, &token(b"attacker\0")) == local_controller
            {
                let victim = controller(event, &token(b"userid\0"));
                if victim == 0 || victim == local_controller {
                    return;
                }
                let target_name = Pawn::player_name(victim).unwrap_or_else(|| "target".into());
                super::event_feed::observe_hurt(
                    local_pawn.address,
                    victim,
                    &target_name,
                    get(event, &token(b"hitgroup\0"), -1),
                    get(event, &token(b"dmg_health\0"), -1),
                    get(event, &token(b"health\0"), -1),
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
