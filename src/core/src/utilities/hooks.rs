// Config block: vtable-слоты задаются вызывающим (Present=8, Present1=22, ResizeBuffers=13/39).
// Executable stubs and detour modules have process lifetime; code patches fail closed.
use crate::memory;
use parking_lot::Mutex;
static PATCH_LOCK: Mutex<()> = Mutex::new(());
static PATCH_OS_STAGE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static PATCH_OS_ERROR: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
fn patch_failure(stage: u32, code: u32) {
    PATCH_OS_STAGE.store(stage, std::sync::atomic::Ordering::Relaxed);
    PATCH_OS_ERROR.store(code, std::sync::atomic::Ordering::Relaxed);
}
use std::ffi::c_void;

const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_RELEASE: u32 = 0x8000;
const ABS_JMP_LEN: usize = 14;
const REL_CALL_LEN: usize = 5;
const ALLOC_GRANULARITY: usize = 0x1_0000;
const NEAR_STUB_STRIDE: usize = 0x0400_0000;
const NEAR_STUB_ATTEMPTS: usize = 31;

#[link(name = "kernel32")]
extern "system" {
    fn VirtualProtect(address: *mut c_void, size: usize, protect: u32, old: *mut u32) -> i32;
    fn VirtualAlloc(address: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    fn VirtualFree(address: *mut c_void, size: usize, kind: u32) -> i32;
    fn FlushInstructionCache(process: *mut c_void, address: *const c_void, size: usize) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
    fn GetCurrentProcessId() -> u32;
    fn GetCurrentThreadId() -> u32;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
    fn Thread32First(snapshot: *mut c_void, entry: *mut ThreadEntry32) -> i32;
    fn Thread32Next(snapshot: *mut c_void, entry: *mut ThreadEntry32) -> i32;
    fn OpenThread(access: u32, inherit: i32, tid: u32) -> *mut c_void;
    fn SuspendThread(thread: *mut c_void) -> u32;
    fn ResumeThread(thread: *mut c_void) -> u32;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn GetLastError() -> u32;
    fn GetExitCodeThread(handle: *mut c_void, exit_code: *mut u32) -> i32;
}

const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;
const THREAD_SUSPEND_RESUME: u32 = 0x0002 | 0x0008 | 0x0040;
const ERROR_INVALID_PARAMETER: u32 = 87;
const STILL_ACTIVE: u32 = 259;
const PATCH_RETRIES: usize = 3;
const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;

#[repr(C)]
struct ThreadEntry32 {
    dw_size: u32,
    cnt_usage: u32,
    th32_thread_id: u32,
    th32_owner_process_id: u32,
    tp_base_pri: i32,
    tp_delta_pri: i32,
    dw_flags: u32,
}

/// Suspends all other threads in the current process for the duration of a
/// multi-byte code patch, then resumes and closes every handle on drop.
struct ThreadSuspendGuard {
    handles: Vec<*mut c_void>,
}

impl ThreadSuspendGuard {
    unsafe fn acquire() -> Option<Self> {
        let mut handles = Vec::new();
        let pid = GetCurrentProcessId();
        let self_tid = GetCurrentThreadId();
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            patch_failure(1, GetLastError());
            return None;
        }
        let mut entry = ThreadEntry32 {
            dw_size: std::mem::size_of::<ThreadEntry32>() as u32,
            cnt_usage: 0,
            th32_thread_id: 0,
            th32_owner_process_id: 0,
            tp_base_pri: 0,
            tp_delta_pri: 0,
            dw_flags: 0,
        };
        if Thread32First(snap, &mut entry) == 0 {
            patch_failure(2, GetLastError());
            CloseHandle(snap);
            return None;
        }
        {
            loop {
                if entry.th32_owner_process_id == pid && entry.th32_thread_id != self_tid {
                    let h = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32_thread_id);
                    if h.is_null() {
                        patch_failure(3, GetLastError());
                        // Threads can exit between the snapshot and OpenThread.
                        // An exited thread cannot be executing the patch range.
                        if GetLastError() == ERROR_INVALID_PARAMETER {
                            if Thread32Next(snap, &mut entry) != 0 {
                                continue;
                            }
                            if GetLastError() == 18 {
                                break;
                            }
                        }
                        for handle in handles {
                            CloseHandle(handle);
                        }
                        CloseHandle(snap);
                        return None;
                    }
                    handles.push(h);
                }
                if Thread32Next(snap, &mut entry) == 0 {
                    if GetLastError() != 18 {
                        patch_failure(4, GetLastError());
                        for handle in handles {
                            CloseHandle(handle);
                        }
                        CloseHandle(snap);
                        return None;
                    }
                    break;
                }
            }
        }
        CloseHandle(snap);
        // Finish all allocation/enumeration before stopping another thread:
        // a suspended game thread may own the process heap lock.
        let mut guard = Self { handles };
        for i in 0..guard.handles.len() {
            if SuspendThread(guard.handles[i]) == u32::MAX {
                patch_failure(5, GetLastError());
                for handle in guard.handles.drain(i..) {
                    CloseHandle(handle);
                }
                return None;
            }
        }
        Some(guard)
    }
    unsafe fn outside(&self, targets: &[usize], len: usize) -> bool {
        use windows::Win32::System::Diagnostics::Debug::{CONTEXT, CONTEXT_CONTROL_AMD64};
        #[link(name = "kernel32")]
        extern "system" {
            fn GetThreadContext(handle: *mut c_void, context: *mut CONTEXT) -> i32;
        }
        for &handle in &self.handles {
            #[repr(C, align(16))]
            struct AlignedContext(CONTEXT);
            let mut context = AlignedContext(CONTEXT {
                ContextFlags: CONTEXT_CONTROL_AMD64,
                ..Default::default()
            });
            if GetThreadContext(handle, &mut context.0) == 0 {
                patch_failure(6, GetLastError());
                let mut code = STILL_ACTIVE;
                if GetExitCodeThread(handle, &mut code) != 0 && code != STILL_ACTIVE {
                    continue;
                }
                return false;
            }
            let ip = context.0.Rip as usize;
            if targets
                .iter()
                .any(|&target| ip >= target && ip < target.saturating_add(len))
            {
                patch_failure(7, 0);
                return false;
            }
        }
        true
    }
}

