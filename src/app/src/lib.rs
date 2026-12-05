// Config block: TICK_SLEEP_MS в ядре, MUTATIONS_ENABLED = false по умолчанию.
mod command_gate;
mod diag;

use parking_lot::Mutex;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use yandere_config::constants::DEFAULT_PROFILE;
use yandere_config::storage::{default_dir, Storage};
use yandere_core::hooks::{CallHook, VTableHook};
use yandere_core::usercmd::UserCmd;
use yandere_lua::Runtime;

const DLL_PROCESS_ATTACH: u32 = 1;
const DLL_PROCESS_DETACH: u32 = 0;
const WT_EXECUTEDEFAULT: u32 = 0;
const MANUAL_ATTACH_COOKIE: usize = 0x59414e44;
const SKIN_SHUTDOWN_WAIT_MS: u32 = 250;
const SKIN_PROFILE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);
const FRAME_DIAGNOSTIC_INTERVAL_MS: u64 = 2000;
const RENDER_STALL_MS: u64 = 3000;
static RENDER_HEARTBEAT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static NATIVE_PHASE: AtomicU32 = AtomicU32::new(0);

const STATUS_STARTING: u32 = 1;
const STATUS_READY: u32 = 2;
const STATUS_FAILED: u32 = 3;
const STATUS_STOPPED: u32 = 4;
const STATUS_STOPPING: u32 = 5;
#[no_mangle]
pub static YANDERE_INIT_STATUS: AtomicU32 = AtomicU32::new(0);
static INIT_LOCK: Mutex<()> = Mutex::new(());
static LUA: Mutex<Option<Runtime>> = Mutex::new(None);
static CREATE_MOVE: Mutex<Option<VTableHook>> = Mutex::new(None);
static CREATE_MOVE_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static CAPTURE_THREAD: AtomicU32 = AtomicU32::new(0);
static CAPTURED_COMMAND: AtomicUsize = AtomicUsize::new(0);
static MOVE_CALLS: AtomicUsize = AtomicUsize::new(0);
static MOVE_CAPTURED: AtomicUsize = AtomicUsize::new(0);
static MOVE_RING: AtomicUsize = AtomicUsize::new(0);
static MOVE_CHANGED: AtomicUsize = AtomicUsize::new(0);
static COMMAND_GATE: command_gate::CommandGate = command_gate::CommandGate::new();
static CRC_TOTAL_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CRC_SKIPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static AUTO_MAKE_USER_CMD: Mutex<Option<CallHook>> = Mutex::new(None);
static AUTO_MAKE_USER_CMD_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static FRAME_STAGE: Mutex<Option<VTableHook>> = Mutex::new(None);
static FRAME_STAGE_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static FRAMES: AtomicU32 = AtomicU32::new(0);
static LUA_RENDER_PENDING: AtomicBool = AtomicBool::new(false);
static LUA_SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);
static LUA_SHUTDOWN_COMPLETE: AtomicBool = AtomicBool::new(false);
static CLIENT_SHUTDOWN_COMPLETE: AtomicBool = AtomicBool::new(false);

type CreateMoveFn = unsafe extern "system" fn(*mut c_void, i32, bool);
type FrameStageNotifyFn = unsafe extern "C" fn(usize, i32);
/// IDA (client.dll build 14201): `sub_1809447B0(rcx, edx)` — edx is the
/// command number, and the return is the `CUserCmd*` stored by the caller.
type AutoMakeUserCmdFn = unsafe extern "system" fn(usize, usize) -> usize;

#[link(name = "kernel32")]
extern "system" {
    fn QueueUserWorkItem(
        callback: unsafe extern "system" fn(*mut c_void) -> u32,
        param: *mut c_void,
        flags: u32,
    ) -> i32;
    fn Sleep(milliseconds: u32);
    fn GetCurrentThreadId() -> u32;
    fn GetTickCount64() -> u64;
}

unsafe extern "system" fn deferred_init(_: *mut c_void) -> u32 {
    yd_entry(std::ptr::null_mut())
}

