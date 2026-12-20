// Config block: WINDOW_W/H, TICK_SLEEP_MS, STEAM_PATH, CLIENT_WAIT_MS, palette.
// Frameless borderless GUI loader in the yandere menu style: Win32 popup window
// (no OS frame), own D3D11 swapchain, drawn with the same DrawList as the game
// menu. LOAD uses manual map and waits for explicit initialization readiness.
#![windows_subsystem = "windows"]

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use yandere_loader::{find_process, manualmap};
use yandere_render::dx11::Dx11;
use yandere_render::DrawList;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDeviceAndSwapChain, D3D11_CREATE_DEVICE_FLAG, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_MODE_DESC, DXGI_RATIONAL,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGISwapChain, DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_EFFECT_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, ScreenToClient};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetSystemMetrics, MessageBoxW, PeekMessageW, RegisterClassExW, SetProcessDPIAware, ShowWindow,
    TranslateMessage, HTCAPTION, HTCLIENT, MB_ICONERROR, MB_OK, MSG, PM_REMOVE, SW_SHOW,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_NCHITTEST, WM_QUIT, WM_SIZE, WNDCLASSEXW, WS_POPUP,
};

const WINDOW_W: i32 = 520;
const WINDOW_H: i32 = 410;
const TICK_SLEEP_MS: u64 = 4;
const CLIENT_WAIT_MS: u32 = 120_000;
const STEAM_FALLBACK_PATHS: &[&str] = &[
    r"C:\Program Files (x86)\Steam\steam.exe",
    r"C:\Program Files\Steam\steam.exe",
    r"D:\Steam\steam.exe",
    r"E:\Steam\steam.exe",
];

fn discover_steam_exe() -> std::path::PathBuf {
    if let Ok(env_path) = std::env::var("YANDERE_STEAM_PATH") {
        let path = std::path::PathBuf::from(env_path);
        if path.is_file() {
            return path;
        }
    }
    if let Some(path) = query_steam_exe_from_registry() {
        return path;
    }
    for candidate in STEAM_FALLBACK_PATHS {
        let path = std::path::PathBuf::from(candidate);
        if path.is_file() {
            return path;
        }
    }
    std::path::PathBuf::from(STEAM_FALLBACK_PATHS[0])
}

fn query_steam_exe_from_registry() -> Option<std::path::PathBuf> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = std::process::Command::new("reg")
        .args(["query", r"HKCU\Software\Valve\Steam", "/v", "SteamExe"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        if let Some(idx) = line.find("REG_SZ") {
            let value = line[idx + "REG_SZ".len()..].trim().replace('/', "\\");
            let path = std::path::PathBuf::from(value);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}
const LAUNCH_INSECURE: bool = false;
const ERROR_LOG_NAME: &str = "yandere-loader.log";
const VK_ESCAPE: usize = 0x1B;

const BG: [u8; 4] = [0, 0, 0, 255];
const FRAME: [u8; 4] = [25, 25, 25, 255];
const TEXT: [u8; 4] = [236, 236, 236, 255];
const TEXT_DIM: [u8; 4] = [140, 140, 140, 255];
const TEXT_FAINT: [u8; 4] = [77, 77, 77, 255];
const ACCENT: [u8; 4] = [224, 104, 154, 255];
const BTN: [u8; 4] = [8, 8, 8, 255];
const ERR: [u8; 4] = [232, 116, 108, 255];
const BG_COLORREF: COLORREF = COLORREF((BG[2] as u32) << 16 | (BG[1] as u32) << 8 | BG[0] as u32);

const EMBEDDED_DLL: &[u8] = include_bytes!(env!("YANDERE_PAYLOAD_PATH"));
const STD_RUNTIME: &[u8] = include_bytes!(env!("YANDERE_STD_PATH"));
const STD_NAME: &str = env!("YANDERE_STD_NAME");
// Non-system dependencies of the embedded std DLL (e.g. the MSVC runtime),
// resolved by the target through `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR` because they
// sit in the same directory as the std DLL.
const EXTRA_DEPS: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/runtime_deps.rs"));

const MODULE_WAIT_MS: u32 = 30_000;
const SDL3_WAIT_MS: u32 = 10_000;

fn loader_log_path() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|dir| dir.join(ERROR_LOG_NAME)))
        .unwrap_or_else(|| std::env::temp_dir().join(ERROR_LOG_NAME))
}

fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// Append to the loader log next to the loader, falling back to TEMP.
/// Returns the path that was actually written.
fn append_error_log(line: &str) -> Option<std::path::PathBuf> {
    use std::io::Write;
    let write = |path: &std::path::Path| -> Option<std::path::PathBuf> {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut file| writeln!(file, "{line}"))
            .ok()
            .map(|()| path.to_path_buf())
    };
    let primary = loader_log_path();
    let fallback = std::env::temp_dir().join(ERROR_LOG_NAME);
    if primary == fallback {
        write(&primary)
    } else {
        write(&primary).or_else(|| write(&fallback))
    }
}

fn loader_trace(message: &str) {
    let _ = append_error_log(&format!("[{}] [trace] {message}", unix_secs()));
}

fn report_startup_failure(stage: &str, error: &str) {
    let log_line = match append_error_log(&format!(
        "[{}] startup failed at {stage}: {error}",
        unix_secs()
    )) {
        Some(path) => format!("Log: {}", path.display()),
        None => {
            let primary = loader_log_path();
            let fallback = std::env::temp_dir().join(ERROR_LOG_NAME);
            if primary == fallback {
                format!("Log could not be written (tried {})", primary.display())
            } else {
                format!(
                    "Log could not be written (tried {} and {})",
                    primary.display(),
                    fallback.display()
                )
            }
        }
    };
    let text = format!("YANDERE loader failed at {stage}:\n{error}\n\n{log_line}");
    let text_w: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let caption_w: Vec<u16> = "YANDERE".encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text_w.as_ptr()),
            PCWSTR(caption_w.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn prepare_runtime() -> Result<std::path::PathBuf, String> {
    let dir = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("yandere")
        .join("runtime")
        .join(STD_NAME.trim_end_matches(".dll"));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("create runtime directory {}: {e}", dir.display()))?;
    let mut runtime_files: Vec<(&str, &[u8])> = vec![(STD_NAME, STD_RUNTIME)];
    runtime_files.extend(EXTRA_DEPS.iter().copied());
    for (name, bytes) in runtime_files {
        // Original name for transitive dependency lookup, prefixed name for the
        // collision-proof LoadLibraryExW call made by the target.
        for file_name in [name.to_owned(), manualmap::bundled_name(name)] {
            let path = dir.join(&file_name);
            if std::fs::read(&path).ok().as_deref() != Some(bytes) {
                yandere_config::storage::atomic_write(&path, bytes).map_err(|e| {
                    format!("extract runtime file {name} to {}: {e}", path.display())
                })?;
            }
        }
    }
    dir.canonicalize()
        .map_err(|e| format!("canonicalize runtime directory {}: {e}", dir.display()))
}

static STATUS: OnceLock<Mutex<String>> = OnceLock::new();
static BUSY: AtomicBool = AtomicBool::new(false);
static DONE: AtomicBool = AtomicBool::new(false);
static FAILED: AtomicBool = AtomicBool::new(false);
static PROGRESS: AtomicI32 = AtomicI32::new(0);
static ELAPSED_MS: AtomicI32 = AtomicI32::new(0);
static CLICK: AtomicBool = AtomicBool::new(false);
static CLIENT_W: AtomicI32 = AtomicI32::new(WINDOW_W);
static CLIENT_H: AtomicI32 = AtomicI32::new(WINDOW_H);
static RESIZED: AtomicBool = AtomicBool::new(false);
static STARTED: OnceLock<Instant> = OnceLock::new();

fn status() -> &'static Mutex<String> {
    STATUS.get_or_init(|| Mutex::new("Ready to load".to_owned()))
}

fn set_status(text: &str) {
    if let Ok(mut guard) = status().lock() {
        *guard = text.to_owned();
    }
}

#[inline]
fn button_rect(width: f32, height: f32) -> (f32, f32, f32, f32) {
    let w = 152.0;
    let h = 40.0;
    (width - 29.0 - w, height - 25.0 - h, w, h)
}

