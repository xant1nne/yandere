// Config block:
// MAX_SCHEDULED = 16384
// MAX_DATABASE_KEYS = 65536
// MAX_DATABASE_DEPTH = 16
// MAX_DATABASE_BYTES = 16 * 1024 * 1024

use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use mlua::chunk::ChunkMode;
use mlua::{
    Error, Function, HookTriggers, Lua, LuaOptions, MultiValue, RegistryKey, StdLib, Value, VmState,
};
use parking_lot::Mutex;

use crate::api::{self, Database};
use crate::bindings;
use crate::events::EventBus;

/// A callback scheduled by `time.Schedule`.
pub struct Scheduled {
    pub due_ms: u64,
    pub callback: RegistryKey,
    pub args: Vec<Value>,
}

/// A cleanup callback registered by `defer`.
pub(crate) struct Deferred {
    pub(crate) callback: RegistryKey,
    pub(crate) args: Vec<Value>,
}

/// The Lua runtime: owns the single Lua state and all script callbacks.
#[derive(Clone)]
pub struct Runtime {
    lua: Lua,
    pub(crate) scheduled: Arc<Mutex<Vec<Scheduled>>>,
    pub(crate) event_table: Arc<EventBus>,
    pub(crate) deferred: Arc<Mutex<Vec<Deferred>>>,
    pub(crate) database: Arc<Mutex<Database>>,
    budget: Arc<Mutex<Budget>>,
}

#[allow(dead_code)]
fn assert_send_sync() {
    fn assert<T: Send + Sync>() {}
    assert::<Runtime>();
}

const MAX_LUA_MEMORY: usize = 32 * 1024 * 1024;
const MAX_SCRIPT_BYTES: usize = 1024 * 1024;
const HOOK_INTERVAL: u32 = 1000;
const MAX_INSTRUCTIONS: u64 = 1_000_000;
const MAX_CALL_MS: u64 = 25;

#[derive(Default)]
struct Budget {
    depth: usize,
    instructions: u64,
    started: Option<std::time::Instant>,
}
struct BudgetGuard(Arc<Mutex<Budget>>);
impl Drop for BudgetGuard {
    fn drop(&mut self) {
        self.0.lock().depth -= 1;
    }
}

fn create_lua(budget: Arc<Mutex<Budget>>) -> Result<Lua, Error> {
    // LuaJIT 2.1 with the Lua 5.2 compatibility layer: no io/os/debug/package/ffi.
    let libs = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::BIT | StdLib::JIT;
    let lua = Lua::new_with(libs, LuaOptions::default())?;

    lua.set_memory_limit(MAX_LUA_MEMORY)?;
    // Compiled traces can bypass instruction hooks. Never expose or enable the JIT.
    lua.load("if jit then jit.off(); jit.flush() end").exec()?;
    lua.set_global_hook(
        HookTriggers::new().every_nth_instruction(HOOK_INTERVAL),
        move |_, _| {
            let mut state = budget.lock();
            state.instructions = state.instructions.saturating_add(HOOK_INTERVAL as u64);
            if state.instructions > MAX_INSTRUCTIONS
                || state
                    .started
                    .is_some_and(|t| t.elapsed().as_millis() >= MAX_CALL_MS as u128)
            {
                return Err(Error::runtime("Lua execution budget exceeded"));
            }
            Ok(VmState::Continue)
        },
    )?;
    let globals = lua.globals();
    for name in [
        "io",
        "os",
        "debug",
        "package",
        "require",
        "module",
        "ffi",
        "jit",
        "dofile",
        "loadfile",
        "load",
        "loadstring",
        "coroutine",
        "pcall",
        "xpcall",
    ] {
        globals.set(name, Value::Nil)?;
    }
    Ok(lua)
}

/// Milliseconds since the Unix epoch (UTC).
pub(crate) fn epoch_millis() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_millis().min(i64::MAX as u128) as i64,
        Err(error) => -(error.duration().as_millis().min(i64::MAX as u128) as i64),
    }
}

