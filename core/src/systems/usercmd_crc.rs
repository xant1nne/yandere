// Config: build 14202; include/engine/{cbaseusercmdpb,cinbuttonstatepb,cmsgqangle}.h.
// Copy overload RVA 0x1234180: (ArenaStringPtr*, const MSVC string*, arena*).
// The helper COPIES its source. A borrowed MSVC string avoids a temporary native allocation.
use super::{
    read_command, read_command_ptr, try_set_bits, UserCmd, BASE_BITS_BUTTON_PB,
    BASE_BITS_VIEW_ANGLES,
};
use crate::{memory, modules, mutation, pattern};
use std::sync::OnceLock;
use yandere_config::offsets::{
    BASE_BUTTON_STATE, BASE_HAS_BITS, BASE_MOVE_CRC, BASE_VIEW_ANGLES, CMD_BUTTONS,
    CMD_BUTTON_VALUE, PB_ANGLE_VALUE, PB_ARENA_METADATA, PB_BUTTON_VALUE,
};
use yandere_config::signatures::SIG_CMD_SET_MESSAGE_DATA;

const PAYLOAD_CAPACITY: usize = 64;
const NEW_BUTTONS_RVA: usize = 0x4f8c80;
const NEW_ANGLES_RVA: usize = 0x674510;
const GET_ANGLES_RVA: usize = 0xb6ba70;
type AllocateFn = unsafe extern "system" fn(usize) -> usize;
type GetAnglesFn = unsafe extern "system" fn(usize, i32) -> usize;
static CONSTRUCTORS: OnceLock<(AllocateFn, AllocateFn)> = OnceLock::new();
type AssignFn = unsafe extern "system" fn(usize, *const BorrowedString, usize);
static ASSIGN: OnceLock<AssignFn> = OnceLock::new();

#[repr(C)]
#[derive(Clone, Copy)]
struct BorrowedString {
    data: *const u8,
    padding: usize,
    length: usize,
    capacity: usize,
}

pub fn initialize() -> bool {
    if modules::build_supported() != Some(true) {
        return false;
    }
    if ASSIGN.get().is_some() {
        return true;
    }
    let Some(address) = pattern::scan_module("client.dll", SIG_CMD_SET_MESSAGE_DATA) else {
        return false;
    };
    let function: AssignFn = unsafe { std::mem::transmute(address) };
    let Some(client) = modules::module_base("client.dll") else {
        return false;
    };
    // Both factories are verified at the engine's own mutable-message call sites.
    for rva in [NEW_BUTTONS_RVA, NEW_ANGLES_RVA] {
        if unsafe { memory::read::<[u8; 6]>(client + rva) }
            != Some([0x48, 0x89, 0x5c, 0x24, 0x10, 0x57])
        {
            return false;
        }
    }
    let _ = CONSTRUCTORS.set(unsafe {
        (
            std::mem::transmute(client + NEW_BUTTONS_RVA),
            std::mem::transmute(client + NEW_ANGLES_RVA),
        )
    });
    let _ = ASSIGN.set(function);
    true
}

#[inline]
fn write_varint(bytes: &mut [u8], pos: &mut usize, mut value: u64) {
    while value >= 0x80 {
        bytes[*pos] = (value as u8) | 0x80;
        *pos += 1;
        value >>= 7;
    }
    bytes[*pos] = value as u8;
    *pos += 1;
}

/// Encodes `CBaseUserCmdPB::move_crc` matching CS2's native serializer :
/// - field 3 (`0x1a`, CInButtonStatePB): varint tags `0x08`, `0x10`, `0x18` for all 3 button words
/// - field 4 (`0x22`, len `0x0f`, CMsgQAngle): fixed32 tags `0x0d`, `0x15`, `0x1d` for all 3 angles
fn encode(buttons: [u64; 3], angles: [f32; 3]) -> Option<([u8; PAYLOAD_CAPACITY], usize)> {
    if angles.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let mut bytes = [0u8; PAYLOAD_CAPACITY];
    bytes[0] = 0x1a;
    let mut count = 2usize;
    for (tag, value) in [0x08u8, 0x10, 0x18].into_iter().zip(buttons) {
        bytes[count] = tag;
        count += 1;
        write_varint(&mut bytes, &mut count, value);
    }
    bytes[1] = (count - 2) as u8;

    bytes[count] = 0x22;
    bytes[count + 1] = 0x0f;
    count += 2;
    for (tag, value) in [0x0du8, 0x15, 0x1d].into_iter().zip(angles) {
        bytes[count] = tag;
        bytes[count + 1..count + 5].copy_from_slice(&value.to_le_bytes());
        count += 5;
    }
    Some((bytes, count))
}