static CM_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CM_MAX_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CM_ORIGINAL_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CM_ORIGINAL_MAX_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static FSN_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static FSN_MAX_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Detour CCSGOInput::CreateMove. NOTE: третьим аргументом идёт `bool active`,
/// а не CUserCmd*. AutoMakeUserCmd captures; features run after command construction.
unsafe extern "system" fn hk_create_move(this: *mut c_void, slot: i32, active: bool) {
    MOVE_CALLS.fetch_add(1, Ordering::Relaxed);
    let original = CREATE_MOVE_ORIGINAL.load(Ordering::Relaxed);
    if original == 0 {
        return;
    }
    let original: CreateMoveFn = std::mem::transmute(original);
    if !COMMAND_GATE.enabled() {
        let started = std::time::Instant::now();
        original(this, slot, active);
        let elapsed = started.elapsed().as_micros() as u64;
        CM_ORIGINAL_US.fetch_add(elapsed, Ordering::Relaxed);
        CM_ORIGINAL_MAX_US.fetch_max(elapsed, Ordering::Relaxed);
        return;
    }
    CAPTURED_COMMAND.store(0, Ordering::Release);
    if active && slot == 0 {
        yandere_feature::movement::run_engine_prediction_before_create_move();
    }
    let movement_before = (active && slot == 0)
        .then(yandere_feature::movement::capture_tick)
        .flatten();
    let ring_cursor = (active && slot == 0)
        .then(UserCmd::local_ring_cursor)
        .flatten();
    CAPTURE_THREAD.store(GetCurrentThreadId(), Ordering::Release);
    let original_started = std::time::Instant::now();
    original(this, slot, active);
    let original_elapsed = original_started.elapsed().as_micros() as u64;
    CM_ORIGINAL_US.fetch_add(original_elapsed, Ordering::Relaxed);
    CM_ORIGINAL_MAX_US.fetch_max(original_elapsed, Ordering::Relaxed);
    CAPTURE_THREAD.store(0, Ordering::Release);
    // Never retain a callback-owned command pointer across an early return.
    let captured = CAPTURED_COMMAND.swap(0, Ordering::AcqRel);
    if yandere_render::menu::is_menu_open() || !yandere_feature::movement::game_has_input_focus() {
        yandere_feature::movement::reset_bhop_cycle();
        yandere_core::state::set_movement_activity(false, false, false);
        return;
    }
    let t = std::time::Instant::now();
    if active && slot == 0 && COMMAND_GATE.enabled() {
        if let Some(cmd) = UserCmd::from_raw(captured).or_else(|| {
            let command = ring_cursor.and_then(|cursor| UserCmd::from_ring_cursor(cursor));
            if command.is_some() {
                MOVE_RING.fetch_add(1, Ordering::Relaxed);
            }
            command
        }) {
            MOVE_CAPTURED.fetch_add(1, Ordering::Relaxed);
            let needs_command = yandere_core::state()
                .try_settings()
                .is_some_and(|settings| {
                    yandere_feature::combat::cmd::needs_command_data(
                        &settings,
                        cmd.buttons()
                            | cmd.base_buttons()
                            | if yandere_feature::movement::jump_input_held(0) {
                                yandere_core::usercmd::IN_JUMP
                            } else {
                                0
                            },
                    )
                });
            if !needs_command {
                yandere_core::state::set_movement_activity(false, false, false);
                return;
            }
            let crc_before = cmd.crc_state();
            let crc_started = std::time::Instant::now();
            let crc_ready = cmd.crc_ready();
            CRC_TOTAL_US.fetch_add(crc_started.elapsed().as_micros() as u64, Ordering::Relaxed);
            if !crc_ready {
                CRC_SKIPPED.fetch_add(1, Ordering::Relaxed);
                yandere_core::state::set_combat_status("CRC backend unavailable");
                yandere_core::state::set_movement_activity(false, false, false);
                return;
            }
            let before = (cmd.buttons(), cmd.side_move());
            yandere_feature::combat::cmd::on_create_move_with_movement(
                cmd,
                &yandere_core::state(),
                movement_before,
            );
            let crc_started = std::time::Instant::now();
            let crc_ok =
                (crc_before.is_some() && crc_before == cmd.crc_state()) || cmd.finalize_crc();
            CRC_TOTAL_US.fetch_add(crc_started.elapsed().as_micros() as u64, Ordering::Relaxed);
            if !crc_ok {
                yandere_core::state::set_combat_status("CRC finalization failed");
                COMMAND_GATE.stop();
                yandere_core::state::set_movement_activity(false, false, false);
                diag::log("command CRC: finalization failed; command features stopped");
            }
            if before != (cmd.buttons(), cmd.side_move()) {
                MOVE_CHANGED.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    let elapsed = t.elapsed().as_micros() as u64;
    CM_US.fetch_add(elapsed, Ordering::Relaxed);
    CM_MAX_US.fetch_max(elapsed, Ordering::Relaxed);
    static CM_LOGS: AtomicUsize = AtomicUsize::new(0);
    if CM_LOGS.fetch_add(1, Ordering::Relaxed) < 3 {
        let settings = yandere_core::state().settings().clone();
        diag::log(&format!(
            "CreateMove: input=0x{:X} slot={} active={} allow_writes={} bhop={} autostrafe={} jumpbug={} edgejump={}",
            this as usize,
            slot,
            active as usize,
            settings.misc.allow_writes,
            settings.misc.bhop,
            settings.misc.autostrafe,
            settings.misc.movement.jumpbug,
            settings.misc.movement.edgejump,
        ));
    }
}

/// Captures the real `CUserCmd*` returned by AutoMakeUserCmd and runs the
/// Celerity movement port on the same game tick, before the caller serializes
/// and sends the command. The five-byte call hook keeps the caller's stack
/// intact; calling the original by address avoids copying a relative prologue.
unsafe extern "system" fn hk_auto_make_user_cmd(input: usize, command_number: usize) -> usize {
    let original = AUTO_MAKE_USER_CMD_ORIGINAL.load(Ordering::Relaxed);
    if original == 0 {
        return 0;
    }
    let original: AutoMakeUserCmdFn = std::mem::transmute(original);
    let address = original(input, command_number);
    if address != 0 {
        if CAPTURE_THREAD.load(Ordering::Acquire) == GetCurrentThreadId() {
            CAPTURED_COMMAND.store(address, Ordering::Release);
        }
        static CAPTURE_LOGS: AtomicUsize = AtomicUsize::new(0);
        if CAPTURE_LOGS.fetch_add(1, Ordering::Relaxed) < 3 {
            let state = yandere_core::state();
            let settings = state.settings();
            diag::log(&format!(
                "AutoMakeUserCmd: cmd=0x{:X} command_number={} base=0x{:X} allow_writes={} mutations={} bhop={} autostrafe={} jumpbug={} edgejump={}",
                address,
                command_number,
                cmd_base(address),
                settings.misc.allow_writes,
                yandere_core::mutation::is_allowed(),
                settings.misc.bhop,
                settings.misc.autostrafe,
                settings.misc.movement.jumpbug,
                settings.misc.movement.edgejump,
            ));
        }
    }
    address
}

#[inline]
fn cmd_base(address: usize) -> usize {
    unsafe { yandere_core::memory::read_ptr(address + yandere_config::offsets::CMD_BASE_CMD) }
        .unwrap_or(0)
}

/// Panorama-скрипт отправляется из UI-потока: stage 6 в матче, любой stage в меню.
unsafe extern "C" fn hk_frame_stage_notify(this: usize, stage: i32) {
    if YANDERE_INIT_STATUS.load(Ordering::Acquire) == STATUS_STOPPED {
        let original = FRAME_STAGE_ORIGINAL.load(Ordering::Acquire);
        if original != 0 {
            let original: FrameStageNotifyFn = std::mem::transmute(original);
            original(this, stage);
        }
        if stage == 6 && !CLIENT_SHUTDOWN_COMPLETE.load(Ordering::Acquire) {
            yandere_feature::world::lightning::shutdown();
            yandere_feature::weather3d::shutdown();
            CLIENT_SHUTDOWN_COMPLETE.store(true, Ordering::Release);
            if let Some(hook) = FRAME_STAGE.lock().take() {
                hook.restore();
            }
        }
        return;
    }
    let t0 = std::time::Instant::now();
    if stage == 6 || yandere_render::native_preview::wants_menu_tick() {
        yandere_render::native_preview::tick();
    }
    if stage == 6 || yandere_render::item_preview::wants_menu_tick() {
        yandere_render::item_preview::tick();
    }
    let pre_us = t0.elapsed().as_micros() as u64;
    let original = FRAME_STAGE_ORIGINAL.load(Ordering::Relaxed);
    if original != 0 {
        let original: FrameStageNotifyFn = std::mem::transmute(original);
        original(this, stage);
    }
    let t1 = std::time::Instant::now();
    yandere_feature::skins::on_frame_stage(stage, &yandere_core::state());
    if YANDERE_INIT_STATUS.load(Ordering::Acquire) == STATUS_STOPPING {
        if stage == 6 {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            yandere_feature::clantag::sync_name(&yandere_core::state(), now);
        }
        if stage == 6 && !CLIENT_SHUTDOWN_COMPLETE.load(Ordering::Acquire) {
            yandere_feature::world::lightning::shutdown();
            yandere_feature::weather3d::shutdown();
            CLIENT_SHUTDOWN_COMPLETE.store(true, Ordering::Release);
        }
        return;
    }
    if stage == 6 {
        // Particle resource creation belongs to the client thread. Present holds
        // the renderer locks and must never wait for engine resource jobs.
        let state = yandere_core::state();
        yandere_feature::misc::surface_crosshair::on_client_frame(&state);
        yandere_feature::weather3d::on_frame(&state);
        yandere_feature::world::lightning::on_frame(&state);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        yandere_feature::clantag::sync_name(&yandere_core::state(), now);
    }
    let total_us = pre_us + t1.elapsed().as_micros() as u64;
    FSN_US.fetch_add(total_us, Ordering::Relaxed);
    FSN_MAX_US.fetch_max(total_us, Ordering::Relaxed);
}

fn install_frame_stage_notify() {
    let Some(instance) = yandere_core::modules::create_interface("client.dll", "Source2Client002")
    else {
        diag::log("FrameStageNotify: Source2Client002 not found");
        return;
    };
    let sig = yandere_core::pattern::scan_module(
        "client.dll",
        yandere_config::signatures::SIG_FRAME_STAGE_NOTIFY,
    )
    .unwrap_or(0);
    let vtable = unsafe { yandere_core::memory::read_ptr(instance) }.unwrap_or(0);
    let mut idx = usize::MAX;
    for i in 0..128 {
        if unsafe { yandere_core::memory::read_ptr(vtable + i * 8) } == Some(sig) {
            idx = i;
            break;
        }
    }
    if idx == usize::MAX {
        diag::log(&format!(
            "FrameStageNotify: slot not found sig=0x{:X} vtable=0x{:X}",
            sig, vtable
        ));
        return;
    }
    FRAME_STAGE_ORIGINAL.store(sig, Ordering::Release);
    let Some(hook) = (unsafe {
        VTableHook::install(instance, idx, hk_frame_stage_notify as *const () as usize)
    }) else {
        diag::log("FrameStageNotify: vtable hook failed");
        return;
    };
    diag::log(&format!(
        "FrameStageNotify: hooked slot={} original=0x{:X} sig=0x{:X}",
        idx,
        hook.original(),
        sig
    ));
    FRAME_STAGE_ORIGINAL.store(hook.original(), Ordering::SeqCst);
    *FRAME_STAGE.lock() = Some(hook);
}

/// Build 14201: CCSGOInput::CreateMove is vtable slot 5 (Celerity reference).
/// The slot target is still cross-checked against the local signature before patching.
fn install_create_move() {
    let Some(address) = yandere_core::pattern::scan_module(
        "client.dll",
        yandere_config::signatures::SIG_CREATE_MOVE,
    ) else {
        diag::log("CreateMove: signature not found");
        return;
    };
    let Some(input) = yandere_core::modules::csgo_input() else {
        diag::log("CreateMove: CSGOInput unavailable");
        return;
    };
    let Some(vtable) = (unsafe { yandere_core::memory::read_ptr(input) }) else {
        diag::log("CreateMove: CSGOInput vtable unavailable");
        return;
    };
    const CREATE_MOVE_SLOT: usize = 5;
    let slot_target = unsafe {
        yandere_core::memory::read_ptr(vtable + CREATE_MOVE_SLOT * std::mem::size_of::<usize>())
    }
    .unwrap_or(0);
    if slot_target != address {
        diag::log(&format!(
            "CreateMove: slot mismatch slot=0x{slot_target:X} sig=0x{address:X}"
        ));
        return;
    }
    CREATE_MOVE_ORIGINAL.store(slot_target, Ordering::Release);
    let Some(hook) = (unsafe {
        VTableHook::install(
            input,
            CREATE_MOVE_SLOT,
            hk_create_move as *const () as usize,
        )
    }) else {
        diag::log("CreateMove: vtable hook install failed");
        return;
    };
    diag::log(&format!(
        "CreateMove: hooked slot={CREATE_MOVE_SLOT} original=0x{:X}",
        hook.original()
    ));
    CREATE_MOVE_ORIGINAL.store(hook.original(), Ordering::SeqCst);
    *CREATE_MOVE.lock() = Some(hook);
}

/// Hooks the verified `AutoMakeUserCmd` call site. The call target is derived
/// from the instruction itself and cross-checked against the offline-verified
/// RVA, so a client update fails closed instead of calling a random address.
fn install_auto_make_user_cmd() {
    let module_base = yandere_core::modules::module_base("client.dll").unwrap_or(0);
    let Some(call_site) = yandere_core::pattern::scan_module(
        "client.dll",
        yandere_config::signatures::SIG_AUTO_MAKE_USER_CMD_CALL,
    ) else {
        diag::log("AutoMakeUserCmd: call site signature not found");
        return;
    };
    let rel = match unsafe { yandere_core::memory::read::<i32>(call_site + 1) } {
        Some(rel) => rel,
        None => {
            diag::log("AutoMakeUserCmd: cannot read call rel32");
            return;
        }
    };
    let original = (call_site + 5).wrapping_add(rel as usize);
    let expected = module_base.wrapping_add(yandere_config::signatures::AUTO_MAKE_USER_CMD_RVA);
    if module_base != 0 && original != expected {
        diag::log(&format!(
            "AutoMakeUserCmd: target mismatch original=0x{:X} expected=0x{:X}",
            original, expected
        ));
        return;
    }
    AUTO_MAKE_USER_CMD_ORIGINAL.store(original, Ordering::Release);
    let hook =
        unsafe { CallHook::install_result(call_site, hk_auto_make_user_cmd as *const () as usize) };
    let hook = match hook {
        Ok(hook) => hook,
        Err(error) => {
            diag::log(&format!(
                "AutoMakeUserCmd: call hook install failed: {error} (call=0x{:X}, detour=0x{:X})",
                call_site, hk_auto_make_user_cmd as *const () as usize
            ));
            return;
        }
    };
    let stub = hook.uses_stub();
    AUTO_MAKE_USER_CMD_ORIGINAL.store(original, Ordering::SeqCst);
    *AUTO_MAKE_USER_CMD.lock() = Some(hook);
    diag::log(&format!(
        "AutoMakeUserCmd: hooked call=0x{:X} original=0x{:X} near_stub={}",
        call_site, original, stub
    ));
}

fn log_signatures() {
    use yandere_config::signatures as sig;
    let checks = [
        ("SIG_WORLD_SPACE_BONES", sig::SIG_WORLD_SPACE_BONES),
        (
            "SIG_AUTO_MAKE_USER_CMD_CALL",
            sig::SIG_AUTO_MAKE_USER_CMD_CALL,
        ),
        ("SIG_CMD_SERIALIZE", sig::SIG_CMD_SERIALIZE),
        ("SIG_CMD_SET_MESSAGE_DATA", sig::SIG_CMD_SET_MESSAGE_DATA),
        ("SIG_CMD_STRING_COPY", sig::SIG_CMD_STRING_COPY),
        ("SIG_CMD_STRING_COPY_CALL", sig::SIG_CMD_STRING_COPY_CALL),
        ("SIG_FRAME_STAGE_NOTIFY", sig::SIG_FRAME_STAGE_NOTIFY),
        ("SIG_OVERRIDE_VIEW", sig::SIG_OVERRIDE_VIEW),
        ("SIG_INPUT_SYSTEM_SVC", sig::SIG_INPUT_SYSTEM_SVC),
        ("SIG_HUD", sig::SIG_HUD),
        ("SIG_MAIN_MENU", sig::SIG_MAIN_MENU),
        ("SIG_PUI_ENGINE", sig::SIG_PUI_ENGINE),
    ];
    for (name, pattern) in checks {
        let module = if name == "SIG_INPUT_SYSTEM_SVC" {
            "inputsystem.dll"
        } else {
            "client.dll"
        };
        let found = yandere_core::pattern::scan_module(module, pattern);
        diag::log(&format!(
            "SIG {name}: {}",
            found
                .map(|a| format!("0x{a:X}"))
                .unwrap_or_else(|| "NOT FOUND".to_string())
        ));
    }
}

/// Owner-thread entry, after CRT initialization by the OS loader or manual mapper.
#[no_mangle]
pub extern "system" fn yd_entry(_base: *mut c_void) -> u32 {
    diag::set_base(_base as usize);
    diag::log(&format!("yd_entry base=0x{:X}", _base as usize));
    // Never unmap callbacks or trampoline code while the game can still reference it.
    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleExW(flags: u32, address: *const u16, module: *mut *mut c_void) -> i32;
    }
    let mut module = _base;
    if module.is_null() {
        if unsafe { GetModuleHandleExW(1 | 4, yd_entry as *const () as *const u16, &mut module) }
            == 0
        {
            YANDERE_INIT_STATUS.store(STATUS_FAILED, Ordering::Release);
            return 1;
        }
    }
    diag::set_base(module as usize);
    if let Err(error) = initialize() {
        diag::log(&format!("initialization failed: {error}"));
        YANDERE_INIT_STATUS.store(STATUS_FAILED, Ordering::Release);
        return 1;
    }
    YANDERE_INIT_STATUS.store(STATUS_READY, Ordering::Release);
    diag::log("yd_entry: initialization complete");
    let mut last_skin_profile = std::time::Instant::now();
    let mut reported_stall = 0;
    loop {
        yandere_feature::misc::scope::install();
        let heartbeat = RENDER_HEARTBEAT.load(Ordering::Acquire);
        let phase = NATIVE_PHASE.load(Ordering::Acquire);
        if heartbeat != 0
            && phase != 0
            && unsafe { GetTickCount64() }.saturating_sub(heartbeat) > RENDER_STALL_MS
            && reported_stall != heartbeat
        {
            reported_stall = heartbeat;
            diag::log(&format!("render stalled: phase={phase} (1=world,2=materials,3=radar,4=events,5=clantag,6=cvars); heartbeat={heartbeat}"));
        }
        if LUA_SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
            if !LUA_SHUTDOWN_COMPLETE.load(Ordering::Acquire) {
                if let Some(runtime) = LUA.lock().take() {
                    let _ = runtime.shutdown();
                }
                LUA_SHUTDOWN_COMPLETE.store(true, Ordering::Release);
            }
            return 0;
        }
        if last_skin_profile.elapsed() >= SKIN_PROFILE_INTERVAL {
            diag::log(&yandere_feature::skins::take_profile());
            last_skin_profile = std::time::Instant::now();
        }
        use yandere_render::menu::{take_extension_action, ExtensionAction};
        match take_extension_action() {
            ExtensionAction::None => {}
            ExtensionAction::Stop => {
                if let Some(runtime) = LUA.lock().take() {
                    let _ = runtime.shutdown();
                }
                yandere_render::menu::publish_extensions(yandere_render::menu::ExtensionStatus {
                    directory: scripts_directory().display().to_string(),
                    message: "Stopped; Reload starts a fresh runtime.".into(),
                    ..Default::default()
                });
            }
            ExtensionAction::Reload => {
                if let Some(runtime) = LUA.lock().take() {
                    let _ = runtime.shutdown();
                }
                match Runtime::new() {
                    Ok(runtime) => {
                        load_scripts(&runtime);
                        *LUA.lock() = Some(runtime);
                    }
                    Err(error) => yandere_render::menu::publish_extensions(
                        yandere_render::menu::ExtensionStatus {
                            message: format!("Runtime failed: {error}"),
                            ..Default::default()
                        },
                    ),
                }
            }
        }
        if let Some(runtime) = LUA.lock().as_ref() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let _ = runtime.tick(now);
            // Keep Lua calls on its owner thread. Present only queues a signal.
            if LUA_RENDER_PENDING.swap(false, Ordering::AcqRel) {
                let _ = runtime.fire("render", &[]);
            }
        }
        // Тик Lua выполняется в том же потоке, где создавался LuaJIT, — без
        // отдельного Rust-потока и его TLS-деструкторов.
        unsafe { Sleep(yandere_config::constants::TICK_SLEEP_MS as u32) };
    }
}