/// Seconds since the Unix epoch (UTC).
pub(crate) fn epoch_seconds() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_secs().min(i64::MAX as u64) as i64,
        Err(error) => -(error.duration().as_secs().min(i64::MAX as u64) as i64),
    }
}

/// Current local time as (hour, minute, second, millisecond).
pub(crate) fn local_time() -> (u32, u32, u32, u32) {
    #[cfg(windows)]
    {
        // No external crates: a direct declaration of the Win32 SYSTEMTIME layout.
        #[repr(C)]
        #[derive(Default)]
        struct WinSystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }

        unsafe extern "system" {
            fn GetLocalTime(lp_system_time: *mut WinSystemTime);
        }

        let mut time = WinSystemTime::default();
        unsafe { GetLocalTime(&mut time) };
        let millis = epoch_millis().rem_euclid(1_000) as u32;
        (
            time.hour as u32,
            time.minute as u32,
            time.second as u32,
            millis,
        )
    }

    #[cfg(not(windows))]
    {
        // Fallback for non-Windows builds: UTC time of day from SystemTime.
        let millis = epoch_millis().rem_euclid(86_400_000) as u32;
        (
            millis / 3_600_000,
            (millis / 60_000) % 60,
            (millis / 1_000) % 60,
            millis % 1_000,
        )
    }
}

fn report_callback_error(context: &str, error: Error) {
    api::print_line(&format!("{}: {}", context, error));
}

impl Runtime {
    pub fn new() -> Result<Self, Error> {
        let budget = Arc::new(Mutex::new(Budget::default()));
        let lua = create_lua(budget.clone())?;

        let runtime = Self {
            lua,
            budget,
            scheduled: Arc::new(Mutex::new(Vec::new())),
            event_table: Arc::new(EventBus::new()),
            deferred: Arc::new(Mutex::new(Vec::new())),
            database: Arc::new(Mutex::new(Database::load())),
        };

        bindings::register_mathlib(&runtime.lua)?;
        api::register(&runtime)?;
        Ok(runtime)
    }

    /// Loads and executes a Lua script file.
    pub fn load_script(&self, path: &Path) -> Result<(), Error> {
        let source =
            yandere_config::storage::read_bounded(path, MAX_SCRIPT_BYTES).map_err(|error| {
                Error::runtime(format!("cannot read {}: {}", path.display(), error))
            })?;
        let name = format!("@{}", path.to_string_lossy());
        let _budget = self.enter_budget();
        self.lua
            .load(&source)
            .set_mode(ChunkMode::Text)
            .set_name(name)
            .exec()
    }

    /// Executes every scheduled callback whose deadline has passed.
    pub fn tick(&self, now_ms: u64) -> Result<(), Error> {
        let _budget = self.enter_budget();
        let mut due = Vec::new();
        {
            let mut scheduled = self.scheduled.lock();
            // Stable linear extraction avoids repeatedly shifting the entire queue.
            due.extend(scheduled.extract_if(.., |job| job.due_ms <= now_ms));
        }

        for job in due {
            let callback: Function = match self.lua.registry_value(&job.callback) {
                Ok(callback) => callback,
                Err(error) => {
                    report_callback_error("scheduled callback", error);
                    continue;
                }
            };
            if let Err(error) = callback.call::<()>(MultiValue::from_vec(job.args)) {
                report_callback_error("scheduled callback", error);
            }
        }
        Ok(())
    }

    /// Calls every callback subscribed to `name` with the given arguments.
    pub fn fire(&self, name: &str, args: &[Value]) -> Result<(), Error> {
        let _budget = self.enter_budget();
        let callbacks = self.event_table.snapshot(name);
        for callback in callbacks {
            if !self.event_table.contains(name, &callback) {
                continue;
            }
            if let Err(error) = callback.call::<()>(MultiValue::from_vec(args.to_vec())) {
                report_callback_error(&format!("event {}", name), error);
            }
        }
        Ok(())
    }

