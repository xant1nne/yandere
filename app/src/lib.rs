// Clean composition root: menu + Config + Players + Visuals + Movement (no ragebot).
mod command_gate;
mod diag;

use parking_lot::Mutex;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use yandere_config::constants::DEFAULT_PROFILE;
use yandere_config::storage::{default_dir, Storage};
use yandere_core::hooks::VTableHook;
use yandere_core::input_system::{
    current_is_subtick_overwrite, input as cmd_input, weapon_select_handle,
};
use yandere_core::usercmd::UserCmd;

const CREATE_MOVE_SLOT: usize = 5;
const COMMAND_READY_SLOT: usize = 6;
const COMMAND_READY_RVA: usize = 0xCE99A0;
const FRAME_STAGE_NET_UPDATE_END: i32 = 7;

type CreateMoveFn = unsafe extern "system" fn(*mut c_void, i32, bool);
type CommandReadyFn = unsafe extern "system" fn(usize, usize) -> usize;
type FrameStageNotifyFn = unsafe extern "system" fn(*mut c_void, i32);

struct ReadyContext {
    phase: command_gate::CommandPhase,
    movement: Option<yandere_feature::movement::MovementTick>,
}

static CREATE_MOVE: Mutex<Option<VTableHook>> = Mutex::new(None);
static CREATE_MOVE_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static COMMAND_READY: Mutex<Option<VTableHook>> = Mutex::new(None);
static COMMAND_READY_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static FRAME_STAGE: Mutex<Option<VTableHook>> = Mutex::new(None);
static FRAME_STAGE_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static CAPTURE_THREAD: AtomicU32 = AtomicU32::new(0);
static READY_CONTEXT: Mutex<Option<ReadyContext>> = Mutex::new(None);
static COMMAND_GATE: command_gate::CommandGate = command_gate::CommandGate::new();
static CM_CALLS: AtomicUsize = AtomicUsize::new(0);
static READY_CALLS: AtomicUsize = AtomicUsize::new(0);
static MOVE_RAN: AtomicUsize = AtomicUsize::new(0);
static LAST_CMD_BASE: AtomicUsize = AtomicUsize::new(0);
static LAST_PAWN_FLAGS: AtomicU32 = AtomicU32::new(0);
static LAST_PROCESSED_SEQ: AtomicI32 = AtomicI32::new(0);
static CM_SLOT0: AtomicUsize = AtomicUsize::new(0);
static CM_OTHER: AtomicUsize = AtomicUsize::new(0);
static CM_ADVANCED: AtomicUsize = AtomicUsize::new(0);
// Per-command probe: engine's just-built command (before our writes) vs. the
// command we publish (after finalize_crc). Confirms whether writes persist and
// whether we zeroed real engine analog movement.
static ENGINE_FWD: AtomicU32 = AtomicU32::new(u32::MAX);
static ENGINE_SIDE: AtomicU32 = AtomicU32::new(u32::MAX);
static ENGINE_BTN: AtomicU64 = AtomicU64::new(0);
static ENGINE_SUB: AtomicI32 = AtomicI32::new(0);
static FINAL_FWD: AtomicU32 = AtomicU32::new(u32::MAX);
static FINAL_SIDE: AtomicU32 = AtomicU32::new(u32::MAX);
static FINAL_BTN: AtomicU64 = AtomicU64::new(0);
static FINAL_BASE_BTN: AtomicU64 = AtomicU64::new(0);
static FINAL_SUB: AtomicI32 = AtomicI32::new(0);
static FINAL_HASBITS: AtomicU32 = AtomicU32::new(0);
static FINAL_CRC: AtomicU32 = AtomicU32::new(0);
static LAST_PROFILE_SAVE_MS: AtomicU64 = AtomicU64::new(0);
static LAST_JUMP_DIAG_MS: AtomicU64 = AtomicU64::new(0);
static COMMAND_POINTER_CHECKED: AtomicUsize = AtomicUsize::new(0);
static ACCESSOR_MISSES: AtomicUsize = AtomicUsize::new(0);
static OVERWRITE_PRESERVED: AtomicUsize = AtomicUsize::new(0);
static RETENTION_CHECKS: AtomicUsize = AtomicUsize::new(0);
static RETENTION_CHANGED_BEFORE: AtomicUsize = AtomicUsize::new(0);
static RETENTION_CHANGED_AFTER: AtomicUsize = AtomicUsize::new(0);
static LAST_PUBLISHED_SEQ: AtomicI32 = AtomicI32::new(0);