unsafe fn inputs(cmd: UserCmd) -> Option<(usize, usize, usize, [u64; 3], [f32; 3])> {
    let base = cmd.base();
    if base == 0 {
        return None;
    }
    let buttons = read_command_ptr(base + BASE_BUTTON_STATE)?;
    let view = read_command_ptr(base + BASE_VIEW_ANGLES)?;
    let values = read_command::<[u64; 3]>(cmd.address() + CMD_BUTTONS + CMD_BUTTON_VALUE)?;
    let angles = read_command::<[f32; 3]>(view + PB_ANGLE_VALUE)?;
    if !angles.iter().all(|v| v.is_finite()) {
        return None;
    }
    if !memory::is_plausible_ptr(buttons + PB_BUTTON_VALUE)
        || !memory::is_plausible_ptr(base + BASE_MOVE_CRC)
    {
        return None;
    }
    let metadata = read_command::<usize>(base + PB_ARENA_METADATA)?;
    let mut arena = metadata & !3usize;
    if metadata & 1 != 0 {
        arena = read_command::<usize>(arena)?;
    }
    Some((base, buttons, arena, values, angles))
}

pub fn ready(cmd: UserCmd) -> bool {
    ASSIGN.get().is_some()
        && modules::build_supported() == Some(true)
        && ensure_messages(cmd)
        && unsafe { inputs(cmd).is_some() }
}

fn ensure_messages(cmd: UserCmd) -> bool {
    let Some(&(buttons, angles)) = CONSTRUCTORS.get() else {
        return false;
    };
    ensure_messages_with(
        cmd,
        |is_angles, arena| unsafe {
            let address = if is_angles {
                angles(arena)
            } else {
                buttons(arena)
            };
            memory::is_plausible_ptr(address).then_some(address)
        },
        || unsafe {
            let client = modules::module_base("client.dll")?;
            let get: GetAnglesFn = std::mem::transmute(client + GET_ANGLES_RVA);
            memory::read::<[f32; 3]>(get(modules::csgo_input()?, 0))
        },
    )
}

fn ensure_messages_with(
    cmd: UserCmd,
    mut allocate: impl FnMut(bool, usize) -> Option<usize>,
    mut view: impl FnMut() -> Option<[f32; 3]>,
) -> bool {
    let Some(guard) = mutation::acquire() else {
        return false;
    };
    unsafe {
        let base = cmd.base();
        if base == 0 {
            return false;
        }
        let buttons = read_command_ptr(base + BASE_BUTTON_STATE);
        let angles = read_command_ptr(base + BASE_VIEW_ANGLES);
        if buttons.is_some() && angles.is_some() {
            return true;
        }
        let Some(metadata) = read_command::<usize>(base + PB_ARENA_METADATA) else {
            return false;
        };
        let mut arena = metadata & !3usize;
        if metadata & 1 != 0 {
            let Some(value) = read_command::<usize>(arena) else {
                return false;
            };
            arena = value;
        }
        if buttons.is_none() {
            let Some(values) =
                read_command::<[u64; 3]>(cmd.address() + CMD_BUTTONS + CMD_BUTTON_VALUE)
            else {
                return false;
            };
            let Some(pb) = allocate(false, arena) else {
                return false;
            };
            if !guard.write(pb + PB_BUTTON_VALUE, values)
                || !guard.write(base + BASE_BUTTON_STATE, pb)
                || !try_set_bits(pb, 7)
                || !try_set_bits(base, BASE_BITS_BUTTON_PB)
            {
                return false;
            }
        }
        if angles.is_none() {
            let Some(values) = view().filter(|v| v.iter().all(|f| f.is_finite())) else {
                return false;
            };
            let Some(pb) = allocate(true, arena) else {
                return false;
            };
            if !guard.write(pb + PB_ANGLE_VALUE, values)
                || !guard.write(base + BASE_VIEW_ANGLES, pb)
                || !try_set_bits(pb, 7)
                || !try_set_bits(base, BASE_BITS_VIEW_ANGLES)
            {
                return false;
            }
        }
        true
    }
}

