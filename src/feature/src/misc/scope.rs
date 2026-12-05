// Config: build 14201 render-only scope-info call; FOV caller is untouched.
// Offline native caller 11DD9EC consumes result+4 into the renderer's scope flag.
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use yandere_core::{hooks::CallHook, memory, modules, mutation, state::GameState};

const SCOPE_RENDER_CALL_RVA: usize = 0x11DD9EC;
const SCOPE_INFO_RVA: usize = 0x8E1960;
const SCOPE_VISIBLE_OFFSET: usize = 4;
const RETRY_INTERVAL: Duration = Duration::from_secs(2);
type ScopeInfoFn = unsafe extern "system" fn(usize, usize) -> usize;
static HOOK: Mutex<Option<CallHook>> = Mutex::new(None);
static LAST_ATTEMPT: Mutex<Option<Instant>> = Mutex::new(None);
static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static WANTED: AtomicBool = AtomicBool::new(false);
static HITS: AtomicUsize = AtomicUsize::new(0);

pub fn on_frame(state: &GameState) {
    let wanted = state.try_settings().is_some_and(|s| {
        s.misc.allow_writes && (s.visual.viewmodel.remove_scope || s.visual.viewmodel.custom_scope)
    });
    WANTED.store(wanted, Ordering::Release);
}

/// Called on the initialization worker, never from FrameStageNotify.
/// The passive hook forwards unchanged until the feature is requested.
pub fn install() {
    if modules::build_supported() != Some(true) || HOOK.lock().is_some() {
        return;
    }
    let now = Instant::now();
    let mut last = LAST_ATTEMPT.lock();
    if last.is_some_and(|last| now.duration_since(last) < RETRY_INTERVAL) {
        return;
    }
    *last = Some(now);
    let Some(base) = modules::module_base("client.dll") else {
        return;
    };
    let call = base + SCOPE_RENDER_CALL_RVA;
    let target = base + SCOPE_INFO_RVA;
    unsafe {
        if memory::read::<u8>(call) != Some(0xE8)
            || memory::read::<i32>(call + 1)
                .is_none_or(|rel| (call + 5).wrapping_add_signed(rel as isize) != target)
        {
            *LAST_ERROR.lock() = Some("scope render call signature mismatch".into());
            return;
        }
        ORIGINAL.store(target, Ordering::Release);
        match CallHook::install_result(call, scope_info as *const () as usize) {
            Ok(hook) => {
                *HOOK.lock() = Some(hook);
                *LAST_ERROR.lock() = None;
            }
            Err(error) => *LAST_ERROR.lock() = Some(error.to_string()),
        }
    }
}

unsafe extern "system" fn scope_info(pawn: usize, output: usize) -> usize {
    let original = ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return 0;
    }
    let call: ScopeInfoFn = std::mem::transmute(original);
    let result = call(pawn, output);
    if WANTED.load(Ordering::Acquire) {
        if let Some(guard) = mutation::acquire() {
            if output
                .checked_add(SCOPE_VISIBLE_OFFSET)
                .is_some_and(|address| guard.write(address, 0u8))
            {
                HITS.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    result
}

pub fn diagnostics() -> String {
    format!(
        "scope: requested={} hook={} hidden={} error={:?}",
        WANTED.load(Ordering::Relaxed),
        HOOK.lock().is_some(),
        HITS.load(Ordering::Relaxed),
        *LAST_ERROR.lock()
    )
}
pub fn shutdown() {
    WANTED.store(false, Ordering::Release);
    HOOK.lock().take();
}

#[cfg(test)]
mod tests {
    use super::*;
    unsafe extern "system" fn original(_: usize, output: usize) -> usize {
        memory::write(output, [0x3f800000u32, 1, 0x12345678, 0xabcdef]);
        0xfeed
    }
    #[test]
    fn scope_render_suppression_preserves_fov_payload_and_return() {
        let mut output = [0u32; 4];
        let address = output.as_mut_ptr() as usize;
        let saved = ORIGINAL.swap(original as *const () as usize, Ordering::AcqRel);
        unsafe {
            WANTED.store(false, Ordering::Release);
            assert_eq!(scope_info(1, address), 0xfeed);
            assert_eq!(output[1], 1);
            WANTED.store(true, Ordering::Release);
            mutation::set_allowed(true);
            assert_eq!(scope_info(1, address), 0xfeed);
            assert_eq!(output, [0x3f800000, 0, 0x12345678, 0xabcdef]);
            mutation::set_allowed(false);
        }
        WANTED.store(false, Ordering::Release);
        ORIGINAL.store(saved, Ordering::Release);
    }
}
