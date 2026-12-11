// Config block: exposes signatures, catalog, settings, storage and hotkeys.
// Structure mirrors `yandere-main/src/{signatures,changer/catalog,core/settings.hpp}`.
pub mod catalog;
pub mod hotkeys;
pub mod settings;
pub mod signatures;
pub mod storage;
pub mod ui_state;

// Backwards-compatible crate-root re-exports.
pub use catalog::{collections, registry, skin_catalog};
pub use settings::Settings;
pub use signatures::{constants, offsets};
