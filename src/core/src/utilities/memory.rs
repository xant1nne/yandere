// Config block: всё чтение адресов идёт через эти функции; запись — только через MutationGuard.
// Addresses are copied through the OS; page queries never imply object lifetime.
use std::ffi::c_void;

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn ReadProcessMemory(
        process: *mut c_void,
        address: *const c_void,
        buffer: *mut c_void,
        size: usize,
        copied: *mut usize,
    ) -> i32;
    fn VirtualQuery(
        address: *const c_void,
        buffer: *mut MemoryBasicInformation,
        length: usize,
    ) -> usize;
}

#[repr(C)]
struct MemoryBasicInformation {
    base_address: *mut c_void,
    allocation_base: *mut c_void,
    allocation_protect: u32,
    partition_id: u16,
    _padding: u16,
    region_size: usize,
    state: u32,
    protect: u32,
    region_type: u32,
    _padding2: u32,
}

const MEM_COMMIT: u32 = 0x1000;
const PAGE_GUARD: u32 = 0x100;

fn readable_protect(protect: u32) -> bool {
    if protect & PAGE_GUARD != 0 {
        return false;
    }
    matches!(protect & 0xFF, 0x02 | 0x04 | 0x08 | 0x20 | 0x40 | 0x80)
}

fn region(address: usize) -> Option<MemoryBasicInformation> {
    let mut info: MemoryBasicInformation = unsafe { std::mem::zeroed() };
    let len = std::mem::size_of::<MemoryBasicInformation>();
    let written = unsafe { VirtualQuery(address as *const c_void, &mut info, len) };
    if written == len {
        Some(info)
    } else {
        None
    }
}

fn range_readable(address: usize, size: usize) -> bool {
    if address == 0 || size == 0 {
        return false;
    }
    let end = match address.checked_add(size) {
        Some(end) => end,
        None => return false,
    };
    let mut cursor = address;
    while cursor < end {
        let Some(info) = region(cursor) else {
            return false;
        };
        if info.state != MEM_COMMIT || !readable_protect(info.protect) {
            return false;
        }
        let start = info.base_address as usize;
        let region_end = match start.checked_add(info.region_size) {
            Some(value) => value,
            None => return false,
        };
        if cursor < start || cursor >= region_end {
            return false;
        }
        let next = region_end.min(end);
        if next <= cursor {
            return false;
        }
        cursor = next;
    }
    true
}

/// Checks current page accessibility. This is advisory and does not pin an object;
/// subsequent reads still use OS copies to tolerate concurrent unmapping.
#[inline]
pub unsafe fn validate_range(address: usize, size: usize) -> bool {
    range_readable(address, size)
}

/// Copies memory through the OS; inaccessible or concurrently unmapped pages return None.
pub fn read_bytes(address: usize, size: usize) -> Option<Vec<u8>> {
    address.checked_add(size)?;
    if address == 0 || size == 0 {
        return None;
    }
    let mut bytes = vec![0u8; size];
    let mut copied = 0;
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address as *const c_void,
            bytes.as_mut_ptr().cast(),
            size,
            &mut copied,
        )
    };
    (ok != 0 && copied == size).then_some(bytes)
}

/// Fast plausibility check for Windows x64 user-mode virtual addresses.
#[inline]
pub const fn is_plausible_ptr(address: usize) -> bool {
    address >= 0x1_0000 && address < 0x0000_7FFF_FFFF_0000
}

#[inline]
// Compatibility alias: intentionally performs the same guarded copy as read().
pub unsafe fn read_unchecked<T: Copy>(address: usize) -> Option<T> {
    read(address)
}

#[inline]
pub unsafe fn read_ptr_unchecked(address: usize) -> Option<usize> {
    let value = read_unchecked::<usize>(address)?;
    is_plausible_ptr(value).then_some(value)
}

#[inline]
pub unsafe fn read_cstr_unchecked(address: usize, max: usize) -> Option<String> {
    read_cstr(address, max)
}

#[inline]
pub unsafe fn read<T: Copy>(address: usize) -> Option<T> {
    let size = std::mem::size_of::<T>();
    if size == 0 || address.checked_add(size).is_none() {
        return None;
    }
    let mut value = std::mem::MaybeUninit::<T>::uninit();
    let mut copied = 0;
    if ReadProcessMemory(
        GetCurrentProcess(),
        address as *const c_void,
        value.as_mut_ptr().cast(),
        size,
        &mut copied,
    ) == 0
        || copied != size
    {
        return None;
    }
    Some(value.assume_init())
}

#[inline]
pub unsafe fn read_ptr(address: usize) -> Option<usize> {
    read::<usize>(address)
}

#[inline]
pub unsafe fn read_u8(address: usize) -> Option<u8> {
    read::<u8>(address)
}

#[inline]
pub unsafe fn read_i32(address: usize) -> Option<i32> {
    read::<i32>(address)
}

#[inline]
pub unsafe fn read_f32(address: usize) -> Option<f32> {
    read::<f32>(address)
}

#[inline]
pub unsafe fn read_cstr(address: usize, max: usize) -> Option<String> {
    if max == 0 {
        return None;
    }
    let mut bytes = Vec::with_capacity(max);
    for offset in 0..max {
        let byte = read_u8(address.wrapping_add(offset))?;
        if byte == 0 {
            break;
        }
        bytes.push(byte);
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[inline]
pub unsafe fn vfunc<T: Copy>(instance: usize, index: usize) -> Option<T> {
    let vtable = read_ptr(instance)?;
    read::<T>(vtable + index * std::mem::size_of::<usize>())
}

#[inline]
pub unsafe fn write<T: Copy>(address: usize, value: T) -> bool {
    let size = std::mem::size_of::<T>();
    let Some(end) = address.checked_add(size) else {
        return false;
    };
    if size == 0 || !is_plausible_ptr(address) || !is_plausible_ptr(end) {
        return false;
    }
    std::ptr::write_unaligned(address as *mut T, value);
    true
}

#[inline]
pub unsafe fn call<T>(address: usize) -> Option<T> {
    if address == 0 {
        return None;
    }
    let f: fn() -> T = std::mem::transmute(address);
    Some(f())
}

#[allow(dead_code)]
#[inline]
pub unsafe fn as_ptr(address: usize) -> *mut c_void {
    address as *mut c_void
}

#[cfg(test)]
mod regression_tests {
    use super::*;
    #[test]
    fn inaccessible_addresses_fail_and_valid_copies_round_trip() {
        assert!(unsafe { read::<u64>(1) }.is_none());
        assert!(unsafe { read::<u64>(usize::MAX - 1) }.is_none());
        assert!(!unsafe { write(1, 12u64) });
        let mut value = 7u64;
        let address = &mut value as *mut u64 as usize;
        assert_eq!(unsafe { read::<u64>(address) }, Some(7));
        assert!(unsafe { write(address, 9u64) });
        assert_eq!(value, 9);
        let pattern = crate::pattern::Pattern::parse("01 02 03 04").unwrap();
        assert_eq!(pattern.scan(1, 64), None);
        assert!(!pattern.matches(1));
    }
}