unsafe fn create_swapchain(hwnd: HWND, width: u32, height: u32) -> Result<IDXGISwapChain, String> {
    let desc = DXGI_SWAP_CHAIN_DESC {
        BufferDesc: DXGI_MODE_DESC {
            Width: width,
            Height: height,
            RefreshRate: DXGI_RATIONAL {
                Numerator: 60,
                Denominator: 1,
            },
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            ScanlineOrdering: Default::default(),
            Scaling: Default::default(),
        },
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        OutputWindow: hwnd,
        Windowed: true.into(),
        SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
        Flags: 0,
    };
    let mut failures = Vec::new();
    for (name, driver) in [
        ("hardware", D3D_DRIVER_TYPE_HARDWARE),
        (
            "warp",
            windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP,
        ),
    ] {
        let mut swapchain = None;
        let mut device = None;
        let mut context = None;
        let mut feature = D3D_FEATURE_LEVEL_11_0;
        let result = D3D11CreateDeviceAndSwapChain(
            None::<&IDXGIAdapter>,
            driver,
            windows::Win32::Foundation::HMODULE::default(),
            D3D11_CREATE_DEVICE_FLAG(0),
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&desc),
            Some(&mut swapchain),
            Some(&mut device),
            Some(&mut feature),
            Some(&mut context),
        );
        match result {
            Ok(()) => {
                if let Some(swapchain) = swapchain {
                    return Ok(swapchain);
                }
                failures.push(format!("{name}: succeeded without returning a swapchain"));
            }
            Err(error) => failures.push(format!(
                "{name}: HRESULT=0x{:08X} ({error})",
                error.code().0 as u32
            )),
        }
    }
    Err(format!(
        "D3D11CreateDeviceAndSwapChain failed ({})",
        failures.join("; ")
    ))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            // Frameless window: everything drags except the LOAD button.
            let mut point = POINT {
                x: (lparam.0 & 0xFFFF) as u16 as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32,
            };
            let _ = ScreenToClient(hwnd, &mut point);
            let width = CLIENT_W.load(Ordering::Relaxed) as f32;
            let height = CLIENT_H.load(Ordering::Relaxed) as f32;
            let (bx, by, bw, bh) = button_rect(width, height);
            let inside_button = point.x as f32 >= bx
                && point.x as f32 <= bx + bw
                && point.y as f32 >= by
                && point.y as f32 <= by + bh;
            return LRESULT(if inside_button {
                HTCLIENT as isize
            } else {
                HTCAPTION as isize
            });
        }
        WM_LBUTTONDOWN => {
            CLICK.store(true, Ordering::Relaxed);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == VK_ESCAPE {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let width = (lparam.0 & 0xFFFF) as u16 as i32;
            let height = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
            if width > 0 && height > 0 {
                CLIENT_W.store(width, Ordering::Relaxed);
                CLIENT_H.store(height, Ordering::Relaxed);
                RESIZED.store(true, Ordering::Relaxed);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_DESTROY => {
            windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn create_window() -> Result<HWND, String> {
    let _ = SetProcessDPIAware();
    let instance = HINSTANCE(GetModuleHandleW(None).map_err(|_| "module handle")?.0);
    let class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: instance,
        hbrBackground: CreateSolidBrush(BG_COLORREF),
        lpszClassName: w!("YandereGuiLoader"),
        ..Default::default()
    };
    RegisterClassExW(&class);
    let screen_w = GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CXSCREEN);
    let screen_h = GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CYSCREEN);
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("YandereGuiLoader"),
        w!("YANDERE"),
        WINDOW_STYLE(WS_POPUP.0),
        (screen_w - WINDOW_W) / 2,
        (screen_h - WINDOW_H) / 2,
        WINDOW_W,
        WINDOW_H,
        None,
        None,
        Some(instance),
        None,
    )
    .map_err(|error| format!("CreateWindowExW: {error:?}"))?;
    let _ = ShowWindow(hwnd, SW_SHOW);
    let mut rect = Default::default();
    let _ = GetClientRect(hwnd, &mut rect);
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    if width > 0 && height > 0 {
        CLIENT_W.store(width, Ordering::Relaxed);
        CLIENT_H.store(height, Ordering::Relaxed);
    }
    Ok(hwnd)
}

fn start_injection() {
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    DONE.store(false, Ordering::Relaxed);
    FAILED.store(false, Ordering::Relaxed);
    PROGRESS.store(2, Ordering::Relaxed);
    set_status("Starting...");
    thread::spawn(|| {
        let result = run_injection();
        match result {
            Ok(()) => {
                PROGRESS.store(100, Ordering::Relaxed);
                DONE.store(true, Ordering::Relaxed);
                set_status("Injected. Good luck.");
            }
            Err(error) => {
                PROGRESS.store(0, Ordering::Relaxed);
                FAILED.store(true, Ordering::Relaxed);
                let report = format!(
                    "[{}] loader={}\n{error}",
                    unix_secs(),
                    std::env::current_exe()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default()
                );
                if let Some(path) = append_error_log(&report) {
                    let reason = error
                        .split(';')
                        .map(str::trim)
                        .find(|part| part.starts_with("Win32="))
                        .unwrap_or_else(|| error.split(';').next().unwrap_or(&error));
                    set_status(&format!("Failed: {}; see {}", reason, path.display()));
                } else {
                    set_status(&format!("Failed: {error}"));
                }
            }
        }
        BUSY.store(false, Ordering::SeqCst);
    });
}

