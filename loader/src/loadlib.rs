// Config: OS loader owns imports/TLS/unwind; finite UI waits never imply readiness.
use std::os::windows::ffi::OsStrExt;
use std::{
    ffi::c_void,
    path::{Path, PathBuf},
    sync::{mpsc, Mutex},
    time::{Duration, Instant},
};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, HMODULE};
use windows::Win32::System::{
    Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W, TH32CS_SNAPMODULE,
        TH32CS_SNAPMODULE32,
    },
    LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW, GetProcAddress},
};
const LOAD_TIMEOUT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(4);
const STATUS_READY: u32 = 2;
const STATUS_FAILED: u32 = 3;
const STATUS_STOPPED: u32 = 4;
static PENDING: Mutex<Vec<u32>> = Mutex::new(Vec::new());
#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn DuplicateHandle(
        source: *mut c_void,
        handle: *mut c_void,
        target: *mut c_void,
        output: *mut *mut c_void,
        access: u32,
        inherit: i32,
        options: u32,
    ) -> i32;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn VirtualAllocEx(
        process: *mut c_void,
        address: *mut c_void,
        size: usize,
        kind: u32,
        protect: u32,
    ) -> *mut c_void;
    fn VirtualFreeEx(process: *mut c_void, address: *mut c_void, size: usize, kind: u32) -> i32;
    fn WriteProcessMemory(
        process: *mut c_void,
        address: *mut c_void,
        source: *const c_void,
        size: usize,
        written: *mut usize,
    ) -> i32;
    fn ReadProcessMemory(
        process: *mut c_void,
        address: *const c_void,
        target: *mut c_void,
        size: usize,
        read: *mut usize,
    ) -> i32;
    fn CreateRemoteThread(
        process: *mut c_void,
        attributes: *const c_void,
        stack: usize,
        entry: *const c_void,
        parameter: *mut c_void,
        flags: u32,
        id: *mut u32,
    ) -> *mut c_void;
    fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
}
struct OwnedHandle(usize);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0 as _);
        }
    }
}
struct RemotePath {
    process: usize,
    address: usize,
}
impl Drop for RemotePath {
    fn drop(&mut self) {
        unsafe {
            VirtualFreeEx(self.process as _, self.address as _, 0, 0x8000);
        }
    }
}
struct Pending(u32);
impl Drop for Pending {
    fn drop(&mut self) {
        PENDING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|&p| p != self.0);
    }
}
fn error(context: &str) -> String {
    format!("{context}: {}", std::io::Error::last_os_error())
}
fn wide_string(value: &[u16]) -> String {
    String::from_utf16_lossy(&value[..value.iter().position(|&c| c == 0).unwrap_or(value.len())])
}

pub(crate) fn modules(pid: u32) -> Result<Vec<(String, PathBuf, usize, usize)>, String> {
    const ERROR_BAD_LENGTH: u32 = 24;
    const ERROR_PARTIAL_COPY: u32 = 299;
    unsafe {
        let snapshot = {
            let mut last_err = None;
            let mut handle = None;
            for _ in 0..50 {
                match CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) {
                    Ok(h) => {
                        handle = Some(h);
                        break;
                    }
                    Err(e) => {
                        let code = (e.code().0 as u32) & 0xFFFF;
                        if matches!(code, ERROR_BAD_LENGTH | ERROR_PARTIAL_COPY) {
                            last_err = Some(e);
                            std::thread::sleep(Duration::from_millis(20));
                            continue;
                        }
                        return Err(e.to_string());
                    }
                }
            }
            match handle {
                Some(h) => h,
                None => return Err(last_err.map(|e| e.to_string()).unwrap_or_default()),
            }
        };
        let _owned = OwnedHandle(snapshot.0 as usize);
        let mut entry = MODULEENTRY32W {
            dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
            ..Default::default()
        };
        Module32FirstW(snapshot, &mut entry).map_err(|e| e.to_string())?;
        let mut result = Vec::new();
        loop {
            result.push((
                wide_string(&entry.szModule),
                PathBuf::from(wide_string(&entry.szExePath)),
                entry.modBaseAddr as usize,
                entry.modBaseSize as usize,
            ));
            if let Err(e) = Module32NextW(snapshot, &mut entry) {
                if (e.code().0 as u32 & 0xffff) != 18 {
                    return Err(e.to_string());
                }
                break;
            }
        }
        Ok(result)
    }
}

fn normalize_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(plain) = raw.strip_prefix(r"\\?\") {
        plain.to_owned()
    } else {
        raw.into_owned()
    };
    stripped.replace('/', "\\").to_ascii_lowercase()
}

fn same_path(left: &Path, right: &Path) -> bool {
    normalize_path(left) == normalize_path(right)
        || matches!(
            (left.canonicalize(), right.canonicalize()),
            (Ok(left), Ok(right)) if left == right
        )
}

