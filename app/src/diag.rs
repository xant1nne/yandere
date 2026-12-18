// Минимальный файловый лог: Desktop, затем %LOCALAPPDATA%\yandere и TEMP.
use parking_lot::Mutex;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static LOG: Mutex<Option<File>> = Mutex::new(None);
static LOG_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
static DLL_BASE: AtomicUsize = AtomicUsize::new(0);
static EXCEPTION_LOGGING: AtomicBool = AtomicBool::new(false);
const VEH_NOT_INSTALLED: usize = 0;
const VEH_REGISTERED: usize = 1;
const VEH_FAILED: usize = 2;
static VEH_STATE: AtomicUsize = AtomicUsize::new(VEH_NOT_INSTALLED);

pub fn set_base(base: usize) {
    DLL_BASE.store(base, Ordering::Relaxed);
}

#[link(name = "kernel32")]
extern "system" {
    fn AddVectoredExceptionHandler(
        first: u32,
        handler: unsafe extern "system" fn(*mut c_void) -> i32,
    ) -> *mut c_void;
    fn GetModuleHandleA(name: *const std::ffi::c_char) -> *mut c_void;
    fn RtlCaptureStackBackTrace(
        frames_to_skip: u32,
        frames_to_capture: u32,
        back_trace: *mut *mut c_void,
        back_trace_hash: *mut u32,
    ) -> u16;
}

fn modules() -> Vec<(&'static str, usize)> {
    let names = [
        "client.dll\0",
        "engine2.dll\0",
        "scenesystem.dll\0",
        "materialsystem2.dll\0",
        "filesystem.dll\0",
        "panorama.dll\0",
        "inputsystem.dll\0",
        "soundsystem.dll\0",
        "vphysics2.dll\0",
        "tier0.dll\0",
        "vstdlib.dll\0",
        "d3d11.dll\0",
        "dxgi.dll\0",
        "d3dcompiler_47.dll\0",
        "rendersystemdx11.dll\0",
        "SDL3.dll\0",
        "gameoverlayrenderer64.dll\0",
        "DiscordHook64.dll\0",
        "RTSSHooks64.dll\0",
        "user32.dll\0",
        "kernel32.dll\0",
        "kernelbase.dll\0",
        "ntdll.dll\0",
    ];
    let mut list = vec![("yandere.dll", DLL_BASE.load(Ordering::Relaxed))];
    list.extend(names.iter().map(|name| {
        let base = unsafe { GetModuleHandleA(name.as_ptr() as *const std::ffi::c_char) };
        (name.trim_end_matches('\0'), base as usize)
    }));
    list
}

