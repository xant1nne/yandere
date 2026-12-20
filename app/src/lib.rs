// Clean composition root: menu + Config + Players + Visuals + Movement (no ragebot).
mod command_gate;
mod diag;

use parking_lot::Mutex;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use yandere_config::constants::DEFAULT_PROFILE;
use yandere_config::storage::{default_dir, Storage};
use yandere_core::hooks::VTableHook;
use yandere_core::input_system::{current_is_subtick_overwrite, input as cmd_input};
use yandere_core::usercmd::UserCmd;

const CREATE_MOVE_SLOT: usize = 5;
const COMMAND_READY_SLOT: usize = 6;
const COMMAND_READY_RVA: usize = 0xCE99C0;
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
static CAPTURE_INPUT: AtomicUsize = AtomicUsize::new(0);
static CAPTURED_CMD: AtomicUsize = AtomicUsize::new(0);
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
static ENGINE_PB: [AtomicU32; 6] = [const { AtomicU32::new(u32::MAX) }; 6];
static FINAL_PB: [AtomicU32; 6] = [const { AtomicU32::new(u32::MAX) }; 6];
static FINAL_MOVE_HASH: AtomicU64 = AtomicU64::new(0);
static LAST_PROFILE_SAVE_MS: AtomicU64 = AtomicU64::new(0);
static LAST_AUTOSAVE_JSON: Mutex<Option<Vec<u8>>> = Mutex::new(None);
static LAST_JUMP_DIAG_MS: AtomicU64 = AtomicU64::new(0);
static LAST_CONSUMPTION_DIAG_MS: AtomicU64 = AtomicU64::new(0);
static CONSUMPTION_PENDING_SEQ: AtomicI32 = AtomicI32::new(0);
static COMMAND_POINTER_CHECKED: AtomicUsize = AtomicUsize::new(0);
static ACCESSOR_MISSES: AtomicUsize = AtomicUsize::new(0);
static OVERWRITE_CALLS: AtomicUsize = AtomicUsize::new(0);
static RETENTION_CHECKS: AtomicUsize = AtomicUsize::new(0);
static RETENTION_CHANGED_BEFORE: AtomicUsize = AtomicUsize::new(0);
static RETENTION_CHANGED_AFTER: AtomicUsize = AtomicUsize::new(0);
static RETENTION_SUB_WIPED: AtomicUsize = AtomicUsize::new(0);
static LAST_PUBLISHED_SEQ: AtomicI32 = AtomicI32::new(0);

// Per-stage CreateMove cost, reported on the same throttled cadence as
// `movement_consumption`. Each stage's `n` counts commands that reached that
// stage (early returns after `resolve` starts still record its elapsed time),
// so denominators can differ. `total` starts after the in-map/slot-0 gate and
// spans through apply (or the early exit point); diag::log calls and post-apply
// bookkeeping are outside timed spans, while throttled diagnostic snapshot
// preparation between stages remains included in `total`. Stages are buffered
// per command and committed once under one mutex, so a report snapshot cannot
// mix counters from different takes.
const TIMING_STAGES: usize = 6;
const TIMING_ORIGINAL: usize = 0;
const TIMING_RESOLVE: usize = 1;
const TIMING_DESUBTICK: usize = 2;
const TIMING_FEATURES: usize = 3;
const TIMING_APPLY: usize = 4;
const TIMING_TOTAL: usize = 5;
const TIMING_LABELS: [&str; TIMING_STAGES] = [
    "original",
    "resolve",
    "desubtick",
    "features",
    "apply",
    "total",
];

#[derive(Clone, Copy)]
struct TimingAccum {
    sum_ns: [u64; TIMING_STAGES],
    max_ns: [u64; TIMING_STAGES],
    count: [u64; TIMING_STAGES],
}

impl Default for TimingAccum {
    fn default() -> Self {
        Self {
            sum_ns: [0; TIMING_STAGES],
            max_ns: [0; TIMING_STAGES],
            count: [0; TIMING_STAGES],
        }
    }
}

static TIMING: Mutex<TimingAccum> = Mutex::new(TimingAccum {
    sum_ns: [0; TIMING_STAGES],
    max_ns: [0; TIMING_STAGES],
    count: [0; TIMING_STAGES],
});

fn elapsed_ns(started: Instant) -> u64 {
    started.elapsed().as_nanos().min(u64::MAX as u128) as u64
}

