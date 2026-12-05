// Config: command features start disabled; a CRC fault or shutdown stops them
// for the rest of the process. No offsets or tick loop in this module.
use std::sync::atomic::{AtomicU8, Ordering};

const DISABLED: u8 = 0;
const ENABLED: u8 = 1;
const STOPPED: u8 = 2;

pub(crate) struct CommandGate(AtomicU8);

impl CommandGate {
    pub(crate) const fn new() -> Self {
        Self(AtomicU8::new(DISABLED))
    }

    pub(crate) fn enabled(&self) -> bool {
        self.0.load(Ordering::Acquire) == ENABLED
    }

    pub(crate) fn set_requested(&self, enabled: bool) {
        // Publish the request only if no terminal stop won the race. Separate
        // enabled/fault atomics allowed a stale render request to undo a fault.
        let _ = self
            .0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                (state != STOPPED).then_some(if enabled { ENABLED } else { DISABLED })
            });
    }

    pub(crate) fn stop(&self) {
        self.0.store(STOPPED, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_requests_toggle_until_a_terminal_stop() {
        let gate = CommandGate::new();
        assert!(!gate.enabled());
        gate.set_requested(true);
        assert!(gate.enabled());
        gate.set_requested(false);
        assert!(!gate.enabled());
        gate.set_requested(true);
        assert!(gate.enabled());
        gate.stop();
        gate.set_requested(false);
        gate.set_requested(true);
        assert!(!gate.enabled());
    }

    #[test]
    fn stale_render_request_cannot_restart_faulted_commands() {
        let gate = CommandGate::new();
        let publish = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let requested = true;
                publish.wait();
                gate.set_requested(requested);
            });
            gate.stop();
            publish.wait();
        });
        assert!(!gate.enabled());
    }
}
