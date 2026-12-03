// Config block:
// MAX_SCHEDULED = 16384
// MAX_DATABASE_KEYS = 65536
// MAX_DATABASE_DEPTH = 16
// MAX_DATABASE_BYTES = 16 * 1024 * 1024

use yandere_config::collections::HashMap;

use mlua::Function;
use parking_lot::RwLock;

/// Events fired by the cheat itself. Any other name is a custom event.
pub const KNOWN_EVENTS: &[&str] = &["render", "shutdown"];

/// Thread-safe storage of Lua callbacks grouped by event name.
pub struct EventBus {
    callbacks: RwLock<HashMap<String, Vec<Function>>>,
}

impl EventBus {
    pub fn new() -> Self {
        Self {
            callbacks: RwLock::new(HashMap::default()),
        }
    }

    pub fn subscribe(&self, name: &str, callback: Function) -> bool {
        let mut callbacks = self.callbacks.write();
        let list = callbacks.entry(name.to_owned()).or_default();
        if list.contains(&callback) {
            return false;
        }
        list.push(callback);
        true
    }

    pub fn unsubscribe(&self, name: &str, callback: &Function) -> bool {
        let mut callbacks = self.callbacks.write();
        let Some(list) = callbacks.get_mut(name) else {
            return false;
        };
        let previous = list.len();
        list.retain(|current| current != callback);
        let removed = previous != list.len();
        if list.is_empty() {
            callbacks.remove(name);
        }
        removed
    }

    pub fn snapshot(&self, name: &str) -> Vec<Function> {
        self.callbacks.read().get(name).cloned().unwrap_or_default()
    }

    pub fn contains(&self, name: &str, callback: &Function) -> bool {
        self.callbacks
            .read()
            .get(name)
            .is_some_and(|list| list.contains(callback))
    }

    pub fn clear(&self) {
        self.callbacks.write().clear();
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}
