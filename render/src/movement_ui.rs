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