pub fn finalize(cmd: UserCmd) -> bool {
    let Some(assign) = ASSIGN.get() else {
        return false;
    };
    if modules::build_supported() != Some(true) {
        return false;
    }
    let Some(guard) = mutation::acquire() else {
        return false;
    };
    unsafe {
        let Some((base, buttons, arena, values, angles)) = inputs(cmd) else {
            return false;
        };
        let Some((payload, length)) = encode(values, angles) else {
            return false;
        };
        if !guard.write(buttons + PB_BUTTON_VALUE, values)
            || !try_set_bits(buttons, 7)
            || !try_set_bits(base, BASE_BITS_BUTTON_PB | 1)
        {
            return false;
        }
        let borrowed = BorrowedString {
            data: payload.as_ptr(),
            padding: 0,
            length,
            capacity: PAYLOAD_CAPACITY - 1,
        };
        assign(base + BASE_MOVE_CRC, &borrowed, arena);
        read_command::<u32>(base + BASE_HAS_BITS).is_some_and(|bits| bits & 1 != 0)
            && stored_payload(cmd)
                .is_some_and(|(stored, size)| size == length && stored[..size] == payload[..length])
    }
}

// Decode the ArenaStringPtr assigned by the verified native copy overload.
// This is the move-CRC input string, not the complete outgoing usercmd packet.
fn stored_payload(cmd: UserCmd) -> Option<([u8; PAYLOAD_CAPACITY], usize)> {
    unsafe {
        let tagged = read_command::<usize>(cmd.base().checked_add(BASE_MOVE_CRC)?)?;
        let string = tagged & !3usize;
        if !memory::is_plausible_ptr(string) {
            return None;
        }
        let header = memory::read::<BorrowedString>(string)?;
        let (length, capacity) = (header.length, header.capacity);
        if length > PAYLOAD_CAPACITY || capacity < 15 || length > capacity {
            return None;
        }
        let data = if capacity < 16 {
            string
        } else {
            header.data as usize
        };
        if !memory::is_plausible_ptr(data) {
            return None;
        }
        let mut bytes = [0u8; PAYLOAD_CAPACITY];
        for (i, byte) in bytes[..length].iter_mut().enumerate() {
            *byte = read_command::<u8>(data.checked_add(i)?)?;
        }
        Some((bytes, length))
    }
}

