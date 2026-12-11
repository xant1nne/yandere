// Game signatures, offsets and constants mirroring `yandere-main/src/signatures/`.
pub mod offsets;
pub mod patterns;

pub use patterns::*;

pub mod constants {
    pub const TICK_SLEEP_MS: u64 = 4;
    pub const MUTATIONS_ENABLED: bool = false;
    pub const CHUNK_SLOT_COUNT: usize = 512;
    pub const CHUNK_SLOT_SIZE: usize = 0x70;
    pub const BONE_STRIDE: usize = 32;
    pub const MATRIX_SIZE: usize = 16;
    pub const W2S_MIN_W: f32 = 0.001f32;
    pub const CONFIRM_TIMEOUT_S: f32 = 3.0f32;
    pub const DEFAULT_MENU_W: f32 = 1000.0f32;
    pub const DEFAULT_MENU_H: f32 = 620.0f32;
    pub const DEFAULT_FONT_SIZE: f32 = 14.0f32;
    pub const MAX_CONFIG_NAME_BYTES: usize = 64;
    pub const CONFIG_EXTENSION: &str = "yd";
    pub const DEFAULT_PROFILE: &str = "default";
}