impl Drop for ThreadSuspendGuard {
    fn drop(&mut self) {
        for &h in &self.handles {
            unsafe {
                ResumeThread(h);
                CloseHandle(h);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookError {
    NullAddress,
    NotRelativeCall,
    DetourTooFar,
    NearStubUnavailable,
    ProtectFailed,
    ThreadsBusy,
}

impl std::fmt::Display for HookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if *self == Self::ThreadsBusy {
            return write!(
                f,
                "threads could not be safely stopped outside the patch (stage={} win32={})",
                PATCH_OS_STAGE.load(std::sync::atomic::Ordering::Relaxed),
                PATCH_OS_ERROR.load(std::sync::atomic::Ordering::Relaxed)
            );
        }
        let text = match self {
            Self::NullAddress => "null address",
            Self::NotRelativeCall => "not a call rel32",
            Self::DetourTooFar => "detour beyond rel32 range",
            Self::NearStubUnavailable => "no executable page within rel32 range",
            Self::ProtectFailed => "VirtualProtect failed",
            Self::ThreadsBusy => "threads could not be safely stopped outside the patch",
        };
        f.write_str(text)
    }
}

/// Displacement of a `call rel32` / `jmp rel32` from the end of the instruction.
fn rel32(from: usize, to: usize) -> Option<i32> {
    i32::try_from((to as i128) - (from as i128)).ok()
}

/// Allocation hints around the caller, on allocation-granularity boundaries.
fn near_stub_candidates(target: usize) -> impl Iterator<Item = usize> {
    let anchor = target & !(ALLOC_GRANULARITY - 1);
    (1..=NEAR_STUB_ATTEMPTS).flat_map(move |step| {
        let delta = step * NEAR_STUB_STRIDE;
        [anchor.wrapping_add(delta), anchor.wrapping_sub(delta)]
    })
}

/// `jmp qword ptr [rip+0]` followed by the absolute detour address.
fn abs_jmp_bytes(detour: usize) -> [u8; ABS_JMP_LEN] {
    let mut jump = [0u8; ABS_JMP_LEN];
    jump[0] = 0xFF;
    jump[1] = 0x25;
    jump[6..ABS_JMP_LEN].copy_from_slice(&(detour as u64).to_le_bytes());
    jump
}

/// Reserves an executable page that a `call rel32` can reach from `target`.
unsafe fn alloc_near(target: usize, size: usize) -> Option<usize> {
    let from = target + REL_CALL_LEN;
    let any = VirtualAlloc(
        std::ptr::null_mut(),
        size,
        MEM_COMMIT | MEM_RESERVE,
        PAGE_EXECUTE_READWRITE,
    ) as usize;
    if any != 0 {
        if rel32(from, any).is_some() {
            return Some(any);
        }
        VirtualFree(any as *mut c_void, 0, MEM_RELEASE);
    }
    for candidate in near_stub_candidates(target) {
        if rel32(from, candidate).is_none() {
            continue;
        }
        let page = VirtualAlloc(
            candidate as *mut c_void,
            size,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_EXECUTE_READWRITE,
        ) as usize;
        if page != 0 {
            if rel32(from, page).is_some() {
                return Some(page);
            }
            VirtualFree(page as *mut c_void, 0, MEM_RELEASE);
        }
    }
    None
}

pub struct VTableHook {
    vtable: usize,
    index: usize,
    original: usize,
    detour: usize,
}

impl VTableHook {
    /// Меняет один слот vtable, возвращая trampoline-адрес original.
    pub unsafe fn install(instance: usize, index: usize, detour: usize) -> Option<Self> {
        let _patch = PATCH_LOCK.try_lock()?;
        if instance == 0 || detour == 0 {
            return None;
        }
        let vtable = memory::read_ptr(instance)?;
        let slot = vtable + index * std::mem::size_of::<usize>();
        let original = memory::read_ptr(slot)?;
        let mut old_protect = 0u32;
        if VirtualProtect(
            slot as *mut c_void,
            std::mem::size_of::<usize>(),
            PAGE_EXECUTE_READWRITE,
            &mut old_protect,
        ) == 0
        {
            return None;
        }
        if slot % std::mem::align_of::<usize>() != 0 {
            VirtualProtect(
                slot as *mut c_void,
                std::mem::size_of::<usize>(),
                old_protect,
                &mut old_protect,
            );
            return None;
        }
        std::sync::atomic::AtomicUsize::from_ptr(slot as *mut usize)
            .store(detour, std::sync::atomic::Ordering::Release);
        VirtualProtect(
            slot as *mut c_void,
            std::mem::size_of::<usize>(),
            old_protect,
            &mut old_protect,
        );
        Some(Self {
            vtable,
            index,
            original,
            detour,
        })
    }

    #[inline]
    pub fn original(&self) -> usize {
        self.original
    }

    /// Патчит конкретный слот по его адресу (когда vtable-инстанс не нужен):
    /// поиск указателя на функцию в образе модуля даёт адрес слота напрямую.
    pub unsafe fn install_slot(slot: usize, detour: usize) -> Option<Self> {
        let _patch = PATCH_LOCK.try_lock()?;
        if slot == 0 || detour == 0 {
            return None;
        }
        let original = memory::read_ptr(slot)?;
        let mut old_protect = 0u32;
        if VirtualProtect(
            slot as *mut c_void,
            std::mem::size_of::<usize>(),
            PAGE_EXECUTE_READWRITE,
            &mut old_protect,
        ) == 0
        {
            return None;
        }
        if slot % std::mem::align_of::<usize>() != 0 {
            VirtualProtect(
                slot as *mut c_void,
                std::mem::size_of::<usize>(),
                old_protect,
                &mut old_protect,
            );
            return None;
        }
        std::sync::atomic::AtomicUsize::from_ptr(slot as *mut usize)
            .store(detour, std::sync::atomic::Ordering::Release);
        VirtualProtect(
            slot as *mut c_void,
            std::mem::size_of::<usize>(),
            old_protect,
            &mut old_protect,
        );
        // vtable == slot, index 0 => restore() пишет обратно ровно этот слот.
        Some(Self {
            vtable: slot,
            index: 0,
            original,
            detour,
        })
    }

    #[inline]
    pub fn detour(&self) -> usize {
        self.detour
    }

    pub unsafe fn restore(&self) {
        let Some(_patch) = PATCH_LOCK.try_lock() else {
            return;
        };
        let slot = self.vtable + self.index * std::mem::size_of::<usize>();
        let mut old_protect = 0u32;
        if VirtualProtect(
            slot as *mut c_void,
            std::mem::size_of::<usize>(),
            PAGE_EXECUTE_READWRITE,
            &mut old_protect,
        ) != 0
        {
            if slot % std::mem::align_of::<usize>() == 0 {
                let pointer = std::sync::atomic::AtomicUsize::from_ptr(slot as *mut usize);
                let _ = pointer.compare_exchange(
                    self.detour,
                    self.original,
                    std::sync::atomic::Ordering::AcqRel,
                    std::sync::atomic::Ordering::Acquire,
                );
            }
            VirtualProtect(
                slot as *mut c_void,
                std::mem::size_of::<usize>(),
                old_protect,
                &mut old_protect,
            );
        }
    }
}

/// Replaces a single `call rel32` instruction with a call to a detour.
///
/// This does not copy the callee's prologue, so it is
/// safe for functions whose stolen bytes contain relative branches. The
/// detour calls the original callee by address and returns to the instruction
/// after the patched call, preserving the caller's stack.
pub struct CallHook {
    target: usize,
    original: [u8; REL_CALL_LEN],
    /// Optional near `jmp [rip+0]` stub: a manual-mapped payload is often
    /// farther than 2 GiB from client.dll, so the patched call cannot reach
    /// the detour directly. Zero means the detour was in range.
    stub: usize,
    shared_stub: Option<std::sync::Arc<SharedCallStub>>,
    active: bool,
}

struct SharedCallStub(usize);

impl Drop for SharedCallStub {
    fn drop(&mut self) {
        // Shared published stubs have process lifetime, including after restoration.
        let _ = self.0;
    }
}

impl CallHook {
    /// Prepare one shared near stub before suspending threads. No allocation or
    /// address search is allowed while a game thread may hold allocator locks.
    pub unsafe fn install_batch(targets: &[usize], detour: usize) -> Result<Vec<Self>, HookError> {
        let _patch = PATCH_LOCK.try_lock().ok_or(HookError::ThreadsBusy)?;
        if detour == 0 || targets.contains(&0) {
            return Err(HookError::NullAddress);
        }
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        let mut hooks = Vec::with_capacity(targets.len());
        for &target in targets {
            let original: [u8; REL_CALL_LEN] =
                memory::read::<[u8; REL_CALL_LEN]>(target).ok_or(HookError::NotRelativeCall)?;
            if original[0] != 0xE8 {
                return Err(HookError::NotRelativeCall);
            }
            hooks.push(Self {
                target,
                original,
                stub: 0,
                shared_stub: None,
                active: false,
            });
        }
        let stub = if targets
            .iter()
            .all(|&target| rel32(target + REL_CALL_LEN, detour).is_some())
        {
            0
        } else {
            alloc_near(targets[0], ABS_JMP_LEN).ok_or(HookError::NearStubUnavailable)?
        };
        let destination = if stub == 0 { detour } else { stub };
        if targets
            .iter()
            .any(|&target| rel32(target + REL_CALL_LEN, destination).is_none())
        {
            if stub != 0 {
                VirtualFree(stub as *mut c_void, 0, MEM_RELEASE);
            }
            return Err(HookError::DetourTooFar);
        }
        if stub != 0 {
            let jump = abs_jmp_bytes(detour);
            std::ptr::copy_nonoverlapping(jump.as_ptr(), stub as *mut u8, ABS_JMP_LEN);
            FlushInstructionCache(GetCurrentProcess(), stub as *const c_void, ABS_JMP_LEN);
        }
        let shared = (stub != 0).then(|| std::sync::Arc::new(SharedCallStub(stub)));
        for hook in &mut hooks {
            hook.shared_stub = shared.clone();
        }
        let mut failed = false;
        {
            let _threads = (0..PATCH_RETRIES)
                .find_map(|_| {
                    let threads = ThreadSuspendGuard::acquire()?;
                    threads.outside(targets, REL_CALL_LEN).then_some(threads)
                })
                .ok_or(HookError::ThreadsBusy)?;
            for hook in &mut hooks {
                let mut old_protect = 0;
                if VirtualProtect(
                    hook.target as *mut c_void,
                    REL_CALL_LEN,
                    PAGE_EXECUTE_READWRITE,
                    &mut old_protect,
                ) == 0
                {
                    failed = true;
                    break;
                }
                let mut bytes = [0xE8, 0, 0, 0, 0];
                let displacement = rel32(hook.target + REL_CALL_LEN, destination).unwrap();
                bytes[1..].copy_from_slice(&displacement.to_le_bytes());
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), hook.target as *mut u8, REL_CALL_LEN);
                hook.active = true;
                let mut restored = 0;
                VirtualProtect(
                    hook.target as *mut c_void,
                    REL_CALL_LEN,
                    old_protect,
                    &mut restored,
                );
                FlushInstructionCache(
                    GetCurrentProcess(),
                    hook.target as *const c_void,
                    REL_CALL_LEN,
                );
            }
            if failed {
                for hook in &mut hooks {
                    hook.remove_stopped();
                }
            }
        }
        if failed {
            return Err(HookError::ProtectFailed);
        }
        Ok(hooks)
    }

