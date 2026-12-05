// Menu module mirroring `yandere-main/src/core/rendering/impl/menu/`.
mod camera;
pub mod core;
mod weather;

pub use core::*;

// Extensions bridge: UI queues commands; only the Lua owner thread executes them.
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Default)]
pub struct ExtensionStatus {
    pub running: bool,
    pub directory: String,
    pub scripts: Vec<(String, String)>,
    pub message: String,
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExtensionAction {
    None = 0,
    Reload = 1,
    Stop = 2,
}

static EXTENSION_ACTION: AtomicU8 = AtomicU8::new(0);
static EXTENSION_STATUS: Mutex<Option<ExtensionStatus>> = Mutex::new(None);

pub fn extension_request(action: ExtensionAction) {
    EXTENSION_ACTION.store(action as u8, Ordering::Release);
}

pub fn take_extension_action() -> ExtensionAction {
    match EXTENSION_ACTION.swap(0, Ordering::AcqRel) {
        1 => ExtensionAction::Reload,
        2 => ExtensionAction::Stop,
        _ => ExtensionAction::None,
    }
}

pub fn publish_extensions(status: ExtensionStatus) {
    *EXTENSION_STATUS.lock() = Some(status);
}

pub fn extension_status() -> Option<ExtensionStatus> {
    EXTENSION_STATUS.try_lock()?.clone()
}