fn recorder_action(action: yandere_render::movement_ui::Action, name: &str, frame: usize) {
    use yandere_feature::movement::recorder;
    use yandere_render::movement_ui::Action;
    match action {
        Action::Record => recorder::record(),
        Action::Stop => recorder::stop(),
        Action::Play => recorder::play(),
        Action::Pause => recorder::pause(),
        Action::Seek => {
            recorder::seek(frame);
        }
        Action::Step => recorder::step(),
        Action::Save => recorder::file_action(name.to_owned(), false),
        Action::Load => recorder::file_action(name.to_owned(), true),
    }
}

pub fn initialize() -> Result<(), String> {
    let _initializing = INIT_LOCK.lock();
    match YANDERE_INIT_STATUS.load(Ordering::Acquire) {
        STATUS_READY => return Ok(()),
        STATUS_STOPPED => return Err("shutdown is final for this process; restart CS2".into()),
        _ => {}
    }
    YANDERE_INIT_STATUS.store(STATUS_STARTING, Ordering::Release);
    diag::init();
    yandere_render::set_trace(diag::log);
    yandere_render::movement_ui::register(
        recorder_action,
        yandere_feature::movement::recorder::info,
    );
    yandere_core::state::set_trace(diag::log);
    diag::install_exception_logger();
    diag::log("initialize: start");
    diag::log(&format!(
        "modules: client=0x{:X} engine2=0x{:X} inputsystem=0x{:X}",
        yandere_core::modules::module_base("client.dll").unwrap_or(0),
        yandere_core::modules::module_base("engine2.dll").unwrap_or(0),
        yandere_core::modules::module_base("inputsystem.dll").unwrap_or(0),
    ));
    diag::log(&format!(
        "build={:?} offsets_resolved={} input_system=0x{:X} csgo_input=0x{:X}",
        yandere_core::modules::build_number(),
        yandere_config::offsets::is_resolved(),
        yandere_core::modules::input_system().unwrap_or(0),
        yandere_core::modules::csgo_input().unwrap_or(0),
    ));
    match yandere_core::modules::build_supported() {
        Some(true) => diag::log(&format!(
            "build guard: ok, build {} matches expected {}",
            yandere_core::modules::build_number().unwrap_or(0),
            yandere_config::offsets::EXPECTED_BUILD_NUMBER
        )),
        _ => diag::log(&format!(
            "build guard: BLOCKED actual={:?} expected={} — snapshot reads disabled until offsets are updated",
            yandere_core::modules::build_number(),
            yandere_config::offsets::EXPECTED_BUILD_NUMBER
        )),
    }
    log_signatures();
    load_startup_profile();
    diag::log("build marker: command-v21-subtick-24");
    yandere_core::state()
        .settings_mut()
        .misc
        .motion_blur
        .enabled = false;

    let build_ok = yandere_core::modules::build_supported() == Some(true)
        && yandere_config::offsets::is_resolved();
    yandere_core::state().settings_mut().misc.allow_writes = build_ok;
    yandere_core::mutation::set_allowed(build_ok);
    diag::log("init stage: cvar::init");
    let cvar_count = yandere_feature::cvar::init();
    diag::log("init stage: camera::init");
    let camera_hooks = yandere_feature::misc::camera::init();
    diag::log(&format!(
        "camera: {camera_hooks}/2 verified hooks installed; persistent and active-frame view isolation"
    ));
    diag::log(&format!(
        "cvar backend: {} cvars, overrides={}",
        cvar_count,
        yandere_feature::cvar::active_overrides()
    ));
    if let Err(error) = unsafe { yandere_render::init() } {
        diag::log(&format!("render init FAILED: {error}"));
        yandere_feature::misc::camera::shutdown();
        yandere_feature::cvar::shutdown();
        unsafe { yandere_render::shutdown() };
        YANDERE_INIT_STATUS.store(STATUS_FAILED, Ordering::Release);
        return Err(error);
    }
    diag::log("render init: ok (overlay thread started)");
    yandere_render::native_preview::init();
    install_frame_stage_notify();
    // The unverified inputsystem vfunc 76 hook is disabled: offline inspection
    // showed slot 76 contains inline code bytes, not a function pointer, and a
    // live run logged original=0x48000025708F8B48. Menu cursor is handled by
    // hk_wndproc + update_menu_cursor through Win32 instead.

    yandere_render::set_overlay(yandere_feature::draw_esp);
    yandere_render::set_frame_callback(on_frame);
    diag::log(if yandere_core::usercmd::initialize_crc() {
        "command CRC: ready"
    } else {
        "command CRC: unavailable; command edits blocked"
    });
    diag::log(if yandere_core::trace::initialize_shot_trace() {
        "shot trace: ready"
    } else {
        "shot trace: unavailable"
    });
    install_create_move();
    diag::log(if yandere_core::prediction::install() {
        "engine prediction: ready"
    } else {
        "engine prediction: unavailable"
    });
    diag::log(if yandere_core::trace::initialize_world_trace() {
        "world trace: ready (prebound)"
    } else {
        "world trace: unavailable"
    });
    install_auto_make_user_cmd();
    diag::log(&format!(
        "movement subtick: {}",
        if yandere_core::usercmd::initialize_subtick() {
            "ready"
        } else {
            "unavailable"
        }
    ));
    diag::log(&format!(
        "skin changer backend: {}",
        if yandere_feature::skins::initialize() {
            "ready"
        } else {
            "unavailable"
        }
    ));
    // Branch-safe scene-draw vtable slot hook. It no longer copies the
    // scenesystem.dll prologue, and it fails closed on an unexpected slot value.
    yandere_feature::world::install();
    // Beta installs GeneratePrimitives hooks lazily from sync_settings on the
    // render callback, only after the world-material toggle has been enabled.
    // Weather resources and wetness call sites install lazily when requested.
    diag::log(&format!(
        "world material hook (GeneratePrimitives): {} | {}",
        if yandere_feature::world_material::installed() {
            "ok"
        } else {
            "off"
        },
        yandere_feature::weather3d::diag_summary()
    ));
    diag::log(&format!(
        "vote revealer hook: {}",
        yandere_feature::votes::install()
    ));
    diag::log(&format!(
        "world hooks: color={} props={} skybox={} fog={}",
        if yandere_feature::world::installed() {
            "ok"
        } else {
            "off"
        },
        if yandere_feature::world::props_installed() {
            "ok"
        } else {
            "off"
        },
        if yandere_feature::world::skybox_installed() {
            "ok"
        } else {
            "off"
        },
        if yandere_feature::world::fog_installed() {
            "ok"
        } else {
            "off"
        },
    ));

    let state = yandere_core::state();
    state.refresh();
    diag::log(&format!(
        "snapshot: valid={} players={}",
        state.snapshot().valid,
        state.snapshot().players.len()
    ));
    // Раньше здесь был отдельный Rust-поток с Lua-tick — он первым инициализировал
    // TLS-деструкторы в manual-map DLL и ронял процесс. Тик перенесён в yd_entry.
    diag::log("initialize: before Lua");

    match Runtime::new() {
        Ok(runtime) => {
            let scripts = {
                let dir = std::env::var_os("LOCALAPPDATA")
                    .map(|p| {
                        std::path::PathBuf::from(p)
                            .join("yandere")
                            .join("lua")
                            .join("scripts")
                    })
                    .unwrap_or_else(|| std::path::PathBuf::from("yandere/lua/scripts"));
                std::fs::read_dir(dir)
                    .map(|entries| entries.filter_map(Result::ok).count())
                    .unwrap_or(0)
            };
            diag::log(&format!("LuaJIT runtime: ok, scripts={scripts}"));
            diag::log("initialize: before load_scripts");
            load_scripts(&runtime);
            diag::log("initialize: before LUA store");
            *LUA.lock() = Some(runtime);
            diag::log("initialize: after LUA store");
        }
        Err(error) => diag::log(&format!("LuaJIT runtime FAILED: {error}")),
    }
    diag::log("initialize: done");
    Ok(())
}