#[derive(Clone, Copy)]
struct TimingFrame {
    sum_ns: [u64; TIMING_STAGES],
    max_ns: [u64; TIMING_STAGES],
    count: [u64; TIMING_STAGES],
}

impl TimingFrame {
    const fn new() -> Self {
        Self {
            sum_ns: [0; TIMING_STAGES],
            max_ns: [0; TIMING_STAGES],
            count: [0; TIMING_STAGES],
        }
    }

    fn record_ns(&mut self, stage: usize, ns: u64) {
        self.sum_ns[stage] = self.sum_ns[stage].saturating_add(ns);
        self.max_ns[stage] = self.max_ns[stage].max(ns);
        self.count[stage] = self.count[stage].saturating_add(1);
    }
}

fn commit_timing_frame(frame: TimingFrame) {
    let mut accum = TIMING.lock();
    for stage in 0..TIMING_STAGES {
        if frame.count[stage] == 0 {
            continue;
        }
        accum.sum_ns[stage] = accum.sum_ns[stage].saturating_add(frame.sum_ns[stage]);
        accum.max_ns[stage] = accum.max_ns[stage].max(frame.max_ns[stage]);
        accum.count[stage] = accum.count[stage].saturating_add(frame.count[stage]);
    }
}

fn format_timing_value(ns: u64) -> String {
    if ns < 1_000 {
        format!("{ns}ns")
    } else {
        format!("{:.1}us", ns as f64 / 1000.0)
    }
}

fn format_timing_report(
    sum: &[u64; TIMING_STAGES],
    max: &[u64; TIMING_STAGES],
    count: &[u64; TIMING_STAGES],
) -> String {
    let mut line = String::from("movement_timing:");
    for stage in 0..TIMING_STAGES {
        let avg = sum[stage].checked_div(count[stage]).unwrap_or(0);
        line.push_str(&format!(
            " {}[avg={} max={} n={}]",
            TIMING_LABELS[stage],
            format_timing_value(avg),
            format_timing_value(max[stage]),
            count[stage]
        ));
    }
    line
}

fn take_timing_report() -> String {
    let snapshot = {
        let mut accum = TIMING.lock();
        let snapshot = *accum;
        *accum = TimingAccum::default();
        snapshot
    };
    format_timing_report(&snapshot.sum_ns, &snapshot.max_ns, &snapshot.count)
}

/// Buffers this command's stage timings and commits them once when stopped or
/// dropped, recording `total` for commands that return before the normal stop.
struct TotalTimer {
    started: Option<Instant>,
    frame: TimingFrame,
}

impl TotalTimer {
    fn start() -> Self {
        Self {
            started: Some(Instant::now()),
            frame: TimingFrame::new(),
        }
    }

    fn record(&mut self, stage: usize, started: Instant) {
        self.frame.record_ns(stage, elapsed_ns(started));
    }

    #[cfg(test)]
    fn record_ns(&mut self, stage: usize, ns: u64) {
        self.frame.record_ns(stage, ns);
    }

    fn stop(&mut self) {
        if let Some(started) = self.started.take() {
            self.frame.record_ns(TIMING_TOTAL, elapsed_ns(started));
            commit_timing_frame(self.frame);
        }
    }
}

impl Drop for TotalTimer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod timing_tests {
    use super::*;

    static TIMING_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn timing_report_formats_average_and_max_per_stage() {
        let mut sum = [0u64; TIMING_STAGES];
        let mut max = [0u64; TIMING_STAGES];
        let mut count = [0u64; TIMING_STAGES];
        sum[TIMING_ORIGINAL] = 3000;
        max[TIMING_ORIGINAL] = 2000;
        count[TIMING_ORIGINAL] = 2;
        sum[TIMING_FEATURES] = 500;
        max[TIMING_FEATURES] = 500;
        count[TIMING_FEATURES] = 5;
        let line = format_timing_report(&sum, &max, &count);
        assert!(line.starts_with("movement_timing:"));
        assert!(line.contains("original[avg=1.5us max=2.0us n=2]"));
        assert!(line.contains("features[avg=100ns max=500ns n=5]"));
        assert!(line.contains("apply[avg=0ns max=0ns n=0]"));
    }