    pub unsafe fn install(target: usize, detour: usize) -> Option<Self> {
        Self::install_result(target, detour).ok()
    }

    /// Same patch as `install`, with the exact failure reason for the log.
    pub unsafe fn install_result(target: usize, detour: usize) -> Result<Self, HookError> {
        let mut hooks = Self::install_batch(&[target], detour)?;
        Ok(hooks.remove(0))
    }

    #[inline]
    pub fn uses_stub(&self) -> bool {
        self.stub != 0 || self.shared_stub.is_some()
    }

    /// Address the patched instruction originally called.
    pub fn original_target(&self) -> usize {
        let rel = i32::from_le_bytes(self.original[1..].try_into().unwrap()) as isize;
        (self.target + REL_CALL_LEN).wrapping_add(rel as usize)
    }

    #[inline]
    pub fn target(&self) -> usize {
        self.target
    }

    pub unsafe fn remove(&mut self) {
        let Some(_patch) = PATCH_LOCK.try_lock() else {
            return;
        };
        if !self.active {
            return;
        }
        let Some(threads) = ThreadSuspendGuard::acquire() else {
            return;
        };
        if !threads.outside(&[self.target], REL_CALL_LEN) {
            return;
        }
        self.remove_stopped();
    }

    unsafe fn remove_stopped(&mut self) {
        if !self.active {
            return;
        }
        let mut old_protect = 0u32;
        if VirtualProtect(
            self.target as *mut c_void,
            REL_CALL_LEN,
            PAGE_EXECUTE_READWRITE,
            &mut old_protect,
        ) == 0
        {
            return;
        }
        {
            std::ptr::copy_nonoverlapping(
                self.original.as_ptr(),
                self.target as *mut u8,
                REL_CALL_LEN,
            );
            let mut restored = 0u32;
            VirtualProtect(
                self.target as *mut c_void,
                REL_CALL_LEN,
                old_protect,
                &mut restored,
            );
            FlushInstructionCache(
                GetCurrentProcess(),
                self.target as *const c_void,
                REL_CALL_LEN,
            );
        }
        if self.stub != 0 {
            // Keep published code alive for any in-flight instruction fetch.
            self.stub = 0;
        }
        self.active = false;
        self.shared_stub = None;
    }
}