// Read-only comparison against the last command we published. A mismatch proves
// a later edit, not who made it or whether the server already consumed it.
unsafe fn observe_command_retention(cursor: (usize, i32), after_native: bool) {
    if cursor.1 != LAST_PUBLISHED_SEQ.load(Ordering::Relaxed) {
        return;
    }
    let Some(cmd) = UserCmd::from_ring_cursor(cursor) else {
        return;
    };
    if cmd.base() != LAST_CMD_BASE.load(Ordering::Relaxed) {
        return;
    }
    RETENTION_CHECKS.fetch_add(1, Ordering::Relaxed);
    let changed = cmd.buttons() != FINAL_BTN.load(Ordering::Relaxed)
        || cmd.subtick_count() != FINAL_SUB.load(Ordering::Relaxed)
        || cmd.forward_move().to_bits() != FINAL_FWD.load(Ordering::Relaxed)
        || cmd.side_move().to_bits() != FINAL_SIDE.load(Ordering::Relaxed);
    if changed {
        let counter = if after_native {
            &RETENTION_CHANGED_AFTER
        } else {
            &RETENTION_CHANGED_BEFORE
        };
        if counter.fetch_add(1, Ordering::Relaxed) == 0 {
            diag::log(&format!(
                "movement retention: after_native={after_native} seq={} expected=[btn:{:X} sub:{} fwd:{:?} side:{:?}] actual=[btn:{:X} sub:{} fwd:{} side:{}]",
                cursor.1, FINAL_BTN.load(Ordering::Relaxed), FINAL_SUB.load(Ordering::Relaxed),
                f32::from_bits(FINAL_FWD.load(Ordering::Relaxed)), f32::from_bits(FINAL_SIDE.load(Ordering::Relaxed)),
                cmd.buttons(), cmd.subtick_count(), cmd.forward_move(), cmd.side_move(),
            ));
        }
    }
}

const DLL_PROCESS_ATTACH: u32 = 1;
const DLL_PROCESS_DETACH: u32 = 0;
const WT_EXECUTEDEFAULT: u32 = 0;
const MANUAL_ATTACH_COOKIE: usize = 0x59414e44;
const FRAME_DIAGNOSTIC_INTERVAL_MS: u64 = 2000;
const PROFILE_AUTOSAVE_MS: u64 = 20_000;

const STATUS_STARTING: u32 = 1;
const STATUS_READY: u32 = 2;
const STATUS_FAILED: u32 = 3;
const STATUS_STOPPED: u32 = 4;
const STATUS_STOPPING: u32 = 5;

#[no_mangle]
pub static YANDERE_INIT_STATUS: AtomicU32 = AtomicU32::new(0);
static INIT_LOCK: Mutex<()> = Mutex::new(());
static FRAMES: AtomicU32 = AtomicU32::new(0);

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

unsafe extern "system" fn hk_frame_stage_notify(this: *mut c_void, stage: i32) {
    let original = FRAME_STAGE_ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return;
    }
    let call: FrameStageNotifyFn = std::mem::transmute(original);
    call(this, stage);
    if YANDERE_INIT_STATUS.load(Ordering::Acquire) != STATUS_READY {
        return;
    }
    let state = yandere_core::state();
    yandere_feature::skins::on_frame_stage(stage, &state);
    if stage == FRAME_STAGE_NET_UPDATE_END {
        yandere_feature::visuals::reveal_radar_game_thread(&state);
        yandere_feature::world::weather::on_frame(&state);
        yandere_feature::world::lightning::on_frame(&state);
        yandere_feature::world::sync_skybox_game_thread(&state);
        yandere_feature::world_material::sync_settings(&state);
        yandere_feature::clantag::sync_name(&state, GetTickCount64());
    }
}

