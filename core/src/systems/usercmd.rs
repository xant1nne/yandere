// Config block: CMD_*/BASE_*/PB_*/HISTORY_* — from config::offsets (build 14202: include/engine/*.h; layout comments may predate 14202).
// Запись сюда делает только feature-слой и только под MutationGuard.
use crate::math::{QAngle, Vec3};
use crate::{memory, modules};
#[path = "usercmd_crc.rs"]
mod crc;
#[path = "usercmd_directional.rs"]
mod directional;
pub use crc::initialize as initialize_crc;
pub use directional::digital_movement_axes;
use yandere_config::offsets::*;

pub const IN_ATTACK: u64 = 1 << 0;
// SDK engine/cusercmd.h and native 9447B0: 150 commands of 0x98 bytes.
const GET_COMMAND_MANAGER_RVA: usize = 0x944840;
const SIG_GET_CURRENT_COMMAND: &str = "40 53 48 83 EC 20 8B DA E8 ? ? ? ? 4C 8B C0";
static CURRENT_COMMAND_GETTER: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
const COMMAND_RING_COUNT: usize = 150;
const COMMAND_RING_STRIDE: usize = 0x98;
const COMMAND_RING_SEQUENCE: usize = COMMAND_RING_COUNT * COMMAND_RING_STRIDE;
// SDK CCSGOInputHistoryEntryPB::player_tick_count (has-bit 0x800).
const HISTORY_PLAYER_TICK_COUNT: usize = 0x68;
const HISTORY_BITS_PLAYER_TICK: u32 = 0x800;
// Command pipeline: raw message + impl(0x10) + shoot_position(0x30).
const HISTORY_SHOOT_POSITION: usize = 0x40;
const HISTORY_BITS_SHOOT_POSITION: u32 = 0x20;
pub const IN_JUMP: u64 = 1 << 1;
pub const IN_DUCK: u64 = 1 << 2;
pub const IN_FORWARD: u64 = 1 << 3;
pub const IN_BACK: u64 = 1 << 4;
pub const IN_USE: u64 = 1 << 5;
pub const IN_LEFT: u64 = 1 << 7;
pub const IN_RIGHT: u64 = 1 << 8;
pub const IN_MOVELEFT: u64 = 1 << 9;
pub const IN_MOVERIGHT: u64 = 1 << 10;
pub const IN_ATTACK2: u64 = 1 << 11;
pub const IN_RELOAD: u64 = 1 << 13;
pub const IN_SPEED: u64 = 1 << 16;

pub const BASE_BITS_BUTTON_PB: u32 = 0x2;
pub const BASE_BITS_VIEW_ANGLES: u32 = 0x4;
pub const BASE_BITS_FORWARD_MOVE: u32 = 0x40;
pub const BASE_BITS_SIDE_MOVE: u32 = 0x80;
pub const BASE_BITS_UP_MOVE: u32 = 0x100;
pub const BASE_BITS_MOUSE_DX: u32 = 0x1000;
pub const BASE_BITS_MOUSE_DY: u32 = 0x2000;

pub const HISTORY_BITS_VIEW_ANGLES: u32 = 0x1;

pub const FL_ONGROUND: u32 = 1;

const MAX_HISTORY_ENTRIES: i32 = 64;
const MOVEMENT_DIRECTION_MASK: u64 = IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT;
const MOVEMENT_EPSILON: f32 = 0.0001;
const SUBTICK_BUTTON_BITS: u32 = 0x7;
const SUBTICK_ANALOG_BITS: u32 = 0x18;
const LAST_SUBTICK_WHEN: f32 = f32::from_bits(1.0f32.to_bits() - 1);
/// Command whose movement is owned by the base-axis base-write model this tick.
/// The Command pipeline: finalize must then neither zero the base axes nor synthesize
/// an analog sync step, or the base write is lost.
static BASE_MOVEMENT_OWNER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
fn local_grounded() -> bool {
    unsafe { crate::pawn::Pawn::local() }
        .and_then(|pawn| pawn.flags())
        .is_some_and(|flags| flags & FL_ONGROUND != 0)
}

fn movement_buttons(original: u64, forward: f32, side: f32) -> u64 {
    let mut buttons = original & !MOVEMENT_DIRECTION_MASK;
    if forward > MOVEMENT_EPSILON {
        buttons |= IN_FORWARD;
    } else if forward < -MOVEMENT_EPSILON {
        buttons |= IN_BACK;
    }
    if side > MOVEMENT_EPSILON {
        buttons |= IN_MOVELEFT;
    } else if side < -MOVEMENT_EPSILON {
        buttons |= IN_MOVERIGHT;
    }
    buttons
}
const MAX_SUBTICK_STEPS: i32 = 32;
// Engine validates <= 32 subtick moves per usercmd (ProcessUsercmds in client.dll);
// exceeding 32 drops the entire list. 28 leaves headroom for bhop/jumpbug/trigger
// on legacy trajectories; `timed_quantized_strafe_trajectory` dynamically uses up to 32.
pub const MAX_MOVEMENT_TRAJECTORY_STEPS: usize = 28;
/// has-bits, button, pressed, time, analog forward/left deltas, movement yaw delta.
pub type MovementEvent = (u32, u64, bool, f32, f32, f32, f32);
static SUBTICK_FUNCTIONS: std::sync::OnceLock<Option<(usize, usize)>> = std::sync::OnceLock::new();
type AllocateSubtickFn = unsafe extern "system" fn(usize) -> usize;
type AppendSubtickFn = unsafe extern "system" fn(usize, usize) -> usize;

unsafe fn allocate_subtick(
    field: usize,
    allocate: AllocateSubtickFn,
    append: AppendSubtickFn,
) -> Option<usize> {
    // Arena == 0 is a valid, heap-owned protobuf repeated field.
    let arena = read_command::<usize>(field)?;
    let step = allocate(arena);
    if step == 0 {
        return None;
    }
    let result = append(field, step);
    memory::is_plausible_ptr(result).then_some(result)
}

/// Resolve once during initialization, not on the first edge-jump tick.
pub fn initialize_subtick() -> bool {
    use yandere_config::signatures::{SIG_REPEATED_PUSH, SIG_SUBTICK_ALLOC_SITE};
    if crate::modules::build_supported() != Some(true) {
        return false;
    }
    SUBTICK_FUNCTIONS
        .get_or_init(|| {
            let site = crate::pattern::scan_module("client.dll", SIG_SUBTICK_ALLOC_SITE)?;
            let rel = unsafe { memory::read::<i32>(site + 4)? };
            let alloc = (site + 8).wrapping_add_signed(rel as isize);
            Some((
                alloc,
                crate::pattern::scan_module("client.dll", SIG_REPEATED_PUSH)?,
            ))
        })
        .is_some()
}

unsafe fn guarded_write<T: Copy>(address: usize, value: T) -> bool {
    crate::mutation::acquire().is_some_and(|guard| guard.write(address, value))
}

/// Protobuf has-bits live at +0x10. +0x14 is a cached BYTE SIZE, not a bitmask.
#[inline]
fn try_set_bits(pb: usize, bits: u32) -> bool {
    unsafe {
        let Some(has) = read_command::<u32>(pb + PB_HAS_BITS) else {
            return false;
        };
        guarded_write(pb + PB_HAS_BITS, has | bits)
    }
}

// Command pointers have been obtained from the live engine callback by from_raw.
// Child protobuf objects/arrays are engine-owned for this command's lifetime;
// querying the virtual-memory map for every field/subtick stalls the game thread.
unsafe fn read_command<T: Copy>(address: usize) -> Option<T> {
    let end = address.checked_add(std::mem::size_of::<T>())?;
    if !memory::is_plausible_ptr(address) || !memory::is_plausible_ptr(end) {
        return None;
    }
    // Only live engine-owned command messages enter this private helper.
    // General entity/global reads keep the guarded OS-copy backend.
    Some(std::ptr::read_unaligned(address as *const T))
}

unsafe fn read_command_ptr(address: usize) -> Option<usize> {
    let pointer = read_command::<usize>(address)?;
    memory::is_plausible_ptr(pointer).then_some(pointer)
}

const BACKUP_SUBTICK_STEPS: usize = MAX_SUBTICK_STEPS as usize;
const BACKUP_HISTORY_ENTRIES: usize = MAX_HISTORY_ENTRIES as usize;

struct SubtickStateBackup {
    base: usize,
    count: i32,
    elements: [usize; BACKUP_SUBTICK_STEPS],
    steps: [Option<(usize, [u8; SUBTICK_MESSAGE_SIZE])>; BACKUP_SUBTICK_STEPS],
}

impl SubtickStateBackup {
    unsafe fn capture(base: usize) -> Self {
        let mut backup = Self {
            base,
            count: -1,
            elements: [0; BACKUP_SUBTICK_STEPS],
            steps: [None; BACKUP_SUBTICK_STEPS],
        };
        if base == 0 {
            return backup;
        }
        let field = base + BASE_SUBTICK_FIELD;
        let count = read_command::<i32>(field + REPEATED_COUNT).unwrap_or(-1);
        backup.count = count;
        if !(1..=MAX_SUBTICK_STEPS).contains(&count) {
            return backup;
        }
        let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
            return backup;
        };
        for i in 0..count as usize {
            let Some(step) = read_command_ptr(rep + REPEATED_ELEMENTS + i * 8) else {
                continue;
            };
            backup.elements[i] = step;
            if let Some(bytes) = memory::read::<[u8; SUBTICK_MESSAGE_SIZE]>(step) {
                backup.steps[i] = Some((step, bytes));
            }
        }
        backup
    }

    unsafe fn restore(&self) {
        if self.base == 0 || !(0..=MAX_SUBTICK_STEPS).contains(&self.count) {
            return;
        }
        let Some(guard) = crate::mutation::acquire() else {
            return;
        };
        for (step, bytes) in self.steps.iter().flatten() {
            let _ = guard.write(*step, *bytes);
        }
        let field = self.base + BASE_SUBTICK_FIELD;
        if let Some(rep) = read_command_ptr(field + REPEATED_REP) {
            for (i, &step) in self.elements[..self.count as usize].iter().enumerate() {
                if step != 0 {
                    let _ = guard.write(rep + REPEATED_ELEMENTS + i * 8, step);
                }
            }
        }
        let _ = guard.write(field + REPEATED_COUNT, self.count);
    }
}

#[derive(Clone, Copy)]
struct HistoryEntryBackup {
    entry: usize,
    angles: usize,
    value: Option<[f32; 3]>,
    angles_bits: Option<u32>,
    entry_bits: Option<u32>,
}

impl HistoryEntryBackup {
    const EMPTY: Self = Self {
        entry: 0,
        angles: 0,
        value: None,
        angles_bits: None,
        entry_bits: None,
    };
}

/// Best-effort command snapshot for the rare paths that publish several related
/// fields and must not leave half of a shot/movement frame behind on a refused
/// guarded write. Hot paths still perform no heap allocation.
struct CommandStateBackup {
    address: usize,
    base: usize,
    cmd_bits: Option<u32>,
    attack1_history: Option<i32>,
    cmd_buttons: Option<[u64; 3]>,
    base_bits: Option<u32>,
    base_angles: Option<usize>,
    base_angles_value: Option<[f32; 3]>,
    base_angles_bits: Option<u32>,
    forward: Option<f32>,
    side: Option<f32>,
    pb_buttons: Option<usize>,
    pb_buttons_value: Option<[u64; 3]>,
    pb_buttons_bits: Option<u32>,
    history: [HistoryEntryBackup; BACKUP_HISTORY_ENTRIES],
    history_saved: usize,
    subtick: SubtickStateBackup,
}

impl CommandStateBackup {
    unsafe fn capture(cmd: UserCmd) -> Self {
        let address = cmd.address();
        let base = cmd.base();
        let pb_buttons = if base != 0 {
            read_command_ptr(base + BASE_BUTTON_STATE)
        } else {
            None
        };
        let base_angles = if base != 0 {
            read_command_ptr(base + BASE_VIEW_ANGLES)
        } else {
            None
        };
        let mut history = [HistoryEntryBackup::EMPTY; BACKUP_HISTORY_ENTRIES];
        let mut history_saved = 0;
        let count = if address != 0 {
            read_command::<i32>(address + CMD_HISTORY_COUNT).unwrap_or(-1)
        } else {
            -1
        };
        if (1..=MAX_HISTORY_ENTRIES).contains(&count) {
            if let Some(rep) = read_command_ptr(address + CMD_HISTORY_REP) {
                for index in 0..count as usize {
                    let Some(entry) = read_command_ptr(rep + REPEATED_ELEMENTS + index * 8) else {
                        continue;
                    };
                    let Some(angles) = read_command_ptr(entry + HISTORY_VIEW_ANGLES) else {
                        continue;
                    };
                    history[history_saved] = HistoryEntryBackup {
                        entry,
                        angles,
                        value: read_command::<[f32; 3]>(angles + PB_ANGLE_VALUE),
                        angles_bits: read_command::<u32>(angles + PB_HAS_BITS),
                        entry_bits: read_command::<u32>(entry + PB_HAS_BITS),
                    };
                    history_saved += 1;
                }
            }
        }
        Self {
            address,
            base,
            cmd_bits: read_command::<u32>(address + CMD_MESSAGE + PB_HAS_BITS),
            attack1_history: read_command::<i32>(address + CMD_ATTACK1_HISTORY),
            cmd_buttons: read_command::<[u64; 3]>(address + CMD_BUTTONS + CMD_BUTTON_VALUE),
            base_bits: if base != 0 {
                read_command::<u32>(base + PB_HAS_BITS)
            } else {
                None
            },
            base_angles,
            base_angles_value: base_angles
                .and_then(|pb| read_command::<[f32; 3]>(pb + PB_ANGLE_VALUE)),
            base_angles_bits: base_angles.and_then(|pb| read_command::<u32>(pb + PB_HAS_BITS)),
            forward: if base != 0 {
                read_command::<f32>(base + BASE_FORWARD_MOVE)
            } else {
                None
            },
            side: if base != 0 {
                read_command::<f32>(base + BASE_SIDE_MOVE)
            } else {
                None
            },
            pb_buttons,
            pb_buttons_value: pb_buttons
                .and_then(|pb| read_command::<[u64; 3]>(pb + PB_BUTTON_VALUE)),
            pb_buttons_bits: pb_buttons.and_then(|pb| read_command::<u32>(pb + PB_HAS_BITS)),
            history,
            history_saved,
            subtick: SubtickStateBackup::capture(base),
        }
    }

    unsafe fn restore(&self) {
        if self.address == 0 {
            return;
        }
        let Some(guard) = crate::mutation::acquire() else {
            return;
        };
        self.subtick.restore();
        for item in &self.history[..self.history_saved] {
            if let Some(value) = item.value {
                let _ = guard.write(item.angles + PB_ANGLE_VALUE, value);
            }
            if let Some(bits) = item.angles_bits {
                let _ = guard.write(item.angles + PB_HAS_BITS, bits);
            }
            if let Some(bits) = item.entry_bits {
                let _ = guard.write(item.entry + PB_HAS_BITS, bits);
            }
        }
        if let Some(index) = self.attack1_history {
            let _ = guard.write(self.address + CMD_ATTACK1_HISTORY, index);
        }
        if let Some(buttons) = self.cmd_buttons {
            let _ = guard.write(self.address + CMD_BUTTONS + CMD_BUTTON_VALUE, buttons);
        }
        if let (Some(pb), Some(buttons)) = (self.pb_buttons, self.pb_buttons_value) {
            let _ = guard.write(pb + PB_BUTTON_VALUE, buttons);
        }
        if let (Some(pb), Some(bits)) = (self.pb_buttons, self.pb_buttons_bits) {
            let _ = guard.write(pb + PB_HAS_BITS, bits);
        }
        if let Some(value) = self.forward {
            if self.base != 0 {
                let _ = guard.write(self.base + BASE_FORWARD_MOVE, value);
            }
        }
        if let Some(value) = self.side {
            if self.base != 0 {
                let _ = guard.write(self.base + BASE_SIDE_MOVE, value);
            }
        }
        if let (Some(pb), Some(value)) = (self.base_angles, self.base_angles_value) {
            let _ = guard.write(pb + PB_ANGLE_VALUE, value);
        }
        if let (Some(pb), Some(bits)) = (self.base_angles, self.base_angles_bits) {
            let _ = guard.write(pb + PB_HAS_BITS, bits);
        }
        if self.base != 0 {
            if let Some(bits) = self.base_bits {
                let _ = guard.write(self.base + PB_HAS_BITS, bits);
            }
        }
        if let Some(bits) = self.cmd_bits {
            let _ = guard.write(self.address + CMD_MESSAGE + PB_HAS_BITS, bits);
        }
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct UserCmd {
    address: usize,
}

#[derive(Clone, Copy, PartialEq)]
pub struct NativeMovement {
    forward: f32,
    side: f32,
    analog_signature: u64,
}

/// Why the last analog publication returned its result. Keep this exhaustive so
/// the caller can log the refusing stage instead of guessing from a shared bool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PublishOutcome {
    NoCommand = 0,
    NoNativeCapture,
    NonFiniteAxes,
    MetadataUnreadable,
    ExistingMoveSubtick,
    OwnerBaseAxes,
    NoSeedUnchanged,
    NoSeedRestored,
    SyncAppended,
    SyncRefusedMutation,
    SyncRefusedCount,
    SyncRefusedNonFinite,
    SyncRefusedAppend,
    SyncRefusedWrite,
    SyncRefusedSort,
}

impl PublishOutcome {
    pub const COUNT: usize = 15;

    #[inline]
    pub fn published(self) -> bool {
        matches!(
            self,
            Self::ExistingMoveSubtick | Self::OwnerBaseAxes | Self::SyncAppended
        )
    }

    #[inline]
    pub fn is_failure(self) -> bool {
        !self.published()
    }

    #[inline]
    pub fn needs_log(self) -> bool {
        self.is_failure()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NoCommand => "no_command",
            Self::NoNativeCapture => "no_native_capture",
            Self::NonFiniteAxes => "non_finite_axes",
            Self::MetadataUnreadable => "metadata_unreadable",
            Self::ExistingMoveSubtick => "existing_move_subtick",
            Self::OwnerBaseAxes => "owner_base_axes",
            Self::NoSeedUnchanged => "no_seed_unchanged",
            Self::NoSeedRestored => "no_seed_restored",
            Self::SyncAppended => "sync_appended",
            Self::SyncRefusedMutation => "sync_refused_mutation",
            Self::SyncRefusedCount => "sync_refused_count",
            Self::SyncRefusedNonFinite => "sync_refused_non_finite",
            Self::SyncRefusedAppend => "sync_refused_append",
            Self::SyncRefusedWrite => "sync_refused_write",
            Self::SyncRefusedSort => "sync_refused_sort",
        }
    }

    pub fn from_index(index: u8) -> Option<Self> {
        Some(match index {
            0 => Self::NoCommand,
            1 => Self::NoNativeCapture,
            2 => Self::NonFiniteAxes,
            3 => Self::MetadataUnreadable,
            4 => Self::ExistingMoveSubtick,
            5 => Self::OwnerBaseAxes,
            6 => Self::NoSeedUnchanged,
            7 => Self::NoSeedRestored,
            8 => Self::SyncAppended,
            9 => Self::SyncRefusedMutation,
            10 => Self::SyncRefusedCount,
            11 => Self::SyncRefusedNonFinite,
            12 => Self::SyncRefusedAppend,
            13 => Self::SyncRefusedWrite,
            14 => Self::SyncRefusedSort,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod movement_record_tests {
    use super::*;
    #[test]
    fn native_movement_and_action_edges_are_not_rewritten_by_pass_through() {
        let mut command = [0u8; 0x98];
        let mut base = [0u8; 0x100];
        let mut step = [0u8; SUBTICK_MESSAGE_SIZE];
        let rep = [1usize, step.as_ptr() as usize];
        unsafe {
            let address = command.as_mut_ptr() as usize;
            let b = base.as_mut_ptr() as usize;
            memory::write(address + CMD_BASE_CMD, b);
            memory::write(b + BASE_FORWARD_MOVE, 1.0f32);
            memory::write(b + BASE_SIDE_MOVE, -0.5f32);
            memory::write(b + BASE_SUBTICK_FIELD + REPEATED_COUNT, 1i32);
            memory::write(b + BASE_SUBTICK_FIELD + REPEATED_REP, rep.as_ptr() as usize);
            let event = step.as_mut_ptr() as usize;
            memory::write(event + PB_HAS_BITS, 7u32);
            memory::write(event + SUBTICK_BUTTON, IN_ATTACK);
            memory::write(event + SUBTICK_PRESSED, true);
            memory::write(event + SUBTICK_WHEN, 0.25f32);
            let cmd = UserCmd::from_raw(address).unwrap();
            let native = cmd.capture_native_movement().unwrap();
            // A button producer changes the action, not the analog owner.
            memory::write(event + SUBTICK_BUTTON, IN_JUMP);
            let before_base = base;
            let before_step = step;
            assert!(cmd.publish_movement(native, None));
            assert_eq!(base, before_base);
            assert_eq!(step, before_step);
            assert_eq!(cmd.forward_move(), 1.0);
            assert_eq!(cmd.side_move(), -0.5);
            assert_eq!(cmd.movement_steps(IN_JUMP), vec![(IN_JUMP, 0.25, true)]);
            memory::write(
                b + BASE_SUBTICK_FIELD + REPEATED_COUNT,
                MAX_SUBTICK_STEPS + 1,
            );
            assert!(cmd.capture_native_movement().is_none());
        }
    }
    #[test]
    fn recording_retains_analog_and_yaw_subticks_but_excludes_attack() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut command = [0u8; 0x98];
        let mut base = [0u8; 0x100];
        let mut step = [0u8; SUBTICK_MESSAGE_SIZE];
        let rep = [1usize, step.as_ptr() as usize];
        unsafe {
            let put = |at: *mut u8, offset: usize, bytes: &[u8]| {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.add(offset), bytes.len());
            };
            put(
                command.as_mut_ptr(),
                CMD_BASE_CMD,
                &(base.as_ptr() as usize).to_ne_bytes(),
            );
            put(
                base.as_mut_ptr(),
                BASE_SUBTICK_FIELD + REPEATED_COUNT,
                &1i32.to_ne_bytes(),
            );
            put(
                base.as_mut_ptr(),
                BASE_SUBTICK_FIELD + REPEATED_REP,
                &(rep.as_ptr() as usize).to_ne_bytes(),
            );
            put(step.as_mut_ptr(), PB_HAS_BITS, &0x5fu32.to_ne_bytes());
            put(
                step.as_mut_ptr(),
                SUBTICK_BUTTON,
                &(IN_JUMP | IN_ATTACK).to_ne_bytes(),
            );
            put(step.as_mut_ptr(), SUBTICK_PRESSED, &[1]);
            put(step.as_mut_ptr(), SUBTICK_WHEN, &0.25f32.to_ne_bytes());
            put(
                step.as_mut_ptr(),
                SUBTICK_ANALOG_FORWARD,
                &0.5f32.to_ne_bytes(),
            );
            put(
                step.as_mut_ptr(),
                SUBTICK_ANALOG_LEFT,
                &(-0.25f32).to_ne_bytes(),
            );
            put(step.as_mut_ptr(), SUBTICK_YAW_DELTA, &45.0f32.to_ne_bytes());
        }
        let cmd = UserCmd {
            address: command.as_ptr() as usize,
        };
        assert_eq!(
            cmd.movement_events(IN_JUMP).unwrap(),
            vec![(0x5f, IN_JUMP, true, 0.25, 0.5, -0.25, 45.0)]
        );
    }

    #[test]
    fn command_type_word_marks_a_subtick_overwrite() {
        let mut command = [0u8; 0x98];
        let cmd = UserCmd {
            address: command.as_ptr() as usize,
        };
        assert!(!cmd.is_subtick_overwrite());
        command[CMD_COMMAND_TYPE..CMD_COMMAND_TYPE + 4].copy_from_slice(&2i32.to_ne_bytes());
        assert!(cmd.is_subtick_overwrite());
        command[CMD_COMMAND_TYPE..CMD_COMMAND_TYPE + 4].copy_from_slice(&1i32.to_ne_bytes());
        assert!(!cmd.is_subtick_overwrite());
    }
}

impl UserCmd {
    pub fn movement_events(self, mask: u64) -> Option<Vec<MovementEvent>> {
        unsafe {
            let field = self.base().checked_add(BASE_SUBTICK_FIELD)?;
            let count = read_command::<i32>(field + REPEATED_COUNT)?;
            if !(0..=MAX_SUBTICK_STEPS).contains(&count) {
                return None;
            }
            if count == 0 {
                return Some(Vec::new());
            }
            let rep = read_command_ptr(field + REPEATED_REP)?;
            let mut events = Vec::new();
            for index in 0..count as usize {
                let step = read_command_ptr(rep + REPEATED_ELEMENTS + index * 8)?;
                let flags = read_command::<u32>(step + PB_HAS_BITS)? & 0x5f;
                let button = if flags & 1 != 0 {
                    read_command::<u64>(step + SUBTICK_BUTTON)? & mask
                } else {
                    0
                };
                if button == 0 && flags & 0x58 == 0 {
                    continue;
                }
                events.push((
                    flags,
                    button,
                    flags & 2 != 0 && read_command::<u8>(step + SUBTICK_PRESSED)? != 0,
                    read_command::<f32>(step + SUBTICK_WHEN)?,
                    if flags & 8 != 0 {
                        read_command::<f32>(step + SUBTICK_ANALOG_FORWARD)?
                    } else {
                        0.0
                    },
                    if flags & 16 != 0 {
                        read_command::<f32>(step + SUBTICK_ANALOG_LEFT)?
                    } else {
                        0.0
                    },
                    if flags & 64 != 0 {
                        read_command::<f32>(step + SUBTICK_YAW_DELTA)?
                    } else {
                        0.0
                    },
                ));
            }
            Some(events)
        }
    }

    /// Replace movement-owned input; retain attack/use/reload and pitch events.
    pub fn replace_movement_events(self, events: &[MovementEvent], mask: u64) -> bool {
        if events.len() > MAX_SUBTICK_STEPS as usize
            || events.iter().any(|e| {
                e.0 & !0x5f != 0
                    || e.1 & !mask != 0
                    || ![e.3, e.4, e.5, e.6].iter().all(|v| v.is_finite())
                    || !(0.0..1.0).contains(&e.3)
                    || e.4.abs() > 2.0
                    || e.5.abs() > 2.0
                    || e.6.abs() > 180.0
            })
        {
            return false;
        }
        let Some(guard) = crate::mutation::acquire() else {
            return false;
        };
        unsafe {
            let field = self.base() + BASE_SUBTICK_FIELD;
            let Some(count) = read_command::<i32>(field + REPEATED_COUNT) else {
                return false;
            };
            if !(0..=MAX_SUBTICK_STEPS).contains(&count) {
                return false;
            }
            let mut retained = Vec::new();
            let mut discarded = Vec::new();
            if count > 0 {
                let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                    return false;
                };
                for index in 0..count as usize {
                    let Some(step) = read_command_ptr(rep + REPEATED_ELEMENTS + index * 8) else {
                        return false;
                    };
                    let flags = read_command::<u32>(step + PB_HAS_BITS).unwrap_or(0);
                    let button = read_command::<u64>(step + SUBTICK_BUTTON).unwrap_or(0) & !mask;
                    let keep = (flags & !0x58) & if button == 0 { !3 } else { u32::MAX };
                    if keep & !4 != 0 {
                        retained.push((step, keep, button));
                    } else {
                        discarded.push(step);
                    }
                }
                if retained.len() + events.len() > MAX_SUBTICK_STEPS as usize {
                    return false;
                }
                for (index, &(step, flags, button)) in retained.iter().enumerate() {
                    if !guard.write(step + PB_HAS_BITS, flags)
                        || !guard.write(step + PB_CACHED_BITS, 0u32)
                        || !guard.write(step + SUBTICK_BUTTON, button)
                        || !guard.write(rep + REPEATED_ELEMENTS + index * 8, step)
                    {
                        return false;
                    }
                }
                for (index, &step) in discarded.iter().enumerate() {
                    if !guard.write(rep + REPEATED_ELEMENTS + (retained.len() + index) * 8, step) {
                        return false;
                    }
                }
                if !guard.write(field + REPEATED_COUNT, retained.len() as i32) {
                    return false;
                }
            }
            for &(flags, button, pressed, when, f, s, yaw) in events {
                let index =
                    read_command::<i32>(field + REPEATED_COUNT).unwrap_or(MAX_SUBTICK_STEPS);
                if !self.push_subtick_button(0, when, false) {
                    return false;
                }
                let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                    return false;
                };
                let Some(step) = read_command_ptr(rep + REPEATED_ELEMENTS + index as usize * 8)
                else {
                    return false;
                };
                if !guard.write(step + SUBTICK_BUTTON, button)
                    || !guard.write(step + SUBTICK_PRESSED, pressed)
                    || !guard.write(step + SUBTICK_ANALOG_FORWARD, [f, s])
                    || !guard.write(step + SUBTICK_YAW_DELTA, yaw)
                    || !guard.write(step + PB_HAS_BITS, flags | 4)
                    || !guard.write(step + PB_CACHED_BITS, 0u32)
                {
                    return false;
                }
            }
        }
        self.sort_subtick_events(&guard)
    }
    /// Read the current manager/sequence. Compare snapshots before and after
    /// CreateMove with from_new_ring_command; the pre-call slot is not new input.
    pub fn local_ring_cursor() -> Option<(usize, i32)> {
        if modules::build_supported() != Some(true) || !crate::engine::is_in_map() {
            return None;
        }
        let controller = unsafe { crate::pawn::Pawn::local()?.controller()? };
        unsafe { memory::read_ptr(controller)? };
        let address = modules::module_base("client.dll")? + GET_COMMAND_MANAGER_RVA;
        if unsafe { memory::read::<[u8; 8]>(address) }
            != Some([0x41, 0x56, 0x41, 0x57, 0x48, 0x83, 0xec, 0x48])
        {
            return None;
        }
        let get: unsafe extern "system" fn(usize) -> usize =
            unsafe { std::mem::transmute(address) };
        let ring = unsafe { get(controller) };
        let sequence = unsafe { memory::read::<i32>(ring.checked_add(COMMAND_RING_SEQUENCE)?) }?;
        (sequence > 0).then_some((ring, sequence))
    }

