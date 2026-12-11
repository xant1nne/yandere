// Config block: mirrors `amphs/project/core/systems/impl/input.cpp`
// (`systems::g_input`). The input system is the single owner of the command
// being built for the current CreateMove callback: `update()` resolves it,
// features edit it, one `apply()` finalizes it. Core never touches the UI.
//
// This file is the architectural seam for the amphs port. It currently wraps
// the existing `UserCmd` primitives so behavior is unchanged; follow-up steps
// move the analog compensation (`input::apply` "fix movement for ag2") and the
// native `prediction` simulate here.
use super::usercmd::{NativeMovement, UserCmd};
use parking_lot::Mutex;
use std::sync::OnceLock;

// amphs input::set_weapon_select: frame_data = csgo_input + 552, weapon handle
// at +1132.
const INPUT_FRAME_DATA: usize = 552;
const FRAME_WEAPON_HANDLE: usize = 1132;

/// `amphs systems::g_input`: owns the command the native CreateMove builder
/// just produced. `amphs input::update()` (input.cpp:11-21) resolves
/// `m_current_cmd` through the native accessor; `apply()` (input.cpp:23-106)
/// runs the final analog/button/CRC pass exactly once.
pub struct Input {
    current: Mutex<Option<UserCmd>>,
    native: Mutex<Option<NativeMovement>>,
}

static INPUT: OnceLock<Input> = OnceLock::new();

/// Global input-system instance (`amphs systems::g_input`).
pub fn input() -> &'static Input {
    INPUT.get_or_init(|| Input {
        current: Mutex::new(None),
        native: Mutex::new(None),
    })
}

/// `amphs input::get_current_cmd` (input.cpp:108-130): resolve the command the
/// native accessor reports for the local controller, without storing it.
pub fn get_current_cmd() -> Option<UserCmd> {
    UserCmd::local_ring_cursor()
        .and_then(|cursor| unsafe { UserCmd::current_engine_command(cursor.1) })
}

/// `amphs input::is_subtick_overwrite` on the command the engine is about to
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
    /// `amphs input::update` (input.cpp:11-21): resolve and own the current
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

    /// `amphs input::get`.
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

    /// `amphs input::desubtick` (input.cpp:293-296): clear engine-generated
    /// subtick moves before producers run.
    pub fn desubtick(&self) {
        if let Some(cmd) = self.get() {
            cmd.desubtick();
        }
    }

    /// `amphs input::apply` (input.cpp:23-106): publish the analog movement the
    /// features produced against the captured native stream, then finalize the
    /// button-state PB and the move CRC. One pass per tick.
    pub fn apply(&self, initial: Option<(f32, f32)>) -> ApplyResult {
        let Some(cmd) = self.get() else {
            return ApplyResult {
                movement: false,
                crc: false,
            };
        };
        let movement = match self.native.lock().take() {
            Some(native) => cmd.publish_movement(native, initial),
            None => false,
        };
        ApplyResult {
            movement,
            crc: cmd.finalize_crc(),
        }
    }
}