    #[test]
    fn timing_counters_accumulate_and_take_resets_counters() {
        let _guard = TIMING_TEST_LOCK.lock();
        let _ = take_timing_report();
        let mut timer = TotalTimer::start();
        timer.record_ns(TIMING_APPLY, 1200);
        timer.record_ns(TIMING_APPLY, 800);
        timer.stop();
        let line = take_timing_report();
        assert!(line.contains("apply[avg=1.0us max=1.2us n=2]"));
        let after = take_timing_report();
        assert!(after.contains("apply[avg=0ns max=0ns n=0]"));
    }

    #[test]
    fn total_timer_commits_once_on_stop_or_drop() {
        let _guard = TIMING_TEST_LOCK.lock();
        let _ = take_timing_report();
        {
            let mut timer = TotalTimer::start();
            timer.record_ns(TIMING_FEATURES, 400);
            timer.stop();
            // Drop after stop must not record `total` twice.
        }
        let line = take_timing_report();
        assert!(line.contains("features[avg=400ns max=400ns n=1]"));
        assert!(line.contains("total[avg="));
        assert!(line.contains("n=1]"));
        {
            let _timer = TotalTimer::start();
        }
        let dropped = take_timing_report();
        assert!(dropped.contains("total[avg="));
        assert!(dropped.contains("n=1]"));
        assert!(dropped.contains("features[avg=0ns max=0ns n=0]"));
    }
}

fn command_steps(cmd: UserCmd) -> String {
    match cmd.subtick_bits() {
        Some((bits, count)) => format!("count={count} bits={:X?}", &bits[..count]),
        None => "unreadable".to_owned(),
    }
}