    /// Fires `events.shutdown`, runs deferred callbacks in reverse order and clears state.
    pub fn shutdown(&self) -> Result<(), Error> {
        let _budget = self.enter_budget();
        self.fire("shutdown", &[])?;

        let deferred: Vec<Deferred> = self.deferred.lock().drain(..).collect();
        for job in deferred.into_iter().rev() {
            let callback: Function = match self.lua.registry_value(&job.callback) {
                Ok(callback) => callback,
                Err(error) => {
                    report_callback_error("deferred callback", error);
                    continue;
                }
            };
            if let Err(error) = callback.call::<()>(MultiValue::from_vec(job.args)) {
                report_callback_error("deferred callback", error);
            }
        }

        self.scheduled.lock().clear();
        self.event_table.clear();
        if let Err(error) = self.database.lock().flush() {
            report_callback_error("database flush", error);
        }
        Ok(())
    }

    fn enter_budget(&self) -> BudgetGuard {
        let mut state = self.budget.lock();
        if state.depth == 0 {
            state.instructions = 0;
            state.started = Some(std::time::Instant::now());
        }
        state.depth += 1;
        BudgetGuard(self.budget.clone())
    }

    pub fn lua(&self) -> &Lua {
        &self.lua
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    fn script(runtime: &Runtime, source: &str) -> Result<(), Error> {
        let path = std::env::temp_dir().join(format!(
            "yandere-lua-{}-{}.lua",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, source).unwrap();
        let result = runtime.load_script(&path);
        let _ = std::fs::remove_file(path);
        result
    }
    #[test]
    fn scheduled_extraction_keeps_due_order_and_future_jobs() {
        let runtime = Runtime::new().unwrap();
        script(
            &runtime,
            r#"
            order=''
            time.Schedule(3600, function() order=order..'F' end)
            time.Schedule(0, function() order=order..'1' end)
            time.Schedule(3600, function() order=order..'G' end)
            time.Schedule(0, function() order=order..'2' end)
        "#,
        )
        .unwrap();
        runtime.tick(epoch_millis() as u64 + 100).unwrap();
        assert_eq!(runtime.lua.globals().get::<String>("order").unwrap(), "12");
        assert_eq!(runtime.scheduled.lock().len(), 2);
        runtime.tick(epoch_millis() as u64 + 3_700_000).unwrap();
        assert_eq!(
            runtime.lua.globals().get::<String>("order").unwrap(),
            "12FG"
        );
        assert!(runtime.scheduled.lock().is_empty());
    }

    #[test]
    fn event_can_unsubscribe_itself_and_another_callback() {
        let runtime = Runtime::new().unwrap();
        script(
            &runtime,
            r#"
            count=0
            local other=function() count=count+100 end
            local first
            first=function() count=count+1;events.render:Unset(first);events.render:Unset(other) end
            events.render:Set(first);events.render:Set(other)
        "#,
        )
        .unwrap();
        runtime.fire("render", &[]).unwrap();
        runtime.fire("render", &[]).unwrap();
        assert_eq!(runtime.lua.globals().get::<i32>("count").unwrap(), 1);
    }
    #[test]
    fn loops_stop_and_next_script_can_run() {
        let runtime = Runtime::new().unwrap();
        assert!(script(&runtime, "while true do end").is_err());
        script(&runtime, "answer=42").unwrap();
        assert_eq!(runtime.lua.globals().get::<i32>("answer").unwrap(), 42);
        assert!(script(
            &runtime,
            "while true do pcall(function() while true do end end) end"
        )
        .is_err());
    }
    #[test]
    fn memory_is_bounded_and_states_are_independent() {
        let first = Runtime::new().unwrap();
        let second = Runtime::new().unwrap();
        script(&first, "private_value=123").unwrap();
        assert!(second
            .lua
            .globals()
            .get::<Value>("private_value")
            .unwrap()
            .is_nil());
        assert!(script(&first, "huge=string.rep('x',64*1024*1024)").is_err());
        script(
            &first,
            "assert(jit==nil and ffi==nil and loadfile==nil and load==nil)",
        )
        .unwrap();
    }
}