pub(super) fn stored_state(cmd: UserCmd) -> Option<(usize, u64)> {
    let (bytes, length) = stored_payload(cmd)?;
    let hash = bytes[..length]
        .iter()
        .fold(0xcbf29ce484222325u64, |hash, byte| {
            (hash ^ *byte as u64).wrapping_mul(0x100000001b3)
        });
    Some((length, hash))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stored_crc_reads_inline_and_heap_strings_and_rejects_invalid_lengths() {
        let mut command = [0u64; 32];
        let mut base = [0u64; 32];
        let address = command.as_mut_ptr() as usize;
        let b = base.as_mut_ptr() as usize;
        let (bytes, length) = encode([2, 0, 0], [0.0; 3]).unwrap();
        let mut heap = BorrowedString {
            data: bytes.as_ptr(),
            padding: 0,
            length,
            capacity: 63,
        };
        unsafe {
            memory::write(address + yandere_config::offsets::CMD_BASE_CMD, b);
            memory::write(
                b + BASE_MOVE_CRC,
                (&mut heap as *mut BorrowedString as usize) | 3,
            );
        }
        let cmd = unsafe { UserCmd::from_raw(address).unwrap() };
        assert_eq!(stored_payload(cmd), Some((bytes, length)));
        let old = stored_state(cmd).unwrap();
        heap.length = PAYLOAD_CAPACITY + 1;
        assert!(stored_state(cmd).is_none());
        heap.length = length;
        assert_eq!(stored_state(cmd), Some(old));
        let mut inline = [0u64; 4];
        let string = inline.as_mut_ptr() as usize;
        unsafe {
            memory::write(string, [1u8, 2, 3]);
            memory::write(
                string + std::mem::offset_of!(BorrowedString, length),
                3usize,
            );
            memory::write(
                string + std::mem::offset_of!(BorrowedString, capacity),
                15usize,
            );
            memory::write(b + BASE_MOVE_CRC, string | 2);
        }
        let (stored, size) = stored_payload(cmd).unwrap();
        assert_eq!(size, 3);
        assert_eq!(&stored[..size], &[1, 2, 3]);
        assert_ne!(stored_state(cmd), Some(old));
    }
    #[test]
    fn missing_optional_messages_are_created_once_with_parent_arena_and_live_values() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut command = [0u64; 32];
        let mut base = [0u64; 32];
        let mut buttons = [0u64; 8];
        let mut angles = [0u64; 8];
        let command_address = command.as_mut_ptr() as usize;
        let base_address = base.as_mut_ptr() as usize;
        let buttons_address = buttons.as_mut_ptr() as usize;
        let angles_address = angles.as_mut_ptr() as usize;
        unsafe {
            memory::write(
                command_address + yandere_config::offsets::CMD_BASE_CMD,
                base_address,
            );
            memory::write(base_address + PB_ARENA_METADATA, 0x12345000usize);
            memory::write(
                command_address + CMD_BUTTONS + CMD_BUTTON_VALUE,
                [2u64, 2, 0],
            );
            memory::write(buttons_address, 0x11112222usize);
            memory::write(angles_address, 0x33334444usize);
            let cmd = UserCmd::from_raw(command_address).unwrap();
            assert!(cmd.crc_state().is_none());
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    mutation::set_allowed(false);
                }
            }
            mutation::set_allowed(true);
            let _reset = Reset;
            let mut allocations = 0;
            assert!(ensure_messages_with(
                cmd,
                |angle, arena| {
                    assert_eq!(arena, 0x12345000);
                    allocations += 1;
                    Some(if angle {
                        angles_address
                    } else {
                        buttons_address
                    })
                },
                || Some([-10.0, 42.0, 0.0])
            ));
            assert_eq!(allocations, 2);
            assert_eq!(
                cmd.crc_state(),
                Some(([2, 2, 0], [(-10.0f32).to_bits(), 42.0f32.to_bits(), 0]))
            );
            assert_eq!(
                memory::read::<[u64; 3]>(buttons_address + PB_BUTTON_VALUE),
                Some([2, 2, 0])
            );
            assert_eq!(
                memory::read::<[f32; 3]>(angles_address + PB_ANGLE_VALUE),
                Some([-10.0, 42.0, 0.0])
            );
            assert_eq!(memory::read::<usize>(buttons_address), Some(0x11112222));
            assert_eq!(memory::read::<usize>(angles_address), Some(0x33334444));
            assert!(ensure_messages_with(
                cmd,
                |_, _| panic!("allocated existing message"),
                || panic!("read replacement angles")
            ));
            assert_eq!(
                memory::read::<u32>(base_address + BASE_HAS_BITS).unwrap() & 6,
                6
            );
        }
    }
    #[test]
    fn crc_wire_payload_has_varint_buttons_and_float_angles() {
        let _mutation_test = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let (bytes, length) = encode([10, 0, 0], [0.0, 90.0, -0.0]).unwrap();
        let mut expected = vec![0x1a, 6, 0x08, 10, 0x10, 0, 0x18, 0, 0x22, 15, 0x0d];
        expected.extend_from_slice(&0.0f32.to_le_bytes());
        expected.push(0x15);
        expected.extend_from_slice(&90.0f32.to_le_bytes());
        expected.push(0x1d);
        expected.extend_from_slice(&(-0.0f32).to_le_bytes());
        assert_eq!(length, 25);
        assert_eq!(&bytes[..length], expected);
        // 520 = 0x208 -> 2-byte varint [0x88, 0x04] => total 26 bytes (matches live engine crc_before)
        let (b520, l520) = encode([520, 0, 0], [1.0, 2.0, 0.0]).unwrap();
        assert_eq!(l520, 26);
        assert_eq!(&b520[..5], &[0x1a, 7, 0x08, 0x88, 0x04]);
        assert_eq!(encode([0; 3], [0.0; 3]).unwrap().1, 25);
        assert_eq!(encode([u64::MAX; 3], [1.0; 3]).unwrap().1, 52);
        assert!(encode([0; 3], [f32::NAN, 0.0, 0.0]).is_none());
        assert!(encode([0; 3], [f32::INFINITY, 0.0, 0.0]).is_none());
    }
}