fn module_bases() -> String {
    modules()
        .iter()
        .map(|(name, base)| format!("{name}=0x{base:X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn symbol_for(address: usize) -> String {
    let mut best: Option<(&'static str, usize)> = None;
    for (name, base) in modules() {
        if base != 0 && address >= base {
            let delta = address - base;
            if delta < 0x1000_0000 && best.map_or(true, |(_, old)| delta < old) {
                best = Some((name, delta));
            }
        }
    }
    best.map_or_else(
        || format!("0x{address:X}"),
        |(name, delta)| format!("{name}+0x{delta:X}"),
    )
}

fn stack_trace() -> String {
    let mut frames = [std::ptr::null_mut(); 24];
    let mut hash = 0u32;
    // В VEH skip=1 иногда возвращает 0 кадров (нет unwind-информации у
    // manual-map обратных вызовов), поэтому захватываем и нулевой кадр.
    let count =
        unsafe { RtlCaptureStackBackTrace(0, frames.len() as u32, frames.as_mut_ptr(), &mut hash) };
    frames[..count as usize]
        .iter()
        .map(|frame| symbol_for(*frame as usize))
        .collect::<Vec<_>>()
        .join(" -> ")
}

/// CONTEXT AMD64: Rsp по смещению 152, Rip по смещению 248. Когда stackwalk
/// молчит, сырые слова вершины стека всё равно показывают владельца кадра.
fn raw_stack_trace(context: *mut c_void) -> String {
    if context.is_null() {
        return String::new();
    }
    let Some(rsp_address) = (context as usize).checked_add(152) else {
        return String::new();
    };
    let Some(rsp) = (unsafe { yandere_core::memory::read::<usize>(rsp_address) }) else {
        return String::new();
    };
    let mut words = Vec::with_capacity(12);
    unsafe {
        for i in 0..12usize {
            let Some(slot) = rsp.checked_add(i * 8) else {
                break;
            };
            let Some(address) = yandere_core::memory::read::<usize>(slot) else {
                break;
            };
            if address != 0 {
                words.push(format!("+0x{:X}:{}", i * 8, symbol_for(address)));
            }
        }
    }
    format!("rsp=0x{rsp:X} {}", words.join(" | "))
}

#[repr(C)]
struct ExceptionRecord {
    code: u32,
    flags: u32,
    next: *mut ExceptionRecord,
    address: *mut c_void,
    number_parameters: u32,
    _padding: u32,
    information: [usize; 15],
}

#[cfg(test)]
mod stack_tests {
    use super::*;

    #[test]
    fn inaccessible_stack_is_not_dereferenced() {
        let mut context = [0u64; 32];
        context[152 / 8] = 1;
        let result = raw_stack_trace(context.as_mut_ptr().cast());
        assert!(result.starts_with("rsp=0x1 "));
        assert!(raw_stack_trace(std::ptr::null_mut()).is_empty());
    }
}

#[repr(C)]
struct ExceptionPointers {
    record: *mut ExceptionRecord,
    context: *mut c_void,
}

/// Векторный обработчик: пишет напрямую в файл, без LOG-мьютекса, чтобы не
/// zadeadlock'иться, если исключение случилось внутри самого `log`.
/// Best-effort limitation: форматирование/символизация/перечисление модулей
/// аллоцируют память до открытия файла, поэтому сбой под heap/loader lock или
/// одновременный сбой второго потока может зависнуть или потерять запись.
unsafe extern "system" fn on_exception(pointers: *mut c_void) -> i32 {
    if EXCEPTION_LOGGING
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return 0;
    }
    struct LoggingGuard;
    impl Drop for LoggingGuard {
        fn drop(&mut self) {
            EXCEPTION_LOGGING.store(false, Ordering::Release);
        }
    }
    let _logging = LoggingGuard;
    if !pointers.is_null() {
        let pointers = &*(pointers as *const ExceptionPointers);
        if !pointers.record.is_null() {
            let record = &*pointers.record;
            // MSVC задаёт имя потока через 0x406D1388, OutputDebugString — через 0x40010006/0x4001000A.
            if matches!(record.code, 0x406D1388 | 0x40010006 | 0x4001000A) {
                return 0;
            }
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let base = DLL_BASE.load(Ordering::Relaxed);
            let address = record.address as usize;
            // В EXCEPTION_RECORD.address лежит адрес доступа, а не инструкции.
            // RIP в CONTEXT_AMDX64 находится по смещению 248.
            let rip = if pointers.context.is_null() {
                0
            } else {
                (pointers.context as *const u8)
                    .add(248)
                    .cast::<u64>()
                    .read_unaligned() as usize
            };
            let register = |offset: usize| {
                if pointers.context.is_null() {
                    0
                } else {
                    (pointers.context as *const u8)
                        .add(offset)
                        .cast::<u64>()
                        .read_unaligned() as usize
                }
            };
            let line = format!(
                "[{secs}] EXCEPTION code=0x{:X} address=0x{:X} rip=0x{:X} rip_sym={} dll_base=0x{:X} flags=0x{:X} info0=0x{:X} info1=0x{:X} rbx=0x{:X} rcx=0x{:X} rdx=0x{:X} stack: {} raw_stack: {} modules: {}\r\n",
                record.code,
                address,
                rip,
                symbol_for(rip),
                base,
                record.flags,
                record.information.first().copied().unwrap_or(0),
                record.information.get(1).copied().unwrap_or(0),
                register(0x90),
                register(0x80),
                register(0x88),
                stack_trace(),
                raw_stack_trace(pointers.context),
                module_bases()
            );
            if let Some(mut file) = open_crash_log() {
                let _ = file.write_all(line.as_bytes());
                let _ = file.flush();
            }
        }
    }
    0 // EXCEPTION_CONTINUE_SEARCH — крэш остаётся настоящим, но адрес залогирован
}

pub fn install_exception_logger() {
    static INSTALLED: AtomicBool = AtomicBool::new(false);
    if !INSTALLED.swap(true, Ordering::AcqRel) {
        let handle = unsafe { AddVectoredExceptionHandler(1, on_exception) };
        VEH_STATE.store(
            if handle.is_null() {
                VEH_FAILED
            } else {
                VEH_REGISTERED
            },
            Ordering::Release,
        );
    }
}

/// Ordered preferred locations; never a relative path that depends on the
/// game's working directory (which may be read-only under a custom Steam setup).
fn log_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let profile = PathBuf::from(profile);
        // Desktop может быть перенаправлен в OneDrive.
        let onedrive = profile.join("OneDrive").join("Desktop");
        if onedrive.is_dir() {
            paths.push(onedrive.join("yandere_log.txt"));
        }
        paths.push(profile.join("Desktop").join("yandere_log.txt"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        paths.push(PathBuf::from(local).join("yandere").join("yandere_log.txt"));
    }
    paths.push(std::env::temp_dir().join("yandere_log.txt"));
    paths
}

fn log_path() -> PathBuf {
    if let Some(path) = LOG_PATH.get() {
        return path.clone();
    }
    log_candidates()
        .into_iter()
        .next()
        .unwrap_or_else(|| std::env::temp_dir().join("yandere_log.txt"))
}

fn open_log() -> (Option<File>, Option<PathBuf>) {
    for path in log_candidates() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) {
            return (Some(file), Some(path));
        }
    }
    (None, None)
}

/// Best-effort crash path: try the opened log first, then every candidate so a
/// VEH before `diag::init` (or after all initial opens failed) still reaches a
/// writable fallback instead of the unwritable first Desktop path.
fn open_crash_log() -> Option<File> {
    if let Some(path) = LOG_PATH.get() {
        if let Ok(file) = OpenOptions::new().create(true).append(true).open(path) {
            return Some(file);
        }
    }
    log_candidates().into_iter().find_map(|path| {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok()
    })
}

pub fn init() {
    let mut guard = LOG.lock();
    if guard.is_some() {
        return;
    }
    let (file, path) = open_log();
    if let Some(path) = &path {
        let _ = LOG_PATH.set(path.clone());
    }
    *guard = file;
    drop(guard);
    let veh = match VEH_STATE.load(Ordering::Acquire) {
        VEH_REGISTERED => "registered",
        VEH_FAILED => "failed",
        _ => "pending",
    };
    log(&format!(
        "=== yandere started === log={} veh={veh}",
        log_path().display()
    ));
}

pub fn log(message: &str) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("[{secs}] {message}\r\n");
    if let Some(file) = LOG.lock().as_mut() {
        let _ = file.write_all(line.as_bytes());
        let _ = file.flush();
    }
}