/// Loads `default.yd` on startup and creates it on first run.
fn load_startup_profile() {
    let storage = Storage::new(default_dir());
    let state = yandere_core::state();
    if storage.exists(DEFAULT_PROFILE) {
        match storage.load(DEFAULT_PROFILE) {
            Ok(settings) => {
                *state.settings_mut() = settings;
                diag::log(&format!("config: loaded {DEFAULT_PROFILE}.yd"));
            }
            Err(error) => diag::log(&format!("config: load failed: {error}")),
        }
        return;
    }
    if let Err(error) = storage.ensure_dir() {
        diag::log(&format!("config: create dir failed: {error}"));
        return;
    }
    let mut settings = yandere_config::Settings::default();
    settings.active_profile = DEFAULT_PROFILE.to_owned();
    if let Err(error) = storage.save(DEFAULT_PROFILE, &settings) {
        diag::log(&format!("config: create default failed: {error}"));
        return;
    }
    *state.settings_mut() = settings;
    diag::log(&format!("config: created {DEFAULT_PROFILE}.yd"));
}

/// Persists the active profile on explicit shutdown. Menu edits only touch
/// in-memory settings; the loader calls `yd_shutdown()` before unmapping.
fn save_active_profile() {
    let settings = yandere_core::state().settings().clone();
    let name = if Storage::validate_name(&settings.active_profile) {
        settings.active_profile.clone()
    } else {
        DEFAULT_PROFILE.to_owned()
    };
    let storage = Storage::new(default_dir());
    match storage.save(&name, &settings) {
        Ok(()) => diag::log(&format!("config: saved {name}.yd")),
        Err(error) => diag::log(&format!("config: save failed: {error}")),
    }
}