    /// # Safety
    /// The cursor must belong to the same live CreateMove callback.
    pub unsafe fn from_ring_cursor((ring, sequence): (usize, i32)) -> Option<Self> {
        if sequence <= 0 {
            return None;
        }
        let address =
            ring.checked_add((sequence as usize % COMMAND_RING_COUNT) * COMMAND_RING_STRIDE)?;
        if memory::read::<i32>(address + CMD_COMMAND_NUMBER) != Some(sequence) {
            return None;
        }
        Self::from_raw(address)
    }

    /// Resolve subtick' native controller/sequence accessor before installing hooks.
    pub fn initialize_current_command() -> bool {
        CURRENT_COMMAND_GETTER
            .get_or_init(|| crate::pattern::scan_module("client.dll", SIG_GET_CURRENT_COMMAND))
            .is_some()
    }

    /// # Safety
    /// Call only in the live CreateMove callback for this local controller.
    pub unsafe fn current_engine_command(sequence: i32) -> Option<Self> {
        if !crate::engine::is_in_map() {
            return None;
        }
        let address = CURRENT_COMMAND_GETTER.get().copied().flatten()?;
        let controller = crate::pawn::Pawn::local()?.controller()?;
        memory::read_ptr(controller)?;
        let get: unsafe extern "system" fn(usize, i32) -> usize = std::mem::transmute(address);
        let command = get(controller, sequence);
        if memory::read::<i32>(command.checked_add(CMD_COMMAND_NUMBER)?) != Some(sequence) {
            return None;
        }
        Self::from_raw(command)
    }

    /// Resolve only the command constructed by this CreateMove invocation.
    /// A still-readable preceding command is not an acceptable fallback.
    pub unsafe fn from_new_ring_command(before: (usize, i32), after: (usize, i32)) -> Option<Self> {
        if before.0 != after.0 || before.1.checked_add(1) != Some(after.1) {
            return None;
        }
        Self::from_ring_cursor(after)
    }

    /// Publish bounded analog movement after AA has chosen the wire frame.
    /// Existing pitch/yaw samples remain outside movement ownership.
    /// Allocation is completed before existing events are changed; failure rolls back size.
    pub fn movement_trajectory(self, moves: &[(f32, f32)], initial: (f32, f32)) -> bool {
        if moves.is_empty() || moves.len() > MAX_MOVEMENT_TRAJECTORY_STEPS {
            return false;
        }
        let mut timed = [(0.0f32, 0.0f32, 0.0f32); MAX_MOVEMENT_TRAJECTORY_STEPS];
        let n = moves.len() as f32;
        for (i, &(f, s)) in moves.iter().enumerate() {
            timed[i] = (i as f32 / n, f, s);
        }
        self.timed_movement_trajectory(&timed[..moves.len()], initial)
    }

