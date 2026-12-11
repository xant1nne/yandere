// Config block: рендер не знает офсетов; все чтения состояния идут через yandere_core::state.
// Structure mirrors `yandere-main/src/core/rendering/`.
pub mod backend;
pub mod inspect;
pub mod menu;
pub mod model;
pub mod widgets;

// Backwards-compatible crate-root re-exports.
pub use backend::{draw, dx11, font, hooks, pixel_font, postprocess, shaders, srv_capture};
pub use draw::{Color, DrawList};
pub(crate) use hooks::trace;
pub use hooks::{set_frame_callback, set_overlay, set_trace};
pub use inspect::{item_preview, native_preview, preview, skin_icons, skin_inspect};
pub use menu::is_menu_open;
pub use widgets::{esp_draw, hud, music, tracers, ui};

pub unsafe fn init() -> Result<(), String> {
    hooks::install()
}

pub unsafe fn shutdown() {
    music::shutdown();
    skin_inspect::shutdown();
    hooks::shutdown();
}

pub mod movement_ui;
