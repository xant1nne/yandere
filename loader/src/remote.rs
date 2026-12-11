// Config: x64 calls, 15s completion limit, 4ms polling. No game offsets.
use std::{
    ffi::c_void,
    sync::{mpsc, Arc},
    time::Duration,
};
use windows::Win32::Foundation::HANDLE;
const CALL_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_MS: u32 = 4;
const MEM_COMMIT_RESERVE: u32 = 0x3000;
const MEM_RELEASE: u32 = 0x8000;
pub const READ_WRITE: u32 = 4;
pub const EXECUTE_READ: u32 = 0x20;

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn CreateMutexW(attributes: *const c_void, owner: i32, name: *const u16) -> *mut c_void;
    fn GetLastError() -> u32;
    fn GetProcessMitigationPolicy(
        process: *mut c_void,
        policy: i32,
        data: *mut c_void,
        size: usize,
    ) -> i32;
    fn DuplicateHandle(
        a: *mut c_void,
        b: *mut c_void,
        c: *mut c_void,
        d: *mut *mut c_void,
        e: u32,
        f: i32,
        g: u32,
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
    fn VirtualProtectEx(
        process: *mut c_void,
        address: *mut c_void,
        size: usize,
        protect: u32,
        old: *mut u32,
    ) -> i32;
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
    fn FlushInstructionCache(process: *mut c_void, address: *const c_void, size: usize) -> i32;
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
    fn GetExitCodeThread(handle: *mut c_void, code: *mut u32) -> i32;
}
fn error(context: &str) -> String {
    format!("{context}: {}", std::io::Error::last_os_error())
}
pub struct Process(usize);
impl Drop for Process {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0 as _);
        }
    }
}
impl Process {
    pub fn signature_policy(&self) -> Result<u32, String> {
        let mut flags = 0u32;
        if unsafe { GetProcessMitigationPolicy(self.0 as _, 8, (&mut flags as *mut u32).cast(), 4) }
            == 0
        {
            return Err(error("query target signature policy"));
        }
        Ok(flags)
    }
    pub fn reserve_load(self: &Arc<Self>, name: &str) -> Result<LoadLock, String> {
        let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        let already_exists = unsafe { GetLastError() } == 183;
        if mutex.is_null() {
            return Err(error("create mapping guard"));
        }
        if already_exists {
            unsafe {
                CloseHandle(mutex);
            }
            return Err("yandere is already mapped or a prior attempt is pending; restart target before retry".into());
        }
        let mut target = std::ptr::null_mut();
        let success = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                mutex,
                self.0 as _,
                &mut target,
                0,
                0,
                2,
            )
        };
        let failure = if success == 0 {
            Some(error("hold mapping guard in target"))
        } else {
            None
        };
        unsafe {
            CloseHandle(mutex);
        }
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(LoadLock {
            process: self.clone(),
            handle: target as usize,
            published: false,
        })
    }
    pub unsafe fn duplicate(handle: HANDLE) -> Result<Arc<Self>, String> {
        let mut copy = std::ptr::null_mut();
        if DuplicateHandle(
            GetCurrentProcess(),
            handle.0,
            GetCurrentProcess(),
            &mut copy,
            0,
            0,
            2,
        ) == 0
        {
            return Err(error("DuplicateHandle"));
        }
        Ok(Arc::new(Self(copy as usize)))
    }
    pub fn allocate(self: &Arc<Self>, size: usize) -> Result<Allocation, String> {
        let address = unsafe {
            VirtualAllocEx(
                self.0 as _,
                std::ptr::null_mut(),
                size,
                MEM_COMMIT_RESERVE,
                READ_WRITE,
            )
        } as usize;
        if address == 0 {
            return Err(error("allocate remote memory"));
        }
        Ok(Allocation {
            process: self.clone(),
            address,
            size,
        })
    }
    pub fn write(&self, address: usize, bytes: &[u8]) -> Result<(), String> {
        let mut written = 0;
        if unsafe {
            WriteProcessMemory(
                self.0 as _,
                address as _,
                bytes.as_ptr().cast(),
                bytes.len(),
                &mut written,
            )
        } == 0
            || written != bytes.len()
        {
            return Err(error("write remote memory"));
        }
        Ok(())
    }
    pub fn read_u64(&self, address: usize) -> Result<u64, String> {
        let mut value = 0u64;
        let mut copied = 0;
        if unsafe {
            ReadProcessMemory(
                self.0 as _,
                address as _,
                (&mut value as *mut u64).cast(),
                8,
                &mut copied,
            )
        } == 0
            || copied != 8
        {
            return Err(error("read remote result"));
        }
        Ok(value)
    }
    pub fn read_u32(&self, address: usize) -> Result<u32, String> {
        let mut value = 0u32;
        let mut copied = 0;
        if unsafe {
            ReadProcessMemory(
                self.0 as _,
                address as _,
                (&mut value as *mut u32).cast(),
                4,
                &mut copied,
            )
        } == 0
            || copied != 4
        {
            return Err(error("read initialization status"));
        }
        Ok(value)
    }
    pub fn protect(&self, address: usize, size: usize, protection: u32) -> Result<(), String> {
        let mut old = 0;
        if unsafe { VirtualProtectEx(self.0 as _, address as _, size, protection, &mut old) } == 0 {
            return Err(error("protect remote memory"));
        }
        Ok(())
    }
    pub fn flush(&self, address: usize, size: usize) -> Result<(), String> {
        if unsafe { FlushInstructionCache(self.0 as _, address as _, size) } == 0 {
            return Err(error("flush instruction cache"));
        }
        Ok(())
    }
    pub fn start(&self, address: usize, parameter: usize) -> Result<Thread, String> {
        let thread = unsafe {
            CreateRemoteThread(
                self.0 as _,
                std::ptr::null(),
                0,
                address as _,
                parameter as _,
                0,
                std::ptr::null_mut(),
            )
        } as usize;
        if thread == 0 {
            return Err(error("create initialization thread"));
        }
        Ok(Thread(thread))
    }
    pub fn call(self: &Arc<Self>, function: usize, arguments: [usize; 3]) -> Result<u64, String> {
        self.call_with(function, arguments, Vec::new())
    }
    pub fn call_with(
        self: &Arc<Self>,
        function: usize,
        arguments: [usize; 3],
        keep: Vec<Allocation>,
    ) -> Result<u64, String> {
        self.invoke(function, arguments, keep, None)
            .map(|value| value.0)
    }
    pub fn call_with_error(
        self: &Arc<Self>,
        function: usize,
        arguments: [usize; 3],
        keep: Vec<Allocation>,
        get_last_error: usize,
    ) -> Result<(u64, u32), String> {
        self.invoke(function, arguments, keep, Some(get_last_error))
    }
    fn invoke(
        self: &Arc<Self>,
        function: usize,
        arguments: [usize; 3],
        keep: Vec<Allocation>,
        get_last_error: Option<usize>,
    ) -> Result<(u64, u32), String> {
        let result = self.allocate(16)?;
        let mut bytes = vec![0x48, 0x83, 0xec, 0x28];
        emit_call(&mut bytes, function, arguments);
        bytes.extend_from_slice(&[0x48, 0xba]);
        bytes.extend_from_slice(&(result.address as u64).to_le_bytes());
        bytes.extend_from_slice(&[0x48, 0x89, 0x02]);
        if let Some(get_last_error) = get_last_error {
            // Capture the target thread's error immediately after saving the return value.
            bytes.extend_from_slice(&[0x48, 0xb8]);
            bytes.extend_from_slice(&(get_last_error as u64).to_le_bytes());
            bytes.extend_from_slice(&[0xff, 0xd0, 0x48, 0xba]);
            bytes.extend_from_slice(&((result.address + 8) as u64).to_le_bytes());
            bytes.extend_from_slice(&[0x89, 0x02]);
        }
        bytes.extend_from_slice(&[0x31, 0xc0, 0x48, 0x83, 0xc4, 0x28, 0xc3]);
        let code = self.allocate(bytes.len())?;
        self.write(code.address, &bytes)?;
        self.protect(code.address, code.size, EXECUTE_READ)?;
        self.flush(code.address, code.size)?;
        let thread = self.start(code.address, 0)?;
        let process = self.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        // Transfer buffers before spawning: if spawning fails, retain live code.
        let resources = Arc::new(std::sync::Mutex::new(Some((thread, code, result, keep))));
        let worker = resources.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("yandere-map-call".into())
            .spawn(move || {
                let (thread, code, result, keep) = worker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                    .unwrap();
                loop {
                    match thread.wait(POLL_MS) {
                        Ok(false) => continue,
                        Ok(true) => break,
                        Err(e) => {
                            // On wait failure the instruction pointer is unknown.
                            std::mem::forget(code);
                            std::mem::forget(result);
                            std::mem::forget(keep);
                            let _ = sender.send(Err(e));
                            return;
                        }
                    }
                }
                let value = thread.exit_code().and_then(|exit| {
                    if exit == 0 {
                        Ok((
                            process.read_u64(result.address)?,
                            process.read_u32(result.address + 8)?,
                        ))
                    } else {
                        Err(format!("remote call failed: 0x{exit:08X}"))
                    }
                });
                let _ = sender.send(value);
            })
        {
            if let Some((_thread, code, result, keep)) =
                resources.lock().unwrap_or_else(|e| e.into_inner()).take()
            {
                std::mem::forget(code);
                std::mem::forget(result);
                std::mem::forget(keep);
            }
            return Err(format!(
                "start call monitor: {e}; restart target before retry"
            ));
        }
        receiver.recv_timeout(CALL_TIMEOUT).map_err(|_| "remote call timed out; buffers remain owned by monitor; restart target before retry".to_string())?
    }
}

