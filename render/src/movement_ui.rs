// Config: narrow callback bridge prevents a render -> feature crate dependency cycle.
use parking_lot::Mutex;
#[derive(Clone, Copy)]
pub enum Action {
    Record,
    Stop,
    Play,
    Pause,
    Save,
    Load,
    Seek,
    Step,
}
type Controller = fn(Action, &str, usize);
#[derive(Clone, Default)]
pub struct Info {
    pub status: String,
    pub cursor: usize,
    pub total: usize,
    pub recording: bool,
    pub record_active: bool,
    pub play_active: bool,
    pub playing: bool,
    pub map: String,
}
type Status = fn() -> Info;
static CONTROLLER: Mutex<Option<Controller>> = Mutex::new(None);
static STATUS: Mutex<Option<Status>> = Mutex::new(None);
pub fn register(controller: Controller, status: Status) {
    *CONTROLLER.lock() = Some(controller);
    *STATUS.lock() = Some(status);
}
pub fn action(action: Action, name: &str, frame: usize) {
    let controller = *CONTROLLER.lock();
    if let Some(controller) = controller {
        controller(action, name, frame);
    }
}
pub fn info() -> Info {
    let status = *STATUS.lock();
    status.map(|s| s()).unwrap_or_else(|| Info {
        status: "Unavailable".into(),
        ..Info::default()
    })
}

/// Nade-helper bridge: the menu triggers a folder rescan and reads the load
/// state without depending on the feature crate.
type NadeStatus = fn() -> String;
static NADE_RELOAD: Mutex<Option<NadeStatus>> = Mutex::new(None);
static NADE_STATUS: Mutex<Option<NadeStatus>> = Mutex::new(None);

pub fn register_nade(reload: NadeStatus, status: NadeStatus) {
    *NADE_RELOAD.lock() = Some(reload);
    *NADE_STATUS.lock() = Some(status);
}

/// Rescans the nades folder, returning a summary (or "Unavailable" before init).
pub fn nade_reload() -> String {
    NADE_RELOAD
        .lock()
        .map(|reload| reload())
        .unwrap_or_else(|| "Unavailable".into())
}

/// Current nade-helper load state.
pub fn nade_status() -> String {
    NADE_STATUS
        .lock()
        .map(|status| status())
        .unwrap_or_else(|| "Unavailable".into())
}