impl Drop for CallHook {
    fn drop(&mut self) {
        unsafe { self.remove() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_330_calls_share_one_stub_and_restore_in_any_order() {
        unsafe {
            const COUNT: usize = 330;
            const SIZE: usize = COUNT * 8;
            let page = VirtualAlloc(
                std::ptr::null_mut(),
                SIZE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            ) as usize;
            assert_ne!(page, 0);
            let sites: Vec<usize> = (0..COUNT).map(|index| page + index * 8).collect();
            for &site in &sites {
                std::ptr::copy_nonoverlapping([0xE8u8, 0, 0, 0, 0].as_ptr(), site as *mut u8, 5);
            }
            // Force a near stub; these bytes are inspected, never executed.
            let mut hooks = CallHook::install_batch(&sites, usize::MAX - 4096)
                .unwrap_or_else(|error| panic!("{error}"));
            let stub = hooks[0].shared_stub.as_ref().unwrap().0;
            assert!(hooks
                .iter()
                .all(|hook| hook.shared_stub.as_ref().unwrap().0 == stub));
            for (&site, hook) in sites.iter().zip(&hooks) {
                let displacement = std::ptr::read_unaligned((site + 1) as *const i32);
                assert_eq!((site + 5).wrapping_add_signed(displacement as isize), stub);
                assert_eq!(hook.original_target(), site + 5);
            }
            hooks[0].remove();
            assert_eq!(
                std::ptr::read_unaligned((stub + 6) as *const usize),
                usize::MAX - 4096
            );
            for hook in hooks.iter_mut().rev() {
                hook.remove();
            }
            for &site in &sites {
                assert_eq!(
                    std::ptr::read_unaligned(site as *const [u8; 5]),
                    [0xE8, 0, 0, 0, 0]
                );
            }
            drop(hooks);
            VirtualFree(page as *mut c_void, 0, MEM_RELEASE);
        }
    }

    #[test]
    fn rel32_accepts_near_and_rejects_far_detours() {
        assert_eq!(rel32(0x1000, 0x1100), Some(0x100));
        assert_eq!(rel32(0x1100, 0x1000), Some(-0x100));
        assert_eq!(rel32(0x1000, 0x1000 + i32::MAX as usize + 1), None);
        assert_eq!(rel32(0x1_0000_0000, 0x1000), None);
    }

    #[test]
    fn near_stub_candidates_are_reachable_from_call() {
        let target = 0x7ffb_1234_5678usize;
        let from = target + REL_CALL_LEN;
        let candidates: Vec<usize> = near_stub_candidates(target).collect();
        assert_eq!(candidates.len(), NEAR_STUB_ATTEMPTS * 2);
        for address in candidates {
            assert!(
                rel32(from, address).is_some(),
                "candidate {address:X} is out of call range"
            );
        }
    }

    #[test]
    fn abs_jmp_stub_encodes_the_detour_address() {
        let detour = 0x1800_9447_B0usize;
        let bytes = abs_jmp_bytes(detour);
        assert_eq!(&bytes[..6], &[0xFF, 0x25, 0, 0, 0, 0]);
        assert_eq!(&bytes[6..], &(detour as u64).to_le_bytes());
    }

    #[test]
    fn hook_errors_render_for_the_log() {
        assert_eq!(
            HookError::NearStubUnavailable.to_string(),
            "no executable page within rel32 range"
        );
        assert_eq!(HookError::NotRelativeCall.to_string(), "not a call rel32");
    }
}