    /// Publish `(segment_end, target_yaw_offset)` quantized air-strafe subticks for
    /// `sv_quantize_movement_input 1` + `sv_subtick_movement_view_angles 1` servers:
    /// holds the nearest 8-way digital base `(base_fwd, base_side)` while setting
    /// the subtick movement frame through cumulative yaw increments. Each sample
    /// closes its interval; the final sample must end at 1.0, without a restore slice.
    pub fn timed_quantized_strafe_trajectory(
        self,
        steps: &[(f32, f32)],
        base_axes: (f32, f32),
        initial: (f32, f32),
    ) -> bool {
        let indexed_attack = unsafe {
            let flags = read_command::<u32>(self.address + CMD_MESSAGE + PB_HAS_BITS).unwrap_or(0);
            (flags & 0x20 != 0
                && read_command::<i32>(self.address + CMD_ATTACK1_HISTORY).is_some_and(|i| i >= 0))
                || (flags & 0x40 != 0
                    && read_command::<i32>(self.address + CMD_ATTACK2_HISTORY)
                        .is_some_and(|i| i >= 0))
        };
        if indexed_attack
            || steps.is_empty()
            || steps.len() + 1 > MAX_SUBTICK_STEPS as usize
            || self.buttons() & (IN_ATTACK | IN_ATTACK2) != 0
            || ![initial.0, initial.1, base_axes.0, base_axes.1]
                .iter()
                .all(|v| v.is_finite())
            || base_axes.0.abs() > 1.001
            || base_axes.1.abs() > 1.001
            || steps.iter().any(|(w, y)| {
                !w.is_finite() || *w <= 0.0 || *w > 1.0 || !y.is_finite() || y.abs() > 180.1
            })
            || steps.windows(2).any(|pair| pair[0].0 >= pair[1].0)
            || steps.last().is_none_or(|step| step.0 != 1.0)
        {
            return false;
        }
        let Some(guard) = crate::mutation::acquire() else {
            return false;
        };
        unsafe {
            let field = self.base() + BASE_SUBTICK_FIELD;
            let count = read_command::<i32>(field + REPEATED_COUNT).unwrap_or(-1);
            let extra = steps.len() + 1; // zero-duration analog anchor, then segment ends
            if !(0..=MAX_SUBTICK_STEPS).contains(&count) {
                return false;
            }
            let old_entries = if count == 0 {
                Vec::new()
            } else {
                let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                    return false;
                };
                let Some(entries) = (0..count as usize)
                    .map(|i| read_command_ptr(rep + REPEATED_ELEMENTS + i * 8))
                    .collect::<Option<Vec<_>>>()
                else {
                    return false;
                };
                entries
            };
            let mut output = Vec::with_capacity(extra);
            for &step in &old_entries {
                let Some(flags) = read_command::<u32>(step + PB_HAS_BITS) else {
                    return false;
                };
                let Some(button) = read_command::<u64>(step + SUBTICK_BUTTON) else {
                    return false;
                };
                if button & !MOVEMENT_DIRECTION_MASK == 0 && flags & !0x5f == 0 {
                    output.push(step);
                    if output.len() == extra {
                        break;
                    }
                }
            }
            let needed = extra - output.len();
            if count as usize + needed > MAX_SUBTICK_STEPS as usize {
                return false;
            }
            let backup = CommandStateBackup::capture(self);
            let result = (|| -> bool {
                for _ in 0..needed {
                    if !self.push_subtick_button(0, 0.0, false) {
                        return false;
                    }
                }
                let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                    return false;
                };
                let Some(allocated) = (0..needed)
                    .map(|i| read_command_ptr(rep + REPEATED_ELEMENTS + (count as usize + i) * 8))
                    .collect::<Option<Vec<_>>>()
                else {
                    return false;
                };
                output.extend(allocated);
                let mut entries = old_entries;
                entries.extend(output);

                let mut discarded = Vec::new();
                let mut retained = Vec::new();
                for &step in &entries[..count as usize] {
                    let flags = read_command::<u32>(step + PB_HAS_BITS).unwrap_or(0);
                    let button = read_command::<u64>(step + SUBTICK_BUTTON).unwrap_or(0);
                    if button & !MOVEMENT_DIRECTION_MASK != 0 || flags & !0x5f != 0 {
                        retained.push(step);
                    } else {
                        discarded.push(step);
                    }
                }
                if retained.len() + extra > MAX_SUBTICK_STEPS as usize {
                    return false;
                }
                discarded.retain(|step| !entries[count as usize..].contains(step));
                for &step in &retained {
                    let flags = read_command::<u32>(step + PB_HAS_BITS).unwrap_or(0);
                    let button = read_command::<u64>(step + SUBTICK_BUTTON).unwrap_or(0);
                    if !(guard.write(step + SUBTICK_BUTTON, button & !MOVEMENT_DIRECTION_MASK)
                        && guard.write(step + SUBTICK_ANALOG_FORWARD, [0.0f32; 2])
                        && guard.write(step + PB_HAS_BITS, flags & !0x58)
                        && guard.write(step + PB_CACHED_BITS, 0u32))
                    {
                        return false;
                    }
                }
                // Analog deltas establish the pedal at t=0. Yaw increments belong
                // to interval END points, including t=1; repeating an absolute yaw
                // here rotates the accumulated wish frame farther on every slice.
                let anchor = entries[count as usize];
                if !(guard.write(anchor + SUBTICK_BUTTON, 0u64)
                    && guard.write(anchor + SUBTICK_PRESSED, false)
                    && guard.write(anchor + SUBTICK_WHEN, 0.0f32)
                    && guard.write(
                        anchor + SUBTICK_ANALOG_FORWARD,
                        [base_axes.0 - initial.0, base_axes.1 - initial.1],
                    )
                    && guard.write(anchor + SUBTICK_PITCH_DELTA, 0.0f32)
                    && guard.write(anchor + SUBTICK_YAW_DELTA, 0.0f32)
                    && guard.write(anchor + PB_HAS_BITS, 0x1cu32)
                    && guard.write(anchor + PB_CACHED_BITS, 0u32))
                {
                    return false;
                }
                let mut last_yaw = 0.0f32;
                let mut written = Vec::with_capacity(extra);
                written.push(anchor);
                for (i, &(when, target_yaw)) in steps.iter().enumerate() {
                    let target_yaw = crate::math::normalize_angle(target_yaw);
                    let step = entries[count as usize + i + 1];
                    if !(guard.write(step + SUBTICK_BUTTON, 0u64)
                        && guard.write(step + SUBTICK_PRESSED, false)
                        && guard.write(step + SUBTICK_WHEN, when)
                        && guard.write(step + SUBTICK_ANALOG_FORWARD, [0.0f32; 2])
                        && guard.write(step + SUBTICK_PITCH_DELTA, 0.0f32)
                        && guard.write(
                            step + SUBTICK_YAW_DELTA,
                            crate::math::angle_diff(target_yaw, last_yaw),
                        )
                        && guard.write(step + PB_HAS_BITS, 0x44u32)
                        && guard.write(step + PB_CACHED_BITS, 0u32))
                    {
                        return false;
                    }
                    last_yaw = target_yaw;
                    written.push(step);
                }

                retained.extend(written);
                entries = retained;
                entries.sort_by(|a, b| {
                    read_command::<f32>(*a + SUBTICK_WHEN)
                        .unwrap_or(0.0)
                        .total_cmp(&read_command::<f32>(*b + SUBTICK_WHEN).unwrap_or(0.0))
                });
                // A retained jump/pitch sample can split a planned air interval.
                // Give that earlier endpoint the interval's yaw too, then emit only
                // the remaining increment at its original end. Otherwise the first
                // half would run with the previous interval's direction.
                let mut accumulated = 0.0f32;
                for &step in &entries {
                    let when = read_command::<f32>(step + SUBTICK_WHEN).unwrap_or(0.0);
                    let target = if when <= 0.0 {
                        0.0
                    } else {
                        steps
                            .iter()
                            .find(|sample| sample.0 >= when)
                            .map_or(last_yaw, |sample| sample.1)
                    };
                    let flags = read_command::<u32>(step + PB_HAS_BITS).unwrap_or(0);
                    if !(guard.write(
                        step + SUBTICK_YAW_DELTA,
                        crate::math::angle_diff(target, accumulated),
                    ) && guard.write(step + PB_HAS_BITS, flags | 0x40))
                    {
                        return false;
                    }
                    accumulated = target;
                }
                let active_count = entries.len();
                entries.extend(discarded);
                for (i, step) in entries.into_iter().enumerate() {
                    if !guard.write(rep + REPEATED_ELEMENTS + i * 8, step) {
                        return false;
                    }
                }
                if !guard.write(field + REPEATED_COUNT, active_count as i32) {
                    return false;
                }
                self.set_forward_move(base_axes.0)
                    && self.set_side_move(base_axes.1)
                    && self.sync_movement_buttons()
            })();
            if !result {
                backup.restore();
            }
            result
        }
    }

    /// Publish explicitly timed `(when, forward, side)` analog movement subticks.
    /// Used by the dump-ported movement controllers (0x2cd860, 0x2cdde0, 0x2d0840, 0x2d0e80, 0x2d1490)
    /// that quantize transition fractions onto the 1/64 subtick grid.
    pub fn timed_movement_trajectory(self, moves: &[(f32, f32, f32)], initial: (f32, f32)) -> bool {
        let indexed_attack = unsafe {
            let flags = read_command::<u32>(self.address + CMD_MESSAGE + PB_HAS_BITS).unwrap_or(0);
            (flags & 0x20 != 0
                && read_command::<i32>(self.address + CMD_ATTACK1_HISTORY).is_some_and(|i| i >= 0))
                || (flags & 0x40 != 0
                    && read_command::<i32>(self.address + CMD_ATTACK2_HISTORY)
                        .is_some_and(|i| i >= 0))
        };
        if indexed_attack
            || moves.is_empty()
            || moves.len() > MAX_MOVEMENT_TRAJECTORY_STEPS
            || self.buttons() & (IN_ATTACK | IN_ATTACK2) != 0
            || ![initial.0, initial.1].iter().all(|v| v.is_finite())
            || moves.iter().any(|(w, f, s)| {
                !w.is_finite()
                    || !(0.0..=1.0).contains(w)
                    || !f.is_finite()
                    || !s.is_finite()
                    || f.abs() > 1.001
                    || s.abs() > 1.001
            })
        {
            return false;
        }
        unsafe {
            let field = self.base() + BASE_SUBTICK_FIELD;
            let count = read_command::<i32>(field + REPEATED_COUNT).unwrap_or(-1);
            let extra = moves.len();
            if !(0..=MAX_SUBTICK_STEPS).contains(&count) {
                return false;
            }
            let old_entries = if count == 0 {
                Vec::new()
            } else {
                let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                    return false;
                };
                let Some(entries) = (0..count as usize)
                    .map(|i| read_command_ptr(rep + REPEATED_ELEMENTS + i * 8))
                    .collect::<Option<Vec<_>>>()
                else {
                    return false;
                };
                entries
            };
            let mut output = Vec::with_capacity(extra);
            for &step in &old_entries {
                let Some(flags) = read_command::<u32>(step + PB_HAS_BITS) else {
                    return false;
                };
                let Some(button) = read_command::<u64>(step + SUBTICK_BUTTON) else {
                    return false;
                };
                if button & !MOVEMENT_DIRECTION_MASK == 0 && flags & !0x1f == 0 {
                    output.push(step);
                    if output.len() == extra {
                        break;
                    }
                }
            }
            let needed = extra - output.len();
            if count as usize + needed > MAX_SUBTICK_STEPS as usize {
                return false;
            }
            let backup = CommandStateBackup::capture(self);
            let written = (|| -> bool {
                for _ in 0..needed {
                    if !self.push_subtick_button(0, 0.0, false) {
                        return false;
                    }
                }
                let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                    return false;
                };
                let Some(allocated) = (0..needed)
                    .map(|i| read_command_ptr(rep + REPEATED_ELEMENTS + (count as usize + i) * 8))
                    .collect::<Option<Vec<_>>>()
                else {
                    return false;
                };
                output.extend(allocated);
                let mut entries = old_entries;
                entries.extend(output);
                self.write_timed_movement_trajectory(rep, entries, count as usize, moves, initial)
            })();
            if !written {
                backup.restore();
            }
            written
        }
    }

    #[cfg(test)]
    unsafe fn write_movement_trajectory(
        self,
        rep: usize,
        entries: Vec<usize>,
        count: usize,
        moves: &[(f32, f32)],
        initial: (f32, f32),
    ) -> bool {
        if moves.is_empty() || moves.len() > MAX_MOVEMENT_TRAJECTORY_STEPS {
            return false;
        }
        let mut timed = [(0.0f32, 0.0f32, 0.0f32); MAX_MOVEMENT_TRAJECTORY_STEPS];
        let n = moves.len() as f32;
        for (i, &(f, s)) in moves.iter().enumerate() {
            timed[i] = (i as f32 / n, f, s);
        }
        self.write_timed_movement_trajectory(rep, entries, count, &timed[..moves.len()], initial)
    }

    unsafe fn write_timed_movement_trajectory(
        self,
        rep: usize,
        mut entries: Vec<usize>,
        count: usize,
        moves: &[(f32, f32, f32)],
        initial: (f32, f32),
    ) -> bool {
        if entries.len() != count + moves.len()
            || count > MAX_SUBTICK_STEPS as usize
            || moves.is_empty()
        {
            return false;
        }
        // Replace movement-owned events on repeated prediction of the same command.
        // Keep action buttons, pitch and unknown fields; retain unused arena objects
        // after the active range so the native repeated-field allocator can reuse them.
        let backup = CommandStateBackup::capture(self);
        let written = (|| -> bool {
            let mut discarded = Vec::new();
            let mut retained = Vec::new();
            for &step in &entries[..count] {
                let flags = read_command::<u32>(step + PB_HAS_BITS).unwrap_or(0);
                let button = read_command::<u64>(step + SUBTICK_BUTTON).unwrap_or(0);
                if button & !MOVEMENT_DIRECTION_MASK != 0 || flags & !0x1f != 0 {
                    retained.push(step);
                } else {
                    discarded.push(step);
                }
            }
            if retained.len() + moves.len() > MAX_SUBTICK_STEPS as usize {
                return false;
            }
            // Reused movement messages must not also survive after the active range:
            // the native allocator could otherwise hand out a still-active message.
            discarded.retain(|step| !entries[count..].contains(step));
            for &step in &retained {
                let flags = read_command::<u32>(step + PB_HAS_BITS).unwrap_or(0);
                let button = read_command::<u64>(step + SUBTICK_BUTTON).unwrap_or(0);
                if !(guarded_write(step + SUBTICK_BUTTON, button & !MOVEMENT_DIRECTION_MASK)
                    && guarded_write(step + SUBTICK_ANALOG_FORWARD, [0.0f32; 2])
                    && guarded_write(step + PB_HAS_BITS, flags & !0x18)
                    && guarded_write(step + PB_CACHED_BITS, 0u32))
                {
                    return false;
                }
            }
            let mut previous = initial;
            for (i, &(when, f, s)) in moves.iter().enumerate() {
                let step = entries[count as usize + i];
                if !(guarded_write(step + SUBTICK_BUTTON, 0u64)
                    && guarded_write(step + SUBTICK_PRESSED, false)
                    && guarded_write(step + SUBTICK_WHEN, when.clamp(0.0, LAST_SUBTICK_WHEN))
                    && guarded_write(step + SUBTICK_ANALOG_FORWARD, [0.0f32; 2])
                    && guarded_write(step + SUBTICK_YAW_DELTA, 0.0f32)
                    && guarded_write(step + PB_CACHED_BITS, 0u32)
                    && guarded_write(step + SUBTICK_YAW_DELTA, 0.0f32)
                    && guarded_write(
                        step + SUBTICK_ANALOG_FORWARD,
                        [f - previous.0, s - previous.1],
                    )
                    && guarded_write(
                        step + PB_HAS_BITS,
                        SUBTICK_BUTTON_BITS | SUBTICK_ANALOG_BITS,
                    ))
                {
                    return false;
                }
                previous = (f, s);
            }
            retained.extend_from_slice(&entries[count..]);
            entries = retained;
            let anchor = entries.remove(entries.len() - moves.len());
            entries.insert(0, anchor);
            entries.sort_by(|a, b| {
                read_command::<f32>(*a + SUBTICK_WHEN)
                    .unwrap_or(0.0)
                    .total_cmp(&read_command::<f32>(*b + SUBTICK_WHEN).unwrap_or(0.0))
            });
            let active_count = entries.len();
            entries.extend(discarded);
            for (i, step) in entries.into_iter().enumerate() {
                if !guarded_write(rep + REPEATED_ELEMENTS + i * 8, step) {
                    return false;
                }
            }
            if !guarded_write(
                self.base() + BASE_SUBTICK_FIELD + REPEATED_COUNT,
                active_count as i32,
            ) {
                return false;
            }
            let terminal = *moves.last().unwrap();
            self.set_forward_move(terminal.1) && self.set_side_move(terminal.2)
        })();
        if !written {
            backup.restore();
        }
        written
    }
    /// Only these fields enter the native move-CRC payload.
    pub fn crc_state(self) -> Option<([u64; 3], [u32; 3])> {
        unsafe {
            read_command_ptr(self.base() + BASE_BUTTON_STATE)?;
            let buttons = read_command::<[u64; 3]>(self.address + CMD_BUTTONS + CMD_BUTTON_VALUE)?;
            let angles = read_command_ptr(self.base() + BASE_VIEW_ANGLES)?;
            Some((buttons, read_command::<[u32; 3]>(angles + PB_ANGLE_VALUE)?))
        }
    }
    /// # Safety
    /// Address and its child protobuf objects must be live engine-owned command
    /// data for this tick. Do not retain this value after the callback returns.
    pub unsafe fn from_raw(address: usize) -> Option<Self> {
        if address == 0 {
            return None;
        }
        // Validate the entry pointer with an OS copy before using the scoped
        // native command reader. Caller still guarantees callback lifetime.
        let base = memory::read_ptr(address.checked_add(CMD_BASE_CMD)?)?;
        if base == 0 {
            return None;
        }
        Some(Self { address })
    }

    pub fn crc_ready(self) -> bool {
        crc::ready(self)
    }
    pub fn finalize_crc(self) -> bool {
        self.touch_base() && crc::finalize(self)
    }

    /// standard-model movement writes base `forwardmove`/`leftmove` directly.
    /// While this command owns base movement, `finalize_subtick_movement` and
    /// `publish_movement` leave those axes exactly as written.
    pub fn mark_base_movement_owner(self) {
        if self.address != 0 {
            BASE_MOVEMENT_OWNER.store(self.address, std::sync::atomic::Ordering::SeqCst);
        }
    }
    pub fn clear_base_movement_owner(self) {
        BASE_MOVEMENT_OWNER.store(0, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn is_base_movement_owner(self) -> bool {
        self.address != 0
            && BASE_MOVEMENT_OWNER.load(std::sync::atomic::Ordering::SeqCst) == self.address
    }

    /// Actual stored move-CRC string length/hash; no network acknowledgement is implied.
    pub fn move_crc_state(self) -> Option<(usize, u64)> {
        crc::stored_state(self)
    }

    /// Mirrors csgo_usercmd_pb::mutable_base without mutating read-only accessors.
    fn touch_base(self) -> bool {
        let base = self.base();
        if base == 0 {
            return false;
        }
        unsafe {
            let parent = self.address + CMD_MESSAGE;
            let Some(bits) = read_command::<u32>(parent + PB_HAS_BITS) else {
                return false;
            };
            guarded_write(parent + PB_HAS_BITS, bits | 1)
        }
    }

    /// Read-only raw protobuf metadata: base bits/size, parent bits/size,
    /// repeated current size and allocated message count. These are not wire bytes.
    pub fn protobuf_metadata(self) -> Option<[u32; 6]> {
        unsafe {
            let base = self.base();
            if base == 0 {
                return None;
            }
            let field = base + BASE_SUBTICK_FIELD;
            let count = read_command::<i32>(field + REPEATED_COUNT)?;
            if !(0..=MAX_SUBTICK_STEPS).contains(&count) {
                return None;
            }
            let allocated = match read_command_ptr(field + REPEATED_REP) {
                Some(rep) => read_command::<u32>(rep)?,
                None if count == 0 => 0,
                None => return None,
            };
            if count as u32 > allocated {
                return None;
            }
            Some([
                read_command(base + PB_HAS_BITS)?,
                read_command(base + PB_CACHED_BITS)?,
                read_command(self.address + CMD_MESSAGE + PB_HAS_BITS)?,
                read_command(self.address + CMD_MESSAGE + PB_CACHED_BITS)?,
                count as u32,
                allocated,
            ])
        }
    }

    /// Hash of live movement fields and events for late-overwrite detection.
    /// This is an in-memory read-back, not a native serialized payload or server ack.
    pub fn movement_fingerprint(self) -> Option<u64> {
        let mut hash = 0xcbf29ce484222325u64;
        let mut mix = |word: u64| {
            hash = (hash ^ word).wrapping_mul(0x100000001b3);
        };
        let metadata = self.protobuf_metadata()?;
        mix(self.forward_move().to_bits() as u64);
        mix(self.side_move().to_bits() as u64);
        mix(self.buttons());
        mix(self.base_buttons());
        let angles = self.view_angles()?;
        for angle in [angles.pitch, angles.yaw, angles.roll] {
            mix(angle.to_bits() as u64);
        }
        mix(metadata[4] as u64);
        unsafe {
            let field = self.base() + BASE_SUBTICK_FIELD;
            if metadata[4] != 0 {
                let rep = read_command_ptr(field + REPEATED_REP)?;
                for i in 0..metadata[4] as usize {
                    let step = read_command_ptr(rep + REPEATED_ELEMENTS + i * 8)?;
                    mix(read_command::<u32>(step + PB_HAS_BITS)? as u64);
                    mix(read_command::<u64>(step + SUBTICK_BUTTON)?);
                    mix(read_command::<u8>(step + SUBTICK_PRESSED)? as u64);
                    for offset in [
                        SUBTICK_WHEN,
                        SUBTICK_ANALOG_FORWARD,
                        SUBTICK_ANALOG_LEFT,
                        SUBTICK_YAW_DELTA,
                    ] {
                        mix(read_command::<u32>(step + offset)? as u64);
                    }
                }
            }
        }
        Some(hash)
    }

    #[inline]
    pub fn address(self) -> usize {
        self.address
    }

    pub fn command_number(self) -> i64 {
        unsafe { memory::read(self.address + CMD_COMMAND_NUMBER).unwrap_or(0) }
    }

    /// 1:1 with Command system:
    /// (`cmd/core/systems/impl/input.cpp:347-350`): CS2 marks a prebuilt
    /// "subtick overwrite" command by writing `2` to the command-type word at
    /// `cmd+0x94` (`client.dll` CreateMove RVA 0xB606B1 does the same read).
    /// Such a command must not be run through the build pipeline.
    pub fn is_subtick_overwrite(self) -> bool {
        unsafe { read_command::<i32>(self.address + CMD_COMMAND_TYPE) == Some(2) }
    }

    /// Live subtick-move count from the base message (`-1` when unreadable).
    /// Diagnostic read-back only; mirrors `subtick` `subtick_moves_size()`.
    pub fn subtick_count(self) -> i32 {
        unsafe {
            let base = self.base();
            if base == 0 {
                return -1;
            }
            read_command::<i32>(base + BASE_SUBTICK_FIELD + REPEATED_COUNT).unwrap_or(-1)
        }
    }

    /// Highest valid non-movement event time already present in the command.
    /// Movement producers use the next 1/64 slot so a new trajectory never
    /// overlaps a jump, duck, or another feature's subtick event, while their
    /// own analog/yaw events remain reusable on command replay.
    pub fn max_non_movement_subtick_when(self) -> Option<f32> {
        unsafe {
            let base = self.base();
            if base == 0 {
                return None;
            }
            let field = base + BASE_SUBTICK_FIELD;
            let count = read_command::<i32>(field + REPEATED_COUNT)?;
            if !(0..=MAX_SUBTICK_STEPS).contains(&count) || count == 0 {
                return None;
            }
            let rep = read_command_ptr(field + REPEATED_REP)?;
            let mut max_when = None;
            for index in 0..count as usize {
                let step = read_command_ptr(rep + REPEATED_ELEMENTS + index * 8)?;
                let flags = read_command::<u32>(step + PB_HAS_BITS)?;
                let button = read_command::<u64>(step + SUBTICK_BUTTON)?;
                if button & !MOVEMENT_DIRECTION_MASK == 0 && flags & !0x58 == 0 {
                    continue;
                }
                let when = read_command::<f32>(step + SUBTICK_WHEN)?;
                if when.is_finite() && (0.0..=1.0).contains(&when) {
                    max_when = Some(max_when.map_or(when, |max: f32| max.max(when)));
                }
            }
            max_when
        }
    }

    /// Raw `base.nHasBits` word (`0` when unreadable). Diagnostic read-back only.
    pub fn base_has_bits(self) -> u32 {
        unsafe { read_command::<u32>(self.base() + BASE_HAS_BITS).unwrap_or(0) }
    }

    /// Clear all three button copies and matching queued subtick events (Source 2 layout).
    pub fn clear_button_events(self, bits: u64) {
        let Some(guard) = crate::mutation::acquire() else {
            return;
        };
        unsafe {
            let mut ok = true;
            for i in 0..3 {
                let address = self.address + CMD_BUTTONS + CMD_BUTTON_VALUE + i * 8;
                if let Some(value) = read_command::<u64>(address) {
                    ok &= guard.write(address, value & !bits);
                }
            }
            let base = self.base();
            if base == 0 {
                return;
            }
            if let Some(pb) = read_command_ptr(base + BASE_BUTTON_STATE) {
                for i in 0..3 {
                    if let Some(value) = read_command::<u64>(pb + PB_BUTTON_VALUE + i * 8) {
                        ok &= guard.write(pb + PB_BUTTON_VALUE + i * 8, value & !bits);
                    }
                }
                if ok {
                    ok &= try_set_bits(pb, 7);
                    ok &= try_set_bits(base, BASE_BITS_BUTTON_PB);
                }
            }
            let field = base + BASE_SUBTICK_FIELD;
            let count = read_command::<i32>(field + REPEATED_COUNT).unwrap_or(0);
            if !(0..=MAX_SUBTICK_STEPS).contains(&count) {
                return;
            }
            let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                return;
            };
            for i in 0..count as usize {
                let Some(step) = read_command_ptr(rep + REPEATED_ELEMENTS + i * 8) else {
                    continue;
                };
                if let Some(button) = read_command::<u64>(step + SUBTICK_BUTTON) {
                    if button & bits != 0 {
                        let remaining = button & !bits;
                        let wrote = guard.write(step + SUBTICK_BUTTON, remaining);
                        ok &= wrote;
                        if wrote {
                            if remaining == 0 {
                                ok &= guard.write(step + SUBTICK_PRESSED, false);
                            }
                            ok &= try_set_bits(step, 3);
                        }
                    }
                }
            }
            // Void API retained for callers; write failures are best-effort.
            let _ = ok;
        }
    }

    /// Allocate via the engine's protobuf arena, never the Rust allocator.
    /// Copies only movement-button subticks; no pointer or protobuf arena escapes.
    pub fn movement_steps(self, mask: u64) -> Vec<(u64, f32, bool)> {
        let mut steps = Vec::new();
        unsafe {
            let base = self.base();
            if base == 0 {
                return steps;
            }
            let field = base + BASE_SUBTICK_FIELD;
            let count = read_command::<i32>(field + REPEATED_COUNT).unwrap_or(-1);
            if !(0..=MAX_SUBTICK_STEPS).contains(&count) {
                return steps;
            }
            let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                return steps;
            };
            for i in 0..count as usize {
                let Some(step) = read_command_ptr(rep + REPEATED_ELEMENTS + i * 8) else {
                    continue;
                };
                let button = read_command::<u64>(step + SUBTICK_BUTTON).unwrap_or(0) & mask;
                let when = read_command::<f32>(step + SUBTICK_WHEN).unwrap_or(f32::NAN);
                let pressed = read_command::<u8>(step + SUBTICK_PRESSED).unwrap_or(0) != 0;
                if button != 0 && when.is_finite() && (0.0..=1.0).contains(&when) {
                    steps.push((button, when, pressed));
                }
            }
        }
        steps
    }

    /// Reuse an identical button event, or its neutralized slot after a clear.
    /// Movement trajectory allocation (button=0) must always append distinct steps.
    fn reuse_button_subtick(
        self,
        button: u64,
        when: f32,
        pressed: bool,
        guard: &crate::mutation::MutationGuard,
    ) -> Option<bool> {
        if button == 0 || !when.is_finite() {
            return None;
        }
        let when = when.clamp(0.0, LAST_SUBTICK_WHEN);
        unsafe {
            let base = self.base();
            if base == 0 {
                return None;
            }
            let field = base + BASE_SUBTICK_FIELD;
            let count = read_command::<i32>(field + REPEATED_COUNT)?;
            if !(0..=MAX_SUBTICK_STEPS).contains(&count) {
                return None;
            }
            let rep = read_command_ptr(field + REPEATED_REP)?;
            for index in 0..count as usize {
                let step = read_command_ptr(rep + REPEATED_ELEMENTS + index * 8)?;
                let flags = read_command::<u32>(step + PB_HAS_BITS)?;
                let old_button = read_command::<u64>(step + SUBTICK_BUTTON)?;
                let reusable =
                    old_button == button || (old_button == 0 && flags & !SUBTICK_BUTTON_BITS == 0);
                if reusable && read_command::<f32>(step + SUBTICK_WHEN) == Some(when) {
                    return Some(
                        guard.write(step + SUBTICK_BUTTON, button)
                            && guard.write(step + SUBTICK_PRESSED, pressed)
                            && guard.write(step + PB_HAS_BITS, flags | SUBTICK_BUTTON_BITS)
                            && guard.write(step + PB_CACHED_BITS, 0u32),
                    );
                }
            }
        }
        None
    }

    /// Autostop owns analog movement for this command; retain jump/actions and
    /// real mouse yaw/pitch while removing queued analog movement changes.
    pub fn clear_analog_movement_events(self) -> bool {
        let Some(guard) = crate::mutation::acquire() else {
            return false;
        };
        unsafe {
            let base = self.base();
            if base == 0 {
                return false;
            }
            let field = base + BASE_SUBTICK_FIELD;
            let count = read_command::<i32>(field + REPEATED_COUNT).unwrap_or(-1);
            if !(0..=MAX_SUBTICK_STEPS).contains(&count) {
                return false;
            }
            if count == 0 {
                return true;
            }
            let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                return false;
            };
            for index in 0..count as usize {
                let Some(step) = read_command_ptr(rep + REPEATED_ELEMENTS + index * 8) else {
                    return false;
                };
                let Some(flags) = read_command::<u32>(step + PB_HAS_BITS) else {
                    return false;
                };
                if flags & SUBTICK_ANALOG_BITS != 0
                    && (!guard.write(step + SUBTICK_ANALOG_FORWARD, [0.0f32; 2])
                        || !guard.write(step + PB_HAS_BITS, flags & !SUBTICK_ANALOG_BITS)
                        || !guard.write(step + PB_CACHED_BITS, 0u32))
                {
                    return false;
                }
            }
        }
        true
    }

    /// Reserve all native edges before replacing jump input. A grounded retry
    /// releases at tick start and presses later in the same command.
    pub fn write_jump(self, down: bool, changed: bool, when: f32) -> bool {
        self.write_jump_cycle(down, changed, when, false)
    }

    /// Replace jump state independently for held button word and subtick edge.
    /// Ground jump uses `(true, Some((true, 0.0)))`; air release uses `(false, Some((false, 0.0)))`;
    /// CS2 `sv_legacy_jump 0` modern jump: clears `IN_JUMP` on `CInButtonState` and
    /// appends a clean press+release subtick pair (`0.0` -> `0.999`) on the landing tick.
    pub fn push_subtick_jump_pair(self) -> bool {
        let backup = unsafe { CommandStateBackup::capture(self) };
        self.clear_button_events(IN_JUMP);
        let scroll = self.set_scroll_button(IN_JUMP, true);
        let pressed = self.append_subtick_button(IN_JUMP, 0.0, true);
        let released = self.append_subtick_button(IN_JUMP, 0.999, false);
        let ok = scroll && pressed && released;
        if !ok {
            unsafe { backup.restore() };
        }
        ok
    }

    /// air predicted landing uses `(false, Some((true, when)))` so an early prediction
    /// never leaves `IN_JUMP` held across the tick boundary.
    pub fn write_jump_subtick(self, held: bool, edge: Option<(bool, f32)>) -> bool {
        if let Some((_, when)) = edge {
            if !when.is_finite() || !(0.0..1.0).contains(&when) {
                return false;
            }
        }
        let Some(guard) = crate::mutation::acquire() else {
            return false;
        };
        unsafe {
            let base = self.base();
            if base == 0 {
                return false;
            }
            let backup = CommandStateBackup::capture(self);
            let result = (|| -> bool {
                let field = base + BASE_SUBTICK_FIELD;
                let mut step = 0usize;
                if let Some((_, when)) = edge {
                    let Some(count) = read_command::<i32>(field + REPEATED_COUNT) else {
                        return false;
                    };
                    if !(0..=MAX_SUBTICK_STEPS).contains(&count) {
                        return false;
                    }
                    if let Some(rep) = read_command_ptr(field + REPEATED_REP) {
                        for i in 0..count as usize {
                            let Some(candidate) = read_command_ptr(rep + REPEATED_ELEMENTS + i * 8)
                            else {
                                return false;
                            };
                            if read_command::<u64>(candidate + SUBTICK_BUTTON) == Some(IN_JUMP)
                                && read_command::<u32>(candidate + PB_HAS_BITS)
                                    .is_some_and(|v| v & !7 == 0)
                            {
                                step = candidate;
                                break;
                            }
                        }
                    }
                    if step == 0 {
                        let Some(index) = read_command::<i32>(field + REPEATED_COUNT) else {
                            return false;
                        };
                        if !self.push_subtick_button(0, when, false) {
                            return false;
                        }
                        let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                            return false;
                        };
                        let Some(allocated) =
                            read_command_ptr(rep + REPEATED_ELEMENTS + index as usize * 8)
                        else {
                            return false;
                        };
                        step = allocated;
                    }
                }
                self.clear_button_events(IN_JUMP);
                if !self.set_button(IN_JUMP, held) {
                    return false;
                }
                if let Some((pressed, when)) = edge {
                    let Some(pb) = read_command_ptr(base + BASE_BUTTON_STATE) else {
                        return false;
                    };
                    for address in [
                        self.address + CMD_BUTTONS + CMD_BUTTON_VALUE + 8,
                        pb + PB_BUTTON_VALUE + 8,
                    ] {
                        let Some(value) = read_command::<u64>(address) else {
                            return false;
                        };
                        if !guard.write(address, value | IN_JUMP) {
                            return false;
                        }
                    }
                    if !guard.write(step + SUBTICK_BUTTON, IN_JUMP)
                        || !guard.write(step + SUBTICK_PRESSED, pressed)
                        || !guard.write(step + SUBTICK_WHEN, when)
                        || !guard.write(step + PB_HAS_BITS, 7u32)
                        || !guard.write(step + PB_CACHED_BITS, 0u32)
                        || !guard.write(base + PB_CACHED_BITS, 0u32)
                    {
                        return false;
                    }
                }
                self.sort_subtick_events(&guard)
            })();
            if !result {
                backup.restore();
            }
            result
        }
    }

    pub fn write_jump_cycle(self, down: bool, changed: bool, when: f32, repress: bool) -> bool {
        self.write_jump_cycle_inner(down, changed, when, repress, None)
    }

    /// Command pipeline: keep native changed/scroll masks; transitions live in steps.
    pub fn write_bhop_jump(self, held: bool, landing: Option<f32>) -> bool {
        let when = landing.unwrap_or(0.0);
        self.write_jump_cycle_inner(
            landing.is_some(),
            landing.is_some(),
            when,
            landing.is_some() && when > 1.0 / 64.0,
            Some(held),
        )
    }

    fn write_jump_cycle_inner(
        self,
        down: bool,
        changed: bool,
        when: f32,
        repress: bool,
        native_held: Option<bool>,
    ) -> bool {
        if !when.is_finite()
            || !(0.0..1.0).contains(&when)
            || (repress && (!down || !changed || when <= 0.0))
        {
            return false;
        }
        let Some(guard) = crate::mutation::acquire() else {
            return false;
        };
        unsafe {
            let native_masks = if native_held.is_some() {
                let Some(masks) =
                    read_command::<[u64; 3]>(self.address + CMD_BUTTONS + CMD_BUTTON_VALUE)
                else {
                    return false;
                };
                Some(masks)
            } else {
                None
            };
            let backup = CommandStateBackup::capture(self);
            let result = (|| -> bool {
                let field = self.base() + BASE_SUBTICK_FIELD;
                let needed = if changed { 1 + usize::from(repress) } else { 0 };
                let mut steps = [0usize; 2];
                let mut reserved = 0;
                let Some(count) = read_command::<i32>(field + REPEATED_COUNT) else {
                    return false;
                };
                if !(0..=MAX_SUBTICK_STEPS).contains(&count) {
                    return false;
                }
                if let Some(rep) = read_command_ptr(field + REPEATED_REP) {
                    for i in 0..count as usize {
                        if reserved == needed {
                            break;
                        }
                        let Some(step) = read_command_ptr(rep + REPEATED_ELEMENTS + i * 8) else {
                            return false;
                        };
                        let bits = read_command::<u32>(step + PB_HAS_BITS).unwrap_or(u32::MAX);
                        let reusable = bits & !7 == 0
                            || (native_held.is_some()
                                && bits & !(7 | SUBTICK_ANALOG_BITS) == 0
                                && read_command::<[f32; 2]>(step + SUBTICK_ANALOG_FORWARD)
                                    == Some([0.0; 2]));
                        if read_command::<u64>(step + SUBTICK_BUTTON) == Some(IN_JUMP) && reusable {
                            steps[reserved] = step;
                            reserved += 1;
                        }
                    }
                }
                while reserved < needed {
                    let Some(index) = read_command::<i32>(field + REPEATED_COUNT) else {
                        return false;
                    };
                    if !self.push_subtick_button(0, when, false) {
                        return false;
                    }
                    let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                        return false;
                    };
                    let Some(step) = read_command_ptr(rep + REPEATED_ELEMENTS + index as usize * 8)
                    else {
                        return false;
                    };
                    steps[reserved] = step;
                    reserved += 1;
                }
                self.clear_button_events(IN_JUMP);
                if !self.set_button(IN_JUMP, native_held.unwrap_or(down)) {
                    return false;
                }
                if let Some(masks) = native_masks {
                    let Some(pb) = read_command_ptr(self.base() + BASE_BUTTON_STATE) else {
                        return false;
                    };
                    for i in 1..3 {
                        for address in [
                            self.address + CMD_BUTTONS + CMD_BUTTON_VALUE + i * 8,
                            pb + PB_BUTTON_VALUE + i * 8,
                        ] {
                            let Some(value) = read_command::<u64>(address) else {
                                return false;
                            };
                            if !guard.write(address, (value & !IN_JUMP) | (masks[i] & IN_JUMP)) {
                                return false;
                            }
                        }
                    }
                } else if changed {
                    let Some(pb) = read_command_ptr(self.base() + BASE_BUTTON_STATE) else {
                        return false;
                    };
                    for address in [
                        self.address + CMD_BUTTONS + CMD_BUTTON_VALUE + 8,
                        pb + PB_BUTTON_VALUE + 8,
                    ] {
                        let Some(value) = read_command::<u64>(address) else {
                            return false;
                        };
                        if !guard.write(address, value | IN_JUMP) {
                            return false;
                        }
                    }
                }
                for (i, &step) in steps[..needed].iter().enumerate() {
                    let release = repress && i == 0;
                    if !guard.write(step + SUBTICK_BUTTON, IN_JUMP)
                        || !guard.write(step + SUBTICK_PRESSED, !release && down)
                        || !guard.write(
                            step + SUBTICK_WHEN,
                            if release {
                                (when - 1.0 / 64.0).max(0.0)
                            } else {
                                when
                            },
                        )
                        || !guard.write(step + SUBTICK_ANALOG_FORWARD, [0.0f32; 2])
                        || !guard.write(
                            step + PB_HAS_BITS,
                            if native_held.is_some() {
                                7 | SUBTICK_ANALOG_BITS
                            } else {
                                7
                            },
                        )
                        || !guard.write(step + PB_CACHED_BITS, 0u32)
                    {
                        return false;
                    }
                }
                self.sort_subtick_events(&guard)
            })();
            if !result {
                backup.restore();
            }
            result
        }
    }

    pub fn push_subtick_button(self, button: u64, when: f32, pressed: bool) -> bool {
        self.push_subtick_button_inner(button, when, pressed, true)
    }

    /// Always appends a distinct subtick button step (like subtick `acquire_subtick_step`)
    /// without overwriting an earlier step for the same button (needed for release+press pairs).
    pub fn append_subtick_button(self, button: u64, when: f32, pressed: bool) -> bool {
        self.push_subtick_button_inner(button, when, pressed, false)
    }

    fn push_subtick_button_inner(
        self,
        button: u64,
        when: f32,
        pressed: bool,
        allow_reuse: bool,
    ) -> bool {
        let Some(guard) = crate::mutation::acquire() else {
            return false;
        };
        if crate::modules::build_supported() != Some(true) || !when.is_finite() {
            return false;
        }
        if allow_reuse {
            let backup = unsafe { SubtickStateBackup::capture(self.base()) };
            if let Some(written) = self.reuse_button_subtick(button, when, pressed, &guard) {
                if !written || !self.sort_subtick_events(&guard) {
                    unsafe { backup.restore() };
                    return false;
                }
                return true;
            }
        }
        if !initialize_subtick() {
            return false;
        }
        let Some((alloc, push)) = SUBTICK_FUNCTIONS.get().copied().flatten() else {
            return false;
        };
        unsafe {
            let base = self.base();
            if base == 0 {
                return false;
            }
            let field = base + BASE_SUBTICK_FIELD;
            let count = read_command::<i32>(field + REPEATED_COUNT).unwrap_or(-1);
            if !(0..MAX_SUBTICK_STEPS).contains(&count) {
                return false;
            }
            let rep = read_command_ptr(field + REPEATED_REP).unwrap_or(0);
            let capacity = read_command::<i32>(rep).unwrap_or(0);
            let reuse = rep != 0 && count < capacity;
            let step = if reuse {
                let Some(step) = read_command_ptr(rep + REPEATED_ELEMENTS + count as usize * 8)
                else {
                    return false;
                };
                step
            } else {
                // Native 4F8D00 has an explicit null-arena allocation path.
                let Some(step) =
                    allocate_subtick(field, std::mem::transmute(alloc), std::mem::transmute(push))
                else {
                    return false;
                };
                step
            };
            // One guarded OS copy checks the whole live arena message and keeps
            // its previous bytes for best-effort rollback. Avoid two VirtualQuery
            // walks per reused step on every airborne command.
            let Some(old_step) = memory::read::<[u8; SUBTICK_MESSAGE_SIZE]>(step) else {
                return false;
            };
            // Preserve the protobuf header/arena, clear the reused payload and flags.
            // Publish the repeated count only after every payload write succeeded.
            let wrote_step = guard.write(step + SUBTICK_BUTTON, [0u8; 32])
                && guard.write(
                    step + PB_HAS_BITS,
                    SUBTICK_BUTTON_BITS | SUBTICK_ANALOG_BITS,
                )
                && guard.write(step + SUBTICK_BUTTON, button)
                && guard.write(step + SUBTICK_PRESSED, pressed)
                && guard.write(step + SUBTICK_WHEN, when.clamp(0.0, LAST_SUBTICK_WHEN));
            if !wrote_step {
                let _ = guard.write(step, old_step);
                if !reuse {
                    let _ = guard.write(field + REPEATED_COUNT, count);
                }
                return false;
            }
            if reuse && !guard.write(field + REPEATED_COUNT, count + 1) {
                let _ = guard.write(step, old_step);
                return false;
            }
            // Trajectory allocation (button=0) relies on appended indices and
            // sorts after filling all steps. Standalone actions sort here.
            if button != 0 && !self.sort_subtick_events(&guard) {
                let _ = guard.write(step, old_step);
                let _ = guard.write(field + REPEATED_COUNT, count);
                return false;
            }
            true
        }
    }

    /// Clears non-attack button and view-angle bits on engine-generated subtick
    /// moves in place, 1:1 with `wallbang-main/project/core/systems/impl/input.cpp:166-186`.
    pub fn desubtick(self) -> bool {
        let Some(guard) = crate::mutation::acquire() else {
            return false;
        };
        if crate::modules::build_supported() != Some(true) {
            return false;
        }
        unsafe {
            let base = self.base();
            if base == 0 {
                return false;
            }
            let field = base + BASE_SUBTICK_FIELD;
            let Some(count) = read_command::<i32>(field + REPEATED_COUNT)
                .filter(|count| (0..=MAX_SUBTICK_STEPS).contains(count))
            else {
                return false;
            };
            if count == 0 {
                return true;
            }
            let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                return false;
            };
            for index in 0..count as usize {
                let Some(step) = read_command_ptr(rep + REPEATED_ELEMENTS + index * 8) else {
                    return false;
                };
                let Some(flags) = read_command::<u32>(step + PB_HAS_BITS) else {
                    return false;
                };
                if flags & 0x1 == 0 {
                    continue;
                }
                let button = read_command::<u64>(step + SUBTICK_BUTTON).unwrap_or(0);
                if button == IN_ATTACK || button == IN_ATTACK2 {
                    continue;
                }
                if !guard.write(
                    step + PB_HAS_BITS,
                    flags & !(0x1u32 | 0x2 | 0x4 | 0x20 | 0x40),
                ) || !guard.write(step + PB_CACHED_BITS, 0u32)
                {
                    return false;
                }
            }
            true
        }
    }

    fn clear_subtick_list(self, guard: &crate::mutation::MutationGuard) -> bool {
        unsafe {
            let base = self.base();
            if base == 0 {
                return false;
            }
            if !read_command::<i32>(base + BASE_SUBTICK_FIELD + REPEATED_COUNT)
                .is_some_and(|count| (0..=MAX_SUBTICK_STEPS).contains(&count))
            {
                return false;
            }
            guard.write(base + BASE_SUBTICK_FIELD + REPEATED_COUNT, 0i32)
        }
    }

    /// Observe the native analog stream before producers modify this command.
    pub fn capture_native_movement(self) -> Option<NativeMovement> {
        Some(NativeMovement {
            forward: self.forward_move(),
            side: self.side_move(),
            analog_signature: self.analog_signature()?,
        })
    }

    fn analog_signature(self) -> Option<u64> {
        unsafe {
            let field = self.base().checked_add(BASE_SUBTICK_FIELD)?;
            let count = read_command::<i32>(field + REPEATED_COUNT)?;
            if !(0..=MAX_SUBTICK_STEPS).contains(&count) {
                return None;
            }
            let mut signature = 0u64;
            if count == 0 {
                return Some(signature);
            }
            let rep = read_command_ptr(field + REPEATED_REP)?;
            for index in 0..count as usize {
                let step = read_command_ptr(rep + REPEATED_ELEMENTS + index * 8)?;
                let bits = read_command::<u32>(step + PB_HAS_BITS)?;
                if bits & SUBTICK_ANALOG_BITS == 0 {
                    continue;
                }
                for word in [
                    bits & SUBTICK_ANALOG_BITS,
                    read_command::<u32>(step + SUBTICK_WHEN)?,
                    read_command::<u32>(step + SUBTICK_ANALOG_FORWARD)?,
                    read_command::<u32>(step + SUBTICK_ANALOG_LEFT)?,
                ] {
                    signature = signature
                        .wrapping_mul(0x100000001b3)
                        .wrapping_add(word as u64 + 1);
                }
            }
            Some(signature)
        }
    }

    /// input.cpp:23-106: a stream with no move fields needs a when=0 sync,
    /// including unchanged axes. Producer-owned button/analog steps are retained.
    pub fn publish_movement(self, native: NativeMovement, initial: Option<(f32, f32)>) -> bool {
        self.publish_movement_outcome(native, initial).published()
    }

    /// Same publication path as `publish_movement`, returning the exact stage
    /// outcome for reason-specific diagnostics. `bool` callers keep the old API.
    pub fn publish_movement_outcome(
        self,
        native: NativeMovement,
        initial: Option<(f32, f32)>,
    ) -> PublishOutcome {
        let axes = (self.forward_move(), self.side_move());
        if ![axes.0, axes.1].iter().all(|value| value.is_finite()) {
            return PublishOutcome::NonFiniteAxes;
        }
        let Some(has_moves) = self.has_move_subticks() else {
            return PublishOutcome::MetadataUnreadable;
        };
        if has_moves {
            return PublishOutcome::ExistingMoveSubtick;
        }
        let Some(initial) = initial else {
            if self.is_base_movement_owner() {
                return PublishOutcome::OwnerBaseAxes;
            }
            if crate::mutation::acquire().is_none() {
                return PublishOutcome::SyncRefusedMutation;
            }
            let changed = axes.0 != native.forward || axes.1 != native.side;
            let forward_ok = self.set_forward_move(native.forward);
            let side_ok = self.set_side_move(native.side);
            let buttons_ok = self.sync_movement_buttons();
            if !(forward_ok && side_ok && buttons_ok) {
                return PublishOutcome::SyncRefusedWrite;
            }
            return if changed {
                PublishOutcome::NoSeedRestored
            } else {
                PublishOutcome::NoSeedUnchanged
            };
        };
        self.append_movement_sync_outcome(initial)
    }

    fn has_move_subticks(self) -> Option<bool> {
        let (bits, count) = self.subtick_bits()?;
        Some(
            bits[..count]
                .iter()
                .any(|bits| bits & (SUBTICK_ANALOG_BITS | 0x40 | 1) != 0),
        )
    }

    /// Raw active-step has-bits for stage diagnostics, without allocations.
    pub fn subtick_bits(self) -> Option<([u32; MAX_SUBTICK_STEPS as usize], usize)> {
        let count = self.protobuf_metadata()?[4] as usize;
        let mut bits = [0u32; MAX_SUBTICK_STEPS as usize];
        if count != 0 {
            unsafe {
                let rep = read_command_ptr(self.base() + BASE_SUBTICK_FIELD + REPEATED_REP)?;
                for (i, value) in bits[..count].iter_mut().enumerate() {
                    let step = read_command_ptr(rep + REPEATED_ELEMENTS + i * 8)?;
                    *value = read_command(step + PB_HAS_BITS)?;
                }
            }
        }
        Some((bits, count))
    }

    fn append_movement_sync(self, initial: (f32, f32)) -> bool {
        self.append_movement_sync_outcome(initial).published()
    }

    fn append_movement_sync_outcome(self, initial: (f32, f32)) -> PublishOutcome {
        let Some(guard) = crate::mutation::acquire() else {
            return PublishOutcome::SyncRefusedMutation;
        };
        let count = self.subtick_count();
        if !(0..MAX_SUBTICK_STEPS).contains(&count) {
            return PublishOutcome::SyncRefusedCount;
        }
        if ![initial.0, initial.1, self.forward_move(), self.side_move()]
            .iter()
            .all(|v| v.is_finite())
        {
            return PublishOutcome::SyncRefusedNonFinite;
        }
        if !self.append_subtick_button(0, 0.0, false) {
            return PublishOutcome::SyncRefusedAppend;
        }
        unsafe {
            let field = self.base() + BASE_SUBTICK_FIELD;
            let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                return PublishOutcome::SyncRefusedWrite;
            };
            let Some(step) = read_command_ptr(rep + REPEATED_ELEMENTS + count as usize * 8) else {
                return PublishOutcome::SyncRefusedWrite;
            };
            if !self.write_movement_sync(step, initial, &guard) {
                return PublishOutcome::SyncRefusedWrite;
            }
        }
        if !self.sort_subtick_events(&guard) {
            return PublishOutcome::SyncRefusedSort;
        }
        PublishOutcome::SyncAppended
    }

    fn write_movement_sync(
        self,
        step: usize,
        initial: (f32, f32),
        guard: &crate::mutation::MutationGuard,
    ) -> bool {
        let delta = [
            self.forward_move() - initial.0,
            self.side_move() - initial.1,
        ];
        if !delta.iter().all(|v| v.is_finite()) {
            return false;
        }
        unsafe {
            guard.write(step + SUBTICK_BUTTON, 0u64)
                && guard.write(step + SUBTICK_PRESSED, false)
                && guard.write(step + SUBTICK_WHEN, 0.0f32)
                && guard.write(step + SUBTICK_ANALOG_FORWARD, delta)
                && guard.write(
                    step + PB_HAS_BITS,
                    SUBTICK_BUTTON_BITS | SUBTICK_ANALOG_BITS,
                )
                && guard.write(step + PB_CACHED_BITS, 0u32)
        }
    }

    /// Finalizes subtick movement 1:1 with `subtick/cheat.cpp:1487-1541`:
    /// - If `subtick_moves_size > 0` and no analog step exists yet, emits a `when=0`
    ///   analog sync step against `initial` impulses so WASD isn't lost.
    /// - Sorts all subtick steps by `when`.
    /// - Leaves base `forward_move`/`side_move` untouched (never zeroes them after
    ///   publishing subtick moves; only `touch_base` marks the base as present).
    pub fn finalize_subtick_cmd(self, initial: Option<(f32, f32)>) {
        self.finalize_subtick_movement(initial, false);
    }

    /// Compatibility entry point: the reference wire finalization is shared by
    /// analog and quantized input. Only the producer chooses the wish axes.
    pub fn finalize_subtick_movement(self, initial: Option<(f32, f32)>, _quantized: bool) {
        if self.is_base_movement_owner() {
            return;
        }
        let Some(guard) = crate::mutation::acquire() else {
            return;
        };
        if crate::modules::build_supported() != Some(true) {
            return;
        }
        let Some((bits, count)) = self.subtick_bits() else {
            return;
        };
        if count == 0 {
            return;
        }
        let mut has_analog = false;
        unsafe {
            let field = self.base() + BASE_SUBTICK_FIELD;
            let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                return;
            };
            for (i, flags) in bits[..count].iter().enumerate() {
                if flags & SUBTICK_ANALOG_BITS == 0 {
                    continue;
                }
                let Some(step) = read_command_ptr(rep + REPEATED_ELEMENTS + i * 8) else {
                    return;
                };
                let Some(delta) = read_command::<[f32; 2]>(step + SUBTICK_ANALOG_FORWARD) else {
                    return;
                };
                if !delta.iter().all(|v| v.is_finite()) {
                    return;
                }
                has_analog |= delta[0] != 0.0 || delta[1] != 0.0;
            }
        }
        if !has_analog {
            // Missing prestate is not an all-zero seed. Leave native axes alone
            // rather than zeroing input without a valid replacement stream.
            let Some(initial) = initial else {
                return;
            };
            let delta = [
                self.forward_move() - initial.0,
                self.side_move() - initial.1,
            ];
            if !delta.iter().all(|v| v.is_finite()) {
                return;
            }
            if (delta[0].abs() > 0.001 || delta[1].abs() > 0.001)
                && !self.append_movement_sync(initial)
            {
                return;
            }
        }
        if !self.sort_subtick_events(&guard) {
            return;
        }
        // Engine behavior: never zero base forward_move/side_move after
        // writing subtick moves; CS2 copies them into MovementServices and
        // zeroing them brakes the player on air/landing ticks.
        self.finish_movement_axes(false);
    }

    fn finish_movement_axes(self, has_subticks: bool) {
        if has_subticks {
            let _ = self.set_forward_move(0.0);
            let _ = self.set_side_move(0.0);
        }
        let _ = self.touch_base();
    }
    fn sort_subtick_events(self, guard: &crate::mutation::MutationGuard) -> bool {
        unsafe {
            let field = self.base() + BASE_SUBTICK_FIELD;
            let count = read_command::<i32>(field + REPEATED_COUNT).unwrap_or(-1);
            if !(0..=MAX_SUBTICK_STEPS).contains(&count) {
                return false;
            }
            if count < 2 {
                return true;
            }
            let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                return false;
            };
            let mut entries = [(0usize, 0.0f32); MAX_SUBTICK_STEPS as usize];
            for (i, out) in entries[..count as usize].iter_mut().enumerate() {
                let Some(step) = read_command_ptr(rep + REPEATED_ELEMENTS + i * 8) else {
                    return false;
                };
                let Some(when) = read_command::<f32>(step + SUBTICK_WHEN)
                    .filter(|when| when.is_finite() && (0.0..=1.0).contains(when))
                else {
                    return false;
                };
                *out = (step, when);
            }
            entries[..count as usize].sort_by(|a, b| a.1.total_cmp(&b.1));
            for (i, &(step, _)) in entries[..count as usize].iter().enumerate() {
                if !guard.write(rep + REPEATED_ELEMENTS + i * 8, step) {
                    return false;
                }
            }
        }
        true
    }

    #[inline]
    pub fn base(self) -> usize {
        unsafe { read_command_ptr(self.address + CMD_BASE_CMD).unwrap_or(0) }
    }

    #[inline]
    pub fn view_angles(self) -> Option<QAngle> {
        unsafe {
            let base = self.base();
            if base == 0 {
                return None;
            }
            let angles = read_command_ptr(base + BASE_VIEW_ANGLES)?;
            let raw = read_command::<[f32; 3]>(angles + PB_ANGLE_VALUE)?;
            Some(QAngle::new(raw[0], raw[1], raw[2]))
        }
    }

    /// Пишет углы в base->pViewAngles и во все input-history записи (subtick).
    /// Движение корректируется на дельту yaw, иначе forward/side «уводят» игрока.
    pub fn set_view_angles(self, angles: QAngle) -> bool {
        self.write_view_angles(angles, true)
    }

    /// Ordinary AA owns every existing view sample in a non-shooting command.
    /// The real camera is preserved separately by the camera/input hooks.
    /// Never replace indexed shot angles with a non-shooting pose.
    pub fn set_antiaim_angles(self, angles: QAngle) -> bool {
        self.set_antiaim_angles_with_fix(angles, true)
    }

    /// Kept for callers that control movement correction separately from history.
    /// `fix_movement == false` skips axis/rotation correction but still owns all
    /// existing non-shooting history samples, matching ordinary AA.
    pub fn set_antiaim_angles_with_fix(self, angles: QAngle, fix_movement: bool) -> bool {
        self.set_antiaim_angles_grounded_with_fix(angles, true, true, fix_movement)
    }

    /// Ground-aware AA pose writer (neverlose `usercmd::write_angles` / wallbang `antiaim::correct_movement`):
    /// while airborne the held directional button words are left as pressed; corrected
    /// forward/side axes and rotated subtick events are still written so world movement
    /// is preserved.
    pub fn set_antiaim_angles_grounded(
        self,
        angles: QAngle,
        history: bool,
        grounded: bool,
    ) -> bool {
        self.set_antiaim_angles_grounded_with_fix(angles, history, grounded, true)
    }

    fn set_antiaim_angles_grounded_with_fix(
        self,
        angles: QAngle,
        history: bool,
        grounded: bool,
        fix_movement: bool,
    ) -> bool {
        unsafe {
            let Some(count) = read_command::<i32>(self.address + CMD_HISTORY_COUNT) else {
                return false;
            };
            if !(0..=MAX_HISTORY_ENTRIES).contains(&count) {
                return false;
            }
            let flags = read_command::<u32>(self.address + CMD_MESSAGE + PB_HAS_BITS).unwrap_or(0);
            for (bit, offset) in [(0x20, CMD_ATTACK1_HISTORY), (0x40, CMD_ATTACK2_HISTORY)] {
                if flags & bit != 0
                    && read_command::<i32>(self.address + offset).is_none_or(|index| index >= 0)
                {
                    return false;
                }
            }
            if count > 0 {
                let Some(rep) = read_command_ptr(self.address + CMD_HISTORY_REP) else {
                    return false;
                };
                for index in 0..count as usize {
                    let Some(entry) = read_command_ptr(rep + REPEATED_ELEMENTS + index * 8) else {
                        return false;
                    };
                    if read_command::<u32>(entry + PB_HAS_BITS)
                        .is_none_or(|bits| bits & HISTORY_BITS_VIEW_ANGLES != 0)
                        && read_command_ptr(entry + HISTORY_VIEW_ANGLES).is_none()
                    {
                        return false;
                    }
                }
            }
        }
        self.write_view_angles_ex(angles, history, grounded, fix_movement)
    }

    /// Read-only final input-history sample for command lifecycle diagnostics.
    pub fn last_history_view(self) -> Option<QAngle> {
        unsafe {
            let count = read_command::<i32>(self.address + CMD_HISTORY_COUNT)?;
            if !(1..=MAX_HISTORY_ENTRIES).contains(&count) {
                return None;
            }
            let rep = read_command_ptr(self.address + CMD_HISTORY_REP)?;
            let entry = read_command_ptr(rep + REPEATED_ELEMENTS + (count as usize - 1) * 8)?;
            if read_command::<u32>(entry + PB_HAS_BITS)? & HISTORY_BITS_VIEW_ANGLES == 0 {
                return None;
            }
            let pb = read_command_ptr(entry + HISTORY_VIEW_ANGLES)?;
            let value = read_command::<[f32; 3]>(pb + PB_ANGLE_VALUE)?;
            Some(QAngle::new(value[0], value[1], value[2]))
        }
    }

    /// Select an existing primary-shot sample and publish a press in all button words.
    pub fn set_primary_shot(self, angles: QAngle) -> bool {
        if ![angles.pitch, angles.yaw, angles.roll]
            .iter()
            .all(|v| v.is_finite())
        {
            return false;
        }
        unsafe {
            let Some(count) = read_command::<i32>(self.address + CMD_HISTORY_COUNT) else {
                return false;
            };
            if count == 0 {
                // Fresh commands can have no indexed sample. Publish the same
                // base aim plus an actual attack edge, not an invalid history index.
                let backup = CommandStateBackup::capture(self);
                let result = self.write_view_angles_ex(angles, false, local_grounded(), true)
                    && self.press_button(IN_ATTACK)
                    && self.push_subtick_button(IN_ATTACK, 0.0, true);
                if !result {
                    backup.restore();
                }
                return result;
            }
            if !(1..=MAX_HISTORY_ENTRIES).contains(&count) {
                return false;
            }
            let current = read_command::<i32>(self.address + CMD_ATTACK1_HISTORY).unwrap_or(-1);
            let index = if current >= 0 && current < count {
                current
            } else {
                count - 1
            };
            let Some(rep) = read_command_ptr(self.address + CMD_HISTORY_REP) else {
                return false;
            };
            let Some(entry) = read_command_ptr(rep + REPEATED_ELEMENTS + index as usize * 8) else {
                return false;
            };
            if read_command_ptr(entry + HISTORY_VIEW_ANGLES).is_none() {
                return false;
            }
            let Some(pb) = read_command_ptr(self.base() + BASE_BUTTON_STATE) else {
                return false;
            };
            let Some(previous_buttons) =
                read_command::<[u64; 3]>(self.address + CMD_BUTTONS + CMD_BUTTON_VALUE)
            else {
                return false;
            };
            let backup = CommandStateBackup::capture(self);
            let result = (|| -> bool {
                if !guarded_write(self.address + CMD_ATTACK1_HISTORY, index) {
                    return false;
                }
                if !self.set_shot_view_angles(angles) {
                    return false;
                }
                let mut buttons = previous_buttons;
                for value in &mut buttons {
                    *value |= IN_ATTACK;
                }
                if !guarded_write(self.address + CMD_BUTTONS + CMD_BUTTON_VALUE, buttons)
                    || !guarded_write(pb + PB_BUTTON_VALUE, buttons)
                {
                    return false;
                }
                if !try_set_bits(self.address + CMD_MESSAGE, 0x20)
                    || !try_set_bits(pb, 7)
                    || !try_set_bits(self.base(), BASE_BITS_BUTTON_PB)
                {
                    return false;
                }
                true
            })();
            if !result {
                backup.restore();
            }
            result
        }
    }

    /// Command pipeline: update available history angles, select the last sample,
    /// and publish held+changed. Scroll and base angles remain native.
    pub fn set_trigger_shot(self, angles: QAngle) -> bool {
        if ![angles.pitch, angles.yaw]
            .iter()
            .all(|value| value.is_finite())
        {
            return false;
        }
        let Some(guard) = crate::mutation::acquire() else {
            return false;
        };
        unsafe {
            let Some(count) = read_command::<i32>(self.address + CMD_HISTORY_COUNT) else {
                return false;
            };
            if !(0..=MAX_HISTORY_ENTRIES).contains(&count) {
                return false;
            }
            let Some(pb) = read_command_ptr(self.base() + BASE_BUTTON_STATE) else {
                return false;
            };
            let Some(old_buttons) =
                read_command::<[u64; 3]>(self.address + CMD_BUTTONS + CMD_BUTTON_VALUE)
            else {
                return false;
            };
            let mut entries = [(0usize, 0usize); MAX_HISTORY_ENTRIES as usize];
            if count > 0 {
                let Some(rep) = read_command_ptr(self.address + CMD_HISTORY_REP) else {
                    return false;
                };
                for (index, pointers) in entries[..count as usize].iter_mut().enumerate() {
                    let last = index + 1 == count as usize;
                    let Some(entry) = read_command_ptr(rep + REPEATED_ELEMENTS + index * 8) else {
                        if last {
                            return false;
                        }
                        continue;
                    };
                    match read_command_ptr(entry + HISTORY_VIEW_ANGLES) {
                        Some(message) => *pointers = (entry, message),
                        None if last => return false,
                        None => {}
                    }
                }
            }
            let Some(old_cmd_bits) = read_command::<u32>(self.address + CMD_MESSAGE + PB_HAS_BITS)
            else {
                return false;
            };
            let Some(old_pb_bits) = read_command::<u32>(pb + PB_HAS_BITS) else {
                return false;
            };
            let Some(old_base_bits) = read_command::<u32>(self.base() + PB_HAS_BITS) else {
                return false;
            };
            let backup = CommandStateBackup::capture(self);
            let result = (|| -> bool {
                if count > 0 {
                    for &(entry, message) in &entries[..count as usize] {
                        if entry == 0 {
                            continue;
                        }
                        if !guard.write(message + PB_ANGLE_VALUE, [angles.pitch, angles.yaw]) {
                            return false;
                        }
                    }
                    for &(entry, message) in &entries[..count as usize] {
                        if entry == 0 {
                            continue;
                        }
                        let Some(msg_bits) = read_command::<u32>(message + PB_HAS_BITS) else {
                            return false;
                        };
                        if !guard.write(message + PB_HAS_BITS, msg_bits | 3) {
                            return false;
                        }
                        let Some(entry_bits) = read_command::<u32>(entry + PB_HAS_BITS) else {
                            return false;
                        };
                        if !guard.write(entry + PB_HAS_BITS, entry_bits | HISTORY_BITS_VIEW_ANGLES)
                        {
                            return false;
                        }
                    }
                    if !guard.write(self.address + CMD_ATTACK1_HISTORY, count - 1) {
                        return false;
                    }
                    if !guard.write(
                        self.address + CMD_MESSAGE + PB_HAS_BITS,
                        old_cmd_bits | 0x20,
                    ) {
                        return false;
                    }
                }
                let mut buttons = old_buttons;
                buttons[0] |= IN_ATTACK;
                buttons[1] |= IN_ATTACK;
                if !guard.write(self.address + CMD_BUTTONS + CMD_BUTTON_VALUE, buttons)
                    || !guard.write(pb + PB_BUTTON_VALUE, buttons)
                {
                    return false;
                }
                if !guard.write(pb + PB_HAS_BITS, old_pb_bits | 7)
                    || !guard.write(
                        self.base() + PB_HAS_BITS,
                        old_base_bits | BASE_BITS_BUTTON_PB,
                    )
                {
                    return false;
                }
                true
            })();
            if !result {
                backup.restore();
            }
            result
        }
    }

    /// Read the exact last history sample set_trigger_shot will publish.
    pub fn trigger_shot_sample(self) -> Option<(Option<i32>, Option<Vec3>)> {
        unsafe {
            let count = read_command::<i32>(self.address + CMD_HISTORY_COUNT)?;
            if !(1..=MAX_HISTORY_ENTRIES).contains(&count) {
                return None;
            }
            let rep = read_command_ptr(self.address + CMD_HISTORY_REP)?;
            let entry = read_command_ptr(rep + REPEATED_ELEMENTS + (count as usize - 1) * 8)?;
            let bits = read_command::<u32>(entry + PB_HAS_BITS)?;
            let tick = (bits & HISTORY_BITS_PLAYER_TICK != 0)
                .then(|| read_command::<i32>(entry + HISTORY_PLAYER_TICK_COUNT))
                .flatten()
                .filter(|tick| *tick > 0);
            let position = (bits & HISTORY_BITS_SHOOT_POSITION != 0)
                .then(|| {
                    let message = read_command_ptr(entry + HISTORY_SHOOT_POSITION)?;
                    let point = read_command::<Vec3>(message + PB_ANGLE_VALUE)?;
                    [point.x, point.y, point.z]
                        .iter()
                        .all(|value| value.is_finite())
                        .then_some(point)
                })
                .flatten();
            Some((tick, position))
        }
    }

    /// Tick of the exact indexed sample set_primary_shot will use, if present.
    /// Read-only; no guessed +/- tickbase adjustment for seed matching.
    pub fn primary_shot_tick(self) -> Option<i32> {
        unsafe {
            let count = read_command::<i32>(self.address + CMD_HISTORY_COUNT)?;
            if !(1..=MAX_HISTORY_ENTRIES).contains(&count) {
                return None;
            }
            let current = read_command::<i32>(self.address + CMD_ATTACK1_HISTORY).unwrap_or(-1);
            let index = if current >= 0 && current < count {
                current
            } else {
                count - 1
            };
            let rep = read_command_ptr(self.address + CMD_HISTORY_REP)?;
            let entry = read_command_ptr(rep + REPEATED_ELEMENTS + index as usize * 8)?;
            let bits = read_command::<u32>(entry + PB_HAS_BITS)?;
            if bits & HISTORY_BITS_PLAYER_TICK == 0 {
                return None;
            }
            read_command::<i32>(entry + HISTORY_PLAYER_TICK_COUNT).filter(|&tick| tick > 0)
        }
    }

    /// Native eye recorded in the same history entry selected for the shot.
    pub fn primary_shot_position(self) -> Option<Vec3> {
        unsafe {
            let count = read_command::<i32>(self.address + CMD_HISTORY_COUNT)?;
            if !(1..=MAX_HISTORY_ENTRIES).contains(&count) {
                return None;
            }
            let current = read_command::<i32>(self.address + CMD_ATTACK1_HISTORY).unwrap_or(-1);
            let index = if (0..count).contains(&current) {
                current
            } else {
                count - 1
            };
            let rep = read_command_ptr(self.address + CMD_HISTORY_REP)?;
            let entry = read_command_ptr(rep + REPEATED_ELEMENTS + index as usize * 8)?;
            if read_command::<u32>(entry + PB_HAS_BITS)? & HISTORY_BITS_SHOOT_POSITION == 0 {
                return None;
            }
            let position = read_command_ptr(entry + HISTORY_SHOOT_POSITION)?;
            let point = read_command::<Vec3>(position + PB_ANGLE_VALUE)?;
            [point.x, point.y, point.z]
                .iter()
                .all(|v| v.is_finite())
                .then_some(point)
        }
    }

    /// Updates the base angles (and, through `set_base_view_angles`, the
    /// native movement correction and button sync), then writes the indexed
    /// primary-shot history sample. On failure, best-effort rollback restores
    /// the previous base angles, history sample, movement axes and buttons.
    pub fn set_shot_view_angles(self, angles: QAngle) -> bool {
        let backup = unsafe { CommandStateBackup::capture(self) };
        let result = unsafe {
            (|| -> bool {
                let Some(index) = read_command::<i32>(self.address + CMD_ATTACK1_HISTORY) else {
                    return false;
                };
                let history_angles = if index == -1 {
                    None
                } else {
                    let Some(count) = read_command::<i32>(self.address + CMD_HISTORY_COUNT) else {
                        return false;
                    };
                    if index < 0 || index >= count || count > MAX_HISTORY_ENTRIES {
                        return false;
                    }
                    let Some(rep) = read_command_ptr(self.address + CMD_HISTORY_REP) else {
                        return false;
                    };
                    let Some(entry) =
                        read_command_ptr(rep + REPEATED_ELEMENTS + index as usize * 8)
                    else {
                        return false;
                    };
                    let Some(pb) = read_command_ptr(entry + HISTORY_VIEW_ANGLES) else {
                        return false;
                    };
                    Some((entry, pb))
                };
                if !self.write_view_angles_ex(angles, false, local_grounded(), true) {
                    return false;
                }
                if let Some((entry, pb)) = history_angles {
                    if !guarded_write(pb + PB_ANGLE_VALUE, [angles.pitch, angles.yaw, angles.roll])
                    {
                        return false;
                    }
                    if !try_set_bits(pb, 7) || !try_set_bits(entry, HISTORY_BITS_VIEW_ANGLES) {
                        return false;
                    }
                }
                true
            })()
        };
        if !result {
            unsafe { backup.restore() };
        }
        result
    }

    /// Leaves an existing indexed shot unchanged while selecting a different base pose.
    /// This is command angle separation, not proof of server-side concealment.
    pub fn set_onshot_base_angles(self, shot: QAngle, pose: QAngle) -> bool {
        unsafe {
            if self.buttons() & IN_ATTACK == 0 {
                return false;
            }
            let Some(index) = read_command::<i32>(self.address + CMD_ATTACK1_HISTORY) else {
                return false;
            };
            let count = read_command::<i32>(self.address + CMD_HISTORY_COUNT).unwrap_or(0);
            if index < 0 || index >= count || count > MAX_HISTORY_ENTRIES {
                return false;
            }
            let Some(rep) = read_command_ptr(self.address + CMD_HISTORY_REP) else {
                return false;
            };
            let Some(entry) = read_command_ptr(rep + REPEATED_ELEMENTS + index as usize * 8) else {
                return false;
            };
            let Some(pb) = read_command_ptr(entry + HISTORY_VIEW_ANGLES) else {
                return false;
            };
            let Some(value) = read_command::<[f32; 3]>(pb + PB_ANGLE_VALUE) else {
                return false;
            };
            if value != [shot.pitch, shot.yaw, shot.roll] {
                return false;
            }
            let entry_bits = read_command::<u32>(entry + PB_HAS_BITS).unwrap_or(0);
            if entry_bits & HISTORY_BITS_VIEW_ANGLES == 0 {
                return false;
            }
            let backup = CommandStateBackup::capture(self);
            let result = (|| -> bool {
                // Rotate base and subtick movement once, then pose non-shot
                // history samples. The indexed shot remains byte-for-byte intact.
                if !self.write_view_angles_ex(pose, false, local_grounded(), true) {
                    return false;
                }
                for other in 0..count as usize {
                    if other == index as usize {
                        continue;
                    }
                    let Some(other_entry) = read_command_ptr(rep + REPEATED_ELEMENTS + other * 8)
                    else {
                        return false;
                    };
                    let Some(other_pb) = read_command_ptr(other_entry + HISTORY_VIEW_ANGLES) else {
                        return false;
                    };
                    if !guarded_write(other_pb + PB_ANGLE_VALUE, [pose.pitch, pose.yaw, pose.roll])
                        || !try_set_bits(other_pb, 7)
                        || !try_set_bits(other_entry, HISTORY_BITS_VIEW_ANGLES)
                    {
                        return false;
                    }
                }
                true
            })();
            if !result {
                backup.restore();
            }
            result
        }
    }

    /// Base-only angle separation, including the experimental on-shot pose.
    pub fn set_base_view_angles(self, angles: QAngle) -> bool {
        self.write_view_angles(angles, false)
    }

    /// Writes `base->viewangles` directly without rotating `subtick_moves` or
    /// mutating movement axes (used by wallbang-style AntiAim movement correction).
    pub fn write_base_view_angles_only(self, angles: QAngle) -> bool {
        if ![angles.pitch, angles.yaw, angles.roll]
            .iter()
            .all(|v| v.is_finite())
        {
            return false;
        }
        unsafe {
            let base = self.base();
            if base == 0 {
                return false;
            }
            let Some(pb) = read_command_ptr(base + BASE_VIEW_ANGLES) else {
                return false;
            };
            // Write the value first; set has-bits only after the guarded write
            // succeeds. A failed value write leaves metadata untouched; if the
            // second has-bit fails, the first one is restored best-effort.
            let Some(previous_bits) = read_command::<u32>(pb + PB_HAS_BITS) else {
                return false;
            };
            if !guarded_write(pb + PB_ANGLE_VALUE, [angles.pitch, angles.yaw, angles.roll]) {
                return false;
            }
            if !try_set_bits(pb, 7) {
                return false;
            }
            if !try_set_bits(base, BASE_BITS_VIEW_ANGLES) {
                let _ = guarded_write(pb + PB_HAS_BITS, previous_bits);
                return false;
            }
            true
        }
    }

    fn write_view_angles(self, angles: QAngle, history: bool) -> bool {
        self.write_view_angles_ex(angles, history, true, true)
    }

    fn write_view_angles_ex(
        self,
        angles: QAngle,
        history: bool,
        sync_buttons: bool,
        fix_movement: bool,
    ) -> bool {
        if ![angles.pitch, angles.yaw, angles.roll]
            .iter()
            .all(|v| v.is_finite())
        {
            return false;
        }
        unsafe {
            let base = self.base();
            if base == 0 {
                return false;
            }
            let Some(old) = self.view_angles() else {
                return false;
            };
            let Some(pb) = read_command_ptr(base + BASE_VIEW_ANGLES) else {
                return false;
            };
            if read_command::<u32>(pb + PB_HAS_BITS).is_none() {
                return false;
            }
            let backup = CommandStateBackup::capture(self);
            let result = (|| -> bool {
                // Guarded value write first; presence bits only after it succeeds.
                if !guarded_write(pb + PB_ANGLE_VALUE, [angles.pitch, angles.yaw, angles.roll]) {
                    return false;
                }
                if !try_set_bits(pb, 7) || !try_set_bits(base, BASE_BITS_VIEW_ANGLES) {
                    return false;
                }
                if history {
                    let Some(count) = read_command::<i32>(self.address + CMD_HISTORY_COUNT) else {
                        return false;
                    };
                    if !(0..=MAX_HISTORY_ENTRIES).contains(&count) {
                        return false;
                    }
                    if count > 0 {
                        let Some(rep) = read_command_ptr(self.address + CMD_HISTORY_REP) else {
                            return false;
                        };
                        for index in 0..count as usize {
                            let Some(entry) = read_command_ptr(rep + 8 + index as usize * 8) else {
                                continue;
                            };
                            let Some(history_pb) = read_command_ptr(entry + HISTORY_VIEW_ANGLES)
                            else {
                                continue;
                            };
                            let Some(previous_history_bits) =
                                read_command::<u32>(history_pb + PB_HAS_BITS)
                            else {
                                return false;
                            };
                            if read_command::<u32>(entry + PB_HAS_BITS).is_none() {
                                return false;
                            }
                            if !guarded_write(
                                history_pb + PB_ANGLE_VALUE,
                                [angles.pitch, angles.yaw, angles.roll],
                            ) {
                                return false;
                            }
                            if !try_set_bits(entry, HISTORY_BITS_VIEW_ANGLES)
                                || !try_set_bits(history_pb, 7)
                            {
                                let _ =
                                    guarded_write(history_pb + PB_HAS_BITS, previous_history_bits);
                                return false;
                            }
                        }
                    }
                }
                if fix_movement {
                    if let Some((forward, side)) = crate::math::correct_movement(
                        self.forward_move(),
                        self.side_move(),
                        old.yaw,
                        angles.yaw,
                    ) {
                        let limit = forward.abs().max(side.abs()).max(1.0);
                        if !self.set_forward_move(forward / limit)
                            || !self.set_side_move(side / limit)
                            || !self.rotate_movement_events(old.yaw, angles.yaw)
                            || (sync_buttons && !self.sync_movement_buttons())
                        {
                            return false;
                        }
                    }
                }
                true
            })();
            if !result {
                backup.restore();
            }
            result
        }
    }

    /// AA changes the held directional word only; retain physical subtick edges.
    pub fn sync_movement_held_buttons(self) -> bool {
        unsafe {
            let Some(pb) = read_command_ptr(self.base() + BASE_BUTTON_STATE) else {
                return false;
            };
            let forward = self.forward_move();
            let side = self.side_move();
            if !forward.is_finite() || !side.is_finite() {
                return false;
            }
            let value = movement_buttons(self.buttons(), forward, side);
            let mut ok = guarded_write(self.address + CMD_BUTTONS + CMD_BUTTON_VALUE, value)
                && guarded_write(pb + PB_BUTTON_VALUE, value);
            if ok {
                ok &= try_set_bits(pb, 1);
                ok &= try_set_bits(self.base(), BASE_BITS_BUTTON_PB);
            }
            ok
        }
    }

    pub fn sync_movement_buttons(self) -> bool {
        unsafe {
            let base = self.base();
            let Some(pb) = read_command_ptr(base + BASE_BUTTON_STATE) else {
                return false;
            };
            let forward = self.forward_move();
            let side = self.side_move();
            if !forward.is_finite() || !side.is_finite() {
                return false;
            }
            let address = self.address + CMD_BUTTONS + CMD_BUTTON_VALUE;
            let Some(mut values) = read_command::<[u64; 3]>(address) else {
                return false;
            };
            let corrected = movement_buttons(values[0], forward, side);
            values[1] |= values[0] ^ corrected;
            values[0] = corrected;
            if !guarded_write(address, values) || !guarded_write(pb + PB_BUTTON_VALUE, values) {
                return false;
            }
            try_set_bits(pb, 7) && try_set_bits(base, BASE_BITS_BUTTON_PB)
        }
    }

    /// Put a digital forward wish into an independent subtick movement frame.
    /// Attack commands retain their shot/yaw timeline and use the caller's fallback.
    pub fn quantized_strafe_frame(self) -> bool {
        const MAX_STEPS: i32 = 32;
        const LAST_WHEN: f32 = f32::from_bits(1.0f32.to_bits() - 1);
        let forward = self.forward_move();
        let side = self.side_move();
        if !forward.is_finite()
            || !side.is_finite()
            || forward.hypot(side) < MOVEMENT_EPSILON
            || self.buttons() & (IN_ATTACK | IN_ATTACK2) != 0
        {
            return false;
        }
        let yaw = side.atan2(forward).to_degrees();
        unsafe {
            let field = self.base() + BASE_SUBTICK_FIELD;
            let count = read_command::<i32>(field + REPEATED_COUNT).unwrap_or(-1);
            if !(0..=MAX_STEPS - 2).contains(&count) {
                return false;
            }
            // Allocate both messages before touching the trajectory. Any failure
            // restores the previous count/step bytes best-effort.
            let backup = CommandStateBackup::capture(self);
            let written = (|| -> bool {
                if !self.push_subtick_button(0, 0.0, false)
                    || !self.push_subtick_button(0, LAST_WHEN, false)
                {
                    return false;
                }
                let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                    return false;
                };
                let Some(entries) = (0..count + 2)
                    .map(|i| read_command_ptr(rep + REPEATED_ELEMENTS + i as usize * 8))
                    .collect::<Option<Vec<_>>>()
                else {
                    return false;
                };
                self.write_quantized_frame(rep, entries, yaw)
            })();
            if !written {
                backup.restore();
            }
            written
        }
    }

    unsafe fn write_quantized_frame(self, rep: usize, mut entries: Vec<usize>, yaw: f32) -> bool {
        const LAST_WHEN: f32 = f32::from_bits(1.0f32.to_bits() - 1);
        if entries.len() < 2 || entries.len() > 32 || !yaw.is_finite() {
            return false;
        }
        let backup = CommandStateBackup::capture(self);
        let written = (|| -> bool {
            let count = entries.len() - 2;
            let anchor = entries[count as usize];
            let restore = entries[count as usize + 1];
            for &step in &entries[..count as usize] {
                let Some(flags) = read_command::<u32>(step + PB_HAS_BITS) else {
                    return false;
                };
                let button = read_command::<u64>(step + SUBTICK_BUTTON).unwrap_or(0);
                if flags & 1 != 0
                    && button & MOVEMENT_DIRECTION_MASK != 0
                    && !guarded_write(step + SUBTICK_BUTTON, button & !MOVEMENT_DIRECTION_MASK)
                {
                    return false;
                }
                if flags & 0x18 != 0
                    && !(guarded_write(step + SUBTICK_ANALOG_FORWARD, [0.0f32; 2])
                        && guarded_write(step + PB_HAS_BITS, flags & !0x18))
                {
                    return false;
                }
                if !guarded_write(step + PB_CACHED_BITS, 0u32) {
                    return false;
                }
            }
            for (step, delta) in [(anchor, yaw), (restore, 0.0)] {
                if !(guarded_write(step + SUBTICK_YAW_DELTA, delta)
                    && guarded_write(step + PB_HAS_BITS, 0x44u32)
                    && guarded_write(step + PB_CACHED_BITS, 0u32))
                {
                    return false;
                }
            }
            entries.remove(count as usize);
            entries.insert(0, anchor);
            // Stable ordering keeps existing equal-time button events in their order.
            entries.sort_by(|a, b| {
                let time = |step: usize| {
                    read_command::<f32>(step + SUBTICK_WHEN)
                        .filter(|v| v.is_finite())
                        .unwrap_or(0.0)
                        .clamp(0.0, LAST_WHEN)
                };
                time(*a).total_cmp(&time(*b))
            });
            for (i, step) in entries.into_iter().enumerate() {
                if !guarded_write(rep + REPEATED_ELEMENTS + i * 8, step) {
                    return false;
                }
            }
            self.set_forward_move(1.0) && self.set_side_move(0.0) && self.sync_movement_buttons()
        })();
        if !written {
            backup.restore();
        }
        written
    }

    fn rotate_movement_events(self, old_yaw: f32, new_yaw: f32) -> bool {
        if crate::math::angle_diff(new_yaw, old_yaw).abs() < MOVEMENT_EPSILON {
            return true;
        }
        unsafe {
            let field = self.base() + BASE_SUBTICK_FIELD;
            let count = read_command::<i32>(field + REPEATED_COUNT).unwrap_or(-1);
            if !(0..=MAX_SUBTICK_STEPS).contains(&count) {
                return false;
            }
            if count == 0 {
                return true;
            }
            let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                return false;
            };
            for index in 0..count as usize {
                let Some(step) = read_command_ptr(rep + REPEATED_ELEMENTS + index * 8) else {
                    return false;
                };
                let flags = read_command::<u32>(step + PB_HAS_BITS).unwrap_or(0);
                let buttons = if flags & 1 != 0 {
                    read_command::<u64>(step + SUBTICK_BUTTON).unwrap_or(0)
                } else {
                    0
                };
                let directions = buttons & MOVEMENT_DIRECTION_MASK;
                if flags & 0x18 != 0 || directions != 0 {
                    let mut f = if flags & 8 != 0 {
                        read_command::<f32>(step + SUBTICK_ANALOG_FORWARD).unwrap_or(f32::NAN)
                    } else {
                        0.0
                    };
                    let mut s = if flags & 16 != 0 {
                        read_command::<f32>(step + SUBTICK_ANALOG_LEFT).unwrap_or(f32::NAN)
                    } else {
                        0.0
                    };
                    if directions != 0 {
                        // Dump 0x1a34c0 converts directional press/release into
                        // signed axis deltas before rebuilding the timeline.
                        // A rotated key edge is not a compound button mask:
                        // oblique AA angles need fractional analog components.
                        let sign = if read_command::<bool>(step + SUBTICK_PRESSED).unwrap_or(false)
                        {
                            1.0
                        } else {
                            -1.0
                        };
                        f = sign
                            * ((directions & IN_FORWARD != 0) as i32
                                - (directions & IN_BACK != 0) as i32)
                                as f32;
                        s = sign
                            * ((directions & IN_MOVELEFT != 0) as i32
                                - (directions & IN_MOVERIGHT != 0) as i32)
                                as f32;
                    }
                    let Some((f, s)) = crate::math::correct_movement(f, s, old_yaw, new_yaw) else {
                        return false;
                    };
                    if !guarded_write(step + SUBTICK_ANALOG_FORWARD, [f, s]) {
                        return false;
                    }
                    if !try_set_bits(step, 0x18) {
                        return false;
                    }
                    if directions != 0 {
                        let retained = buttons & !MOVEMENT_DIRECTION_MASK;
                        if !guarded_write(step + SUBTICK_BUTTON, retained) {
                            return false;
                        }
                        if retained == 0 && !guarded_write(step + PB_HAS_BITS, (flags | 0x18) & !3)
                        {
                            return false;
                        }
                    }
                    if !guarded_write(step + PB_CACHED_BITS, 0u32) {
                        return false;
                    }
                }
            }
            true
        }
    }

    #[inline]
    pub fn buttons(self) -> u64 {
        unsafe { read_command::<u64>(self.address + CMD_BUTTONS + CMD_BUTTON_VALUE).unwrap_or(0) }
    }

    /// Синхронизирует CUserCmd::nButtons и protobuf CInButtonStatePB.
    pub fn set_buttons(self, value: u64) -> bool {
        unsafe {
            let old = self.buttons();
            let changed = old ^ value;
            let base = self.base();
            let pb = if base != 0 {
                let Some(pb) = read_command_ptr(base + BASE_BUTTON_STATE) else {
                    return false;
                };
                pb
            } else {
                0
            };
            let mut ok = guarded_write(self.address + CMD_BUTTONS + CMD_BUTTON_VALUE, value);
            ok &= guarded_write(self.address + CMD_BUTTONS + CMD_BUTTON_VALUE + 8, changed);
            if base != 0 {
                ok &= guarded_write(pb + PB_BUTTON_VALUE, value);
                ok &= guarded_write(pb + PB_BUTTON_VALUE + 8, changed);
                if ok {
                    ok &= try_set_bits(pb, 0x1);
                }
                if ok {
                    ok &= try_set_bits(base, BASE_BITS_BUTTON_PB);
                }
            }
            ok
        }
    }

    #[inline]
    pub fn add_buttons(self, bits: u64) -> bool {
        self.set_button(bits, true)
    }
    /// Publish held + pressed transition, not a held-only synthetic button.
    pub fn press_button(self, bits: u64) -> bool {
        if !self.set_button(bits, true) {
            return false;
        }
        unsafe {
            let base = self.base();
            let Some(pb) = read_command_ptr(base + BASE_BUTTON_STATE) else {
                return false;
            };
            for address in [
                self.address + CMD_BUTTONS + CMD_BUTTON_VALUE,
                pb + PB_BUTTON_VALUE,
            ] {
                let Some(changed) = read_command::<u64>(address + 8) else {
                    return false;
                };
                if !guarded_write(address + 8, changed | bits) {
                    return false;
                }
            }
            if !try_set_bits(pb, 7) {
                return false;
            }
        }
        true
    }

    #[inline]
    pub fn remove_buttons(self, bits: u64) -> bool {
        self.set_button(bits, false)
    }

    /// Reads the protobuf `CInButtonStatePB::nValue` copy of the same buttons.
    #[inline]
    pub fn base_buttons(self) -> u64 {
        unsafe {
            let base = self.base();
            if base == 0 {
                return 0;
            }
            let Some(pb) = read_command_ptr(base + BASE_BUTTON_STATE) else {
                return 0;
            };
            read_command::<u64>(pb + PB_BUTTON_VALUE).unwrap_or(0)
        }
    }

    /// Sets both `m_nValue` (held) and `m_nValueChanged` (press edge) on both
    /// `CUserCmd::m_ButtonState` and `CBaseUserCmdPB::buttons_pb`.
    pub fn press_button_edge(self, bit: u64) -> bool {
        let Some(guard) = crate::mutation::acquire() else {
            return false;
        };
        unsafe {
            let mut ok = true;
            let base = self.base();
            let pb = if base != 0 {
                let Some(pb) = read_command_ptr(base + BASE_BUTTON_STATE) else {
                    return false;
                };
                pb
            } else {
                0
            };
            for address in [
                self.address + CMD_BUTTONS + CMD_BUTTON_VALUE,
                pb + PB_BUTTON_VALUE,
            ] {
                if address == PB_BUTTON_VALUE {
                    continue;
                }
                for index in 0..3 {
                    let old = read_command::<u64>(address + index * 8).unwrap_or(0);
                    let value = if index == 0 || index == 1 {
                        old | bit
                    } else {
                        old & !bit
                    };
                    ok &= guard.write(address + index * 8, value);
                }
            }
            if ok && pb != 0 {
                ok &= try_set_bits(pb, 7);
                if base != 0 {
                    ok &= try_set_bits(base, BASE_BITS_BUTTON_PB);
                }
            }
            ok
        }
    }

    /// standard IN_BUTTON_DOWN / IN_BUTTON_UP: clear transition words even if
    /// the primary word already matches, and synchronize the protobuf copy.
    pub fn set_button(self, bit: u64, down: bool) -> bool {
        let Some(guard) = crate::mutation::acquire() else {
            return false;
        };
        unsafe {
            let mut ok = true;
            let base = self.base();
            let pb = if base != 0 {
                let Some(pb) = read_command_ptr(base + BASE_BUTTON_STATE) else {
                    return false;
                };
                pb
            } else {
                0
            };
            for address in [
                self.address + CMD_BUTTONS + CMD_BUTTON_VALUE,
                pb + PB_BUTTON_VALUE,
            ] {
                if address == PB_BUTTON_VALUE {
                    continue;
                }
                for index in 0..3 {
                    let old = read_command::<u64>(address + index * 8).unwrap_or(0);
                    let value = if index == 0 && down {
                        old | bit
                    } else {
                        old & !bit
                    };
                    ok &= guard.write(address + index * 8, value);
                }
            }
            if ok && pb != 0 {
                ok &= try_set_bits(pb, 7);
                if base != 0 {
                    ok &= try_set_bits(base, BASE_BITS_BUTTON_PB);
                }
            }
            ok
        }
    }

    /// Atomic button transition helper
    /// (`ragebot.cpp:305`, `usercmd.cpp:606-628`): sets `buttons[0]` (`held`) and
    /// `buttons[1]` (`changed = down != was_down`), clears `buttons[2]` for `bit`,
    /// and drops subtick steps for `bit` when `!down`.
    pub fn set_button_transition(self, bit: u64, down: bool, was_down: bool) -> bool {
        let Some(guard) = crate::mutation::acquire() else {
            return false;
        };
        let backup = unsafe { CommandStateBackup::capture(self) };
        if !down {
            self.clear_button_events(bit);
        }
        unsafe {
            let result = (|| -> bool {
                let mut ok = true;
                let base = self.base();
                let pb = if base != 0 {
                    let Some(pb) = read_command_ptr(base + BASE_BUTTON_STATE) else {
                        return false;
                    };
                    pb
                } else {
                    0
                };
                let changed_flag = down != was_down;
                for address in [
                    self.address + CMD_BUTTONS + CMD_BUTTON_VALUE,
                    pb + PB_BUTTON_VALUE,
                ] {
                    if address == PB_BUTTON_VALUE {
                        continue;
                    }
                    let old_held = read_command::<u64>(address).unwrap_or(0);
                    let old_changed = read_command::<u64>(address + 8).unwrap_or(0);
                    let old_scroll = read_command::<u64>(address + 16).unwrap_or(0);
                    let new_held = if down {
                        old_held | bit
                    } else {
                        old_held & !bit
                    };
                    let new_changed = if changed_flag {
                        old_changed | bit
                    } else {
                        old_changed & !bit
                    };
                    let new_scroll = old_scroll & !bit;
                    ok &= guard.write(address, new_held);
                    ok &= guard.write(address + 8, new_changed);
                    ok &= guard.write(address + 16, new_scroll);
                }
                if ok && pb != 0 {
                    ok &= try_set_bits(pb, 7);
                    if base != 0 {
                        ok &= try_set_bits(base, BASE_BITS_BUTTON_PB);
                    }
                }
                ok
            })();
            if !result {
                backup.restore();
            }
            result
        }
    }

    /// Writes `bit` into `CInButtonState::nValueScroll` (`buttons[2]`) while clearing
    /// held (`buttons[0]`) and changed (`buttons[1]`) bits on both command and protobuf
    /// button states (CS2 command pipeline / 0x1a5290 CS2 bhop impulse path).
    pub fn set_scroll_button(self, bit: u64, down: bool) -> bool {
        let Some(guard) = crate::mutation::acquire() else {
            return false;
        };
        unsafe {
            let mut ok = true;
            let base = self.base();
            let pb = if base != 0 {
                let Some(pb) = read_command_ptr(base + BASE_BUTTON_STATE) else {
                    return false;
                };
                pb
            } else {
                0
            };
            for address in [
                self.address + CMD_BUTTONS + CMD_BUTTON_VALUE,
                pb + PB_BUTTON_VALUE,
            ] {
                if address == PB_BUTTON_VALUE {
                    continue;
                }
                for index in 0..3 {
                    let old = read_command::<u64>(address + index * 8).unwrap_or(0);
                    let value = if index == 2 && down {
                        old | bit
                    } else {
                        old & !bit
                    };
                    ok &= guard.write(address + index * 8, value);
                }
            }
            if ok && pb != 0 {
                ok &= try_set_bits(pb, 7);
                if base != 0 {
                    ok &= try_set_bits(base, BASE_BITS_BUTTON_PB);
                }
            }
            ok
        }
    }

    #[inline]
    pub fn forward_move(self) -> f32 {
        unsafe { read_command::<f32>(self.base() + BASE_FORWARD_MOVE).unwrap_or(0.0) }
    }

    pub fn set_forward_move(self, value: f32) -> bool {
        unsafe {
            let base = self.base();
            if base == 0 {
                return false;
            }
            guarded_write(base + BASE_FORWARD_MOVE, value)
                && self.touch_base()
                && try_set_bits(base, BASE_BITS_FORWARD_MOVE)
        }
    }

    #[inline]
    pub fn side_move(self) -> f32 {
        unsafe { read_command::<f32>(self.base() + BASE_SIDE_MOVE).unwrap_or(0.0) }
    }

    pub fn set_side_move(self, value: f32) -> bool {
        unsafe {
            let base = self.base();
            if base == 0 {
                return false;
            }
            guarded_write(base + BASE_SIDE_MOVE, value)
                && self.touch_base()
                && try_set_bits(base, BASE_BITS_SIDE_MOVE)
        }
    }

    #[inline]
    pub fn up_move(self) -> f32 {
        unsafe { read_command::<f32>(self.base() + BASE_UP_MOVE).unwrap_or(0.0) }
    }

    pub fn set_up_move(self, value: f32) -> bool {
        unsafe {
            let base = self.base();
            if base == 0 {
                return false;
            }
            guarded_write(base + BASE_UP_MOVE, value) && try_set_bits(base, BASE_BITS_UP_MOVE)
        }
    }

    #[inline]
    pub fn mouse_dx(self) -> i32 {
        unsafe { memory::read_i32(self.base() + BASE_MOUSE_DX).unwrap_or(0) }
    }

    #[inline]
    pub fn mouse_dy(self) -> i32 {
        unsafe { memory::read_i32(self.base() + BASE_MOUSE_DY).unwrap_or(0) }
    }

    pub fn set_mouse_delta(self, dx: i32, dy: i32) -> bool {
        unsafe {
            let base = self.base();
            if base == 0 {
                return false;
            }
            if !guarded_write(base + BASE_MOUSE_DX, dx) || !guarded_write(base + BASE_MOUSE_DY, dy)
            {
                return false;
            }
            try_set_bits(base, BASE_BITS_MOUSE_DX) & try_set_bits(base, BASE_BITS_MOUSE_DY)
        }
    }

    #[inline]
    pub fn client_tick(self) -> i32 {
        unsafe { memory::read_i32(self.base() + BASE_CLIENT_TICK).unwrap_or(0) }
    }

    pub fn set_client_tick(self, tick: i32) -> bool {
        unsafe {
            let base = self.base();
            if base == 0 {
                return false;
            }
            guarded_write(base + BASE_CLIENT_TICK, tick) && try_set_bits(base, 0x20)
        }
    }

    /// Флаги локального пехотинца (m_fFlags).
    pub fn local_flags() -> u32 {
        unsafe {
            crate::pawn::Pawn::local()
                .and_then(|pawn| read_command::<u32>(pawn.address + PAWN_FLAGS))
                .unwrap_or(0)
        }
    }

    pub fn local_velocity() -> Vec3 {
        unsafe {
            crate::pawn::Pawn::local()
                .and_then(|pawn| read_command::<[f32; 3]>(pawn.address + PAWN_VELOCITY))
                .map(|v| Vec3::new(v[0], v[1], v[2]))
                .unwrap_or_default()
        }
    }

    pub fn local_eye_position() -> Option<Vec3> {
        let pawn = unsafe { crate::pawn::Pawn::local() }?;
        pawn.eye_position()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    static TEST_STEP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static TEST_ARENA: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(usize::MAX);
    unsafe extern "system" fn allocate_test_step(arena: usize) -> usize {
        TEST_ARENA.store(arena, std::sync::atomic::Ordering::Relaxed);
        TEST_STEP.load(std::sync::atomic::Ordering::Relaxed)
    }
    unsafe extern "system" fn append_test_step(field: usize, step: usize) -> usize {
        memory::write(field + REPEATED_COUNT, 1i32);
        step
    }
    #[test]
    fn heap_owned_subtick_calls_native_allocator_with_null_arena() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut field = [0usize; 4];
        let mut step = [0u64; 8];
        let address = step.as_mut_ptr() as usize;
        TEST_STEP.store(address, std::sync::atomic::Ordering::Relaxed);
        unsafe {
            assert_eq!(
                allocate_subtick(
                    field.as_mut_ptr() as usize,
                    allocate_test_step,
                    append_test_step
                ),
                Some(address)
            );
            assert_eq!(TEST_ARENA.load(std::sync::atomic::Ordering::Relaxed), 0);
            assert_eq!(
                memory::read::<i32>(field.as_ptr() as usize + REPEATED_COUNT),
                Some(1)
            );
        }
    }
    #[test]
    fn subtick_backup_restores_count_elements_and_step_bytes() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut base = [0u64; 32];
        let mut rep = [2usize, 0, 0];
        let mut step_a = [0u64; 8];
        let mut step_b = [0u64; 8];
        let base_address = base.as_mut_ptr() as usize;
        let step_a_address = step_a.as_mut_ptr() as usize;
        let step_b_address = step_b.as_mut_ptr() as usize;
        let field = base_address + BASE_SUBTICK_FIELD;
        let original_a = [0xAAu8; SUBTICK_MESSAGE_SIZE];
        let original_b = [0xBBu8; SUBTICK_MESSAGE_SIZE];
        unsafe {
            rep[1] = step_a_address;
            rep[2] = step_b_address;
            memory::write(field + REPEATED_COUNT, 2i32);
            memory::write(field + REPEATED_REP, rep.as_mut_ptr() as usize);
            memory::write(step_a_address, original_a);
            memory::write(step_b_address, original_b);
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    crate::mutation::set_allowed(false);
                }
            }
            crate::mutation::set_allowed(true);
            let _reset = Reset;
            let backup = SubtickStateBackup::capture(base_address);
            memory::write(step_a_address, [0u8; SUBTICK_MESSAGE_SIZE]);
            memory::write(
                rep.as_mut_ptr() as usize + REPEATED_ELEMENTS,
                step_b_address,
            );
            memory::write(field + REPEATED_COUNT, 1i32);
            backup.restore();
            assert_eq!(memory::read::<i32>(field + REPEATED_COUNT), Some(2));
            assert_eq!(
                memory::read::<usize>(rep.as_ptr() as usize + REPEATED_ELEMENTS),
                Some(step_a_address)
            );
            assert_eq!(
                memory::read::<usize>(rep.as_ptr() as usize + REPEATED_ELEMENTS + 8),
                Some(step_b_address)
            );
            assert_eq!(
                memory::read::<[u8; SUBTICK_MESSAGE_SIZE]>(step_a_address),
                Some(original_a)
            );
            assert_eq!(
                memory::read::<[u8; SUBTICK_MESSAGE_SIZE]>(step_b_address),
                Some(original_b)
            );
            memory::write(field + REPEATED_COUNT, 0i32);
            let zero_backup = SubtickStateBackup::capture(base_address);
            memory::write(field + REPEATED_COUNT, 1i32);
            zero_backup.restore();
            assert_eq!(memory::read::<i32>(field + REPEATED_COUNT), Some(0));
        }
    }

    #[test]
    fn subtick_backup_with_out_of_range_count_does_not_restore_or_panic() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut base = [0u64; 32];
        let mut rep = [0usize; 2];
        let base_address = base.as_mut_ptr() as usize;
        let field = base_address + BASE_SUBTICK_FIELD;
        unsafe {
            memory::write(field + REPEATED_COUNT, MAX_SUBTICK_STEPS + 1);
            memory::write(field + REPEATED_REP, rep.as_mut_ptr() as usize);
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    crate::mutation::set_allowed(false);
                }
            }
            crate::mutation::set_allowed(true);
            let _reset = Reset;
            let backup = SubtickStateBackup::capture(base_address);
            memory::write(field + REPEATED_COUNT, 0i32);
            backup.restore();
            assert_eq!(memory::read::<i32>(field + REPEATED_COUNT), Some(0));
        }
    }

    #[test]
    fn ring_cursor_wraps_and_rejects_stale_or_unbuilt_commands() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut ring = vec![0u64; (COMMAND_RING_SEQUENCE + 16) / 8];
        let mut base = [0u64; 32];
        let address = ring.as_mut_ptr() as usize;
        let sequence = 151;
        let command = address + COMMAND_RING_STRIDE;
        unsafe {
            memory::write(command + CMD_COMMAND_NUMBER, sequence as i64);
            memory::write(command + CMD_BASE_CMD, base.as_mut_ptr() as usize);
            assert_eq!(
                UserCmd::from_ring_cursor((address, sequence))
                    .unwrap()
                    .address(),
                command
            );
            assert!(UserCmd::from_ring_cursor((address, 1)).is_none());
            assert!(UserCmd::from_ring_cursor((address, 0)).is_none());
            memory::write(command + CMD_BASE_CMD, 0usize);
            assert!(UserCmd::from_ring_cursor((address, sequence)).is_none());
        }
    }
    #[test]
    fn create_move_advance_selects_new_command_not_readable_previous_command() {
        let mut ring = vec![0u64; (COMMAND_RING_SEQUENCE + 16) / 8];
        let mut previous_base = [0u64; 32];
        let mut current_base = [0u64; 32];
        let ring_ptr = ring.as_mut_ptr() as usize;
        let previous = ring_ptr;
        let current = ring_ptr + COMMAND_RING_STRIDE;
        unsafe {
            memory::write(previous + CMD_COMMAND_NUMBER, 150i64);
            memory::write(previous + CMD_BASE_CMD, previous_base.as_mut_ptr() as usize);
            memory::write(current + CMD_COMMAND_NUMBER, 151i64);
            memory::write(current + CMD_BASE_CMD, current_base.as_mut_ptr() as usize);
            assert!(UserCmd::from_raw(previous).is_some());
            assert_eq!(
                UserCmd::from_new_ring_command((ring_ptr, 150), (ring_ptr, 151))
                    .unwrap()
                    .address(),
                current
            );
            assert!(UserCmd::from_new_ring_command((ring_ptr, 150), (ring_ptr, 150)).is_none());
            assert!(UserCmd::from_new_ring_command((ring_ptr, 151), (ring_ptr, 150)).is_none());
            assert!(UserCmd::from_new_ring_command((ring_ptr, 150), (ring_ptr, 152)).is_none());
            assert!(UserCmd::from_new_ring_command((ring_ptr + 8, 150), (ring_ptr, 151)).is_none());
            memory::write(current + CMD_COMMAND_NUMBER, 1i64);
            assert!(UserCmd::from_new_ring_command((ring_ptr, 150), (ring_ptr, 151)).is_none());
        }
    }
    #[test]
    fn jump_replay_reuses_edge_and_aa_preserves_transitions_and_events() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut command = [0u64; 32];
        let mut base = [0u64; 32];
        let mut buttons = [0u64; 16];
        let mut step = [0u64; 8];
        let mut rep = [1u64, step.as_mut_ptr() as u64];
        let address = command.as_mut_ptr() as usize;
        let b = base.as_mut_ptr() as usize;
        let pb = buttons.as_mut_ptr() as usize;
        let event = step.as_mut_ptr() as usize;
        unsafe {
            memory::write(address + CMD_BASE_CMD, b);
            memory::write(b + BASE_BUTTON_STATE, pb);
            memory::write(b + BASE_SUBTICK_FIELD + REPEATED_COUNT, 1i32);
            memory::write(
                b + BASE_SUBTICK_FIELD + REPEATED_REP,
                rep.as_mut_ptr() as usize,
            );
            memory::write(event + SUBTICK_BUTTON, IN_JUMP);
            memory::write(event + PB_HAS_BITS, 7u32);
            memory::write(event + SUBTICK_WHEN, 0.0f32);
            for word in [
                address + CMD_BUTTONS + CMD_BUTTON_VALUE,
                pb + PB_BUTTON_VALUE,
            ] {
                memory::write(word, IN_ATTACK | IN_FORWARD);
                memory::write(word + 8, IN_FORWARD);
                memory::write(word + 16, IN_USE);
            }
            crate::mutation::set_allowed(true);
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    crate::mutation::set_allowed(false);
                }
            }
            let _reset = Reset;
            let cmd = UserCmd::from_raw(address).unwrap();
            for _ in 0..3 {
                assert!(cmd.write_jump(true, true, 0.4));
                assert_eq!(
                    memory::read::<i32>(b + BASE_SUBTICK_FIELD + REPEATED_COUNT),
                    Some(1)
                );
                assert_eq!(cmd.movement_steps(IN_JUMP), vec![(IN_JUMP, 0.4, true)]);
            }
            assert!(cmd.set_forward_move(-1.0));
            assert!(cmd.sync_movement_held_buttons());
            assert!(cmd.buttons() & IN_BACK != 0 && cmd.buttons() & IN_ATTACK != 0);
            assert_eq!(
                memory::read::<u64>(address + CMD_BUTTONS + CMD_BUTTON_VALUE + 8),
                Some(IN_FORWARD | IN_JUMP)
            );
            assert_eq!(
                memory::read::<u64>(address + CMD_BUTTONS + CMD_BUTTON_VALUE + 16),
                Some(IN_USE)
            );
            assert_eq!(cmd.movement_steps(IN_JUMP), vec![(IN_JUMP, 0.4, true)]);
            assert!(cmd.write_jump(false, true, 0.0));
            assert_eq!(cmd.buttons() & IN_JUMP, 0);
            assert_eq!(cmd.movement_steps(IN_JUMP), vec![(IN_JUMP, 0.0, false)]);
            let mut retry_step = [0u64; 8];
            let retry_address = retry_step.as_mut_ptr() as usize;
            let mut retry_rep = [2u64, event as u64, retry_address as u64];
            memory::write(
                b + BASE_SUBTICK_FIELD + REPEATED_REP,
                retry_rep.as_mut_ptr() as usize,
            );
            memory::write(b + BASE_SUBTICK_FIELD + REPEATED_COUNT, 2i32);
            memory::write(retry_address + SUBTICK_BUTTON, IN_JUMP);
            memory::write(retry_address + PB_HAS_BITS, 7u32);
            for _ in 0..3 {
                assert!(cmd.write_jump_cycle(true, true, 0.001, true));
                assert_eq!(
                    cmd.movement_steps(IN_JUMP),
                    vec![(IN_JUMP, 0.0, false), (IN_JUMP, 0.001, true)]
                );
                assert_eq!(
                    memory::read::<i32>(b + BASE_SUBTICK_FIELD + REPEATED_COUNT),
                    Some(2)
                );
                assert_ne!(cmd.buttons() & IN_ATTACK, 0);
                assert_ne!(cmd.buttons() & IN_JUMP, 0);
            }
        }
    }

    #[test]
    fn movement_writes_preserve_protobuf_header_and_clear_subtick_jump() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut command = [0u64; 32];
        let mut base = [0u64; 32];
        let mut buttons = [0u64; 16];
        let mut step = [0u64; 8];
        let mut rep = [1u64, step.as_mut_ptr() as u64];
        let command_address = command.as_mut_ptr() as usize;
        let base_address = base.as_mut_ptr() as usize;
        let buttons_address = buttons.as_mut_ptr() as usize;
        let step_address = step.as_mut_ptr() as usize;
        unsafe {
            memory::write(command_address + CMD_BASE_CMD, base_address);
            memory::write(base_address + BASE_BUTTON_STATE, buttons_address);
            memory::write(base_address + 8, 0x123456789ABCDEF0u64);
            memory::write(base_address + PB_CACHED_BITS, 123u32);
            memory::write(command_address + CMD_MESSAGE + PB_CACHED_BITS, 456u32);
            // Literal offsets from build 14201 dump, independent of accessor aliases.
            memory::write(base_address + 0x48, 0x1234ABCDusize);
            memory::write(base_address + 0x50, 456i32);
            memory::write(base_address + 0x54, 789i32);
            memory::write(base_address + BASE_SUBTICK_FIELD + REPEATED_COUNT, 1i32);
            memory::write(
                base_address + BASE_SUBTICK_FIELD + REPEATED_REP,
                rep.as_mut_ptr() as usize,
            );
            for i in 0..3 {
                memory::write(
                    command_address + CMD_BUTTONS + CMD_BUTTON_VALUE + i * 8,
                    IN_JUMP | IN_DUCK,
                );
                memory::write(buttons_address + PB_BUTTON_VALUE + i * 8, IN_JUMP | IN_DUCK);
            }
            memory::write(step_address + SUBTICK_BUTTON, IN_JUMP);
            memory::write(step_address + SUBTICK_PRESSED, true);
            let cmd = UserCmd::from_raw(command_address).unwrap();
            crate::mutation::set_allowed(false);
            assert!(!cmd.set_forward_move(0.75));
            assert_eq!(cmd.forward_move(), 0.0);
            crate::mutation::set_allowed(true);
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    crate::mutation::set_allowed(false);
                }
            }
            let _reset = Reset;
            assert!(cmd.set_forward_move(0.75));
            assert_eq!(
                memory::read::<u64>(base_address + 8),
                Some(0x123456789ABCDEF0)
            );
            assert_eq!(
                memory::read::<u32>(base_address + PB_CACHED_BITS),
                Some(123)
            );
            assert_eq!(
                memory::read::<u32>(command_address + CMD_MESSAGE + PB_CACHED_BITS),
                Some(456)
            );
            assert_eq!(
                memory::read::<u32>(command_address + CMD_MESSAGE + PB_HAS_BITS).unwrap() & 1,
                1
            );
            assert_eq!(
                memory::read::<u32>(base_address + PB_HAS_BITS).unwrap() & BASE_BITS_FORWARD_MOVE,
                BASE_BITS_FORWARD_MOVE
            );
            assert_eq!(memory::read::<f32>(base_address + 0x58), Some(0.75));
            assert_eq!(memory::read::<usize>(base_address + 0x48), Some(0x1234ABCD));
            assert_eq!(memory::read::<i32>(base_address + 0x50), Some(456));
            assert_eq!(cmd.client_tick(), 789);
            cmd.clear_button_events(IN_JUMP);
            for i in 0..3 {
                assert_eq!(
                    memory::read::<u64>(command_address + CMD_BUTTONS + CMD_BUTTON_VALUE + i * 8),
                    Some(IN_DUCK)
                );
                assert_eq!(
                    memory::read::<u64>(buttons_address + PB_BUTTON_VALUE + i * 8),
                    Some(IN_DUCK)
                );
            }
            assert_eq!(memory::read::<u64>(step_address + SUBTICK_BUTTON), Some(0));
            assert_eq!(
                memory::read::<bool>(step_address + SUBTICK_PRESSED),
                Some(false)
            );
            assert!(cmd.set_button(IN_DUCK, true));
            assert_eq!(
                memory::read::<u64>(buttons_address + PB_BUTTON_VALUE + 8),
                Some(0)
            );
            assert_eq!(
                memory::read::<u64>(buttons_address + PB_BUTTON_VALUE + 16),
                Some(0)
            );
        }
    }

    #[test]
    fn cleared_native_stream_and_sync_preserve_wish_and_action_events() {
        let _serial = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut command = [0u64; 32];
        let mut base = [0u64; 32];
        let mut buttons = [0u64; 8];
        let mut angles = [0u64; 8];
        let mut step = [0u64; 8];
        let mut sync = [0u64; 8];
        let sync_address = sync.as_mut_ptr() as usize;
        let mut rep = [2usize, step.as_mut_ptr() as usize, sync_address];
        let address = command.as_mut_ptr() as usize;
        let b = base.as_mut_ptr() as usize;
        let event = step.as_mut_ptr() as usize;
        unsafe {
            memory::write(address + CMD_BASE_CMD, b);
            memory::write(b + BASE_BUTTON_STATE, buttons.as_mut_ptr() as usize);
            memory::write(b + BASE_VIEW_ANGLES, angles.as_mut_ptr() as usize);
            memory::write(b + BASE_SUBTICK_FIELD + REPEATED_COUNT, 1i32);
            memory::write(
                b + BASE_SUBTICK_FIELD + REPEATED_REP,
                rep.as_mut_ptr() as usize,
            );
            memory::write(event + PB_HAS_BITS, SUBTICK_BUTTON_BITS);
            memory::write(event + SUBTICK_BUTTON, IN_JUMP);
            memory::write(event + SUBTICK_WHEN, 0.5f32);
        }
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                crate::mutation::set_allowed(false);
            }
        }
        crate::mutation::set_allowed(true);
        let _reset = Reset;
        let cmd = unsafe { UserCmd::from_raw(address).unwrap() };
        assert!(cmd.set_forward_move(1.0) && cmd.set_side_move(-1.0));
        assert!(cmd.sync_movement_buttons());
        unsafe {
            memory::write(
                event + PB_HAS_BITS,
                SUBTICK_BUTTON_BITS | SUBTICK_ANALOG_BITS,
            );
            memory::write(event + SUBTICK_ANALOG_FORWARD, [0.5f32, 0.25]);
        }
        let native_before = cmd.capture_native_movement();
        let guard = crate::mutation::acquire().unwrap();
        assert!(cmd.clear_subtick_list(&guard));
        assert_eq!((cmd.forward_move(), cmd.side_move()), (1.0, -1.0));
        assert_eq!(cmd.subtick_count(), 0);
        assert_eq!(cmd.has_move_subticks(), Some(false));
        let native_after = cmd.capture_native_movement().unwrap();
        assert!(native_before != Some(native_after));
        // Simulate native append with preallocated fixture messages, then run
        // the production sync writer/finalizer (no engine ABI is mocked).
        unsafe {
            guard.write(event + PB_HAS_BITS, SUBTICK_BUTTON_BITS);
            guard.write(event + SUBTICK_ANALOG_FORWARD, [0.0f32; 2]);
            guard.write(b + BASE_SUBTICK_FIELD + REPEATED_COUNT, 2i32);
        }
        assert!(cmd.write_movement_sync(sync_address, (1.0, 0.0), &guard));
        assert!(cmd.sort_subtick_events(&guard));
        cmd.finish_movement_axes(true);
        assert_eq!((cmd.forward_move(), cmd.side_move()), (0.0, 0.0));
        let delta =
            unsafe { memory::read::<[f32; 2]>(sync_address + SUBTICK_ANALOG_FORWARD).unwrap() };
        assert_eq!((1.0 + delta[0], delta[1]), (1.0, -1.0));
        assert!(cmd.publish_movement(native_after, Some((1.0, 0.0))));
        assert_eq!(cmd.subtick_count(), 2);
        let metadata = cmd.protobuf_metadata().unwrap();
        assert_eq!(&metadata[1..], &[0, 1, 0, 2, 2]);
        let hash = cmd.movement_fingerprint().unwrap();
        unsafe {
            memory::write(event + SUBTICK_WHEN, 0.75f32);
        }
        assert_ne!(cmd.movement_fingerprint(), Some(hash));
        assert_eq!(cmd.movement_steps(IN_JUMP), vec![(IN_JUMP, 0.75, false)]);
        assert!(cmd.clear_subtick_list(&guard));
        assert!(cmd.set_forward_move(1.0));
        cmd.finish_movement_axes(false);
        assert_eq!(cmd.forward_move(), 1.0);
        // input.cpp::apply emits sync even when base == seed; the late sync
        // does not repeat the producer finalization or zero base again.
        assert!(cmd.write_movement_sync(sync_address, (1.0, 0.0), &guard));
        unsafe {
            guard.write(b + BASE_SUBTICK_FIELD + REPEATED_COUNT, 1i32);
        }
        assert_eq!(cmd.has_move_subticks(), Some(true));
        assert_eq!(
            unsafe { memory::read::<[f32; 2]>(sync_address + SUBTICK_ANALOG_FORWARD) },
            Some([0.0; 2])
        );
        assert_eq!(cmd.forward_move(), 1.0);
    }

    #[test]
    fn publication_outcomes_name_the_refusing_stage() {
        let _serial = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut command = [0u64; 32];
        let mut base = [0u64; 32];
        let mut buttons = [0u64; 8];
        let address = command.as_mut_ptr() as usize;
        let b = base.as_mut_ptr() as usize;
        unsafe {
            memory::write(address + CMD_BASE_CMD, b);
            memory::write(b + BASE_BUTTON_STATE, buttons.as_mut_ptr() as usize);
        }
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                crate::mutation::set_allowed(false);
                BASE_MOVEMENT_OWNER.store(0, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let _reset = Reset;
        crate::mutation::set_allowed(false);
        let cmd = unsafe { UserCmd::from_raw(address).unwrap() };
        let native = cmd.capture_native_movement().unwrap();
        assert_eq!(
            cmd.publish_movement_outcome(native, Some((0.0, 0.0))),
            PublishOutcome::SyncRefusedMutation
        );
        crate::mutation::set_allowed(true);
        assert_eq!(
            cmd.publish_movement_outcome(native, None),
            PublishOutcome::NoSeedUnchanged
        );
        unsafe {
            memory::write(b + BASE_FORWARD_MOVE, f32::NAN);
        }
        assert_eq!(
            cmd.publish_movement_outcome(native, None),
            PublishOutcome::NonFiniteAxes
        );
        unsafe {
            memory::write(b + BASE_FORWARD_MOVE, 1.0f32);
        }
        assert_eq!(
            cmd.publish_movement_outcome(native, None),
            PublishOutcome::NoSeedRestored
        );
        assert_eq!((cmd.forward_move(), cmd.side_move()), (0.0, 0.0));
        assert!(cmd.set_forward_move(1.0));
        cmd.mark_base_movement_owner();
        assert_eq!(
            cmd.publish_movement_outcome(native, None),
            PublishOutcome::OwnerBaseAxes
        );
        cmd.clear_base_movement_owner();
        assert!(cmd.set_forward_move(1.0));
        assert!(!cmd.publish_movement(native, None));
        assert_eq!((cmd.forward_move(), cmd.side_move()), (0.0, 0.0));
        assert!(PublishOutcome::NoSeedUnchanged.is_failure());
        assert!(!PublishOutcome::NoSeedRestored.published());
        assert!(PublishOutcome::NoSeedRestored.needs_log());
    }
}

