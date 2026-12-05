// Config: engine2.dll build 14201 (verified offline 2026-12-05, count=1 each).
// Ported from Solas `movement_modules/prediction/prediction.cpp`:
// runs CS2's own `ClientSidePrediction(CLIENT_COMMAND_TICK)` before `CreateMove`
// so movement features (bhop, etc.) see the predicted pawn flags/velocity/origin.
use crate::{hooks::VTableHook, memory, modules, pattern};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use yandere_config::signatures::{
    CLIENT_SIDE_PREDICTION_RVA, NETWORK_GAME_CLIENT_WRAPPER_RVA,
    NETWORK_GAME_CLIENT_WRAPPER_SLOT_RVA, SIG_CLIENT_SIDE_PREDICTION,
    SIG_NETWORK_GAME_CLIENT_WRAPPER,
};

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PredictionStage {
    ClientCommandTick = 0,
}

type NetworkGameClientWrapperFn = unsafe extern "system" fn(usize);
type ClientSidePredictionFn = unsafe extern "system" fn(usize, i32);

static WRAPPER_HOOK: Mutex<Option<VTableHook>> = Mutex::new(None);
static WRAPPER_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static NETWORK_GAME_CLIENT: AtomicUsize = AtomicUsize::new(0);
static CLIENT_SIDE_PREDICTION: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
struct RepeatCache {
    pawn: usize,
    tick: i32,
    sim_bits: u32,
    has_last: bool,
}

static REPEAT_CACHE: Mutex<RepeatCache> = Mutex::new(RepeatCache {
    pawn: 0,
    tick: -1,
    sim_bits: 0,
    has_last: false,
});

static PRED_RAN: AtomicU64 = AtomicU64::new(0);
static PRED_SKIPPED: AtomicU64 = AtomicU64::new(0);

unsafe extern "system" fn hk_network_game_client_wrapper(client: usize) {
    if client != 0 {
        NETWORK_GAME_CLIENT.store(client, Ordering::Release);
    }
    let original = WRAPPER_ORIGINAL.load(Ordering::Acquire);
    if original != 0 {
        let call: NetworkGameClientWrapperFn = std::mem::transmute(original);
        call(client);
    }
}

/// Installs the `.rdata` vtable-slot hook on `NetworkGameClientWrapper` and resolves
/// `ClientSidePrediction` in `engine2.dll`. Fails closed on unsupported builds or mismatches.
pub fn install() -> bool {
    if modules::build_supported() != Some(true) {
        return false;
    }
    let Some(base) = modules::module_base("engine2.dll") else {
        return false;
    };
    let expected_wrapper = base + NETWORK_GAME_CLIENT_WRAPPER_RVA;
    let expected_pred = base + CLIENT_SIDE_PREDICTION_RVA;

    let Some(found_wrapper) = pattern::scan_module("engine2.dll", SIG_NETWORK_GAME_CLIENT_WRAPPER)
    else {
        return false;
    };
    let Some(found_pred) = pattern::scan_module("engine2.dll", SIG_CLIENT_SIDE_PREDICTION)
    else {
        return false;
    };
    if found_wrapper != expected_wrapper || found_pred != expected_pred {
        return false;
    }

    let slot = base + NETWORK_GAME_CLIENT_WRAPPER_SLOT_RVA;
    let slot_target = unsafe { memory::read_ptr(slot) };
    if slot_target != Some(expected_wrapper) {
        return false;
    }

    let Some(hook) = (unsafe {
        VTableHook::install_slot(slot, hk_network_game_client_wrapper as *const () as usize)
    }) else {
        return false;
    };
    WRAPPER_ORIGINAL.store(hook.original(), Ordering::Release);
    CLIENT_SIDE_PREDICTION.store(found_pred, Ordering::Release);
    *WRAPPER_HOOK.lock() = Some(hook);
    true
}

pub fn uninstall() {
    if let Some(hook) = WRAPPER_HOOK.lock().take() {
        unsafe { hook.restore() };
    }
    WRAPPER_ORIGINAL.store(0, Ordering::Release);
    NETWORK_GAME_CLIENT.store(0, Ordering::Release);
    CLIENT_SIDE_PREDICTION.store(0, Ordering::Release);
    *REPEAT_CACHE.lock() = RepeatCache {
        pawn: 0,
        tick: -1,
        sim_bits: 0,
        has_last: false,
    };
}

pub fn is_ready() -> bool {
    CLIENT_SIDE_PREDICTION.load(Ordering::Acquire) != 0
        && NETWORK_GAME_CLIENT.load(Ordering::Acquire) != 0
}

pub fn diagnostics() -> String {
    format!(
        "pred={}/{}",
        PRED_RAN.swap(0, Ordering::Relaxed),
        PRED_SKIPPED.swap(0, Ordering::Relaxed),
    )
}

/// Runs `ClientSidePrediction(CLIENT_COMMAND_TICK)` before the game's `CreateMove`,
/// skipping duplicate passes in the same tick when `(pawn, tick, simulation_time)` are unchanged.
pub fn run_before_create_move(pawn: usize, tick: i32, simulation_time: f32) -> bool {
    let client = NETWORK_GAME_CLIENT.load(Ordering::Acquire);
    let pred_fn = CLIENT_SIDE_PREDICTION.load(Ordering::Acquire);
    if client == 0 || pred_fn == 0 || pawn == 0 || tick <= 0 || !simulation_time.is_finite() {
        return false;
    }
    let sim_bits = simulation_time.to_bits();
    {
        let cache = REPEAT_CACHE.lock();
        if cache.has_last
            && cache.pawn == pawn
            && cache.tick == tick
            && cache.sim_bits == sim_bits
        {
            PRED_SKIPPED.fetch_add(1, Ordering::Relaxed);
            return true;
        }
    }
    unsafe {
        let call: ClientSidePredictionFn = std::mem::transmute(pred_fn);
        call(client, PredictionStage::ClientCommandTick as i32);
    }
    PRED_RAN.fetch_add(1, Ordering::Relaxed);
    let mut cache = REPEAT_CACHE.lock();
    cache.pawn = pawn;
    cache.tick = tick;
    cache.sim_bits = sim_bits;
    cache.has_last = true;
    true
}
