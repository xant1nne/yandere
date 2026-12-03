// Config block: CMD_*/BASE_*/PB_*/HISTORY_* — из config::offsets (build 14201: include/engine/*.h).
// Запись сюда делает только feature-слой и только под MutationGuard.
use crate::math::{QAngle, Vec3};
use crate::memory;
#[path = "usercmd_crc.rs"]
mod crc;
pub use crc::initialize as initialize_crc;
use yandere_config::offsets::*;

pub const IN_ATTACK: u64 = 1 << 0;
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
const MAX_SUBTICK_STEPS: i32 = 64;
static SUBTICK_FUNCTIONS: std::sync::OnceLock<Option<(usize, usize)>> = std::sync::OnceLock::new();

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
fn set_bits(pb: usize, bits: u32) {
    unsafe {
        let has = read_command::<u32>(pb + PB_HAS_BITS).unwrap_or(0);
        guarded_write(pb + PB_HAS_BITS, has | bits);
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
#[derive(Clone, Copy, Debug, Default)]
pub struct UserCmd {
    address: usize,
}

impl UserCmd {
    /// Publish a bounded movement trajectory after AA has chosen the wire frame.
    /// Allocation is completed before existing events are changed; failure rolls back size.
    pub fn movement_trajectory(
        self,
        moves: &[(f32, f32)],
        initial: (f32, f32),
        digital: bool,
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
            || moves.is_empty()
            || moves.len() > 16
            || self.buttons() & (IN_ATTACK | IN_ATTACK2) != 0
            || ![initial.0, initial.1].iter().all(|v| v.is_finite())
            || moves.iter().any(|(f, s)| {
                !f.is_finite() || !s.is_finite() || f.abs() > 1.001 || s.abs() > 1.001
            })
        {
            return false;
        }
        unsafe {
            let field = self.base() + BASE_SUBTICK_FIELD;
            let count = read_command::<i32>(field + REPEATED_COUNT).unwrap_or(-1);
            let extra = moves.len() + usize::from(digital);
            if !(0..=32).contains(&count) || count as usize + extra > MAX_SUBTICK_STEPS as usize {
                return false;
            }
            for i in 0..extra {
                let when = if i == moves.len() {
                    f32::from_bits(1.0f32.to_bits() - 1)
                } else {
                    i as f32 / moves.len() as f32
                };
                if !self.push_subtick_button(0, when, false) {
                    guarded_write(field + REPEATED_COUNT, count);
                    return false;
                }
            }
            let Some(rep) = read_command_ptr(field + REPEATED_REP) else {
                guarded_write(field + REPEATED_COUNT, count);
                return false;
            };
            let Some(entries) = (0..count as usize + extra)
                .map(|i| read_command_ptr(rep + REPEATED_ELEMENTS + i * 8))
                .collect::<Option<Vec<_>>>()
            else {
                guarded_write(field + REPEATED_COUNT, count);
                return false;
            };
            let written = self.write_movement_trajectory(
                rep,
                entries,
                count as usize,
                moves,
                initial,
                digital,
            );
            if !written {
                guarded_write(field + REPEATED_COUNT, count);
            }
            written
        }
    }

    unsafe fn write_movement_trajectory(
        self,
        rep: usize,
        mut entries: Vec<usize>,
        count: usize,
        moves: &[(f32, f32)],
        initial: (f32, f32),
        digital: bool,
    ) -> bool {
        if entries.len() != count + moves.len() + usize::from(digital)
            || entries.len() > MAX_SUBTICK_STEPS as usize
            || moves.is_empty()
        {
            return false;
        }
        // Replace movement-owned events on repeated prediction of the same command.
        // Keep action buttons, pitch and unknown fields; retain unused arena objects
        // after the active range so the native repeated-field allocator can reuse them.
        let mut discarded = Vec::new();
        let mut retained = Vec::new();
        for &step in &entries[..count] {
            let flags = read_command::<u32>(step + PB_HAS_BITS).unwrap_or(0);
            let button = read_command::<u64>(step + SUBTICK_BUTTON).unwrap_or(0);
            if button & !MOVEMENT_DIRECTION_MASK != 0 || flags & !0x5f != 0 {
                retained.push(step);
            } else {
                discarded.push(step);
            }
        }
        if retained.len() + moves.len() + usize::from(digital) > 32 {
            return false;
        }
        for &step in &retained {
            let flags = read_command::<u32>(step + PB_HAS_BITS).unwrap_or(0);
            let button = read_command::<u64>(step + SUBTICK_BUTTON).unwrap_or(0);
            guarded_write(step + SUBTICK_BUTTON, button & !MOVEMENT_DIRECTION_MASK);
            guarded_write(step + SUBTICK_ANALOG_FORWARD, [0.0f32; 2]);
            guarded_write(step + SUBTICK_YAW_DELTA, 0.0f32);
            guarded_write(step + PB_HAS_BITS, flags & !0x58);
            guarded_write(step + PB_CACHED_BITS, 0u32);
        }
        let mut previous = initial;
        let mut previous_yaw = 0.0;
        for (i, &(f, s)) in moves.iter().enumerate() {
            let step = entries[count as usize + i];
            if digital {
                let yaw = s.atan2(f).to_degrees();
                guarded_write(
                    step + SUBTICK_YAW_DELTA,
                    crate::math::angle_diff(yaw, previous_yaw),
                );
                guarded_write(step + PB_HAS_BITS, 0x44u32);
                previous_yaw = yaw;
            } else {
                guarded_write(
                    step + SUBTICK_ANALOG_FORWARD,
                    [f - previous.0, s - previous.1],
                );
                guarded_write(step + PB_HAS_BITS, 0x1cu32);
                previous = (f, s);
            }
        }
        if digital {
            let step = entries[count as usize + moves.len()];
            guarded_write(step + SUBTICK_YAW_DELTA, -previous_yaw);
            guarded_write(step + PB_HAS_BITS, 0x44u32);
        }
        retained.extend_from_slice(&entries[count..]);
        entries = retained;
        let anchor = entries.remove(entries.len() - moves.len() - usize::from(digital));
        entries.insert(0, anchor);
        entries.sort_by(|a, b| {
            read_command::<f32>(*a + SUBTICK_WHEN)
                .unwrap_or(0.0)
                .total_cmp(&read_command::<f32>(*b + SUBTICK_WHEN).unwrap_or(0.0))
        });
        let active_count = entries.len();
        entries.extend(discarded);
        for (i, step) in entries.into_iter().enumerate() {
            guarded_write(rep + REPEATED_ELEMENTS + i * 8, step);
        }
        guarded_write(
            self.base() + BASE_SUBTICK_FIELD + REPEATED_COUNT,
            active_count as i32,
        );
        let terminal = if digital {
            (1.0, 0.0)
        } else {
            *moves.last().unwrap()
        };
        self.set_forward_move(terminal.0)
            && self.set_side_move(terminal.1)
            && self.sync_movement_buttons()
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
        crc::finalize(self)
    }

    #[inline]
    pub fn address(self) -> usize {
        self.address
    }

    pub fn command_number(self) -> i64 {
        unsafe { memory::read(self.address + CMD_COMMAND_NUMBER).unwrap_or(0) }
    }

    /// Clear all three button copies and matching queued subtick events (Celerity bhop).
    pub fn clear_button_events(self, bits: u64) {
        let Some(guard) = crate::mutation::acquire() else {
            return;
        };
        unsafe {
            for i in 0..3 {
                let address = self.address + CMD_BUTTONS + CMD_BUTTON_VALUE + i * 8;
                if let Some(value) = read_command::<u64>(address) {
                    guard.write(address, value & !bits);
                }
            }
            let base = self.base();
            if base == 0 {
                return;
            }
            if let Some(pb) = read_command_ptr(base + BASE_BUTTON_STATE) {
                for i in 0..3 {
                    if let Some(value) = read_command::<u64>(pb + PB_BUTTON_VALUE + i * 8) {
                        guard.write(pb + PB_BUTTON_VALUE + i * 8, value & !bits);
                    }
                }
                set_bits(pb, 7);
                set_bits(base, BASE_BITS_BUTTON_PB);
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
                        guard.write(step + SUBTICK_BUTTON, button & !bits);
                        guard.write(step + SUBTICK_PRESSED, false);
                        set_bits(step, 3);
                    }
                }
            }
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

    pub fn push_subtick_button(self, button: u64, when: f32, pressed: bool) -> bool {
        let Some(guard) = crate::mutation::acquire() else {
            return false;
        };
        if crate::modules::build_supported() != Some(true) || !when.is_finite() {
            return false;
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
            let step = if rep != 0 && count < capacity {
                let Some(step) = read_command_ptr(rep + REPEATED_ELEMENTS + count as usize * 8)
                else {
                    return false;
                };
                if !memory::validate_range(step, SUBTICK_MESSAGE_SIZE) {
                    return false;
                }
                guard.write(field + REPEATED_COUNT, count + 1);
                step
            } else {
                let arena = read_command_ptr(field).unwrap_or(0);
                if arena == 0 {
                    return false;
                }
                let allocate: unsafe extern "system" fn(usize) -> usize =
                    std::mem::transmute(alloc);
                let append: unsafe extern "system" fn(usize, usize) -> usize =
                    std::mem::transmute(push);
                let step = allocate(arena);
                if step == 0 {
                    return false;
                }
                append(field, step)
            };
            if !memory::validate_range(step, SUBTICK_MESSAGE_SIZE) {
                return false;
            }
            // Preserve the protobuf header/arena, clear the reused payload and flags.
            guard.write(step + SUBTICK_BUTTON, [0u8; 32]);
            guard.write(step + PB_HAS_BITS, 7u32);
            guard.write(step + SUBTICK_BUTTON, button);
            guard.write(step + SUBTICK_PRESSED, pressed);
            guard.write(step + SUBTICK_WHEN, when.clamp(0.0, 1.0))
        }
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

    /// Select an existing primary-shot sample and publish a press in all button words.
    pub fn set_primary_shot(self, angles: QAngle) -> bool {
        if ![angles.pitch, angles.yaw, angles.roll]
            .iter()
            .all(|v| v.is_finite())
        {
            return false;
        }
        unsafe {
            let count = read_command::<i32>(self.address + CMD_HISTORY_COUNT).unwrap_or(0);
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
            if !guarded_write(self.address + CMD_ATTACK1_HISTORY, index) {
                return false;
            }
            if !self.set_shot_view_angles(angles) {
                guarded_write(self.address + CMD_ATTACK1_HISTORY, current);
                return false;
            }
            let Some(mut buttons) =
                read_command::<[u64; 3]>(self.address + CMD_BUTTONS + CMD_BUTTON_VALUE)
            else {
                return false;
            };
            for value in &mut buttons {
                *value |= IN_ATTACK;
            }
            if !guarded_write(self.address + CMD_BUTTONS + CMD_BUTTON_VALUE, buttons)
                || !guarded_write(pb + PB_BUTTON_VALUE, buttons)
            {
                return false;
            }
            set_bits(self.address + CMD_MESSAGE, 0x20);
            set_bits(pb, 7);
            set_bits(self.base(), BASE_BITS_BUTTON_PB);
            true
        }
    }

    /// Changes only the indexed primary-shot sample; unrelated subtick input is preserved.
    pub fn set_shot_view_angles(self, angles: QAngle) -> bool {
        unsafe {
            let Some(index) = read_command::<i32>(self.address + CMD_ATTACK1_HISTORY) else {
                return false;
            };
            let history_angles = if index == -1 {
                None
            } else {
                let count = read_command::<i32>(self.address + CMD_HISTORY_COUNT).unwrap_or(0);
                if index < 0 || index >= count || count > MAX_HISTORY_ENTRIES {
                    return false;
                }
                let Some(rep) = read_command_ptr(self.address + CMD_HISTORY_REP) else {
                    return false;
                };
                let Some(entry) = read_command_ptr(rep + REPEATED_ELEMENTS + index as usize * 8)
                else {
                    return false;
                };
                let Some(pb) = read_command_ptr(entry + HISTORY_VIEW_ANGLES) else {
                    return false;
                };
                Some((entry, pb))
            };
            if !self.set_base_view_angles(angles) {
                return false;
            }
            if let Some((entry, pb)) = history_angles {
                if !guarded_write(pb + PB_ANGLE_VALUE, [angles.pitch, angles.yaw, angles.roll]) {
                    return false;
                }
                set_bits(pb, 7);
                set_bits(entry, HISTORY_BITS_VIEW_ANGLES);
            }
            true
        }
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
            self.set_base_view_angles(pose)
        }
    }

    /// Anti-aim changes the base command only; camera/subtick history keeps real input.
    pub fn set_base_view_angles(self, angles: QAngle) -> bool {
        self.write_view_angles(angles, false)
    }

    fn write_view_angles(self, angles: QAngle, history: bool) -> bool {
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
            let old = self.view_angles();
            if old.is_none() {
                return false;
            }
            let mut ok = false;
            if let Some(pb) = read_command_ptr(base + BASE_VIEW_ANGLES) {
                set_bits(pb, 7);
                ok |= guarded_write(pb + PB_ANGLE_VALUE, [angles.pitch, angles.yaw, angles.roll]);
            }
            if !ok {
                return false;
            }
            set_bits(base, BASE_BITS_VIEW_ANGLES);

            let count = read_command::<i32>(self.address + CMD_HISTORY_COUNT).unwrap_or(0);
            if history && count > 0 {
                if let Some(rep) = read_command_ptr(self.address + CMD_HISTORY_REP) {
                    for index in 0..count.min(MAX_HISTORY_ENTRIES) {
                        let Some(entry) = read_command_ptr(rep + 8 + index as usize * 8) else {
                            continue;
                        };
                        set_bits(entry, HISTORY_BITS_VIEW_ANGLES);
                        if let Some(pb) = read_command_ptr(entry + HISTORY_VIEW_ANGLES) {
                            set_bits(pb, 7);
                            ok &= guarded_write(
                                pb + PB_ANGLE_VALUE,
                                [angles.pitch, angles.yaw, angles.roll],
                            );
                        }
                    }
                }
            }

            if ok {
                if let Some(old) = old {
                    if let Some((forward, side)) = crate::math::correct_movement(
                        self.forward_move(),
                        self.side_move(),
                        old.yaw,
                        angles.yaw,
                    ) {
                        ok &= self.set_forward_move(forward);
                        ok &= self.set_side_move(side);
                        ok &= self.rotate_movement_events(old.yaw, angles.yaw);
                        ok &= self.sync_movement_buttons();
                    }
                }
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
            set_bits(pb, 7);
            set_bits(base, BASE_BITS_BUTTON_PB);
            true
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
            // Allocate both messages before touching the trajectory. Allocation failure
            // leaves only harmless button=0 entries in the arena-owned repeated field.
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
        }
    }

    unsafe fn write_quantized_frame(self, rep: usize, mut entries: Vec<usize>, yaw: f32) -> bool {
        const LAST_WHEN: f32 = f32::from_bits(1.0f32.to_bits() - 1);
        if entries.len() < 2 || entries.len() > 32 || !yaw.is_finite() {
            return false;
        }
        let count = entries.len() - 2;
        let anchor = entries[count as usize];
        let restore = entries[count as usize + 1];
        for &step in &entries[..count as usize] {
            let Some(flags) = read_command::<u32>(step + PB_HAS_BITS) else {
                return false;
            };
            let button = read_command::<u64>(step + SUBTICK_BUTTON).unwrap_or(0);
            if flags & 1 != 0 && button & MOVEMENT_DIRECTION_MASK != 0 {
                guarded_write(step + SUBTICK_BUTTON, button & !MOVEMENT_DIRECTION_MASK);
            }
            if flags & 0x18 != 0 {
                guarded_write(step + SUBTICK_ANALOG_FORWARD, [0.0f32; 2]);
                guarded_write(step + PB_HAS_BITS, flags & !0x18);
            }
            guarded_write(step + PB_CACHED_BITS, 0u32);
        }
        for (step, delta) in [(anchor, yaw), (restore, -yaw)] {
            if !guarded_write(step + SUBTICK_YAW_DELTA, delta)
                || !guarded_write(step + PB_HAS_BITS, 0x44u32)
            {
                return false;
            }
            guarded_write(step + PB_CACHED_BITS, 0u32);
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
                if flags & 0x18 != 0 {
                    let f = if flags & 8 != 0 {
                        read_command::<f32>(step + SUBTICK_ANALOG_FORWARD).unwrap_or(f32::NAN)
                    } else {
                        0.0
                    };
                    let s = if flags & 16 != 0 {
                        read_command::<f32>(step + SUBTICK_ANALOG_LEFT).unwrap_or(f32::NAN)
                    } else {
                        0.0
                    };
                    let Some((f, s)) = crate::math::correct_movement(f, s, old_yaw, new_yaw) else {
                        return false;
                    };
                    if !guarded_write(step + SUBTICK_ANALOG_FORWARD, [f, s]) {
                        return false;
                    }
                    set_bits(step, 0x18);
                }
                if flags & 1 != 0 {
                    let buttons = read_command::<u64>(step + SUBTICK_BUTTON).unwrap_or(0);
                    if buttons & MOVEMENT_DIRECTION_MASK != 0 {
                        let f = ((buttons & IN_FORWARD != 0) as i32
                            - (buttons & IN_BACK != 0) as i32)
                            as f32;
                        let s = ((buttons & IN_MOVELEFT != 0) as i32
                            - (buttons & IN_MOVERIGHT != 0) as i32)
                            as f32;
                        let Some((f, s)) = crate::math::correct_movement(f, s, old_yaw, new_yaw)
                        else {
                            return false;
                        };
                        if !guarded_write(step + SUBTICK_BUTTON, movement_buttons(buttons, f, s)) {
                            return false;
                        }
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
            let mut ok = guarded_write(self.address + CMD_BUTTONS + CMD_BUTTON_VALUE, value);
            ok |= guarded_write(self.address + CMD_BUTTONS + CMD_BUTTON_VALUE + 8, changed);
            let base = self.base();
            if base != 0 {
                if let Some(pb) = read_command_ptr(base + BASE_BUTTON_STATE) {
                    set_bits(pb, 0x1);
                    ok |= guarded_write(pb + PB_BUTTON_VALUE, value);
                    guarded_write(pb + PB_BUTTON_VALUE + 8, changed);
                }
                set_bits(base, BASE_BITS_BUTTON_PB);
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
            set_bits(pb, 7);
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

    /// Celerity IN_BUTTON_DOWN / IN_BUTTON_UP: clear transition words even if
    /// the primary word already matches, and synchronize the protobuf copy.
    pub fn set_button(self, bit: u64, down: bool) -> bool {
        let Some(guard) = crate::mutation::acquire() else {
            return false;
        };
        unsafe {
            let mut ok = true;
            let base = self.base();
            let pb = if base != 0 {
                read_command_ptr(base + BASE_BUTTON_STATE).unwrap_or(0)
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
            if pb != 0 {
                set_bits(pb, 7);
                if base != 0 {
                    set_bits(base, BASE_BITS_BUTTON_PB);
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
            set_bits(base, BASE_BITS_FORWARD_MOVE);
            guarded_write(base + BASE_FORWARD_MOVE, value)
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
            set_bits(base, BASE_BITS_SIDE_MOVE);
            guarded_write(base + BASE_SIDE_MOVE, value)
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
            set_bits(base, BASE_BITS_UP_MOVE);
            guarded_write(base + BASE_UP_MOVE, value)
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
            set_bits(base, BASE_BITS_MOUSE_DX | BASE_BITS_MOUSE_DY);
            guarded_write(base + BASE_MOUSE_DX, dx) & guarded_write(base + BASE_MOUSE_DY, dy)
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
            set_bits(base, 0x20);
            guarded_write(base + BASE_CLIENT_TICK, tick)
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
    #[test]
    fn movement_writes_preserve_protobuf_header_and_clear_subtick_jump() {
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
}

#[cfg(test)]
mod shot_history_tests {
    use super::*;
    #[test]
    fn jump_press_publishes_transition_without_changing_other_buttons() {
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
    fn multistep_trajectory_preserves_jump_and_command_angles_and_restores_yaw() {
        for digital in [false, true] {
            let mut command = [0u64; 32];
            let mut base = [0u64; 32];
            let mut buttons = [0u64; 8];
            let mut angles = [0u64; 8];
            let mut steps = [[0u64; 8]; 10];
            let pointers = steps
                .iter_mut()
                .map(|s| s.as_mut_ptr() as usize)
                .collect::<Vec<_>>();
            let n = if digital { 10 } else { 9 };
            let mut rep = vec![n];
            rep.extend_from_slice(&pointers[..n]);
            let address = command.as_mut_ptr() as usize;
            let b = base.as_mut_ptr() as usize;
            unsafe {
                memory::write(address + CMD_BASE_CMD, b);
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
                let moves = std::array::from_fn::<_, 8, _>(|i| {
                    ((i as f32 * 0.1).cos(), (i as f32 * 0.1).sin())
                });
                for i in 0..n - 1 {
                    memory::write(
                        pointers[i + 1] + SUBTICK_WHEN,
                        if i == 8 {
                            f32::from_bits(1.0f32.to_bits() - 1)
                        } else {
                            i as f32 / 8.0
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
                    digital
                ));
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
                if digital {
                    let sum = (1..n)
                        .map(|i| memory::read::<f32>(pointers[i] + SUBTICK_YAW_DELTA).unwrap())
                        .sum::<f32>();
                    assert!(sum.abs() < 0.001);
                    assert_eq!((cmd.forward_move(), cmd.side_move()), (1.0, 0.0));
                } else {
                    let mut result = (0.3, -0.2);
                    for p in &pointers[1..n] {
                        let delta = memory::read::<[f32; 2]>(*p + SUBTICK_ANALOG_FORWARD).unwrap();
                        result.0 += delta[0];
                        result.1 += delta[1];
                    }
                    assert!(
                        (result.0 - moves[7].0).abs() < 0.0001
                            && (result.1 - moves[7].1).abs() < 0.0001
                    );
                }
                let mut next_steps = [[0u64; 8]; 9];
                let extra = n - 1;
                let mut next = rep[1..n + 1].to_vec();
                for (i, step) in next_steps.iter_mut().take(extra).enumerate() {
                    let p = step.as_mut_ptr() as usize;
                    memory::write(
                        p + SUBTICK_WHEN,
                        if i == 8 {
                            f32::from_bits(1.0f32.to_bits() - 1)
                        } else {
                            i as f32 / 8.0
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
                    digital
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
                if digital {
                    let sum = rep[1..n + 1]
                        .iter()
                        .map(|&p| memory::read::<f32>(p + SUBTICK_YAW_DELTA).unwrap())
                        .sum::<f32>();
                    assert!(sum.abs() < 0.001);
                }
            }
        }
    }
    #[test]
    fn quantized_frame_keeps_jump_orders_events_and_restores_yaw() {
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
                Some(-37.0)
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
    fn yaw_correction_rotates_analog_subticks_and_preserves_action_buttons() {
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
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    crate::mutation::set_allowed(false);
                }
            }
            crate::mutation::set_allowed(true);
            let _reset = Reset;
            let cmd = UserCmd::from_raw(address).unwrap();
            assert!(cmd.set_base_view_angles(QAngle::new(0.0, 90.0, 0.0)));
            assert!(cmd.forward_move().abs() < 0.0001);
            assert!((cmd.side_move() + 1.0).abs() < 0.0001);
            assert_eq!(cmd.buttons(), IN_MOVERIGHT | IN_JUMP | IN_ATTACK);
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
                (memory::read::<f32>(step_address + SUBTICK_ANALOG_LEFT).unwrap() + 0.5).abs()
                    < 0.0001
            );
            assert_eq!(
                memory::read::<u64>(step_address + SUBTICK_BUTTON),
                Some(IN_MOVERIGHT | IN_JUMP)
            );
        }
    }

    #[test]
    fn shot_angles_preserve_unrelated_subticks_and_reject_invalid_index() {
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
}
