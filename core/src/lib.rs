// Config block: ядро не знает о UI; все используемые офсеты алиасируются из yandere_config::offsets.
// Structure mirrors `yandere-main/src/{core/systems,utilities}`.
pub mod systems;
pub mod utilities;

// Backwards-compatible crate-root re-exports.
pub use systems::{
    bone, engine, entity, input, input_system, panorama, pawn, prediction, skin_status, state,
    tick, trace, usercmd, weapons,
};
pub use utilities::{event_log, hooks, math, memory, modules, mutation, pattern, threading};

use state::GameState;
use std::sync::{Arc, OnceLock};

static STATE: OnceLock<Arc<GameState>> = OnceLock::new();

/// Единственный инстанс состояния процесса.
pub fn state() -> Arc<GameState> {
    STATE.get_or_init(|| Arc::new(GameState::new())).clone()
}