// Read-only comparison against the last command we published. A mismatch proves
// a later edit, not who made it or whether the server already consumed it.
unsafe fn observe_command_retention(cursor: (usize, i32), after_native: bool) -> Option<String> {
    if cursor.1 != LAST_PUBLISHED_SEQ.load(Ordering::Relaxed) {
        return None;
    }
    let cmd = UserCmd::from_ring_cursor(cursor)?;
    if cmd.base() != LAST_CMD_BASE.load(Ordering::Relaxed) {
        return None;
    }
    RETENTION_CHECKS.fetch_add(1, Ordering::Relaxed);
    let live_hash = cmd.movement_fingerprint();
    let expected_hash = FINAL_MOVE_HASH.load(Ordering::Relaxed);
    let changed = cmd.buttons() != FINAL_BTN.load(Ordering::Relaxed)
        || cmd.subtick_count() != FINAL_SUB.load(Ordering::Relaxed)
        || cmd.forward_move().to_bits() != FINAL_FWD.load(Ordering::Relaxed)
        || cmd.side_move().to_bits() != FINAL_SIDE.load(Ordering::Relaxed)
        || live_hash != Some(expected_hash);
    if changed {
        // A subtick list cleared to empty while buttons and analog axes still
        // match our publication is the engine's prebuilt-overwrite rebuild:
        // every later CreateMove call for the same sequence re-runs
        // `original`, which resets the prebuilt command's subtick list, and
        // our pipeline re-publishes within the same call. Expected engine
        // behavior, not lost edits — counted separately from real changes.
        let sub_wiped = cmd.buttons() == FINAL_BTN.load(Ordering::Relaxed)
            && cmd.forward_move().to_bits() == FINAL_FWD.load(Ordering::Relaxed)
            && cmd.side_move().to_bits() == FINAL_SIDE.load(Ordering::Relaxed)
            && FINAL_SUB.load(Ordering::Relaxed) > 0
            && cmd.subtick_count() == 0;
        let (counter, kind) = if sub_wiped {
            (&RETENTION_SUB_WIPED, "sub_wipe")
        } else if after_native {
            (&RETENTION_CHANGED_AFTER, "changed_after")
        } else {
            (&RETENTION_CHANGED_BEFORE, "changed_before")
        };
        if counter.fetch_add(1, Ordering::Relaxed) == 0 {
            return Some(format!(
                "movement retention {kind}: after_native={after_native} seq={} expected=[btn:{:X} sub:{} fwd:{:?} side:{:?}] actual=[btn:{:X} sub:{} fwd:{} side:{}] hash_expected={:016X} hash_actual={:X?} pb_now={:?}",
                cursor.1, FINAL_BTN.load(Ordering::Relaxed), FINAL_SUB.load(Ordering::Relaxed),
                f32::from_bits(FINAL_FWD.load(Ordering::Relaxed)), f32::from_bits(FINAL_SIDE.load(Ordering::Relaxed)),
                cmd.buttons(), cmd.subtick_count(), cmd.forward_move(), cmd.side_move(),
                expected_hash, live_hash, cmd.protobuf_metadata(),
            ));
        }
    }
    None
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
    // Native Panorama item inspect (Skins tab) and player ESP preview (Players tab)
    // are both driven from the game UI thread in FrameStageNotify.
    if yandere_render::item_preview::wants_menu_tick() {
        yandere_render::item_preview::tick();
    }
    if yandere_render::native_preview::wants_menu_tick() {
        yandere_render::native_preview::tick();
    }
    if stage == FRAME_STAGE_NET_UPDATE_END {
        yandere_feature::visuals::reveal_radar_game_thread(&state);
        yandere_feature::world::weather::on_frame(&state);
        yandere_feature::world::deep_snow::on_frame(&state);
        yandere_feature::world::lightning::on_frame(&state);
        yandere_feature::world::sync_skybox_game_thread(&state);
        yandere_feature::world::exposure::on_frame(&state);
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
        // Features were disabled after an active tick: clear Pixel Surf state
        // and any pending silent-view request so it cannot keep forcing the
        // camera to a stale snapshot while command processing is paused.
        yandere_feature::movement::pixelsurf::reset_for_skipped_tick();
        yandere_feature::movement::reset_bhop_cycle();
        yandere_feature::movement::autopeek::reset();
        original(this, slot, active);
        return;
    }
    if slot == 0 {
        CM_SLOT0.fetch_add(1, Ordering::Relaxed);
    } else {
        CM_OTHER.fetch_add(1, Ordering::Relaxed);
        original(this, slot, active);
        return;
    }
    if !yandere_core::engine::is_in_map() {
        yandere_feature::movement::pixelsurf::reset_for_skipped_tick();
        yandere_feature::movement::reset_bhop_cycle();
        yandere_feature::movement::autopeek::reset();
        yandere_core::state::set_movement_activity(false, false, false);
        cmd_input().clear();
        original(this, slot, active);
        return;
    }
    let mut total_timer = TotalTimer::start();
    let mut deferred_logs: Vec<String> = Vec::new();
    if active {
        yandere_feature::misc::camera::capture_input_view();
    }
    let ring_before = UserCmd::local_ring_cursor();
    if let Some(cursor) = ring_before {
        if let Some(line) = observe_command_retention(cursor, false) {
            deferred_logs.push(line);
        }
    }
    // CS2 invokes CreateMove multiple times per tick (subtick overwrite calls
    // with cmd+0x94 == 2). Calling `original` and returning early wiped our
    // movement edits before MovementServices consumed the tick; always run the
    // post-original movement + CRC pass after `original` (CS2 CCSGOInput pipeline).
    if current_is_subtick_overwrite() {
        OVERWRITE_CALLS.fetch_add(1, Ordering::Relaxed);
    }
    let sample_at = GetTickCount64();
    let sample_consumption = active
        && !yandere_render::menu::is_menu_open()
        && yandere_feature::movement::game_has_input_focus()
        && sample_at.saturating_sub(LAST_CONSUMPTION_DIAG_MS.load(Ordering::Relaxed))
            >= FRAME_DIAGNOSTIC_INTERVAL_MS;
    let pending = CONSUMPTION_PENDING_SEQ.swap(0, Ordering::Relaxed);
    if pending != 0 {
        deferred_logs.push(format!("movement_consumption_next: published_seq={pending} ring={ring_before:?} services={:?} server_ack=unavailable",
            yandere_feature::movement::movement_services_state()));
    }
    let services_before = sample_consumption
        .then(yandere_feature::movement::movement_services_state)
        .flatten();
    // Pre-prediction ground check: sample FL_ONGROUND *before*
    // original CreateMove runs prediction for this command, otherwise a
    // predicted jump clears FL_ONGROUND and bhop cancels its own jump.
    let pre_grounded = unsafe {
        yandere_core::pawn::Pawn::local()
            .and_then(|p| p.flags())
            .map(|f| f & yandere_core::usercmd::FL_ONGROUND != 0)
    };
    yandere_feature::movement::set_pre_original_grounded(pre_grounded);
    // Source movement_modules runs client prediction before its module planner.
    // Do the same for the in-process movement controllers so their forecasts
    // start from the command's predicted pawn state, not the stale network copy.
    let _ = yandere_feature::movement::run_engine_prediction_before_create_move();
    CAPTURE_INPUT.store(this as usize, Ordering::Release);
    CAPTURED_CMD.store(0, Ordering::Release);
    CAPTURE_THREAD.store(GetCurrentThreadId(), Ordering::Release);
    let t_original = Instant::now();
    original(this, slot, active);
    total_timer.record(TIMING_ORIGINAL, t_original);
    let t_resolve = Instant::now();
    let mut resolve_started = Some(t_resolve);
    // Stop timing before any diagnostic logging on return paths, and flush any
    // diagnostic line that was collected inside a timed span. Every early exit
    // below expands this macro, so it still records `resolve` before stopping.
    macro_rules! finish_timer {
        () => {{
            if let Some(started) = resolve_started.take() {
                total_timer.record(TIMING_RESOLVE, started);
            }
            total_timer.stop();
            for line in deferred_logs.drain(..) {
                diag::log(&line);
            }
        }};
    }
    CAPTURE_THREAD.store(0, Ordering::Release);
    let captured_cmd = CAPTURED_CMD.swap(0, Ordering::AcqRel);
    let services_after_native = sample_consumption
        .then(yandere_feature::movement::movement_services_state)
        .flatten();
    if let (Some(before), Some(after)) = (ring_before, UserCmd::local_ring_cursor()) {
        if before.0 == after.0 {
            if let Some(line) = observe_command_retention(before, true) {
                deferred_logs.push(line);
            }
        }
    }
    if yandere_render::menu::is_menu_open() || !yandere_feature::movement::game_has_input_focus() {
        yandere_feature::movement::pixelsurf::reset_for_skipped_tick();
        yandere_feature::movement::reset_bhop_cycle();
        yandere_feature::movement::autopeek::reset();
        yandere_core::state::set_movement_activity(false, false, false);
        cmd_input().clear();
        finish_timer!();
        return;
    }
    let Some(after) = UserCmd::local_ring_cursor() else {
        yandere_feature::movement::pixelsurf::reset_for_skipped_tick();
        yandere_feature::movement::reset_bhop_cycle();
        yandere_feature::movement::autopeek::reset();
        finish_timer!();
        return;
    };
    let Some(ring_cmd) = (unsafe { UserCmd::from_ring_cursor(after) }) else {
        yandere_feature::movement::pixelsurf::reset_for_skipped_tick();
        yandere_feature::movement::reset_bhop_cycle();
        yandere_feature::movement::autopeek::reset();
        finish_timer!();
        return;
    };
    // Prefer the exact CUserCmd* captured by slot-6 CommandReady inside
    // CreateMove (CS2 CCSGOInput pipeline); fall back to the native
    // sequence accessor on calls where slot 6 did not run.
    let Some(sequence) = (if captured_cmd != 0 {
        cmd_input().update_captured(captured_cmd)
    } else {
        None
    })
    .or_else(|| cmd_input().update()) else {
        // The native accessor can transiently fail to resolve the current command
        // (ring cursor not advanced yet, round transition/respawn, pawn or
        // controller momentarily unavailable). That is not a fault: keep the gate
        // enabled so movement resumes on the next resolvable tick. Only shutdown
        // (and a real CRC fault) may terminally stop the command features.
        let first_miss = ACCESSOR_MISSES.fetch_add(1, Ordering::Relaxed) == 0;
        yandere_feature::movement::pixelsurf::reset_for_skipped_tick();
        yandere_feature::movement::reset_bhop_cycle();
        yandere_feature::movement::autopeek::reset();
        finish_timer!();
        if first_miss {
            diag::log("movement: native command accessor rejected current sequence");
        }
        return;
    };
    let Some(cmd) = cmd_input().get() else {
        yandere_feature::movement::pixelsurf::reset_for_skipped_tick();
        yandere_feature::movement::reset_bhop_cycle();
        yandere_feature::movement::autopeek::reset();
        finish_timer!();
        return;
    };
    if COMMAND_POINTER_CHECKED.fetch_add(1, Ordering::Relaxed) == 0
        || ring_cmd.address() != cmd.address()
    {
        // Deferred so resolver logging is excluded from the timed span.
        deferred_logs.push(format!(
            "movement command resolver: seq={} ring=0x{:X} engine=0x{:X} equal={}",
            sequence,
            ring_cmd.address(),
            cmd.address(),
            ring_cmd.address() == cmd.address(),
        ));
    }
    if !cmd.crc_ready() {
        yandere_feature::movement::pixelsurf::reset_for_skipped_tick();
        yandere_feature::movement::reset_bhop_cycle();
        yandere_feature::movement::autopeek::reset();
        finish_timer!();
        return;
    }
    if !cmd_input().native_available() {
        yandere_feature::movement::pixelsurf::reset_for_skipped_tick();
        yandere_feature::movement::reset_bhop_cycle();
        yandere_feature::movement::autopeek::reset();
        finish_timer!();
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
    for (slot, value) in ENGINE_PB
        .iter()
        .zip(cmd.protobuf_metadata().unwrap_or([u32::MAX; 6]))
    {
        slot.store(value, Ordering::Relaxed);
    }
    resolve_started = None;
    total_timer.record(TIMING_RESOLVE, t_resolve);
    let steps_native = sample_consumption.then(|| command_steps(cmd));
    let t_desubtick = Instant::now();
    let desubtick_ok = cmd_input().desubtick();
    total_timer.record(TIMING_DESUBTICK, t_desubtick);
    if !desubtick_ok {
        yandere_feature::movement::pixelsurf::reset_for_skipped_tick();
        yandere_feature::movement::reset_bhop_cycle();
        yandere_feature::movement::autopeek::reset();
        finish_timer!();
        diag::log("movement: desubtick/baseline capture failed; producers skipped");
        return;
    }
    let steps_cleared = sample_consumption.then(|| command_steps(cmd));
    // Diagnostic snapshots are taken before starting the feature stopwatch so
    // they do not inflate the per-stage timing (they remain inside `total`).
    let crc_before = if sample_consumption {
        cmd.move_crc_state()
    } else {
        None
    };
    // Command pipeline: SetupMove's seed after the native builder, before features.
    let t_features = Instant::now();
    let movement_current = yandere_feature::movement::capture_tick();
    yandere_feature::misc::camera::begin_command(cmd);
    yandere_feature::combat::cmd::on_create_move_with_movement(cmd, &state, movement_current);
    total_timer.record(TIMING_FEATURES, t_features);
    let steps_features = sample_consumption.then(|| {
        format!(
            "axes=({}, {}) buttons={:X} {}",
            cmd.forward_move(),
            cmd.side_move(),
            cmd.buttons(),
            command_steps(cmd)
        )
    });
    let t_apply = Instant::now();
    let applied = cmd_input().apply(movement_current.and_then(|m| m.impulses()));
    total_timer.record(TIMING_APPLY, t_apply);
    finish_timer!();
    if !applied.movement {
        let outcome = cmd_input().last_publication();
        if outcome.needs_log() {
            diag::log(&format!(
                "movement: analog publication failed ({})",
                outcome.label()
            ));
        }
    }
    let crc_ok = applied.crc;
    if sample_consumption {
        LAST_CONSUMPTION_DIAG_MS.store(sample_at, Ordering::Relaxed);
        CONSUMPTION_PENDING_SEQ.store(sequence, Ordering::Relaxed);
        diag::log(&format!("movement_consumption: seq={sequence} command={} before_original={services_before:?} after_original={services_after_native:?} hook_exit={:?} crc_before={crc_before:?} crc_after={:?} crc_bytes_match={crc_ok} server_ack=unavailable",
            cmd.command_number(), yandere_feature::movement::movement_services_state(), cmd.move_crc_state()));
        diag::log(&format!("movement_steps: seq={sequence} native={steps_native:?} desubtick={steps_cleared:?} features={steps_features:?} apply=[axes=({}, {}) buttons={:X} {}]",
            cmd.forward_move(), cmd.side_move(), cmd.buttons(), command_steps(cmd)));
        diag::log(&take_timing_report());
    }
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
    for (slot, value) in FINAL_PB
        .iter()
        .zip(cmd.protobuf_metadata().unwrap_or([u32::MAX; 6]))
    {
        slot.store(value, Ordering::Relaxed);
    }
    FINAL_MOVE_HASH.store(cmd.movement_fingerprint().unwrap_or(0), Ordering::Relaxed);
    LAST_PUBLISHED_SEQ.store(sequence, Ordering::Relaxed);
    MOVE_RAN.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn hk_command_ready(input: usize, address: usize) -> usize {
    READY_CALLS.fetch_add(1, Ordering::Relaxed);
    let original = COMMAND_READY_ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return 0;
    }
    // Hook capture: capture the live CUserCmd* passed by the engine
    // during our active CreateMove call on this thread and input instance.
    if COMMAND_GATE.enabled()
        && CAPTURE_THREAD.load(Ordering::Acquire) == GetCurrentThreadId()
        && CAPTURE_INPUT.load(Ordering::Acquire) == input
        && address != 0
    {
        CAPTURED_CMD.store(address, Ordering::Release);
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
        diag::log("movement: native command accessor signature unavailable");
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

    // Build 14202: CCSGOInput slot 6 = CommandReady, verified in the local PE.
    let mut ready_hooked = false;
    if let Some(client) = yandere_core::modules::module_base("client.dll") {
        let ready_target =
            unsafe { yandere_core::memory::read_ptr(vtable + COMMAND_READY_SLOT * 8) }.unwrap_or(0);
        if ready_target == client + COMMAND_READY_RVA {
            COMMAND_READY_ORIGINAL.store(ready_target, Ordering::Release);
            if let Some(ready_hook) = unsafe {
                VTableHook::install(
                    input,
                    COMMAND_READY_SLOT,
                    hk_command_ready as *const () as usize,
                )
            } {
                COMMAND_READY_ORIGINAL.store(ready_hook.original(), Ordering::SeqCst);
                *COMMAND_READY.lock() = Some(ready_hook);
                ready_hooked = true;
            }
        }
    }
    diag::log(&format!(
        "movement hooks: CreateMove (slot 5) + CommandReady (slot 6, hooked={ready_hooked}) ready"
    ));
}

fn movement_enabled(settings: &yandere_config::Settings) -> bool {
    let m = &settings.misc;
    let mv = &m.movement;
    m.bhop
        || m.autostrafe
        || mv.strafe_assist
        || mv.movement_fix
        || mv.jumpbug
        || mv.edgejump
        || mv.edgestop
        || mv.edgebug
        || mv.mini_jump
        || mv.pixel_surf
        || settings.combat.quickpeek.enabled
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
    diag::install_exception_logger();
    diag::init();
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
    diag::log(&yandere_config::signatures::registry_report());
    diag::log(&yandere_config::offsets::provenance_report());

    load_startup_profile();

    let build_ok = yandere_core::modules::build_supported() == Some(true)
        && yandere_config::offsets::is_resolved();
    yandere_core::state().settings_mut().misc.allow_writes = build_ok;
    yandere_core::mutation::set_allowed(build_ok);
    if !build_ok {
        diag::log(&format!(
            "degraded: build gate closed (build={:?} expected={} offsets_resolved={}); all simulation mutations disabled, menu/render only",
            yandere_core::modules::build_number(),
            yandere_config::offsets::EXPECTED_BUILD_NUMBER,
            yandere_config::offsets::is_resolved(),
        ));
    }

    // Movement's command reader never resolves ConVars lazily. Populate its
    // address table before any CreateMove hook can request live physics.
    let cvars = yandere_feature::cvar::init();
    diag::log(&format!("movement cvars: {cvars} indexed"));
    let prediction_ready = yandere_core::prediction::install();
    diag::log(&format!("movement prediction: ready={prediction_ready}"));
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
    yandere_render::movement_ui::register_nade(
        yandere_feature::misc::nade_helper::reload,
        yandere_feature::misc::nade_helper::status,
    );
    diag::log(&yandere_feature::misc::nade_helper::reload());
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
    yandere_render::native_preview::init();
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
        "initialize: done (degraded={} snapshot valid={} players={})",
        !build_ok,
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
    let boot = match storage.load_raw(DEFAULT_PROFILE) {
        Ok(settings) => settings,
        Err(error) => {
            diag::log(&format!("config: load failed: {error}"));
            return;
        }
    };
    // The boot file records the profile the user was last working in, so a
    // restart reopens their work instead of silently reverting to `default`.
    // `load_raw` keeps the stored pointer: plain `load` names the boot profile
    // after its own file, which would make the pointer unreadable.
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

fn save_active_profile() -> bool {
    let settings = yandere_core::state().settings().clone();
    let name = if Storage::validate_name(&settings.active_profile) {
        settings.active_profile.clone()
    } else {
        DEFAULT_PROFILE.to_owned()
    };
    let storage = Storage::new(default_dir());
    let saved = match storage.save(&name, &settings) {
        Ok(()) => {
            diag::log(&format!("config: saved {name}.yd"));
            true
        }
        Err(error) => {
            diag::log(&format!("config: save failed: {error}"));
            false
        }
    };
    if name != DEFAULT_PROFILE {
        // Keep the boot pointer in `default.yd` aimed at the active profile,
        // but only rewrite the boot file when the stored pointer changes.
        // `load_raw` is required because `load` names every profile after its
        // own file, which would always report the pointer as different.
        if let Ok(mut boot) = storage.load_raw(DEFAULT_PROFILE) {
            if boot.active_profile != name {
                boot.active_profile = name.clone();
                match storage.save(DEFAULT_PROFILE, &boot) {
                    Ok(()) => diag::log(&format!("config: boot -> {name}.yd")),
                    Err(error) => diag::log(&format!("config: boot save failed: {error}")),
                }
            }
        }
    }
    saved
}

/// Persist the active profile while the game runs.
///
/// The loader manual-maps the DLL and never unmaps it, so `yd_shutdown` (and the
/// save it performs) never runs. Without this autosave the menu forgets every
/// toggle on the next launch, which reads to the user as "the cheat does
/// nothing". Runs only with the menu closed, at most once per interval, and
/// skips the disk write while the serialized profile is unchanged.
fn autosave_active_profile() {
    if yandere_render::menu::is_menu_open() {
        return;
    }
    let now = unsafe { GetTickCount64() };
    let previous = LAST_PROFILE_SAVE_MS.load(Ordering::Relaxed);
    if now.saturating_sub(previous) < PROFILE_AUTOSAVE_MS {
        return;
    }
    // The timestamp advances even when the write is skipped so an unchanged
    // profile costs one serialization per interval, not per frame; a change
    // reaches disk within one interval, same as the unconditional cadence.
    LAST_PROFILE_SAVE_MS.store(now, Ordering::Relaxed);
    let settings = yandere_core::state().settings().clone();
    let Ok(json) = Storage::serialize(&settings) else {
        return;
    };
    {
        let mut last = LAST_AUTOSAVE_JSON.lock();
        if last.as_ref() == Some(&json) {
            return;
        }
        // Re-arm on failure so the next interval retries the write.
        *last = None;
    }
    if save_active_profile() {
        *LAST_AUTOSAVE_JSON.lock() = Some(json);
    }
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
        diag::log(&yandere_feature::combat::cmd::profile_summary());
        diag::log(&yandere_feature::combat::legit::diagnostics());
        diag::log(&format!(
            "movement retention totals: checks={} changed_before={} changed_after={} sub_wipe={} overwrite_calls={}",
            RETENTION_CHECKS.load(Ordering::Relaxed),
            RETENTION_CHANGED_BEFORE.load(Ordering::Relaxed),
            RETENTION_CHANGED_AFTER.load(Ordering::Relaxed),
            RETENTION_SUB_WIPED.load(Ordering::Relaxed),
            OVERWRITE_CALLS.load(Ordering::Relaxed),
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
        diag::log(&format!(
            "deep_snow: {} | render: {}",
            yandere_feature::world::deep_snow::diag_summary(),
            yandere_render::deep_snow::diag_summary(),
        ));
        diag::log(&yandere_feature::world::exposure::diag_summary());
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
        "cmdprobe: eng fwd={} side={} btn=0x{:X} sub={} | out fwd={} side={} btn=0x{:X} bbtn=0x{:X} sub={} hb=0x{:X} crc={} | pb=[base_bits,base_size,parent_bits,parent_size,current,allocated] before={:?} after={:?} move_hash={:016X}",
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
        ENGINE_PB.each_ref().map(|value| value.load(Ordering::Relaxed)),
        FINAL_PB.each_ref().map(|value| value.load(Ordering::Relaxed)),
        FINAL_MOVE_HASH.load(Ordering::Relaxed),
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
    let _ = save_active_profile();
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