/// The resolved function may be forwarded to KernelBase; relocate using its actual owner.
pub(crate) unsafe fn remote_function(
    pid: u32,
    library: &str,
    function: &str,
) -> Result<usize, String> {
    let wide: Vec<u16> = library.encode_utf16().chain(Some(0)).collect();
    let name = std::ffi::CString::new(function).map_err(|e| e.to_string())?;
    let kernel = GetModuleHandleW(PCWSTR(wide.as_ptr())).map_err(|e| e.to_string())?;
    let address = GetProcAddress(kernel, windows::core::PCSTR(name.as_ptr().cast()))
        .ok_or_else(|| format!("missing export {library}!{function}"))? as usize;
    let mut owner = HMODULE::default();
    GetModuleHandleExW(4 | 2, PCWSTR(address as *const u16), &mut owner)
        .map_err(|e| e.to_string())?;
    let mut path = [0u16; 32768];
    let length = GetModuleFileNameW(Some(owner), &mut path) as usize;
    if length == 0 || length >= path.len() {
        return Err(format!(
            "GetModuleFileNameW owner path failed (len={length})"
        ));
    }
    let owner_path = PathBuf::from(String::from_utf16_lossy(&path[..length]));
    let name = owner_path
        .file_name()
        .ok_or("missing owner name")?
        .to_string_lossy();
    let offset = address
        .checked_sub(owner.0 as usize)
        .ok_or("invalid export owner")?;
    let module = modules(pid)?
        .into_iter()
        .find(|m| m.0.eq_ignore_ascii_case(&name))
        .ok_or("loader function owner is not mapped in target")?;
    if offset >= module.3 || !same_path(&module.1, &owner_path) {
        return Err(format!(
            "target system library does not match loader library: target={} loader={}",
            module.1.display(),
            owner_path.display()
        ));
    }
    module
        .2
        .checked_add(offset)
        .ok_or("remote function overflow".into())
}

pub unsafe fn load_library(handle: HANDLE, pid: u32, path: &Path) -> Result<usize, String> {
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    let file = path
        .file_name()
        .ok_or("missing DLL name")?
        .to_string_lossy();
    {
        let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        if pending.contains(&pid) {
            return Err("previous load is still pending; do not retry until it finishes".into());
        }
        if let Some(module) = modules(pid)?
            .into_iter()
            .find(|m| m.0.eq_ignore_ascii_case(&file))
        {
            if !same_path(&module.1, &path) {
                return Err(format!(
                    "a different yandere DLL is already loaded; restart CS2 (loaded={} wanted={})",
                    module.1.display(),
                    path.display()
                ));
            }
            return Ok(module.2);
        }
        pending.push(pid);
    }
    let pending = Pending(pid);
    let entry = remote_function(pid, "kernel32.dll", "LoadLibraryW")?;
    let mut duplicate = std::ptr::null_mut();
    if DuplicateHandle(
        GetCurrentProcess(),
        handle.0,
        GetCurrentProcess(),
        &mut duplicate,
        0,
        0,
        2,
    ) == 0
    {
        return Err(error("DuplicateHandle"));
    }
    let process = OwnedHandle(duplicate as usize);
    let path_copy = path.clone();
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("yandere-load-monitor".into())
        .spawn(move || {
            let _pending = pending;
            let process = process;
            let result = (|| unsafe {
                let wide: Vec<u16> = path_copy.as_os_str().encode_wide().chain(Some(0)).collect();
                let bytes = wide.len() * 2;
                let address =
                    VirtualAllocEx(process.0 as _, std::ptr::null_mut(), bytes, 0x3000, 4);
                if address.is_null() {
                    return Err(error("VirtualAllocEx DLL path"));
                }
                let allocation = RemotePath {
                    process: process.0,
                    address: address as usize,
                };
                let mut written = 0;
                if WriteProcessMemory(
                    process.0 as _,
                    address,
                    wide.as_ptr().cast(),
                    bytes,
                    &mut written,
                ) == 0
                    || written != bytes
                {
                    return Err(error("write DLL path"));
                }
                let thread = CreateRemoteThread(
                    process.0 as _,
                    std::ptr::null(),
                    0,
                    entry as _,
                    address,
                    0,
                    std::ptr::null_mut(),
                );
                if thread.is_null() {
                    return Err(error("start OS loader"));
                }
                let thread = OwnedHandle(thread as usize);
                // Only the monitor waits for lifetime completion. The UI has a finite timeout.
                // The path allocation remains owned until this thread has stopped reading it.
                loop {
                    let wait = WaitForSingleObject(thread.0 as _, 100);
                    if wait == 0 {
                        break;
                    }
                    if wait != 258 {
                        // Do not release live remote data after an unexpected wait failure.
                        std::mem::forget(allocation);
                        return Err(error("OS loader wait"));
                    }
                }
                drop(allocation);
                modules(pid)?
                    .into_iter()
                    .find(|m| same_path(&m.1, &path_copy))
                    .map(|m| m.2)
                    .ok_or("OS loader did not load yandere.dll".into())
            })();
            let _ = sender.send(result);
        })
        .map_err(|e| e.to_string())?;
    receiver.recv_timeout(LOAD_TIMEOUT).map_err(|_| {
        "OS loading did not complete within 15 seconds; initialization is not confirmed".to_string()
    })?
}

pub unsafe fn wait_ready(
    handle: HANDLE,
    status_address: usize,
    timeout_ms: u32,
) -> Result<(), String> {
    let started = Instant::now();
    loop {
        let mut status = 0u32;
        let mut copied = 0;
        if ReadProcessMemory(
            handle.0,
            status_address as _,
            (&mut status as *mut u32).cast(),
            4,
            &mut copied,
        ) == 0
            || copied != 4
        {
            return Err(error("read initialization status"));
        }
        match status {
            STATUS_READY => return Ok(()),
            STATUS_FAILED => return Err("yandere initialization failed; see yandere log".into()),
            STATUS_STOPPED => return Err("yandere is stopped; restart CS2 to reload".into()),
            0 | 1 => {}
            _ => return Err("unknown initialization status".into()),
        }
        if started.elapsed().as_millis() >= timeout_ms as u128 {
            return Err("initialization timed out; readiness was not confirmed".into());
        }
        std::thread::sleep(POLL);
    }
}
