// Config block: manages the live command lifecycle
// (`systems::g_input`). The input system is the single owner of the command
// being built for the current CreateMove callback: `update()` resolves it,
// features edit it, one `apply()` finalizes it. Core never touches the UI.
//
// The native stream is captured before desubtick; its cleared baseline is
// recaptured before producers. apply() owns the final sync and button/CRC pass.
use super::usercmd::{NativeMovement, PublishOutcome, UserCmd};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::OnceLock;
use yandere_config::offsets::{CSGO_INPUT_FORWARD_MOVE, CSGO_INPUT_LEFT_MOVE};

// Command pipeline: frame_data = csgo_input + 552, weapon handle
// at +1132.
const INPUT_FRAME_DATA: usize = 552;
const FRAME_WEAPON_HANDLE: usize = 1132;

// Overlay/input layout: a producer that owns the base axes must also
// publish them into the CCSGOInput *object* (`dwCSGOInput` is the object, not a
// pointer), which is what the engine reads for analog movement.
static MIRROR_WRITES: AtomicU64 = AtomicU64::new(0);
static MIRROR_FAILS: AtomicU64 = AtomicU64::new(0);
// Reason-specific publication telemetry so one shared failure line no longer
// hides whether the refusal was seed, metadata, allocation or a write stage.
static PUBLICATION_COUNTERS: [AtomicU64; PublishOutcome::COUNT] =
    [const { AtomicU64::new(0) }; PublishOutcome::COUNT];
static LAST_PUBLICATION: AtomicU8 = AtomicU8::new(PublishOutcome::NoCommand as u8);

/// Command system: owns the command the native CreateMove builder
/// just produced. Command system: resolves
/// `m_current_cmd` through the native accessor; `apply()` (input.cpp:23-106)
/// runs the final analog/button/CRC pass exactly once.
pub struct Input {
    current: Mutex<Option<UserCmd>>,
    native: Mutex<Option<NativeMovement>>,
}

static INPUT: OnceLock<Input> = OnceLock::new();

/// Global input-system instance (Command system:).
pub fn input() -> &'static Input {
    INPUT.get_or_init(|| Input {
        current: Mutex::new(None),
        native: Mutex::new(None),
    })
}

/// Command system: resolve the command the
/// native accessor reports for the local controller, without storing it.
pub fn get_current_cmd() -> Option<UserCmd> {
    UserCmd::local_ring_cursor()
        .and_then(|cursor| unsafe { UserCmd::current_engine_command(cursor.1) })
}

/// Command system: on the command the engine is about to
/// build this callback (`cheat.cpp:1173-1178` checks it before the original).
pub fn current_is_subtick_overwrite() -> bool {
    UserCmd::local_ring_cursor()
        .and_then(|cursor| unsafe { UserCmd::from_ring_cursor(cursor) })
        .is_some_and(UserCmd::is_subtick_overwrite)
}

/// Pending weapon handle of the current input frame (`input::set_weapon_select`,
/// input.cpp:298-327). `Some(0)` means our overwrite path keeps the prebuilt
/// command; `None` means the frame is unreadable and the engine builder runs.
pub fn weapon_select_handle(input: usize) -> Option<u32> {
    let address = input.checked_add(INPUT_FRAME_DATA + FRAME_WEAPON_HANDLE)?;
    unsafe { crate::memory::read::<u32>(address) }
}

/// Result of one `apply()` pass, split for the caller's diagnostics.
pub struct ApplyResult {
    pub movement: bool,
    pub crc: bool,
}

impl Input {
    /// Bind the exact `CUserCmd*` captured by the slot-6 CommandReady hook
    /// inside `CCSGOInput::CreateMove` (CS2 CCSGOInput pipeline).
    pub fn update_captured(&self, address: usize) -> Option<i32> {
        let resolved = unsafe { UserCmd::from_raw(address) }?;
        let seq = resolved.command_number();
        if seq <= 0 {
            return None;
        }
        let native = resolved.capture_native_movement();
        *self.current.lock() = Some(resolved);
        *self.native.lock() = native;
        Some(seq as i32)
    }

    /// Command system: resolve and own the current
    /// command, capturing the native analog stream before features edit it.
    /// Returns the command sequence on success for the caller's counters.
    pub fn update(&self) -> Option<i32> {
        let cursor = UserCmd::local_ring_cursor()?;
        let resolved = unsafe { UserCmd::current_engine_command(cursor.1) }?;
        let native = resolved.capture_native_movement();
        *self.current.lock() = Some(resolved);
        *self.native.lock() = native;
        Some(cursor.1)
    }