fn run_injection() -> Result<(), String> {
    let runtime_dir = prepare_runtime()?;
    let selection = find_process::attach_or_launch(
        || find_process::find_existing("cs2.exe"),
        || {
            PROGRESS.store(10, Ordering::Relaxed);
            set_status("Launching CS2 through Steam...");
            let steam = discover_steam_exe();
            find_process::launch_cs2(&steam, LAUNCH_INSECURE)
        },
        || find_process::wait_for_process("cs2.exe", CLIENT_WAIT_MS),
    )?;
    let pid = selection.pid;
    PROGRESS.store(25, Ordering::Relaxed);
    set_status(&format!(
        "CS2 PID {pid} - {}",
        if selection.already_running {
            "attaching"
        } else {
            "started"
        }
    ));
    let process = find_process::open_process(pid)?;
    PROGRESS.store(35, Ordering::Relaxed);
    set_status("Waiting for client.dll...");
    find_process::wait_for_module(pid, &process, "client.dll", CLIENT_WAIT_MS)?;
    PROGRESS.store(48, Ordering::Relaxed);
    set_status("Waiting for rendersystemdx11.dll...");
    find_process::wait_for_module(pid, &process, "rendersystemdx11.dll", MODULE_WAIT_MS)?;
    PROGRESS.store(55, Ordering::Relaxed);
    set_status("Waiting for SDL3.dll...");
    match find_process::wait_for_module(pid, &process, "SDL3.dll", SDL3_WAIT_MS) {
        Ok(()) => {}
        Err(error) if error.contains("timed out waiting for SDL3.dll") => {
            let _ = append_error_log(&format!(
                "[{}] warning: {error}; continuing without optional SDL3 menu-cursor support",
                unix_secs()
            ));
        }
        Err(error) => return Err(error),
    }
    PROGRESS.store(62, Ordering::Relaxed);
    set_status("Mapping and initializing yandere.dll...");
    unsafe { manualmap::load(process.raw(), pid, EMBEDDED_DLL, &runtime_dir) }?;
    Ok(())
}

