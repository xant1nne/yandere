// Config block: feature-слой не модифицирует игру без MutationGuard.
// Структура модулей повторяет `yandere-main/src/core/features/`.
pub mod changer;
pub mod combat;
pub mod esp;
pub mod misc;
pub mod movement;
pub mod world;

// Backwards-compatible re-exports for existing callers in `app` and `lua`.
pub use changer::inventory as skins;
pub use esp::draw_esp;
pub use misc::{c3, clantag, cvar, event_feed, visuals, votes};
pub use world::materials as world_material;
pub use world::weather as weather3d;
