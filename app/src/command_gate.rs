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

pub(crate) struct CommandPhase {
    before: (usize, i32),
    claimed: bool,
}
#[allow(dead_code)]
impl CommandPhase {
    pub(crate) fn new(before: (usize, i32)) -> Self {
        Self {
            before,
            claimed: false,
        }
    }
    pub(crate) fn before(&self) -> (usize, i32) {
        self.before
    }
    pub(crate) fn claimed(&self) -> bool {
        self.claimed
    }
    pub(crate) fn claim(&mut self, after: (usize, i32)) -> bool {
        if self.before.0 != after.0 || self.before.1.checked_add(1) != Some(after.1) {
            return false;
        }
        self.claimed = true;
        // Native catch-up may construct several consecutive commands inside
        // one outer callback. Advance the watermark after each verified command;
        // a replay of the same sequence still cannot claim it twice.
        self.before = after;
        true
    }
}
#[cfg(test)]
mod phase_tests {
    use super::*;
    #[test]
    fn each_current_inner_command_can_claim_once_in_a_catchup_batch() {
        let mut phase = CommandPhase::new((0x1000, 150));
        assert!(!phase.claim((0x1000, 150)));
        assert!(!phase.claim((0x2000, 151)));
        assert!(!phase.claim((0x1000, 152)));
        assert!(!phase.claimed());
        assert!(phase.claim((0x1000, 151)));
        assert!(phase.claimed());
        assert!(!phase.claim((0x1000, 151)));
        assert!(phase.claim((0x1000, 152)));
        assert!(!phase.claim((0x1000, 152)));
        assert!(!phase.claim((0x1000, 151)));
        assert!(!phase.claim((0x1000, 154)));
        assert!(phase.claim((0x1000, 153)));
    }
}