    /// Command system:.
    pub fn get(&self) -> Option<UserCmd> {
        *self.current.lock()
    }

    /// Drop ownership between ticks so a stale command is never edited twice.
    pub fn clear(&self) {
        *self.current.lock() = None;
        *self.native.lock() = None;
    }

    /// True when the native analog stream was readable when `update()` ran.
    pub fn native_available(&self) -> bool {
        self.native.lock().is_some()
    }

    /// Command system: clear engine-generated
    /// subtick moves before producers run.
    pub fn desubtick(&self) -> bool {
        let Some(cmd) = self.get() else {
            return false;
        };
        if !cmd.desubtick() {
            return false;
        }
        // Clearing the old analog chain must not look like a producer-owned
        // trajectory. Base axes are unchanged by desubtick.
        let native = cmd.capture_native_movement();
        let valid = native.is_some();
        *self.native.lock() = native;
        valid
    }

    /// Command system: publish the analog movement the
    /// features produced against the captured native stream, then finalize the
    /// button-state PB and the move CRC. One pass per tick.
    pub fn apply(&self, initial: Option<(f32, f32)>) -> ApplyResult {
        let Some(cmd) = self.get() else {
            self.record_publication(PublishOutcome::NoCommand);
            return ApplyResult {
                movement: false,
                crc: false,
            };
        };
        // Mirror a producer-owned analog stream into the input object before the
        // command is finalized, matching Overlay/input layout:.
        self.mirror_owner_axes(cmd);
        let outcome = match self.native.lock().take() {
            Some(native) => cmd.publish_movement_outcome(native, initial),
            None => PublishOutcome::NoNativeCapture,
        };
        self.record_publication(outcome);
        ApplyResult {
            movement: outcome.published(),
            crc: cmd.finalize_crc(),
        }
    }

    fn record_publication(&self, outcome: PublishOutcome) {
        LAST_PUBLICATION.store(outcome as u8, Ordering::Relaxed);
        PUBLICATION_COUNTERS[outcome as usize].fetch_add(1, Ordering::Relaxed);
    }

    /// Outcome of the most recent `apply()` call, for reason-specific logging.
    pub fn last_publication(&self) -> PublishOutcome {
        PublishOutcome::from_index(LAST_PUBLICATION.load(Ordering::Relaxed))
            .unwrap_or(PublishOutcome::NoCommand)
    }

    /// Cumulative outcome counts since payload init, for periodic diagnostics.
    pub fn publication_counters(&self) -> [u64; PublishOutcome::COUNT] {
        std::array::from_fn(|index| PUBLICATION_COUNTERS[index].load(Ordering::Relaxed))
    }

    /// Overlay/input layout: `g_interfaces->m_csgo_input->forward_move
    /// /left_move = base axes`. Only a command whose base axes a producer owns may
    /// overwrite the player's own input; otherwise the native analog stream is
    /// left intact. Returns whether both axes were published.
    fn mirror_owner_axes(&self, cmd: UserCmd) -> bool {
        if !cmd.is_base_movement_owner() {
            return false;
        }
        let forward = cmd.forward_move();
        let left = cmd.side_move();
        let (Some(input), Some(guard)) = (crate::modules::csgo_input(), crate::mutation::acquire())
        else {
            MIRROR_FAILS.fetch_add(1, Ordering::Relaxed);
            return false;
        };
        if !forward.is_finite() || !left.is_finite() {
            MIRROR_FAILS.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        let ok = unsafe {
            guard.write(input + CSGO_INPUT_FORWARD_MOVE, forward)
                && guard.write(input + CSGO_INPUT_LEFT_MOVE, left)
        };
        if ok {
            MIRROR_WRITES.fetch_add(1, Ordering::Relaxed);
        } else {
            MIRROR_FAILS.fetch_add(1, Ordering::Relaxed);
        }
        ok
    }

    /// Movement diagnostics: `csgo_input` analog mirrors published / refused.
    pub fn mirror_stats(&self) -> (u64, u64) {
        (
            MIRROR_WRITES.load(Ordering::Relaxed),
            MIRROR_FAILS.load(Ordering::Relaxed),
        )
    }
}