#[cfg(test)]
mod shot_history_tests {
    use super::*;
    #[test]
    fn trigger_uses_last_history_and_preserves_scroll_base_view_and_jump_events() {
        let _serial = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        with_subtick(|cmd, event, _guard| unsafe {
            let mut entries = [[0u64; 16]; 2];
            let mut angles = [[0u64; 8]; 2];
            let mut base_angle = [0u64; 8];
            let first = entries[0].as_mut_ptr() as usize;
            let last = entries[1].as_mut_ptr() as usize;
            let mut rep = [2usize, first, last];
            for (index, entry) in [first, last].into_iter().enumerate() {
                memory::write(
                    entry + HISTORY_VIEW_ANGLES,
                    angles[index].as_mut_ptr() as usize,
                );
                memory::write(entry + PB_HAS_BITS, HISTORY_BITS_PLAYER_TICK);
                memory::write(entry + HISTORY_PLAYER_TICK_COUNT, 201i32 + index as i32);
                memory::write(
                    angles[index].as_mut_ptr() as usize + PB_ANGLE_VALUE,
                    [1.0f32, 2.0, 3.0],
                );
            }
            memory::write(cmd.address() + CMD_HISTORY_COUNT, 2i32);
            memory::write(cmd.address() + CMD_HISTORY_REP, rep.as_mut_ptr() as usize);
            memory::write(cmd.address() + CMD_ATTACK1_HISTORY, 0i32);
            memory::write(
                cmd.base() + BASE_VIEW_ANGLES,
                base_angle.as_mut_ptr() as usize,
            );
            memory::write(
                base_angle.as_mut_ptr() as usize + PB_ANGLE_VALUE,
                [12.0f32, 17.0, 2.0],
            );
            memory::write(
                cmd.address() + CMD_BUTTONS + CMD_BUTTON_VALUE,
                [IN_JUMP, 0, IN_DUCK],
            );
            memory::write(event + PB_HAS_BITS, 7u32);
            memory::write(event + SUBTICK_BUTTON, IN_JUMP);
            memory::write(event + SUBTICK_PRESSED, true);
            memory::write(event + SUBTICK_WHEN, 0.4f32);
            assert_eq!(cmd.primary_shot_tick(), Some(201));
            assert_eq!(cmd.trigger_shot_sample().unwrap().0, Some(202));
            assert!(cmd.set_trigger_shot(QAngle::new(4.0, 5.0, 0.0)));
            assert_eq!(
                memory::read::<i32>(cmd.address() + CMD_ATTACK1_HISTORY),
                Some(1)
            );
            assert_eq!(cmd.primary_shot_tick(), Some(202));
            assert_eq!(
                memory::read::<[u64; 3]>(cmd.address() + CMD_BUTTONS + CMD_BUTTON_VALUE),
                Some([IN_JUMP | IN_ATTACK, IN_ATTACK, IN_DUCK])
            );
            assert_eq!(
                memory::read::<[f32; 3]>(base_angle.as_ptr() as usize + PB_ANGLE_VALUE),
                Some([12.0, 17.0, 2.0])
            );
            for angle in &angles {
                assert_eq!(
                    memory::read::<[f32; 3]>(angle.as_ptr() as usize + PB_ANGLE_VALUE),
                    Some([4.0, 5.0, 3.0])
                );
            }
            assert_eq!(cmd.movement_steps(IN_JUMP), vec![(IN_JUMP, 0.4, true)]);
            // No history requires no native subtick allocation or fake index.
            memory::write(cmd.address() + CMD_HISTORY_COUNT, 0i32);
            memory::write(cmd.address() + CMD_ATTACK1_HISTORY, -1i32);
            assert!(cmd.set_trigger_shot(QAngle::new(4.0, 5.0, 0.0)));
            assert_eq!(
                memory::read::<i32>(cmd.address() + CMD_ATTACK1_HISTORY),
                Some(-1)
            );
            assert_eq!(cmd.subtick_count(), 1);
        });
    }
    #[test]
    fn failed_primary_shot_without_history_rolls_back_partial_writes() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut command = [0u64; 32];
        let mut base = [0u64; 32];
        let mut buttons = [0u64; 8];
        let mut angles = [0u64; 8];
        let command_ptr = command.as_mut_ptr() as usize;
        let base_ptr = base.as_mut_ptr() as usize;
        let buttons_ptr = buttons.as_mut_ptr() as usize;
        let angles_ptr = angles.as_mut_ptr() as usize;
        unsafe {
            memory::write(command_ptr + CMD_BASE_CMD, base_ptr);
            memory::write(base_ptr + BASE_BUTTON_STATE, buttons_ptr);
            memory::write(base_ptr + BASE_VIEW_ANGLES, angles_ptr);
            memory::write(angles_ptr + PB_ANGLE_VALUE, [12.0f32, 17.0, 2.0]);
            memory::write(angles_ptr + PB_HAS_BITS, 0u32);
            memory::write(base_ptr + BASE_FORWARD_MOVE, 0.5f32);
            memory::write(base_ptr + BASE_SIDE_MOVE, -0.25f32);
            memory::write(base_ptr + PB_HAS_BITS, 0u32);
            memory::write(command_ptr + CMD_MESSAGE + PB_HAS_BITS, 0u32);
            memory::write(
                command_ptr + CMD_BUTTONS + CMD_BUTTON_VALUE,
                [IN_JUMP, 0, IN_DUCK],
            );
            memory::write(buttons_ptr + PB_BUTTON_VALUE, [IN_JUMP, 0, IN_DUCK]);
            memory::write(buttons_ptr + PB_HAS_BITS, 0u32);
            memory::write(command_ptr + CMD_HISTORY_COUNT, 0i32);
            memory::write(command_ptr + CMD_ATTACK1_HISTORY, -1i32);
            memory::write(base_ptr + BASE_SUBTICK_FIELD + REPEATED_COUNT, 0i32);
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    crate::mutation::set_allowed(false);
                }
            }
            crate::mutation::set_allowed(true);
            let _reset = Reset;
            let cmd = UserCmd::from_raw(command_ptr).unwrap();
            // No engine build in tests: the subtick push is refused after base
            // angles and button words were already written, exercising rollback.
            assert!(!cmd.set_primary_shot(QAngle::new(4.0, 5.0, 0.0)));
            assert_eq!(cmd.view_angles(), Some(QAngle::new(12.0, 17.0, 2.0)));
            assert_eq!(cmd.forward_move(), 0.5);
            assert_eq!(cmd.side_move(), -0.25);
            assert_eq!(
                memory::read::<[u64; 3]>(command_ptr + CMD_BUTTONS + CMD_BUTTON_VALUE),
                Some([IN_JUMP, 0, IN_DUCK])
            );
            assert_eq!(
                memory::read::<[u64; 3]>(buttons_ptr + PB_BUTTON_VALUE),
                Some([IN_JUMP, 0, IN_DUCK])
            );
            assert_eq!(memory::read::<u32>(angles_ptr + PB_HAS_BITS), Some(0));
            assert_eq!(memory::read::<u32>(base_ptr + PB_HAS_BITS), Some(0));
            assert_eq!(memory::read::<u32>(buttons_ptr + PB_HAS_BITS), Some(0));
            assert_eq!(
                memory::read::<u32>(command_ptr + CMD_MESSAGE + PB_HAS_BITS),
                Some(0)
            );
            assert_eq!(
                memory::read::<i32>(command_ptr + CMD_ATTACK1_HISTORY),
                Some(-1)
            );
        }
    }

    #[test]
    fn view_angle_writer_rejects_out_of_range_history_count_without_mutation() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        with_subtick(|cmd, _, _| unsafe {
            let mut base_angles = [0u64; 8];
            let mut entry = [0u64; 16];
            let mut history_angles = [0u64; 8];
            let mut rep = [0usize; MAX_HISTORY_ENTRIES as usize + 1];
            let entry_address = entry.as_mut_ptr() as usize;
            let history_angles_address = history_angles.as_mut_ptr() as usize;
            let base_angles_address = base_angles.as_mut_ptr() as usize;
            rep[1] = entry_address;
            memory::write(cmd.base() + BASE_VIEW_ANGLES, base_angles_address);
            memory::write(base_angles_address + PB_ANGLE_VALUE, [12.0f32, 17.0, 2.0]);
            memory::write(base_angles_address + PB_HAS_BITS, 0u32);
            memory::write(entry_address + PB_HAS_BITS, 0u32);
            memory::write(entry_address + HISTORY_VIEW_ANGLES, history_angles_address);
            memory::write(history_angles_address + PB_ANGLE_VALUE, [1.0f32, 2.0, 3.0]);
            memory::write(history_angles_address + PB_HAS_BITS, 0u32);
            memory::write(cmd.address() + CMD_HISTORY_COUNT, MAX_HISTORY_ENTRIES + 1);
            memory::write(cmd.address() + CMD_HISTORY_REP, rep.as_mut_ptr() as usize);
            assert!(!cmd.set_view_angles(QAngle::new(4.0, 5.0, 0.0)));
            assert_eq!(cmd.view_angles(), Some(QAngle::new(12.0, 17.0, 2.0)));
            assert_eq!(
                memory::read::<u32>(base_angles_address + PB_HAS_BITS),
                Some(0)
            );
            assert_eq!(
                memory::read::<[f32; 3]>(history_angles_address + PB_ANGLE_VALUE),
                Some([1.0, 2.0, 3.0])
            );
            assert_eq!(memory::read::<u32>(entry_address + PB_HAS_BITS), Some(0));
            assert_eq!(
                memory::read::<u32>(history_angles_address + PB_HAS_BITS),
                Some(0)
            );
        });
    }

    #[test]
    fn ordinary_aa_updates_base_and_history_preserves_jump_and_rejects_indexed_shots() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        with_subtick(|cmd, step, _| unsafe {
            let mut base_angles = [0u64; 8];
            let mut entries = [[0u64; 16]; 3];
            let mut angles = [[0u64; 8]; 3];
            let mut rep = [3usize, 0, 0, 0];
            memory::write(
                cmd.base() + BASE_VIEW_ANGLES,
                base_angles.as_mut_ptr() as usize,
            );
            memory::write(
                base_angles.as_mut_ptr() as usize + PB_ANGLE_VALUE,
                [23.0f32, 10.0, 0.0],
            );
            memory::write(cmd.base() + BASE_FORWARD_MOVE, 1.0f32);
            memory::write(
                cmd.address() + CMD_BUTTONS + CMD_BUTTON_VALUE,
                IN_FORWARD | IN_JUMP,
            );
            memory::write(cmd.address() + CMD_HISTORY_COUNT, 3i32);
            memory::write(cmd.address() + CMD_HISTORY_REP, rep.as_mut_ptr() as usize);
            for i in 0..3 {
                let entry = entries[i].as_mut_ptr() as usize;
                let angle = angles[i].as_mut_ptr() as usize;
                rep[i + 1] = entry;
                memory::write(
                    entry + PB_HAS_BITS,
                    HISTORY_BITS_VIEW_ANGLES | HISTORY_BITS_PLAYER_TICK,
                );
                memory::write(entry + HISTORY_VIEW_ANGLES, angle);
                memory::write(entry + HISTORY_PLAYER_TICK_COUNT, 100 + i as i32);
                memory::write(
                    angle + PB_ANGLE_VALUE,
                    [23.0f32 + i as f32, 10.0 + i as f32, 0.0],
                );
            }
            memory::write(step + PB_HAS_BITS, SUBTICK_BUTTON_BITS);
            memory::write(step + SUBTICK_BUTTON, IN_JUMP);
            memory::write(step + SUBTICK_PRESSED, true);
            memory::write(step + SUBTICK_WHEN, 0.4f32);
            let pose = QAngle::new(89.0, -170.0, 0.0);
            for _ in 0..3 {
                assert!(cmd.set_antiaim_angles(pose));
                assert_eq!(cmd.view_angles(), Some(pose));
                assert_eq!(cmd.last_history_view(), Some(pose));
                assert!((cmd.forward_move() + 1.0).abs() < 0.0001);
                assert!(cmd.side_move().abs() < 0.0001);
                for i in 0..3 {
                    assert_eq!(
                        memory::read::<[f32; 3]>(angles[i].as_ptr() as usize + PB_ANGLE_VALUE),
                        Some([89.0, -170.0, 0.0])
                    );
                    assert_eq!(
                        memory::read::<i32>(
                            entries[i].as_ptr() as usize + HISTORY_PLAYER_TICK_COUNT
                        ),
                        Some(100 + i as i32)
                    );
                }
                assert_eq!(cmd.movement_steps(IN_JUMP), vec![(IN_JUMP, 0.4, true)]);
            }
            memory::write(cmd.address() + CMD_MESSAGE + PB_HAS_BITS, 0x20u32);
            memory::write(cmd.address() + CMD_ATTACK1_HISTORY, 1i32);
            assert!(!cmd.set_antiaim_angles(QAngle::default()));
            assert_eq!(cmd.view_angles(), Some(pose));
            assert_eq!(cmd.last_history_view(), Some(pose));
            memory::write(cmd.address() + CMD_MESSAGE + PB_HAS_BITS, 0u32);
            memory::write(cmd.address() + CMD_HISTORY_COUNT, MAX_HISTORY_ENTRIES + 1);
            assert!(!cmd.set_antiaim_angles(QAngle::default()));
            assert_eq!(cmd.view_angles(), Some(pose));
        });
    }

    #[test]
    fn shot_seed_tick_uses_selected_history_sample_and_requires_its_has_bit() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        with_subtick(|cmd, _, _| unsafe {
            let mut entries = [[0u64; 16]; 2];
            let first = entries[0].as_mut_ptr() as usize;
            let second = entries[1].as_mut_ptr() as usize;
            let mut rep = [2usize, first, second];
            memory::write(cmd.address() + CMD_HISTORY_COUNT, 2i32);
            memory::write(cmd.address() + CMD_HISTORY_REP, rep.as_mut_ptr() as usize);
            memory::write(cmd.address() + CMD_ATTACK1_HISTORY, -1i32);
            memory::write(first + PB_HAS_BITS, HISTORY_BITS_PLAYER_TICK);
            memory::write(second + PB_HAS_BITS, HISTORY_BITS_PLAYER_TICK);
            memory::write(first + HISTORY_PLAYER_TICK_COUNT, 100i32);
            memory::write(second + HISTORY_PLAYER_TICK_COUNT, 101i32);
            assert_eq!(cmd.primary_shot_tick(), Some(101));
            memory::write(cmd.address() + CMD_ATTACK1_HISTORY, 0i32);
            assert_eq!(cmd.primary_shot_tick(), Some(100));
            memory::write(first + PB_HAS_BITS, 0u32);
            assert_eq!(cmd.primary_shot_tick(), None);
            let mut positions = [[0u64; 8]; 2];
            let p0 = positions[0].as_mut_ptr() as usize;
            let p1 = positions[1].as_mut_ptr() as usize;
            memory::write(first + PB_HAS_BITS, HISTORY_BITS_SHOOT_POSITION);
            memory::write(second + PB_HAS_BITS, HISTORY_BITS_SHOOT_POSITION);
            memory::write(first + HISTORY_SHOOT_POSITION, p0);
            memory::write(second + HISTORY_SHOOT_POSITION, p1);
            memory::write(p0 + PB_ANGLE_VALUE, Vec3::new(10.0, 20.0, 64.0));
            memory::write(p1 + PB_ANGLE_VALUE, Vec3::new(12.0, 20.0, 64.0));
            assert_eq!(
                cmd.primary_shot_position(),
                Some(Vec3::new(10.0, 20.0, 64.0))
            );
            memory::write(cmd.address() + CMD_ATTACK1_HISTORY, -1i32);
            assert_eq!(
                cmd.primary_shot_position(),
                Some(Vec3::new(12.0, 20.0, 64.0))
            );
            memory::write(p1 + PB_ANGLE_VALUE, Vec3::new(f32::NAN, 20.0, 64.0));
            assert_eq!(cmd.primary_shot_position(), None);
            memory::write(second + PB_HAS_BITS, 0u32);
            assert_eq!(cmd.primary_shot_position(), None);
        });
    }

    #[test]
    fn clearing_movement_from_a_combined_event_keeps_the_jump_press() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        with_subtick(|cmd, step, _| unsafe {
            memory::write(step + PB_HAS_BITS, SUBTICK_BUTTON_BITS);
            memory::write(step + SUBTICK_BUTTON, IN_JUMP | IN_FORWARD);
            memory::write(step + SUBTICK_PRESSED, true);
            cmd.clear_button_events(IN_FORWARD);
            assert_eq!(memory::read::<u64>(step + SUBTICK_BUTTON), Some(IN_JUMP));
            assert_eq!(memory::read::<u8>(step + SUBTICK_PRESSED), Some(1));
        });
    }

    #[test]
    fn action_subticks_sort_stably_without_changing_the_messages() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut command = [0u64; 32];
        let mut base = [0u64; 32];
        let mut steps = [[0u64; 8]; 3];
        let pointers = steps
            .iter_mut()
            .map(|step| step.as_mut_ptr() as usize)
            .collect::<Vec<_>>();
        let mut rep = [3usize, pointers[0], pointers[1], pointers[2]];
        let address = command.as_mut_ptr() as usize;
        let b = base.as_mut_ptr() as usize;
        unsafe {
            memory::write(address + CMD_BASE_CMD, b);
            memory::write(b + BASE_SUBTICK_FIELD + REPEATED_COUNT, 3i32);
            memory::write(
                b + BASE_SUBTICK_FIELD + REPEATED_REP,
                rep.as_mut_ptr() as usize,
            );
            for (step, when) in pointers.iter().zip([0.75f32, 0.0, 0.75]) {
                memory::write(*step + SUBTICK_WHEN, when);
                memory::write(*step + SUBTICK_BUTTON, IN_JUMP);
            }
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    crate::mutation::set_allowed(false);
                }
            }
            crate::mutation::set_allowed(true);
            let _reset = Reset;
            let guard = crate::mutation::acquire().unwrap();
            let cmd = UserCmd::from_raw(address).unwrap();
            assert!(cmd.sort_subtick_events(&guard));
            assert_eq!(rep, [3, pointers[1], pointers[0], pointers[2]]);
            for step in pointers {
                assert_eq!(memory::read::<u64>(step + SUBTICK_BUTTON), Some(IN_JUMP));
            }
        }
    }

    fn with_subtick(test: impl FnOnce(UserCmd, usize, &crate::mutation::MutationGuard)) {
        let mut command = [0u64; 32];
        let mut base = [0u64; 32];
        let mut buttons = [0u64; 8];
        let mut step = [0u64; 8];
        let address = command.as_mut_ptr() as usize;
        let b = base.as_mut_ptr() as usize;
        let s = step.as_mut_ptr() as usize;
        let mut rep = [1usize, s];
        unsafe {
            memory::write(address + CMD_BASE_CMD, b);
            memory::write(b + BASE_BUTTON_STATE, buttons.as_mut_ptr() as usize);
            memory::write(b + BASE_SUBTICK_FIELD + REPEATED_COUNT, 1i32);
            memory::write(
                b + BASE_SUBTICK_FIELD + REPEATED_REP,
                rep.as_mut_ptr() as usize,
            );
            memory::write(s, 0x1111_2222usize);
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    crate::mutation::set_allowed(false);
                }
            }
            crate::mutation::set_allowed(true);
            let _reset = Reset;
            let guard = crate::mutation::acquire().unwrap();
            test(UserCmd::from_raw(address).unwrap(), s, &guard);
        }
    }

    #[test]
    fn repeated_jump_press_reuses_its_subtick_without_growing_the_array() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        with_subtick(|cmd, step, guard| unsafe {
            memory::write(step + PB_HAS_BITS, SUBTICK_BUTTON_BITS);
            memory::write(step + SUBTICK_BUTTON, IN_JUMP);
            memory::write(step + SUBTICK_PRESSED, true);
            memory::write(step + SUBTICK_WHEN, 0.0f32);
            for _ in 0..100 {
                cmd.clear_button_events(IN_JUMP);
                assert_eq!(
                    cmd.reuse_button_subtick(IN_JUMP, 0.0, true, guard),
                    Some(true)
                );
                assert!(cmd.press_button(IN_JUMP));
                assert_eq!(
                    memory::read::<i32>(cmd.base() + BASE_SUBTICK_FIELD + REPEATED_COUNT),
                    Some(1)
                );
            }
            assert_eq!(memory::read::<usize>(step), Some(0x1111_2222));
            assert_eq!(memory::read::<u64>(step + SUBTICK_BUTTON), Some(IN_JUMP));
            assert_eq!(memory::read::<u8>(step + SUBTICK_PRESSED), Some(1));
            assert_eq!(cmd.reuse_button_subtick(IN_JUMP, 0.5, true, guard), None);
            assert_eq!(cmd.reuse_button_subtick(0, 0.0, false, guard), None);
        });
    }

    #[test]
    fn braking_clears_analog_events_but_keeps_jump_time_yaw_and_header() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        with_subtick(|cmd, step, _| unsafe {
            memory::write(step + PB_HAS_BITS, 0x7fu32);
            memory::write(step + SUBTICK_BUTTON, IN_JUMP);
            memory::write(step + SUBTICK_PRESSED, true);
            memory::write(step + SUBTICK_WHEN, 0.25f32);
            memory::write(step + SUBTICK_ANALOG_FORWARD, [0.5f32, -0.5]);
            memory::write(step + SUBTICK_YAW_DELTA, 3.0f32);
            assert!(cmd.clear_analog_movement_events());
            assert_eq!(
                memory::read::<[f32; 2]>(step + SUBTICK_ANALOG_FORWARD),
                Some([0.0, 0.0])
            );
            assert_eq!(
                memory::read::<u32>(step + PB_HAS_BITS),
                Some(0x7f & !SUBTICK_ANALOG_BITS)
            );
            assert_eq!(memory::read::<u64>(step + SUBTICK_BUTTON), Some(IN_JUMP));
            assert_eq!(memory::read::<u8>(step + SUBTICK_PRESSED), Some(1));
            assert_eq!(memory::read::<f32>(step + SUBTICK_WHEN), Some(0.25));
            assert_eq!(memory::read::<f32>(step + SUBTICK_YAW_DELTA), Some(3.0));
            assert_eq!(memory::read::<usize>(step), Some(0x1111_2222));
        });
    }
    #[test]
    fn jump_press_publishes_transition_without_changing_other_buttons() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut command = [0u64; 32];
        let mut base = [0u64; 32];
        let mut buttons = [0u64; 8];
        unsafe {
            let address = command.as_mut_ptr() as usize;
            let b = base.as_mut_ptr() as usize;
            let pb = buttons.as_mut_ptr() as usize;
            memory::write(address + CMD_BASE_CMD, b);
            memory::write(b + BASE_BUTTON_STATE, pb);
            memory::write(
                address + CMD_BUTTONS + CMD_BUTTON_VALUE,
                [IN_DUCK, IN_ATTACK, IN_RELOAD],
            );
            memory::write(pb + PB_BUTTON_VALUE, [IN_DUCK, IN_ATTACK, IN_RELOAD]);
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    crate::mutation::set_allowed(false);
                }
            }
            crate::mutation::set_allowed(true);
            let _reset = Reset;
            let cmd = UserCmd::from_raw(address).unwrap();
            assert!(cmd.press_button(IN_JUMP));
            for at in [
                address + CMD_BUTTONS + CMD_BUTTON_VALUE,
                pb + PB_BUTTON_VALUE,
            ] {
                assert_eq!(
                    memory::read::<[u64; 3]>(at),
                    Some([IN_DUCK | IN_JUMP, IN_ATTACK | IN_JUMP, IN_RELOAD])
                );
            }
        }
    }
    #[test]
    fn analog_trajectory_preserves_jump_and_command_angles_during_replay() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        const STEP_COUNT: usize = MAX_MOVEMENT_TRAJECTORY_STEPS;
        {
            let mut command = [0u64; 32];
            let mut base = [0u64; 32];
            let mut buttons = [0u64; 8];
            let mut angles = [0u64; 8];
            let mut steps = [[0u64; 8]; STEP_COUNT + 2];
            let pointers = steps
                .iter_mut()
                .map(|s| s.as_mut_ptr() as usize)
                .collect::<Vec<_>>();
            let n = STEP_COUNT + 1;
            let mut rep = vec![n];
            rep.extend_from_slice(&pointers[..n]);
            let address = command.as_mut_ptr() as usize;
            let b = base.as_mut_ptr() as usize;
            unsafe {
                memory::write(address + CMD_BASE_CMD, b);
                memory::write(
                    b + BASE_SUBTICK_FIELD + REPEATED_REP,
                    rep.as_mut_ptr() as usize,
                );
                memory::write(b + BASE_SUBTICK_FIELD + REPEATED_COUNT, 1i32);
                memory::write(b + BASE_BUTTON_STATE, buttons.as_mut_ptr() as usize);
                memory::write(b + BASE_VIEW_ANGLES, angles.as_mut_ptr() as usize);
                memory::write(
                    angles.as_mut_ptr() as usize + PB_ANGLE_VALUE,
                    [89.0f32, 180.0, 0.0],
                );
                memory::write(
                    address + CMD_BUTTONS + CMD_BUTTON_VALUE,
                    IN_JUMP | IN_MOVELEFT,
                );
                memory::write(pointers[0] + PB_HAS_BITS, 7u32);
                memory::write(pointers[0] + SUBTICK_BUTTON, IN_JUMP);
                memory::write(pointers[0] + SUBTICK_PRESSED, true);
                memory::write(pointers[0] + SUBTICK_WHEN, 0.5f32);
                let moves = std::array::from_fn::<_, STEP_COUNT, _>(|i| {
                    let angle = (170.0 + i as f32 * 8.0).to_radians();
                    (angle.cos(), angle.sin())
                });
                for i in 0..n - 1 {
                    memory::write(
                        pointers[i + 1] + SUBTICK_WHEN,
                        if i == STEP_COUNT {
                            f32::from_bits(1.0f32.to_bits() - 1)
                        } else {
                            i as f32 / STEP_COUNT as f32
                        },
                    );
                }
                struct Reset;
                impl Drop for Reset {
                    fn drop(&mut self) {
                        crate::mutation::set_allowed(false);
                    }
                }
                crate::mutation::set_allowed(true);
                let _reset = Reset;
                let cmd = UserCmd::from_raw(address).unwrap();
                assert!(cmd.write_movement_trajectory(
                    rep.as_mut_ptr() as usize,
                    pointers[..n].to_vec(),
                    1,
                    &moves,
                    (0.3, -0.2),
                ));
                let active = cmd.subtick_count() as usize;
                assert_eq!(active, n);
                for (index, pointer) in rep[1..=active].iter().enumerate() {
                    assert!(!rep[1..index + 1].contains(pointer), "aliased active event");
                }
                assert_eq!(cmd.protobuf_metadata().unwrap()[4..], [n as u32, n as u32]);
                assert_eq!(cmd.view_angles(), Some(QAngle::new(89.0, 180.0, 0.0)));
                assert_eq!(
                    memory::read::<u64>(pointers[0] + SUBTICK_BUTTON),
                    Some(IN_JUMP)
                );
                assert_eq!(memory::read::<u8>(pointers[0] + SUBTICK_PRESSED), Some(1));
                let mut last = -1.0;
                for p in &rep[1..] {
                    let time = memory::read::<f32>(*p + SUBTICK_WHEN).unwrap();
                    assert!(time >= last && time < 1.0);
                    last = time;
                }
                {
                    let mut result = (0.3, -0.2);
                    for (i, p) in pointers[1..n].iter().enumerate() {
                        let delta = memory::read::<[f32; 2]>(*p + SUBTICK_ANALOG_FORWARD).unwrap();
                        result.0 += delta[0];
                        result.1 += delta[1];
                        assert!((result.0 - moves[i].0).abs() < 0.0001);
                        assert!((result.1 - moves[i].1).abs() < 0.0001);
                    }
                    assert!(
                        (result.0 - moves[STEP_COUNT - 1].0).abs() < 0.0001
                            && (result.1 - moves[STEP_COUNT - 1].1).abs() < 0.0001
                    );
                    assert!(
                        (cmd.forward_move() - moves[STEP_COUNT - 1].0).abs() < 0.0001,
                        "base forward_move must match terminal forward, not subtick timestamp"
                    );
                    assert!(
                        (cmd.side_move() - moves[STEP_COUNT - 1].1).abs() < 0.0001,
                        "base side_move must match terminal side"
                    );
                }
                // Production replay must reuse the 32-step trajectory without
                // native allocation, duplicate pointers, or a lost jump edge.
                memory::write(
                    b + BASE_SUBTICK_FIELD + REPEATED_REP,
                    rep.as_mut_ptr() as usize,
                );
                for _ in 0..20 {
                    assert!(cmd.movement_trajectory(&moves, (0.3, -0.2)));
                    assert_eq!(
                        memory::read::<i32>(b + BASE_SUBTICK_FIELD + REPEATED_COUNT),
                        Some(n as i32)
                    );
                    let mut active = rep[1..n + 1].to_vec();
                    active.sort_unstable();
                    active.dedup();
                    assert_eq!(active.len(), n);
                    assert_eq!(
                        memory::read::<u64>(pointers[0] + SUBTICK_BUTTON),
                        Some(IN_JUMP)
                    );
                    assert_eq!(memory::read::<u8>(pointers[0] + SUBTICK_PRESSED), Some(1));
                }
                let mut next_steps = [[0u64; 8]; STEP_COUNT + 1];
                let extra = n - 1;
                let mut next = rep[1..n + 1].to_vec();
                for (i, step) in next_steps.iter_mut().take(extra).enumerate() {
                    let p = step.as_mut_ptr() as usize;
                    memory::write(
                        p + SUBTICK_WHEN,
                        if i == STEP_COUNT {
                            f32::from_bits(1.0f32.to_bits() - 1)
                        } else {
                            i as f32 / STEP_COUNT as f32
                        },
                    );
                    next.push(p);
                }
                rep.resize(1 + next.len(), 0);
                assert!(cmd.write_movement_trajectory(
                    rep.as_mut_ptr() as usize,
                    next,
                    n,
                    &moves,
                    (0.3, -0.2),
                ));
                assert_eq!(
                    memory::read::<i32>(b + BASE_SUBTICK_FIELD + REPEATED_COUNT),
                    Some(n as i32)
                );
                assert_eq!(
                    rep[1..n + 1]
                        .iter()
                        .filter(
                            |&&p| memory::read::<u64>(p + SUBTICK_BUTTON).unwrap() & IN_JUMP != 0
                        )
                        .count(),
                    1
                );
            }
        }
    }
    #[test]
    fn quantized_frame_keeps_jump_orders_events_and_restores_yaw() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut command = [0u64; 32];
        let mut base = [0u64; 32];
        let mut buttons = [0u64; 8];
        let mut steps = [[0u64; 8]; 3];
        let entries = steps
            .iter_mut()
            .map(|s| s.as_mut_ptr() as usize)
            .collect::<Vec<_>>();
        let mut rep = [3usize, entries[0], entries[1], entries[2]];
        let address = command.as_mut_ptr() as usize;
        let base_address = base.as_mut_ptr() as usize;
        unsafe {
            memory::write(address + CMD_BASE_CMD, base_address);
            memory::write(
                base_address + BASE_BUTTON_STATE,
                buttons.as_mut_ptr() as usize,
            );
            memory::write(
                address + CMD_BUTTONS + CMD_BUTTON_VALUE,
                IN_JUMP | IN_MOVELEFT,
            );
            memory::write(entries[0] + PB_HAS_BITS, 0x1fu32);
            memory::write(entries[0] + SUBTICK_WHEN, 0.25f32);
            memory::write(entries[0] + SUBTICK_BUTTON, IN_JUMP | IN_MOVELEFT);
            memory::write(entries[0] + SUBTICK_PRESSED, true);
            memory::write(entries[0] + SUBTICK_ANALOG_FORWARD, [0.2f32, 0.5]);
            memory::write(entries[1] + SUBTICK_WHEN, 0.0f32);
            memory::write(
                entries[2] + SUBTICK_WHEN,
                f32::from_bits(1.0f32.to_bits() - 1),
            );
            for &step in &entries {
                memory::write(step + PB_ARENA_METADATA, 0x12345678usize);
            }
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    crate::mutation::set_allowed(false);
                }
            }
            crate::mutation::set_allowed(true);
            let _reset = Reset;
            let cmd = UserCmd::from_raw(address).unwrap();
            assert!(cmd.write_quantized_frame(rep.as_mut_ptr() as usize, entries.clone(), 37.0));
            assert_eq!(&rep[1..], &[entries[1], entries[0], entries[2]]);
            assert_eq!(
                memory::read::<u64>(entries[0] + SUBTICK_BUTTON),
                Some(IN_JUMP)
            );
            assert_eq!(memory::read::<u8>(entries[0] + SUBTICK_PRESSED), Some(1));
            assert_eq!(
                memory::read::<u32>(entries[0] + PB_HAS_BITS).unwrap() & 0x18,
                0
            );
            assert_eq!(cmd.forward_move(), 1.0);
            assert_eq!(cmd.side_move(), 0.0);
            assert_eq!(cmd.buttons(), IN_JUMP | IN_FORWARD);
            assert_eq!(
                memory::read::<f32>(entries[1] + SUBTICK_YAW_DELTA),
                Some(37.0)
            );
            assert_eq!(
                memory::read::<f32>(entries[2] + SUBTICK_YAW_DELTA),
                Some(0.0)
            );
            for &step in &entries {
                assert_eq!(
                    memory::read::<usize>(step + PB_ARENA_METADATA),
                    Some(0x12345678)
                );
            }
        }
    }

    #[test]
    fn timed_quantized_strafe_replays_cumulative_yaw_at_segment_ends() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut command = [0u64; 32];
        let mut base = [0u64; 32];
        let mut buttons = [0u64; 8];
        let mut steps = [[0u64; 8]; 5];
        let entries = steps
            .iter_mut()
            .map(|s| s.as_mut_ptr() as usize)
            .collect::<Vec<_>>();
        let mut rep = [
            5usize, entries[0], entries[1], entries[2], entries[3], entries[4],
        ];
        let address = command.as_mut_ptr() as usize;
        let base_address = base.as_mut_ptr() as usize;
        unsafe {
            memory::write(address + CMD_BASE_CMD, base_address);
            memory::write(
                base_address + BASE_BUTTON_STATE,
                buttons.as_mut_ptr() as usize,
            );
            memory::write(base_address + BASE_SUBTICK_FIELD + REPEATED_COUNT, 5i32);
            memory::write(
                base_address + BASE_SUBTICK_FIELD + REPEATED_REP,
                rep.as_mut_ptr() as usize,
            );
            for &step in &entries {
                memory::write(step + PB_HAS_BITS, 0x44u32);
                memory::write(step + SUBTICK_BUTTON, 0u64);
            }
            let jump = entries[4];
            memory::write(jump + PB_HAS_BITS, SUBTICK_BUTTON_BITS);
            memory::write(jump + SUBTICK_BUTTON, IN_JUMP);
            memory::write(jump + SUBTICK_PRESSED, true);
            memory::write(jump + SUBTICK_WHEN, 0.125f32);
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    crate::mutation::set_allowed(false);
                }
            }
            crate::mutation::set_allowed(true);
            let _reset = Reset;
            let cmd = UserCmd::from_raw(address).unwrap();
            // Engine replay accumulates yaw; each sample closes its interval.
            // Equal consecutive targets still need their interval boundary.
            let yaw_steps = [(0.25f32, -30.0f32), (0.5, -30.0), (1.0, -20.0)];
            assert!(cmd.timed_quantized_strafe_trajectory(&yaw_steps, (0.0, 1.0), (0.0, 0.0)));
            assert_eq!(cmd.subtick_count(), 5);
            let written: Vec<(f32, f32)> = rep[1..=5]
                .iter()
                .map(|&p| {
                    (
                        memory::read::<f32>(p + SUBTICK_WHEN).unwrap(),
                        memory::read::<f32>(p + SUBTICK_YAW_DELTA).unwrap(),
                    )
                })
                .collect();
            assert_eq!(written[0], (0.0, 0.0));
            assert_eq!(
                written.iter().map(|sample| sample.0).collect::<Vec<_>>(),
                vec![0.0, 0.125, 0.25, 0.5, 1.0]
            );
            let mut accumulated_yaw = 0.0f32;
            let mut previous_when = 0.0f32;
            let mut elapsed = 0.0f32;
            for &(when, delta) in &written[1..] {
                let expected_yaw = yaw_steps.iter().find(|sample| sample.0 >= when).unwrap().1;
                accumulated_yaw = crate::math::normalize_angle(accumulated_yaw + delta);
                assert!((crate::math::angle_diff(accumulated_yaw, expected_yaw)).abs() < 1e-4);
                elapsed += when - previous_when;
                previous_when = when;
            }
            assert_eq!(
                elapsed, 1.0,
                "the last air interval must not fall back to base yaw"
            );
            assert_eq!(cmd.forward_move(), 0.0);
            assert_eq!(cmd.side_move(), 1.0);
            assert_eq!(cmd.buttons(), IN_MOVELEFT);
            assert_eq!(memory::read::<u64>(jump + SUBTICK_BUTTON), Some(IN_JUMP));
            assert_eq!(memory::read::<f32>(jump + SUBTICK_WHEN), Some(0.125));
            assert!(cmd.timed_quantized_strafe_trajectory(&yaw_steps, (0.0, 1.0), (0.0, 0.0)));
            assert_eq!(cmd.subtick_count(), 5, "replay must reuse its timeline");
        }
    }

    #[test]
    fn yaw_correction_rotates_analog_subticks_and_preserves_action_buttons() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut command = [0u64; 32];
        let mut base = [0u64; 32];
        let mut angles = [0u64; 8];
        let mut buttons = [0u64; 8];
        let mut step = [0u64; 8];
        let mut rep = [1usize, step.as_mut_ptr() as usize];
        let address = command.as_mut_ptr() as usize;
        let base_address = base.as_mut_ptr() as usize;
        let step_address = step.as_mut_ptr() as usize;
        unsafe {
            memory::write(address + CMD_BASE_CMD, base_address);
            memory::write(
                base_address + BASE_VIEW_ANGLES,
                angles.as_mut_ptr() as usize,
            );
            memory::write(
                base_address + BASE_BUTTON_STATE,
                buttons.as_mut_ptr() as usize,
            );
            memory::write(base_address + BASE_FORWARD_MOVE, 1.0f32);
            memory::write(
                address + CMD_BUTTONS + CMD_BUTTON_VALUE,
                IN_FORWARD | IN_JUMP | IN_ATTACK,
            );
            memory::write(base_address + BASE_SUBTICK_FIELD + REPEATED_COUNT, 1i32);
            memory::write(
                base_address + BASE_SUBTICK_FIELD + REPEATED_REP,
                rep.as_mut_ptr() as usize,
            );
            memory::write(step_address + PB_HAS_BITS, 0x19u32);
            memory::write(step_address + SUBTICK_ANALOG_FORWARD, 0.5f32);
            memory::write(step_address + SUBTICK_ANALOG_LEFT, 0.0f32);
            memory::write(step_address + SUBTICK_BUTTON, IN_FORWARD | IN_JUMP);
            memory::write(step_address + SUBTICK_PRESSED, true);
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    crate::mutation::set_allowed(false);
                }
            }
            crate::mutation::set_allowed(true);
            let _reset = Reset;
            let cmd = UserCmd::from_raw(address).unwrap();
            assert!(cmd.press_button(IN_JUMP));
            assert!(cmd.set_base_view_angles(QAngle::new(0.0, 90.0, 0.0)));
            assert!(cmd.forward_move().abs() < 0.0001);
            assert!((cmd.side_move() + 1.0).abs() < 0.0001);
            assert_eq!(cmd.buttons(), IN_MOVERIGHT | IN_JUMP | IN_ATTACK);
            for start in [
                address + CMD_BUTTONS + CMD_BUTTON_VALUE,
                buttons.as_ptr() as usize + PB_BUTTON_VALUE,
            ] {
                assert_ne!(memory::read::<u64>(start + 8).unwrap() & IN_JUMP, 0);
            }
            assert_eq!(
                memory::read::<u64>(buttons.as_ptr() as usize + PB_BUTTON_VALUE),
                Some(cmd.buttons())
            );
            assert!(
                memory::read::<f32>(step_address + SUBTICK_ANALOG_FORWARD)
                    .unwrap()
                    .abs()
                    < 0.0001
            );
            assert!(
                (memory::read::<f32>(step_address + SUBTICK_ANALOG_LEFT).unwrap() + 1.0).abs()
                    < 0.0001
            );
            assert_eq!(
                memory::read::<u64>(step_address + SUBTICK_BUTTON),
                Some(IN_JUMP)
            );
            let movement = (cmd.forward_move(), cmd.side_move());
            let subtick = memory::read::<[f32; 2]>(step_address + SUBTICK_ANALOG_FORWARD);
            let button_state = memory::read::<[u64; 3]>(address + CMD_BUTTONS + CMD_BUTTON_VALUE);
            for _ in 0..100 {
                assert!(cmd.set_base_view_angles(QAngle::new(89.0, 90.0, 0.0)));
                assert_eq!((cmd.forward_move(), cmd.side_move()), movement);
                assert_eq!(
                    memory::read::<[f32; 2]>(step_address + SUBTICK_ANALOG_FORWARD),
                    subtick
                );
                assert_eq!(
                    memory::read::<[u64; 3]>(address + CMD_BUTTONS + CMD_BUTTON_VALUE),
                    button_state
                );
            }
            // Releasing forward must subtract its rotated vector, without
            // turning the edge into a multi-direction button mask.
            memory::write(step_address + PB_HAS_BITS, 7u32);
            memory::write(step_address + SUBTICK_BUTTON, IN_FORWARD);
            memory::write(step_address + SUBTICK_PRESSED, false);
            memory::write(step_address + SUBTICK_WHEN, 0.5f32);
            memory::write(step_address + SUBTICK_ANALOG_FORWARD, [0.0f32; 2]);
            assert!(cmd.set_base_view_angles(QAngle::new(89.0, 45.0, 0.0)));
            let delta = memory::read::<[f32; 2]>(step_address + SUBTICK_ANALOG_FORWARD).unwrap();
            let expected = crate::math::correct_movement(-1.0, 0.0, 90.0, 45.0).unwrap();
            assert!((delta[0] - expected.0).abs() < 0.0001);
            assert!((delta[1] - expected.1).abs() < 0.0001);
            assert_eq!(memory::read::<u64>(step_address + SUBTICK_BUTTON), Some(0));
            assert_eq!(memory::read::<u32>(step_address + PB_HAS_BITS), Some(0x1c));
            assert_eq!(memory::read::<f32>(step_address + SUBTICK_WHEN), Some(0.5));
            // Diagonal W+A rotated by 45 degrees must normalize to [-1, 1] rather than 1.4142.
            assert!(cmd.set_forward_move(1.0));
            assert!(cmd.set_side_move(1.0));
            assert!(cmd.set_base_view_angles(QAngle::new(89.0, 90.0, 0.0)));
            assert!(cmd.forward_move().abs() <= 1.0001 && cmd.side_move().abs() <= 1.0001);
            assert!((cmd.forward_move() - 1.0).abs() < 0.0001);
            assert!(cmd.side_move().abs() < 0.0001);
        }
    }

    #[test]
    fn shot_angles_preserve_unrelated_subticks_and_reject_invalid_index() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut command = [0u64; 32];
        let mut base = [0u64; 32];
        let mut base_angles = [0u64; 8];
        let mut buttons = [0u64; 8];
        let mut entries = [[0u64; 8]; 3];
        let mut angles = [[0u64; 8]; 3];
        let mut rep = [0usize; 4];
        let command_ptr = command.as_mut_ptr() as usize;
        let base_ptr = base.as_mut_ptr() as usize;
        unsafe {
            memory::write(command_ptr + CMD_BASE_CMD, base_ptr);
            memory::write(base_ptr + BASE_BUTTON_STATE, buttons.as_mut_ptr() as usize);
            memory::write(
                base_ptr + BASE_VIEW_ANGLES,
                base_angles.as_mut_ptr() as usize,
            );
            for i in 0..3 {
                let entry = entries[i].as_mut_ptr() as usize;
                let angle = angles[i].as_mut_ptr() as usize;
                rep[i + 1] = entry;
                memory::write(entry + HISTORY_VIEW_ANGLES, angle);
                memory::write(angle + PB_ANGLE_VALUE, [i as f32, 10.0 + i as f32, 0.0]);
            }
            rep[0] = 3;
            memory::write(command_ptr + CMD_HISTORY_COUNT, 3i32);
            memory::write(command_ptr + CMD_HISTORY_REP, rep.as_mut_ptr() as usize);
            memory::write(command_ptr + CMD_ATTACK1_HISTORY, 1i32);
            let cmd = UserCmd::from_raw(command_ptr).unwrap();
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    crate::mutation::set_allowed(false);
                }
            }
            crate::mutation::set_allowed(true);
            let _reset = Reset;
            assert!(cmd.set_shot_view_angles(QAngle::new(12.0, 34.0, 0.0)));
            for i in 0..3 {
                let value =
                    memory::read::<[f32; 3]>(angles[i].as_ptr() as usize + PB_ANGLE_VALUE).unwrap();
                assert_eq!(
                    value,
                    if i == 1 {
                        [12.0, 34.0, 0.0]
                    } else {
                        [i as f32, 10.0 + i as f32, 0.0]
                    }
                );
            }
            memory::write(command_ptr + CMD_BUTTONS + CMD_BUTTON_VALUE, IN_ATTACK);
            let shot = QAngle::new(12.0, 34.0, 0.0);
            let pose = QAngle::new(89.0, -160.0, 0.0);
            assert!(cmd.set_onshot_base_angles(shot, pose));
            assert_eq!(cmd.view_angles(), Some(pose));
            for i in [0, 2] {
                assert_eq!(
                    memory::read::<[f32; 3]>(angles[i].as_ptr() as usize + PB_ANGLE_VALUE),
                    Some([pose.pitch, pose.yaw, pose.roll])
                );
            }
            assert_eq!(
                memory::read::<[f32; 3]>(angles[1].as_ptr() as usize + PB_ANGLE_VALUE),
                Some([12.0, 34.0, 0.0])
            );
            assert!(!cmd.set_onshot_base_angles(QAngle::default(), QAngle::default()));
            assert_eq!(cmd.view_angles(), Some(pose));
            memory::write(command_ptr + CMD_BUTTONS + CMD_BUTTON_VALUE, 0u64);
            assert!(!cmd.set_onshot_base_angles(shot, QAngle::default()));
            memory::write(command_ptr + CMD_BUTTONS + CMD_BUTTON_VALUE, IN_ATTACK);
            memory::write(command_ptr + CMD_ATTACK1_HISTORY, -1i32);
            assert!(!cmd.set_onshot_base_angles(shot, QAngle::default()));
            assert_eq!(cmd.view_angles(), Some(pose));
            assert!(cmd.set_shot_view_angles(QAngle::new(20.0, 40.0, 0.0)));
            assert_eq!(
                memory::read::<[f32; 3]>(angles[1].as_ptr() as usize + PB_ANGLE_VALUE),
                Some([12.0, 34.0, 0.0])
            );
            memory::write(command_ptr + CMD_ATTACK1_HISTORY, 9i32);
            assert!(!cmd.set_shot_view_angles(QAngle::default()));
            assert_eq!(cmd.view_angles(), Some(QAngle::new(20.0, 40.0, 0.0)));
            memory::write(command_ptr + CMD_ATTACK1_HISTORY, -1i32);
            memory::write(command_ptr + CMD_BUTTONS + CMD_BUTTON_VALUE, IN_JUMP);
            assert!(cmd.set_primary_shot(QAngle::new(15.0, 25.0, 0.0)));
            assert_eq!(
                memory::read::<i32>(command_ptr + CMD_ATTACK1_HISTORY),
                Some(2)
            );
            assert_eq!(
                memory::read::<[f32; 3]>(angles[2].as_ptr() as usize + PB_ANGLE_VALUE),
                Some([15.0, 25.0, 0.0])
            );
            assert_eq!(
                memory::read::<u32>(command_ptr + CMD_MESSAGE + PB_HAS_BITS).unwrap() & 0x20,
                0x20
            );
            for word in 0..3 {
                assert_ne!(
                    memory::read::<u64>(command_ptr + CMD_BUTTONS + CMD_BUTTON_VALUE + word * 8)
                        .unwrap()
                        & IN_ATTACK,
                    0
                );
                assert_ne!(
                    memory::read::<u64>(buttons.as_ptr() as usize + PB_BUTTON_VALUE + word * 8)
                        .unwrap()
                        & IN_ATTACK,
                    0
                );
            }
            assert_ne!(cmd.buttons() & IN_JUMP, 0);
        }
    }

    #[test]
    fn base_view_angles_only_writes_value_and_presence_bits() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut command = [0u64; 16];
        let mut base = [0u64; 16];
        let mut angles = [0u64; 8];
        let command_ptr = command.as_mut_ptr() as usize;
        let base_ptr = base.as_mut_ptr() as usize;
        let angles_ptr = angles.as_mut_ptr() as usize;
        unsafe {
            memory::write(command_ptr + CMD_BASE_CMD, base_ptr);
            memory::write(base_ptr + BASE_VIEW_ANGLES, angles_ptr);
            let cmd = UserCmd::from_raw(command_ptr).unwrap();
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    crate::mutation::set_allowed(false);
                }
            }
            crate::mutation::set_allowed(true);
            let _reset = Reset;
            assert!(cmd.write_base_view_angles_only(QAngle::new(12.0, 34.0, 0.0)));
            assert_eq!(
                memory::read::<[f32; 3]>(angles_ptr + PB_ANGLE_VALUE),
                Some([12.0, 34.0, 0.0])
            );
            assert_eq!(
                memory::read::<u32>(angles_ptr + PB_HAS_BITS).unwrap() & 7,
                7
            );
            assert_ne!(
                memory::read::<u32>(base_ptr + BASE_HAS_BITS).unwrap() & BASE_BITS_VIEW_ANGLES,
                0
            );
            assert!(!cmd.write_base_view_angles_only(QAngle::new(f32::NAN, 0.0, 0.0)));
            assert_eq!(cmd.view_angles(), Some(QAngle::new(12.0, 34.0, 0.0)));
        }
    }
}
