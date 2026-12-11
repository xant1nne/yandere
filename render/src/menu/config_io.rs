// Config: one outstanding filesystem operation; UI polls without waiting.
// Offsets: none. Workers own snapshots and never hold game/settings locks.
use parking_lot::Mutex;
use std::sync::Arc;
use yandere_config::{storage::Storage, Settings};
use yandere_core::threading::{self, ThreadHandle};

pub enum Request {
    List,
    Load(String),
    Save(String, Box<Settings>),
    Delete(String),
}

pub enum Completion {
    Listed(Vec<String>),
    Loaded(Box<Settings>),
    Saved(String),
    Deleted(String),
}

pub struct Task {
    handle: Option<ThreadHandle>,
    result: Arc<Mutex<Option<Result<Completion, String>>>>,
}

impl Task {
    pub fn start(storage: Storage, request: Request) -> Result<Self, String> {
        let result = Arc::new(Mutex::new(None));
        let output = result.clone();
        let handle = threading::spawn(move || {
            let completed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match request {
                    Request::List => storage.list().map(Completion::Listed),
                    Request::Load(name) => storage.load(&name).map(|mut settings| {
                        settings.active_profile = name;
                        Completion::Loaded(Box::new(settings))
                    }),
                    Request::Save(name, settings) => storage
                        .save(&name, &settings)
                        .map(|()| Completion::Saved(name)),
                    Request::Delete(name) => {
                        storage.remove(&name).map(|()| Completion::Deleted(name))
                    }
                }
                .map_err(|error| error.to_string())
            }))
            .unwrap_or_else(|_| Err("Config worker failed".into()));
            *output.lock() = Some(completed);
        });
        if !handle.started() {
            return Err("Could not start config worker".into());
        }
        Ok(Self {
            handle: Some(handle),
            result,
        })
    }

    pub fn poll(&mut self) -> Option<Result<Completion, String>> {
        if !self.handle.as_ref()?.is_finished() {
            return None;
        }
        self.handle.take()?.join();
        self.result.lock().take()
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        // Do not unload DLL code while a worker is still executing it.
        if let Some(handle) = self.handle.take() {
            handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn wait(task: &mut Task) -> Result<Completion, String> {
        let start = std::time::Instant::now();
        loop {
            if let Some(result) = task.poll() {
                return result;
            }
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn polling_does_not_wait_for_a_blocked_worker() {
        let release = Arc::new(AtomicBool::new(false));
        let gate = release.clone();
        let result = Arc::new(Mutex::new(None));
        let output = result.clone();
        let handle = threading::spawn(move || {
            while !gate.load(Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            *output.lock() = Some(Ok(Completion::Listed(Vec::new())));
        });
        assert!(handle.started());
        let mut task = Task {
            handle: Some(handle),
            result,
        };
        let early = task.poll();
        release.store(true, Ordering::Release);
        assert!(early.is_none());
        assert!(matches!(wait(&mut task), Ok(Completion::Listed(_))));
    }

    #[test]
    fn worker_roundtrip_and_bad_load_return_results_without_touching_live_settings() {
        let dir = std::env::temp_dir().join(format!("yandere-worker-{}", std::process::id()));
        let storage = Storage::new(&dir);
        let mut settings = Settings::default();
        settings.misc.bhop = true;
        let mut task = Task::start(
            storage.clone(),
            Request::Save("worker".into(), Box::new(settings)),
        )
        .unwrap();
        assert!(matches!(wait(&mut task), Ok(Completion::Saved(_))));
        let mut task = Task::start(storage.clone(), Request::Load("worker".into())).unwrap();
        let Completion::Loaded(loaded) = wait(&mut task).unwrap() else {
            panic!("expected settings");
        };
        assert!(loaded.misc.bhop);
        assert_eq!(loaded.active_profile, "worker");
        let mut task = Task::start(storage.clone(), Request::Load("missing".into())).unwrap();
        assert!(wait(&mut task).is_err());
        assert!(loaded.misc.bhop);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