#[cfg(test)]
mod call_error_tests {
    use super::*;
    #[test]
    fn matching_rust_runtime_loads_with_explicit_dependency_search() {
        unsafe {
            use std::os::windows::ffi::OsStrExt;
            let process = Process::duplicate(HANDLE(GetCurrentProcess())).unwrap();
            let loader = crate::loadlib::remote_function(
                std::process::id(),
                "kernel32.dll",
                "LoadLibraryExW",
            )
            .unwrap();
            let last_error =
                crate::loadlib::remote_function(std::process::id(), "kernel32.dll", "GetLastError")
                    .unwrap();
            let path = std::path::Path::new(env!("YANDERE_STD_PATH"))
                .canonicalize()
                .unwrap();
            let wide: Vec<u8> = path
                .as_os_str()
                .encode_wide()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect();
            let buffer = process.allocate(wide.len()).unwrap();
            process.write(buffer.address, &wide).unwrap();
            let (value, error) = process
                .call_with_error(loader, [buffer.address, 0, 0x900], vec![buffer], last_error)
                .unwrap();
            assert_ne!(value, 0, "runtime failed with Win32={error}");
            let free =
                crate::loadlib::remote_function(std::process::id(), "kernel32.dll", "FreeLibrary")
                    .unwrap();
            assert_ne!(process.call(free, [value as usize, 0, 0]).unwrap(), 0);
        }
    }
    #[test]
    fn returns_full_pointer_and_captures_the_same_threads_last_error() {
        unsafe {
            let process = Process::duplicate(HANDLE(GetCurrentProcess())).unwrap();
            let loader = crate::loadlib::remote_function(
                std::process::id(),
                "kernel32.dll",
                "LoadLibraryExW",
            )
            .unwrap();
            let last_error =
                crate::loadlib::remote_function(std::process::id(), "kernel32.dll", "GetLastError")
                    .unwrap();
            let wide = |name: &str| {
                name.encode_utf16()
                    .chain(Some(0))
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>()
            };
            let missing = wide(&format!(
                "__yandere_missing_runtime_{}.dll",
                std::process::id()
            ));
            let buffer = process.allocate(missing.len()).unwrap();
            process.write(buffer.address, &missing).unwrap();
            let (value, error) = process
                .call_with_error(loader, [buffer.address, 0, 0x800], vec![buffer], last_error)
                .unwrap();
            assert_eq!(value, 0);
            assert_eq!(error, 126);
            let known = wide("kernel32.dll");
            let buffer = process.allocate(known.len()).unwrap();
            process.write(buffer.address, &known).unwrap();
            let (value, _) = process
                .call_with_error(loader, [buffer.address, 0, 0x800], vec![buffer], last_error)
                .unwrap();
            assert!(value > u32::MAX as u64);
            let free =
                crate::loadlib::remote_function(std::process::id(), "kernel32.dll", "FreeLibrary")
                    .unwrap();
            assert_ne!(process.call(free, [value as usize, 0, 0]).unwrap(), 0);
        }
    }
}
pub struct Allocation {
    pub process: Arc<Process>,
    pub address: usize,
    pub size: usize,
}
impl Drop for Allocation {
    fn drop(&mut self) {
        unsafe {
            VirtualFreeEx(self.process.0 as _, self.address as _, 0, MEM_RELEASE);
        }
    }
}
pub struct LoadLock {
    process: Arc<Process>,
    handle: usize,
    pub published: bool,
}
impl Drop for LoadLock {
    fn drop(&mut self) {
        if !self.published {
            unsafe {
                let mut local = std::ptr::null_mut();
                if DuplicateHandle(
                    self.process.0 as _,
                    self.handle as _,
                    GetCurrentProcess(),
                    &mut local,
                    0,
                    0,
                    3,
                ) != 0
                {
                    CloseHandle(local);
                }
            }
        }
    }
}
pub struct Thread(usize);
impl Drop for Thread {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0 as _);
        }
    }
}
impl Thread {
    pub fn wait(&self, ms: u32) -> Result<bool, String> {
        match unsafe { WaitForSingleObject(self.0 as _, ms) } {
            0 => Ok(true),
            258 => Ok(false),
            _ => Err(error("wait remote thread")),
        }
    }
    pub fn exit_code(&self) -> Result<u32, String> {
        let mut code = 0;
        if unsafe { GetExitCodeThread(self.0 as _, &mut code) } == 0 {
            return Err(error("thread exit code"));
        }
        Ok(code)
    }
}
pub fn emit_call(bytes: &mut Vec<u8>, function: usize, arguments: [usize; 3]) {
    for (opcode, value) in [
        ([0x48, 0xb9], arguments[0]),
        ([0x48, 0xba], arguments[1]),
        ([0x49, 0xb8], arguments[2]),
        ([0x48, 0xb8], function),
    ] {
        bytes.extend_from_slice(&opcode);
        bytes.extend_from_slice(&(value as u64).to_le_bytes());
    }
    bytes.extend_from_slice(&[0xff, 0xd0]);
}