fn on_frame() {
    // Serialize the permission publication with shutdown. Once STOPPING wins,
    // a Present callback cannot reopen the mutation gate or reinstall features.
    let Some(_lifecycle) = INIT_LOCK.try_lock() else {
        return;
    };
    if YANDERE_INIT_STATUS.load(Ordering::Acquire) != STATUS_READY {
        return;
    }
    RENDER_HEARTBEAT.store(unsafe { GetTickCount64() }, Ordering::Release);
    NATIVE_PHASE.store(7, Ordering::Release);
    let frame = FRAMES.fetch_add(1, Ordering::Relaxed);
    if frame % 120 == 0 {
        static LAST_SKIN_REPORT: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(u64::MAX);
        let report = yandere_core::skin_status::snapshot();
        if LAST_SKIN_REPORT.swap(report, Ordering::Relaxed) != report {
            diag::log(&format!(
                "skin backend: {}",
                yandere_core::skin_status::message()
            ));
        }
    }
    static LAST_FRAME_DIAGNOSTIC_MS: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    let diagnostic_now = unsafe { GetTickCount64() };
    let diagnostic_last = LAST_FRAME_DIAGNOSTIC_MS.load(Ordering::Relaxed);
    if frame == 0 || diagnostic_now.saturating_sub(diagnostic_last) >= FRAME_DIAGNOSTIC_INTERVAL_MS
    {
        LAST_FRAME_DIAGNOSTIC_MS.store(diagnostic_now, Ordering::Relaxed);
        let state = yandere_core::state();
        let cm_us = CM_US.swap(0, Ordering::Relaxed);
        let cm_max = CM_MAX_US.swap(0, Ordering::Relaxed);
        let fsn_us = FSN_US.swap(0, Ordering::Relaxed);
        let fsn_max = FSN_MAX_US.swap(0, Ordering::Relaxed);
        diag::log(&format!(
            "movement diag: calls={} captured={} ring={} changed={} allow_writes={} cm_total={}us cm_max={}us fsn_total={}us fsn_max={}us original_total={}us original_max={}us",
            MOVE_CALLS.load(Ordering::Relaxed),
            MOVE_CAPTURED.load(Ordering::Relaxed),
            MOVE_RING.load(Ordering::Relaxed),
            MOVE_CHANGED.load(Ordering::Relaxed),
            state.settings().misc.allow_writes,
            cm_us,
            cm_max,
            fsn_us,
            fsn_max,
            CM_ORIGINAL_US.swap(0, Ordering::Relaxed),
            CM_ORIGINAL_MAX_US.swap(0, Ordering::Relaxed),
        ));
        diag::log(&format!(
            "{} crc_total={}us crc_skipped={}",
            yandere_feature::combat::cmd::profile_summary(),
            CRC_TOTAL_US.swap(0, Ordering::Relaxed),
            CRC_SKIPPED.swap(0, Ordering::Relaxed)
        ));
        let postprocess = state.settings().postprocess;
        let (snapshot_valid, snapshot_players) = {
            let snapshot = state.snapshot();
            (snapshot.valid, snapshot.players.len())
        };
        diag::log(&format!(
            "frame {frame}: menu_open={} valid={} players={} grade={} blur={} command_active={} | {} | {} | {} | {} | {} | {}",
            yandere_render::is_menu_open(),
            snapshot_valid,
            snapshot_players,
            postprocess.enabled,
            postprocess.motion_blur,
            COMMAND_GATE.enabled(),
            yandere_feature::world::diag_summary(),
            yandere_feature::world_material::diag_summary(),
            yandere_feature::esp::diag_summary(),
            yandere_feature::weather3d::diag_summary(),
            yandere_feature::world::lightning::diag_summary(),
            yandere_feature::misc::scope::diagnostics(),
        ));
    }
    // His explicit policy: feature toggles authorize writes on a supported build.
    let state = yandere_core::state();
    let build_ok = yandere_core::modules::build_supported() == Some(true)
        && yandere_config::offsets::is_resolved();
    state.settings_mut().misc.allow_writes = build_ok;
    let (allowed, command_features_enabled) = {
        let settings = state.settings();
        (
            settings.misc.allow_writes,
            yandere_feature::combat::cmd::requires_command(&settings),
        )
    };
    COMMAND_GATE.set_requested(command_features_enabled);
    if !COMMAND_GATE.enabled() {
        yandere_core::state::set_movement_activity(false, false, false);
    }
    yandere_core::mutation::set_allowed(allowed);
    if !allowed {
        yandere_feature::cvar::restore_all();
    }
    NATIVE_PHASE.store(1, Ordering::Release);
    yandere_feature::world::sync_settings(&state);
    NATIVE_PHASE.store(2, Ordering::Release);
    yandere_feature::world_material::sync_settings(&state);
    // Client-side visuals that only need entity writes (radar reveal).
    NATIVE_PHASE.store(3, Ordering::Release);
    yandere_feature::visuals::on_frame(&state);
    NATIVE_PHASE.store(4, Ordering::Release);
    yandere_feature::event_feed::tick(&state);
    NATIVE_PHASE.store(5, Ordering::Release);
    {
        let ct_cfg = state.settings().misc.clantag.clone();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let _ = yandere_feature::clantag::tick(&ct_cfg, now_ms);
    }
    NATIVE_PHASE.store(6, Ordering::Release);
    if let Some(report) = yandere_feature::c3::sync(&state) {
        diag::log(&report);
    }
    NATIVE_PHASE.store(0, Ordering::Release);
    LUA_RENDER_PENDING.store(true, Ordering::Release);
}

