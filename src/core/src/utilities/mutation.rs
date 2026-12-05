// Config block: MUTATIONS_ENABLED стартует выключенным; runtime-флаг тоже стартует выключенным.
use std::sync::atomic::{AtomicBool, Ordering};
use yandere_config::constants::MUTATIONS_ENABLED;

static RUNTIME_ALLOWED: AtomicBool = AtomicBool::new(false);

// Unit fixtures share the process-wide mutation gate. Serialize those fixtures
// so one test's teardown cannot revoke another test's command writes.
#[cfg(test)]
pub(crate) static TEST_MUTATION_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Держится только при явном разрешении Хозяина. Без него write<T> недоступен.
pub struct MutationGuard {
    _private: (),
}

impl MutationGuard {
    #[inline]
    pub unsafe fn write<T: Copy>(&self, address: usize, value: T) -> bool {
        // A guard retained by an in-flight callback is revoked by shutdown too.
        is_allowed() && crate::memory::write(address, value)
    }
}

#[inline]
pub fn set_allowed(allowed: bool) {
    RUNTIME_ALLOWED.store(allowed, Ordering::SeqCst);
}

#[inline]
pub fn is_allowed() -> bool {
    MUTATIONS_ENABLED || RUNTIME_ALLOWED.load(Ordering::SeqCst)
}

#[inline]
pub fn acquire() -> Option<MutationGuard> {
    if is_allowed() {
        Some(MutationGuard { _private: () })
    } else {
        None
    }
}