fn install_frame_stage_hook() {
    let Some(sig_addr) = yandere_core::pattern::scan_module(
        "client.dll",
        yandere_config::signatures::SIG_FRAME_STAGE_NOTIFY,
    ) else {
        diag::log("FrameStageNotify: signature not found");
        return;
    };
    let Some(client) = yandere_core::modules::create_interface("client.dll", "Source2Client002")
    else {
        diag::log("FrameStageNotify: Source2Client002 unavailable");
        return;
    };
    let Some(vtable) = (unsafe { yandere_core::memory::read_ptr(client) }) else {
        diag::log("FrameStageNotify: vtable unavailable");
        return;
    };
    let mut found_slot = None;
    for slot in 34..=40 {
        if unsafe { yandere_core::memory::read_ptr(vtable + slot * 8) } == Some(sig_addr) {
            found_slot = Some(slot);
            break;
        }
    }
    let Some(slot) = found_slot else {
        diag::log(&format!(
            "FrameStageNotify: sig=0x{sig_addr:X} not found in Source2Client002 slots 34..=40"
        ));
        return;
    };
    FRAME_STAGE_ORIGINAL.store(sig_addr, Ordering::Release);
    let Some(hook) =
        (unsafe { VTableHook::install(client, slot, hk_frame_stage_notify as *const () as usize) })
    else {
        diag::log("FrameStageNotify: vtable hook failed");
        return;
    };
    FRAME_STAGE_ORIGINAL.store(hook.original(), Ordering::SeqCst);
    *FRAME_STAGE.lock() = Some(hook);
    diag::log(&format!(
        "FrameStageNotify: hooked slot={slot} original=0x{sig_addr:X}"
    ));
}