fn scripts_directory() -> std::path::PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(|p| {
            std::path::PathBuf::from(p)
                .join("yandere")
                .join("lua")
                .join("scripts")
        })
        .unwrap_or_else(|| std::path::PathBuf::from("yandere/lua/scripts"))
}

fn load_scripts(runtime: &Runtime) {
    const MAX_EXTENSIONS: usize = 128;
    let dir = scripts_directory();
    let mut status = yandere_render::menu::ExtensionStatus {
        running: true,
        directory: dir.display().to_string(),
        ..Default::default()
    };
    let entries = std::fs::create_dir_all(&dir).and_then(|_| std::fs::read_dir(&dir));
    let mut scripts: Vec<_> = match entries {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .filter(|entry| entry.path().extension().and_then(|e| e.to_str()) == Some("lua"))
            .take(MAX_EXTENSIONS + 1)
            .collect(),
        Err(error) => {
            status.message = format!("Script folder unavailable: {error}");
            yandere_render::menu::publish_extensions(status);
            return;
        }
    };
    scripts.sort_by_key(|e| e.path());
    let limited = scripts.len() > MAX_EXTENSIONS;
    let mut loaded = 0;
    for entry in scripts.into_iter().take(MAX_EXTENSIONS) {
        let path = entry.path();
        let result = match runtime.load_script(&path) {
            Ok(()) => {
                loaded += 1;
                "Loaded".to_owned()
            }
            Err(error) => {
                diag::log(&format!("Lua {}: {error}", path.display()));
                format!(
                    "Error: {}",
                    error.to_string().chars().take(240).collect::<String>()
                )
            }
        };
        status
            .scripts
            .push((entry.file_name().to_string_lossy().into_owned(), result));
    }
    status.message = format!(
        "{loaded}/{} loaded{}",
        status.scripts.len(),
        if limited { " (128 script limit)" } else { "" }
    );
    yandere_render::menu::publish_extensions(status);
}

