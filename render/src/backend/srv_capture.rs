//! Захват composition-layer SRV из Panorama для превью-панели меню.
//!
//! Метод из Sector-гайда "Preview Models in Menu" (25.03.2026): панели превью
//! даётся `composition-layer-texture-name`, Panorama композитит её в текстуру,
//! а мы перехватываем call-сайты геттера `rendersystemdx11.dll` и забираем
//! готовый `ID3D11ShaderResourceView` (с `AddRef`), чтобы нарисовать его в меню
//! без чтения backbuffer и пиксель-маркера.
//!
//! Перехват построен на уже проверенном `CallHook`: переписанная `E8` вызывает
//! наш детур, который лишь наблюдает `a2` и возвращает ровно то, что вернула
//! оригинальная функция. Поток рендера не меняется: если функция опознана
//! неверно, поведение игры остаётся прежним (прозрачный проброс), а все чтения
//! памяти идут через `ReadProcessMemory`, поэтому неверный указатель не падает.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use parking_lot::Mutex;
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D11::ID3D11ShaderResourceView;
use yandere_config::signatures::SIG_RS_GET_RESOURCE_VIEW;
use yandere_core::hooks::CallHook;
use yandere_core::{memory, modules, pattern};

/// Модуль, в котором живёт геттер SRV composition-layer.
const MODULE: &str = "rendersystemdx11.dll";
/// Имя панели превью; должно совпадать с `composition-layer-texture-name` в JS.
pub const LAYER_NAME: &str = "yandere_preview_layer";
const LAYER: &[u8] = LAYER_NAME.as_bytes();
/// Больше двух инстанциаций геттера не ждём; лишние не хукаем.
const MAX_INSTANCES: usize = 2;

/// Пять целых аргументов: rcx/rdx/r8/r9 + стек. Регистры не усекаем (`usize`),
/// чтобы не потерять биты, которые читает оригинал.
type GetResourceViewFn = unsafe extern "system" fn(usize, usize, usize, usize, usize) -> usize;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static INSTALLED: AtomicBool = AtomicBool::new(false);
static ORIG_A: AtomicUsize = AtomicUsize::new(0);
static ORIG_B: AtomicUsize = AtomicUsize::new(0);
/// Удерживаемый (AddRef) SRV панели превью; 0 — кадра нет.
static CAPTURED: AtomicUsize = AtomicUsize::new(0);
/// Держим хуки живыми: их Drop снял бы патч.
static HOOKS: Mutex<Option<Vec<CallHook>>> = Mutex::new(None);

#[inline]
unsafe fn forward(orig: usize, a1: usize, a2: usize, a3: usize, a4: usize, a5: usize) -> usize {
    if orig == 0 {
        return 0;
    }
    let f: GetResourceViewFn = std::mem::transmute(orig);
    f(a1, a2, a3, a4, a5)
}

unsafe extern "system" fn detour_a(a1: usize, a2: usize, a3: usize, a4: usize, a5: usize) -> usize {
    let rv = forward(ORIG_A.load(Ordering::Acquire), a1, a2, a3, a4, a5);
    observe(a2, rv);
    rv
}

unsafe extern "system" fn detour_b(a1: usize, a2: usize, a3: usize, a4: usize, a5: usize) -> usize {
    let rv = forward(ORIG_B.load(Ordering::Acquire), a1, a2, a3, a4, a5);
    observe(a2, rv);
    rv
}

/// Забирает имя текстуры из `a2` (формат из гайда: `*(char**)((*(uintptr_t*)a2) + 8)`)
/// и, если это наша панель, удерживает возвращённый SRV.
unsafe fn observe(a2: usize, srv: usize) {
    if srv == 0 || a2 == 0 || !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let Some(base) = memory::read::<usize>(a2) else {
        return;
    };
    if base == 0 {
        return;
    }
    let Some(name_ptr) = memory::read::<usize>(base + 8) else {
        return;
    };
    if name_ptr == 0 {
        return;
    }
    let Some(name) = memory::read_cstr(name_ptr, 128) else {
        return;
    };
    if !contains(name.as_bytes(), LAYER) {
        return;
    }
    if !add_ref(srv) {
        return;
    }
    let old = CAPTURED.swap(srv, Ordering::AcqRel);
    if old == srv {
        // Тот же объект: лишний ref снимаем, владение не меняется.
        release(srv);
    } else if old != 0 {
        release(old);
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|window| window == needle)
}

/// IUnknown: vtable[1] = AddRef.
unsafe fn add_ref(pointer: usize) -> bool {
    let Some(vtable) = memory::read::<usize>(pointer) else {
        return false;
    };
    if vtable == 0 {
        return false;
    }
    let Some(slot) = memory::read::<usize>(vtable + 8) else {
        return false;
    };
    if slot == 0 {
        return false;
    }
    let add_ref: unsafe extern "system" fn(usize) -> u32 = std::mem::transmute(slot);
    add_ref(pointer);
    true
}