unsafe extern "system" fn hk_create_move(this: *mut c_void, slot: i32, active: bool) {
    CM_CALLS.fetch_add(1, Ordering::Relaxed);
    let original = CREATE_MOVE_ORIGINAL.load(Ordering::Relaxed);
    if original == 0 {
        return;
    }
    let original: CreateMoveFn = std::mem::transmute(original);
    if !COMMAND_GATE.enabled() {
        original(this, slot, active);
        return;
    }
    if slot == 0 {
        CM_SLOT0.fetch_add(1, Ordering::Relaxed);
    } else {
        CM_OTHER.fetch_add(1, Ordering::Relaxed);
    }
    if active {
        yandere_feature::misc::camera::capture_input_view();
    }
    // amphs cheat.cpp:1162-1211 never inspects `slot`/`active`: it reads the
    // *current* command through `input::get_current_cmd` and only refuses a
    // "subtick overwrite" one. Capture the ring cursor for type checks and
    // read-only retention diagnostics; sequence advances are diagnostic only.
    let ring_before = UserCmd::local_ring_cursor();
    if let Some(cursor) = ring_before {
        observe_command_retention(cursor, false);
    }
    // amphs cheat.cpp:1173-1178 / input::get_current_cmd + is_subtick_overwrite.
    // CS2 marks a prebuilt "subtick overwrite" command with `cmd+0x94 == 2` and,
    // unlike the normal path, does not advance the sequence for it. amphs bails
    // out before calling the original and re-applies weapon select by hand.
    // Preserve this prebuilt command as amphs does. Delegate to the native
    // overwrite branch only when weapon selection needs engine handling.
    if current_is_subtick_overwrite() {
        let weapon_handle = weapon_select_handle(this as usize);
        if weapon_handle == Some(0) {
            // amphs does not re-enter the native builder for a prebuilt command.
            // Calling it here can replace the command already published above.
            let count = OVERWRITE_PRESERVED.fetch_add(1, Ordering::Relaxed) + 1;
            if count == 1 {
                diag::log(
                    "movement: preserved prebuilt command (overwrite path, no weapon selection)",
                );
            }
            return;
        }
        // Pending weapon selection or unreadable frame data: let the engine
        // handle its own selection path and leave this command untouched.
        original(this, slot, active);
        return;
    }
    original(this, slot, active);
    if let (Some(before), Some(after)) = (ring_before, UserCmd::local_ring_cursor()) {
        if before.0 == after.0 {
            observe_command_retention(before, true);
        }
    }
    if yandere_render::menu::is_menu_open() || !yandere_feature::movement::game_has_input_focus() {
        yandere_feature::movement::reset_bhop_cycle();
        yandere_core::state::set_movement_activity(false, false, false);
        cmd_input().clear();
        return;
    }
    let Some(after) = UserCmd::local_ring_cursor() else {
        return;
    };
    let Some(ring_cmd) = (unsafe { UserCmd::from_ring_cursor(after) }) else {
        return;
    };
    // amphs cheat.cpp:1211 `systems::g_input.update()`: the input system owns
    // the command the native builder just produced. The native builder can
    // rebuild the same sequence between ticks; a once-per-sequence gate would
    // leave those later commands without feature edits.
    let Some(sequence) = cmd_input().update() else {
        // The native accessor can transiently fail to resolve the current command
        // (ring cursor not advanced yet, round transition/respawn, pawn or
        // controller momentarily unavailable). That is not a fault: keep the gate
        // enabled so movement resumes on the next resolvable tick. Only shutdown
        // (and a real CRC fault) may terminally stop the command features.
        if ACCESSOR_MISSES.fetch_add(1, Ordering::Relaxed) == 0 {
            diag::log("movement: native command accessor rejected current sequence");
        }
        return;
    };
    let Some(cmd) = cmd_input().get() else {
        return;
    };
    if COMMAND_POINTER_CHECKED.fetch_add(1, Ordering::Relaxed) == 0
        || ring_cmd.address() != cmd.address()
    {
        diag::log(&format!(
            "movement command resolver: seq={} ring=0x{:X} engine=0x{:X} equal={}",
            sequence,
            ring_cmd.address(),
            cmd.address(),
            ring_cmd.address() == cmd.address(),
        ));
    }
    if !cmd.crc_ready() {
        return;
    }
    if !cmd_input().native_available() {
        diag::log("movement: native event stream rejected");
        return;
    }
    let new_sequence = LAST_PROCESSED_SEQ.swap(sequence, Ordering::Relaxed) != sequence;
    if new_sequence {
        CM_ADVANCED.fetch_add(1, Ordering::Relaxed);
    }
    LAST_CMD_BASE.store(cmd.base(), Ordering::Relaxed);
    if let Some(flags) = unsafe { yandere_core::pawn::Pawn::local().and_then(|p| p.flags()) } {
        LAST_PAWN_FLAGS.store(flags, Ordering::Relaxed);
    }
    let state = yandere_core::state();
    ENGINE_FWD.store(cmd.forward_move().to_bits(), Ordering::Relaxed);
    ENGINE_SIDE.store(cmd.side_move().to_bits(), Ordering::Relaxed);
    ENGINE_BTN.store(cmd.buttons(), Ordering::Relaxed);
    ENGINE_SUB.store(cmd.subtick_count(), Ordering::Relaxed);
    // amphs captures SetupMove's seed after the native builder, before features.
    let movement_current = yandere_feature::movement::capture_tick();
    yandere_feature::misc::camera::begin_command(cmd);
    yandere_feature::combat::cmd::on_create_move_with_movement(cmd, &state, movement_current);
    let applied = cmd_input().apply(movement_current.and_then(|m| m.impulses()));
    if !applied.movement {
        diag::log("movement: analog publication failed; native axes restored if seed missing");
    }
    let crc_ok = applied.crc;
    let jump = yandere_core::usercmd::IN_JUMP;
    if ENGINE_BTN.load(Ordering::Relaxed) & jump != 0 || cmd.buttons() & jump != 0 {
        let now = GetTickCount64();
        if now.saturating_sub(LAST_JUMP_DIAG_MS.load(Ordering::Relaxed))
            >= FRAME_DIAGNOSTIC_INTERVAL_MS
        {
            LAST_JUMP_DIAG_MS.store(now, Ordering::Relaxed);
            diag::log(&format!(
                    "jump_cmd: seq={} flags=0x{:X} eng_btn=0x{:X} out_btn=0x{:X} base_btn=0x{:X} native_sub={} out_sub={} jump_steps={:?} fwd={} side={} crc={}",
                    sequence,
                    LAST_PAWN_FLAGS.load(Ordering::Relaxed),
                    ENGINE_BTN.load(Ordering::Relaxed),
                    cmd.buttons(),
                    cmd.base_buttons(),
                    ENGINE_SUB.load(Ordering::Relaxed),
                    cmd.subtick_count(),
                    cmd.movement_steps(jump),
                    cmd.forward_move(),
                    cmd.side_move(),
                    crc_ok,
                ));
        }
    }
    FINAL_FWD.store(cmd.forward_move().to_bits(), Ordering::Relaxed);
    FINAL_SIDE.store(cmd.side_move().to_bits(), Ordering::Relaxed);
    FINAL_BTN.store(cmd.buttons(), Ordering::Relaxed);
    FINAL_BASE_BTN.store(cmd.base_buttons(), Ordering::Relaxed);
    FINAL_SUB.store(cmd.subtick_count(), Ordering::Relaxed);
    FINAL_HASBITS.store(cmd.base_has_bits(), Ordering::Relaxed);
    FINAL_CRC.store(u32::from(crc_ok), Ordering::Relaxed);
    LAST_PUBLISHED_SEQ.store(sequence, Ordering::Relaxed);
    MOVE_RAN.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn hk_command_ready(input: usize, address: usize) -> usize {
    READY_CALLS.fetch_add(1, Ordering::Relaxed);
    let original = COMMAND_READY_ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return 0;
    }
    if COMMAND_GATE.enabled()
        && CAPTURE_THREAD.load(Ordering::Acquire) == GetCurrentThreadId()
        && !yandere_render::menu::is_menu_open()
        && yandere_feature::movement::game_has_input_focus()
    {
        if let Some(after) = UserCmd::local_ring_cursor() {
            let selected = {
                let mut context = READY_CONTEXT.lock();
                context.as_mut().and_then(|context| {
                    let cmd = UserCmd::from_new_ring_command(context.phase.before(), after)?;
                    if cmd.address() != address || !context.phase.claim(after) {
                        return None;
                    }
                    Some((cmd, context.movement))
                })
            };
            if let Some((cmd, movement)) = selected {
                if cmd.crc_ready() {
                    LAST_CMD_BASE.store(cmd.base(), Ordering::Relaxed);
                    if let Some(flags) =
                        unsafe { yandere_core::pawn::Pawn::local().and_then(|p| p.flags()) }
                    {
                        LAST_PAWN_FLAGS.store(flags, Ordering::Relaxed);
                    }
                    let state = yandere_core::state();
                    yandere_feature::combat::cmd::on_create_move_with_movement(
                        cmd, &state, movement,
                    );
                    let _ = cmd.finalize_crc();
                    MOVE_RAN.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
    let call: CommandReadyFn = std::mem::transmute(original);
    call(input, address)
}

fn install_movement_hooks() {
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
    let slot_target =
        unsafe { yandere_core::memory::read_ptr(vtable + CREATE_MOVE_SLOT * 8) }.unwrap_or(0);
    if slot_target != address {
        diag::log(&format!(
            "CreateMove: slot mismatch slot=0x{slot_target:X} sig=0x{address:X}"
        ));
        return;
    }
    CREATE_MOVE_ORIGINAL.store(slot_target, Ordering::Release);
    if !UserCmd::initialize_current_command() {
        diag::log("movement: amphs native command accessor signature unavailable");
        return;
    }
    let Some(hook) = (unsafe {
        VTableHook::install(
            input,
            CREATE_MOVE_SLOT,
            hk_create_move as *const () as usize,
        )
    }) else {
        diag::log("CreateMove: vtable hook failed");
        return;
    };
    CREATE_MOVE_ORIGINAL.store(hook.original(), Ordering::SeqCst);
    *CREATE_MOVE.lock() = Some(hook);
    diag::log("movement hooks: CreateMove (slot 5, post-original amphs pipeline) ready");
}

fn movement_enabled(settings: &yandere_config::Settings) -> bool {
    let m = &settings.misc;
    let mv = &m.movement;
    m.bhop
        || m.autostrafe
        || mv.jumpbug
        || mv.edgejump
        || mv.edgestop
        || mv.edgebug
        || mv.mini_jump
        || mv.pixel_surf
        || mv.auto_peek
        || mv.slow_walk
        || mv.fast_ladder
}

unsafe extern "system" fn deferred_init(_: *mut c_void) -> u32 {
    yd_entry(std::ptr::null_mut())
}

/// Owner-thread entry, after CRT initialization by the OS loader or manual mapper.
#[no_mangle]
pub extern "system" fn yd_entry(_base: *mut c_void) -> u32 {
    diag::set_base(_base as usize);
    diag::init();
    diag::install_exception_logger();
    diag::log(&format!("yd_entry base=0x{:X}", _base as usize));

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleExW(flags: u32, address: *const u16, module: *mut *mut c_void) -> i32;
    }
    let mut module = _base;
    if module.is_null() {
        if unsafe { GetModuleHandleExW(1 | 4, yd_entry as *const () as *const u16, &mut module) }
            == 0
        {
            diag::log("yd_entry: GetModuleHandleExW failed");
            YANDERE_INIT_STATUS.store(STATUS_FAILED, Ordering::Release);
            return 1;
        }
    }
    diag::set_base(module as usize);
    diag::log("yd_entry: calling initialize()");
    if let Err(error) = initialize() {
        diag::log(&format!("initialization failed: {error}"));
        YANDERE_INIT_STATUS.store(STATUS_FAILED, Ordering::Release);
        return 1;
    }
    YANDERE_INIT_STATUS.store(STATUS_READY, Ordering::Release);
    diag::log("yd_entry: initialization complete");

    loop {
        if matches!(
            YANDERE_INIT_STATUS.load(Ordering::Acquire),
            STATUS_STOPPING | STATUS_STOPPED
        ) {
            return 0;
        }
        unsafe { Sleep(yandere_config::constants::TICK_SLEEP_MS as u32) };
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
    yandere_core::state::set_trace(diag::log);
    diag::install_exception_logger();
    diag::log("initialize: clean start (owned-events-v3 trigger-publish-v4 reticle-camera-v3)");
    diag::log(&format!(
        "build={:?} expected={} offsets_resolved={}",
        yandere_core::modules::build_number(),
        yandere_config::offsets::EXPECTED_BUILD_NUMBER,
        yandere_config::offsets::is_resolved(),
    ));

    load_startup_profile();

    let build_ok = yandere_core::modules::build_supported() == Some(true)
        && yandere_config::offsets::is_resolved();
    yandere_core::state().settings_mut().misc.allow_writes = build_ok;
    yandere_core::mutation::set_allowed(build_ok);

    // Movement's command reader never resolves ConVars lazily. Populate its
    // address table before any CreateMove hook can request live physics.
    let cvars = yandere_feature::cvar::init();
    diag::log(&format!("movement cvars: {cvars} indexed"));
    let camera_hooks = yandere_feature::misc::camera::init();
    diag::log(&format!("camera: {camera_hooks}/2 hooks installed"));

    if let Err(error) = unsafe { yandere_render::init() } {
        diag::log(&format!("render init FAILED: {error}"));
        yandere_feature::misc::camera::shutdown();
        unsafe { yandere_render::shutdown() };
        YANDERE_INIT_STATUS.store(STATUS_FAILED, Ordering::Release);
        return Err(error);
    }
    diag::log("render init: ok");

    yandere_render::set_overlay(yandere_feature::draw_esp);
    yandere_render::set_frame_callback(on_frame);
    diag::log("initialize world: begin");
    let world_started = std::time::Instant::now();
    yandere_feature::world::install();
    diag::log(&format!(
        "initialize world: done in {}ms",
        world_started.elapsed().as_millis()
    ));
    diag::log("initialize scope: begin");
    yandere_feature::misc::scope::install();
    diag::log("initialize scope: done; game events: begin");
    diag::log(&format!(
        "game events hook: {} ({})",
        yandere_feature::votes::install(),
        yandere_feature::votes::diag_summary()
    ));
    diag::log("initialize skins: begin");
    diag::log(&format!(
        "skins init: {}",
        yandere_feature::skins::initialize()
    ));
    install_frame_stage_hook();
    diag::log(&format!(
        "movement init: crc={} subtick={} world_trace={} hull_trace={}",
        yandere_core::usercmd::initialize_crc(),
        yandere_core::usercmd::initialize_subtick(),
        yandere_core::trace::initialize_world_trace(),
        yandere_core::trace::initialize_shot_trace(),
    ));
    install_movement_hooks();

    let state = yandere_core::state();
    state.refresh();
    diag::log(&format!(
        "initialize: done (snapshot valid={} players={})",
        state.snapshot().valid,
        state.snapshot().players.len()
    ));
    Ok(())
}

fn load_startup_profile() {
    let storage = Storage::new(default_dir());
    let state = yandere_core::state();
    if !storage.exists(DEFAULT_PROFILE) {
        let _ = storage.ensure_dir();
        let mut settings = yandere_config::Settings::default();
        settings.active_profile = DEFAULT_PROFILE.to_owned();
        let _ = storage.save(DEFAULT_PROFILE, &settings);
        *state.settings_mut() = settings;
        diag::log(&format!("config: created {DEFAULT_PROFILE}.yd"));
        return;
    }
    let boot = match storage.load(DEFAULT_PROFILE) {
        Ok(settings) => settings,
        Err(error) => {
            diag::log(&format!("config: load failed: {error}"));
            return;
        }
    };
    // The boot file records the profile the user was last working in, so a
    // restart reopens their work instead of silently reverting to `default`.
    let active = boot.active_profile.clone();
    if active != DEFAULT_PROFILE && Storage::validate_name(&active) && storage.exists(&active) {
        match storage.load(&active) {
            Ok(settings) => {
                *state.settings_mut() = settings;
                diag::log(&format!("config: loaded {active}.yd (active)"));
                return;
            }
            Err(error) => diag::log(&format!("config: {active}.yd load failed: {error}")),
        }
    }
    *state.settings_mut() = boot;
    diag::log(&format!("config: loaded {DEFAULT_PROFILE}.yd"));
}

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
    if name != DEFAULT_PROFILE {
        // Keep the boot pointer in `default.yd` aimed at the active profile.
        if let Ok(mut boot) = storage.load(DEFAULT_PROFILE) {
            boot.active_profile = name.clone();
            match storage.save(DEFAULT_PROFILE, &boot) {
                Ok(()) => diag::log(&format!("config: boot -> {name}.yd")),
                Err(error) => diag::log(&format!("config: boot save failed: {error}")),
            }
        }
    }
}

/// Persist the active profile while the game runs.
///
/// The loader manual-maps the DLL and never unmaps it, so `yd_shutdown` (and the
/// save it performs) never runs. Without this autosave the menu forgets every
/// toggle on the next launch, which reads to the user as "the cheat does
/// nothing". Runs only with the menu closed, at most once per interval.
fn autosave_active_profile() {
    if yandere_render::menu::is_menu_open() {
        return;
    }
    let now = unsafe { GetTickCount64() };
    let previous = LAST_PROFILE_SAVE_MS.load(Ordering::Relaxed);
    if now.saturating_sub(previous) < PROFILE_AUTOSAVE_MS {
        return;
    }
    LAST_PROFILE_SAVE_MS.store(now, Ordering::Relaxed);
    save_active_profile();
}

fn on_frame() {
    let Some(_lifecycle) = INIT_LOCK.try_lock() else {
        return;
    };
    if YANDERE_INIT_STATUS.load(Ordering::Acquire) != STATUS_READY {
        return;
    }
    let frame = FRAMES.fetch_add(1, Ordering::Relaxed);
    let state = yandere_core::state();
    let build_ok = yandere_core::modules::build_supported() == Some(true)
        && yandere_config::offsets::is_resolved();
    let want_movement = {
        let mut settings = state.settings_mut();
        settings.misc.allow_writes = build_ok;
        build_ok
            && (movement_enabled(&settings)
                || yandere_feature::combat::cmd::requires_command(&settings))
    };
    COMMAND_GATE.set_requested(want_movement);
    if !COMMAND_GATE.enabled() {
        yandere_core::state::set_movement_activity(false, false, false);
    }
    yandere_core::mutation::set_allowed(build_ok);
    autosave_active_profile();
    yandere_feature::world::sync_settings(&state);
    yandere_feature::visuals::on_frame(&state);
    yandere_feature::event_feed::tick(&state);
    yandere_feature::misc::scope::on_frame(&state);
    yandere_feature::misc::scope::install();

    static LAST_DIAG_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = unsafe { GetTickCount64() };
    if frame == 0
        || now.saturating_sub(LAST_DIAG_MS.load(Ordering::Relaxed)) >= FRAME_DIAGNOSTIC_INTERVAL_MS
    {
        LAST_DIAG_MS.store(now, Ordering::Relaxed);
        diag::log(&yandere_feature::misc::camera::diagnostics());
        diag::log(&format!("combat: {}", yandere_core::state::combat_status()));
        diag::log(&yandere_feature::combat::legit::diagnostics());
        diag::log(&format!(
            "movement retention totals: checks={} changed_before={} changed_after={} overwrite_skipped={}",
            RETENTION_CHECKS.load(Ordering::Relaxed),
            RETENTION_CHANGED_BEFORE.load(Ordering::Relaxed),
            RETENTION_CHANGED_AFTER.load(Ordering::Relaxed),
            OVERWRITE_PRESERVED.load(Ordering::Relaxed),
        ));
        let (valid, players) = {
            let snap = state.snapshot();
            (snap.valid, snap.players.len())
        };
        diag::log(&format!(
            "frame {frame}: menu_open={} valid={} players={} | move gate={} cm={} slot0={} slotx={} adv={} ready={} ran={} base=0x{:X} flags=0x{:X} | {} | {} | {} | {} | {} | {} | {}",
            yandere_render::is_menu_open(),
            valid,
            players,
            COMMAND_GATE.enabled(),
            CM_CALLS.load(Ordering::Relaxed),
            CM_SLOT0.load(Ordering::Relaxed),
            CM_OTHER.load(Ordering::Relaxed),
            CM_ADVANCED.load(Ordering::Relaxed),
            READY_CALLS.load(Ordering::Relaxed),
            MOVE_RAN.load(Ordering::Relaxed),
            LAST_CMD_BASE.load(Ordering::Relaxed),
            LAST_PAWN_FLAGS.load(Ordering::Relaxed),
            yandere_feature::world_material::diag_summary(),
            yandere_feature::world::weather::diag_summary(),
            yandere_feature::world::lightning::diag_summary(),
            yandere_feature::votes::diag_summary(),
            yandere_feature::misc::bullet_tracers::diag_summary(),
            yandere_feature::world::diag_summary(),
            yandere_feature::esp::diag_summary(),
        ));
        diag::log(&yandere_feature::movement::strafe_diagnostics());
        diag::log(&command_probe());
    }
}

/// Read-back of the last command we edited: engine values captured before our
/// writes vs. published values after finalize. `fwd`/`side` as raw analog
/// (engine command carries `+/-1` under `sv_quantize_movement_input`); `sub` is
/// the live subtick-move count; `crc` is `finalize_crc` success.
fn command_probe() -> String {
    let f = |bits: u32| {
        if bits == u32::MAX {
            "?".to_string()
        } else {
            format!("{:.2}", f32::from_bits(bits))
        }
    };
    format!(
        "cmdprobe: eng fwd={} side={} btn=0x{:X} sub={} | out fwd={} side={} btn=0x{:X} bbtn=0x{:X} sub={} hb=0x{:X} crc={}",
        f(ENGINE_FWD.load(Ordering::Relaxed)),
        f(ENGINE_SIDE.load(Ordering::Relaxed)),
        ENGINE_BTN.load(Ordering::Relaxed),
        ENGINE_SUB.load(Ordering::Relaxed),
        f(FINAL_FWD.load(Ordering::Relaxed)),
        f(FINAL_SIDE.load(Ordering::Relaxed)),
        FINAL_BTN.load(Ordering::Relaxed),
        FINAL_BASE_BTN.load(Ordering::Relaxed),
        FINAL_SUB.load(Ordering::Relaxed),
        FINAL_HASBITS.load(Ordering::Relaxed),
        FINAL_CRC.load(Ordering::Relaxed),
    )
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
    yandere_feature::skins::request_shutdown();
    yandere_feature::clantag::request_shutdown();
    yandere_feature::movement::shutdown();
    yandere_core::mutation::set_allowed(false);
    yandere_core::state().settings_mut().misc.allow_writes = false;
    save_active_profile();
    if let Some(hook) = FRAME_STAGE.lock().take() {
        unsafe { hook.restore() };
    }
    if let Some(hook) = CREATE_MOVE.lock().take() {
        unsafe { hook.restore() };
    }
    if let Some(hook) = COMMAND_READY.lock().take() {
        unsafe { hook.restore() };
    }
    yandere_core::prediction::uninstall();
    yandere_feature::misc::camera::shutdown();
    yandere_feature::misc::scope::shutdown();
    yandere_feature::world::lightning::shutdown();
    yandere_feature::world::weather::request_shutdown();
    yandere_feature::world::weather::shutdown();
    yandere_feature::world::shutdown();
    yandere_feature::world_material::shutdown();
    yandere_feature::votes::shutdown();
    yandere_feature::cvar::shutdown();
    unsafe { yandere_render::shutdown() };
    YANDERE_INIT_STATUS.store(STATUS_STOPPED, Ordering::Release);
}

#[no_mangle]
pub extern "system" fn DllMain(_module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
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
    }
    1
}