pub(crate) fn draw_frame(dl: &mut DrawList, width: f32, height: f32) {
    dl.begin(width, height);
    dl.rect(0.0, 0.0, width, height, BG);

    dl.outline_rounded(0.5, 0.5, width - 1.0, height - 1.0, 5.0, 1.0, FRAME);
    dl.draw_yandere_logo(28.0, 23.0, 44.0, 44.0);
    dl.text_brand(76.0, 27.0, "yandere", ACCENT, 2.25);
    dl.text(width - 75.0, 39.0, "CS2", TEXT_FAINT, 0.9);
    dl.line(1.0, 91.0, width - 1.0, 91.0, 1.0, FRAME);
    dl.rect(1.0, 92.0, width - 2.0, 37.0, BTN);
    dl.text(29.0, 104.0, "Loader", ACCENT, 1.0);
    let method = "manual map / x64";
    dl.text(
        width - 29.0 - dl.text_width(method, 0.85),
        105.0,
        method,
        TEXT_DIM,
        0.85,
    );
    dl.line(1.0, 129.0, width - 1.0, 129.0, 1.0, FRAME);

    let progress = PROGRESS.load(Ordering::Relaxed).clamp(0, 100);
    let failed = FAILED.load(Ordering::Relaxed);
    let done = DONE.load(Ordering::Relaxed);
    let busy = BUSY.load(Ordering::Relaxed);
    let panel_y = 151.0;
    let panel_h = (height - 252.0).max(108.0);
    dl.outline_rounded(28.0, panel_y, width - 56.0, panel_h, 3.0, 1.0, FRAME);
    dl.rect(
        44.0,
        panel_y + 21.0,
        5.0,
        5.0,
        if failed { ERR } else { ACCENT },
    );
    let heading = if failed {
        "Load failed"
    } else if done {
        "Ready"
    } else if busy {
        "Loading"
    } else {
        "Counter-Strike 2"
    };
    dl.text_brand(58.0, panel_y + 17.0, heading, TEXT, 1.05);
    let percent = format!("{progress}%");
    dl.text_mono(
        width - 45.0 - dl.mono_text_width(&percent),
        panel_y + 18.0,
        &percent,
        TEXT_DIM,
    );
    let phase = status()
        .lock()
        .map(|s| s.clone())
        .unwrap_or_else(|_| "Status unavailable".into());
    let phase = dl.truncate(&phase, width - 90.0, 0.95);
    dl.push_clip(44.0, panel_y + 49.0, width - 88.0, 38.0);
    dl.text(
        44.0,
        panel_y + 53.0,
        &phase,
        if failed { ERR } else { TEXT_DIM },
        0.95,
    );
    dl.pop_clip();
    let track_y = panel_y + panel_h - 23.0;
    dl.rect(44.0, track_y, width - 88.0, 2.0, FRAME);
    dl.rect(
        44.0,
        track_y,
        (width - 88.0) * progress as f32 / 100.0,
        2.0,
        if failed { ERR } else { ACCENT },
    );
    let elapsed_ms = ELAPSED_MS.load(Ordering::Relaxed).max(0);
    let secs = elapsed_ms / 1000;
    dl.text_mono(
        29.0,
        height - 57.0,
        &format!("{:02}:{:02}", secs / 60, secs % 60),
        TEXT_DIM,
    );
    dl.text(29.0, height - 37.0, "make it yours", TEXT_FAINT, 0.85);
    let (bx, by, bw, bh) = button_rect(width, height);
    let busy = BUSY.load(Ordering::Relaxed);
    dl.rect_rounded(bx, by, bw, bh, 3.0, BTN);
    dl.outline_rounded(bx, by, bw, bh, 3.0, 1.0, FRAME);
    let label = if busy {
        "LOADING..."
    } else if FAILED.load(Ordering::Relaxed) {
        "RETRY"
    } else if DONE.load(Ordering::Relaxed) {
        "READY"
    } else {
        "LOAD"
    };
    let lw = dl.text_width(label, 0.92);
    dl.text(
        bx + (bw - lw) * 0.5,
        by + (bh - dl.text_height(0.92)) * 0.5,
        label,
        if busy { TEXT_DIM } else { ACCENT },
        0.92,
    );
    if CLICK.swap(false, Ordering::Relaxed) && !busy && !done {
        start_injection();
    }
}

fn main() {
    STARTED.get_or_init(Instant::now);
    yandere_render::set_trace(loader_trace);
    unsafe {
        let hwnd = match create_window() {
            Ok(hwnd) => hwnd,
            Err(error) => {
                report_startup_failure("window creation", &error);
                return;
            }
        };
        let width = CLIENT_W.load(Ordering::Relaxed).max(320) as u32;
        let height = CLIENT_H.load(Ordering::Relaxed).max(240) as u32;
        let swapchain = match create_swapchain(hwnd, width, height) {
            Ok(swapchain) => swapchain,
            Err(error) => {
                report_startup_failure("D3D11 swapchain creation", &error);
                return;
            }
        };
        let Some(mut renderer) = Dx11::new(&swapchain) else {
            report_startup_failure(
                "D3D11 renderer initialization",
                "renderer initialization returned None; see the [trace] lines in the log",
            );
            return;
        };
        let mut draw_list = DrawList::new();
        let mut message = MSG::default();
        loop {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if message.message == WM_QUIT {
                    return;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            if RESIZED.swap(false, Ordering::Relaxed) {
                let width = CLIENT_W.load(Ordering::Relaxed).max(320) as u32;
                let height = CLIENT_H.load(Ordering::Relaxed).max(240) as u32;
                renderer.release_backbuffer_for_resize();
                if let Err(error) = swapchain.ResizeBuffers(
                    0,
                    width,
                    height,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                ) {
                    loader_trace(&format!("loader: ResizeBuffers failed: {error:?}"));
                }
            }
            // Cheap early-return when RTV matches; retries a transient failure
            // from a previous resize instead of leaving a blank window.
            renderer.recreate(&swapchain);
            ELAPSED_MS.store(
                STARTED
                    .get()
                    .map(|s| s.elapsed().as_millis() as i32)
                    .unwrap_or(0),
                Ordering::Relaxed,
            );
            let width = CLIENT_W.load(Ordering::Relaxed).max(320) as f32;
            let height = CLIENT_H.load(Ordering::Relaxed).max(240) as f32;
            draw_frame(&mut draw_list, width, height);
            renderer.draw(draw_list.vertices());
            let _ = swapchain.Present(1, DXGI_PRESENT(0));
            thread::sleep(Duration::from_millis(TICK_SLEEP_MS));
        }
    }
}