#[no_mangle]
pub extern "system" fn yd_shutdown() {
    let _initializing = INIT_LOCK.lock();
    if matches!(
        YANDERE_INIT_STATUS.swap(STATUS_STOPPING, Ordering::AcqRel),
        STATUS_STOPPED | STATUS_STOPPING
    ) {
        return;
    }
    COMMAND_GATE.stop();
    yandere_feature::movement::shutdown();
    yandere_core::mutation::set_allowed(false);
    yandere_core::state().settings_mut().misc.allow_writes = false;
    yandere_feature::weather3d::request_shutdown();
    save_active_profile();
    yandere_feature::skins::request_shutdown();
    yandere_feature::clantag::request_shutdown();
    yandere_render::skin_inspect::set_request(None);
    for _ in 0..SKIN_SHUTDOWN_WAIT_MS {
        if yandere_feature::skins::shutdown_complete() {
            break;
        }
        unsafe { Sleep(1) };
    }
    if !yandere_feature::skins::shutdown_complete() {
        diag::log("skins: shutdown stage timeout; native restoration skipped on worker thread");
    }
    for _ in 0..500 {
        if yandere_feature::clantag::restored() {
            break;
        }
        unsafe {
            Sleep(1);
        }
    }
    if !yandere_feature::clantag::restored() {
        diag::log("name prefix: restore timeout, no game-thread stage available");
    }
    for _ in 0..SKIN_SHUTDOWN_WAIT_MS {
        if CLIENT_SHUTDOWN_COMPLETE.load(Ordering::Acquire) {
            break;
        }
        unsafe {
            Sleep(1);
        }
    }
    if !CLIENT_SHUTDOWN_COMPLETE.load(Ordering::Acquire) {
        diag::log("weather: client shutdown pending; no native particle calls on worker thread");
    }
    if CLIENT_SHUTDOWN_COMPLETE.load(Ordering::Acquire) {
        if let Some(hook) = FRAME_STAGE.lock().take() {
            unsafe { hook.restore() };
        }
    }
    LUA_RENDER_PENDING.store(false, Ordering::Release);
    LUA_SHUTDOWN_REQUESTED.store(true, Ordering::Release);
    for _ in 0..SKIN_SHUTDOWN_WAIT_MS {
        if LUA_SHUTDOWN_COMPLETE.load(Ordering::Acquire) {
            break;
        }
        unsafe { Sleep(1) };
    }
    if !LUA_SHUTDOWN_COMPLETE.load(Ordering::Acquire) {
        diag::log("Lua: owner-thread shutdown timeout; no Lua call made from shutdown worker");
    }
    if let Some(hook) = CREATE_MOVE.lock().take() {
        unsafe { hook.restore() };
    }
    yandere_core::prediction::uninstall();
    if let Some(mut hook) = AUTO_MAKE_USER_CMD.lock().take() {
        unsafe { hook.remove() };
    }
    yandere_feature::misc::camera::shutdown();
    yandere_feature::cvar::shutdown();
    yandere_feature::world::shutdown();
    yandere_feature::world_material::shutdown();
    yandere_feature::votes::shutdown();
    unsafe { yandere_render::shutdown() };
    YANDERE_INIT_STATUS.store(STATUS_STOPPED, Ordering::Release);
}

#[no_mangle]
pub extern "system" fn DllMain(_module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        // Manual mapper runs CRT attach first, then yd_entry on the same thread.
        if _reserved as usize == MANUAL_ATTACH_COOKIE {
            return 1;
        }
        unsafe {
            if QueueUserWorkItem(deferred_init, std::ptr::null_mut(), WT_EXECUTEDEFAULT) == 0 {
                YANDERE_INIT_STATUS.store(STATUS_FAILED, Ordering::Release);
                return 0;
            }
        }
    } else if reason == DLL_PROCESS_DETACH {
        // Explicit shutdown runs outside loader lock; module is pinned until process exit.
    }
    1
}