/// IUnknown: vtable[2] = Release.
unsafe fn release(pointer: usize) {
    if pointer == 0 {
        return;
    }
    let Some(vtable) = memory::read::<usize>(pointer) else {
        return;
    };
    if vtable == 0 {
        return;
    }
    let Some(slot) = memory::read::<usize>(vtable + 16) else {
        return;
    };
    if slot == 0 {
        return;
    }
    let release: unsafe extern "system" fn(usize) -> u32 = std::mem::transmute(slot);
    release(pointer);
}

/// Наблюдать вызовы имеет смысл только пока панель превью жива.
#[inline]
pub fn set_active(active: bool) {
    ACTIVE.store(active, Ordering::Relaxed);
}

/// Есть ли удержанный SRV панели.
#[inline]
pub fn has() -> bool {
    CAPTURED.load(Ordering::Acquire) != 0
}

/// AddRef-копия текущего SRV для отрисовки в этом кадре. Владеющая: Release
/// произойдёт при Drop, поэтому вызывающий может спокойно держать её весь кадр.
///
/// # Safety
/// Вызывать только на потоке, владеющем device Present-хука.
pub unsafe fn current() -> Option<ID3D11ShaderResourceView> {
    let pointer = CAPTURED.load(Ordering::Acquire);
    if pointer == 0 {
        return None;
    }
    let raw = pointer as *mut c_void;
    let borrowed = ID3D11ShaderResourceView::from_raw_borrowed(&raw)?;
    Some(borrowed.clone())
}

/// Снимает активность и отпускает удержанный SRV (при закрытии меню/смене режима).
pub fn reset() {
    ACTIVE.store(false, Ordering::Relaxed);
    let old = CAPTURED.swap(0, Ordering::AcqRel);
    if old != 0 {
        unsafe { release(old) };
    }
}

/// Ставит хуки на call-сайты геттера. Идемпотентно и fail-safe: при любой
/// неудаче превью просто остаётся на встроенной модели.
///
/// # Safety
/// Вызывать на этапе инициализации оверлея, когда модули загружены.
pub unsafe fn install() {
    if INSTALLED.swap(true, Ordering::AcqRel) {
        return;
    }
    let fail = |reason: &str| {
        crate::trace(&format!("srv_capture: disabled ({reason})"));
        INSTALLED.store(false, Ordering::Release);
    };
    let (Some(base), Some(size)) = (modules::module_base(MODULE), modules::module_size(MODULE))
    else {
        fail("rendersystemdx11.dll not loaded");
        return;
    };
    let funcs = pattern::scan_module_all(MODULE, SIG_RS_GET_RESOURCE_VIEW);
    if funcs.is_empty() {
        fail("signature not found");
        return;
    }
    let Some(bytes) = memory::read_bytes(base, size) else {
        fail("module unreadable");
        return;
    };
    let mut hooks = Vec::new();
    let mut groups = 0usize;
    for (index, &func) in funcs.iter().take(MAX_INSTANCES).enumerate() {
        let sites = call_sites(&bytes, base, func);
        if sites.is_empty() {
            continue;
        }
        let detour: GetResourceViewFn = if index == 0 { detour_a } else { detour_b };
        match CallHook::install_batch(&sites, detour as usize) {
            Ok(installed) => {
                let original = installed
                    .first()
                    .map(|hook| hook.original_target())
                    .unwrap_or(0);
                if index == 0 {
                    ORIG_A.store(original, Ordering::Release);
                } else {
                    ORIG_B.store(original, Ordering::Release);
                }
                hooks.extend(installed);
                groups += 1;
            }
            Err(error) => crate::trace(&format!("srv_capture: hook group {index} failed: {error}")),
        }
    }
    if groups == 0 {
        fail("no call sites hooked");
        return;
    }
    *HOOKS.lock() = Some(hooks);
    crate::trace(&format!(
        "srv_capture: installed funcs={} groups={groups}",
        funcs.len()
    ));
}

/// Адреса инструкций `E8`, чей rel32 ведёт ровно на `func`.
fn call_sites(bytes: &[u8], base: usize, func: usize) -> Vec<usize> {
    let mut sites = Vec::new();
    if bytes.len() < 5 {
        return sites;
    }
    for i in 0..=bytes.len() - 5 {
        if bytes[i] != 0xE8 {
            continue;
        }
        let disp = i32::from_le_bytes([bytes[i + 1], bytes[i + 2], bytes[i + 3], bytes[i + 4]]);
        let target = (base + i + 5).wrapping_add_signed(disp as isize);
        if target == func {
            sites.push(base + i);
        }
    }
    sites
}

#[cfg(test)]
mod tests {
    use super::contains;

    #[test]
    fn layer_name_is_matched_as_a_substring() {
        assert!(contains(b"yandere_preview_layer_3", super::LAYER));
        assert!(!contains(b"some_other_texture", super::LAYER));
    }
}
