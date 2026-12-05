// Config block: Source 2 world materials and chams backend; hooks install lazily on the render thread.
// Native offsets and ABI aliases live at the top of native.rs and kv3.rs.
use parking_lot::Mutex;
use yandere_core::state::GameState;

pub const TICK_SLEEP_MS: u64 = 4;
pub const DEFAULT_COLOR: [u8; 4] = [200, 200, 200, 255];
pub const MATERIAL_COUNT: usize = 3;

mod chams_materials;
pub mod kv3;
mod native;

pub use native::{installed, UpdateError};

static LAST_ERROR: Mutex<Option<UpdateError>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Material {
    #[default]
    Flat = 0,
    Plastic = 1,
    Metallic = 2,
}

impl TryFrom<usize> for Material {
    type Error = usize;
    fn try_from(value: usize) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Flat),
            1 => Ok(Self::Plastic),
            2 => Ok(Self::Metallic),
            other => Err(other),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub enabled: bool,
    pub allow_writes: bool,
    pub material: Material,
    /// RGB replaces the primitive tint; alpha is preserved from the original geometry.
    pub color: [u8; 4],
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            allow_writes: false,
            material: Material::Flat,
            color: DEFAULT_COLOR,
        }
    }
}

impl Config {
    pub(crate) fn pack(self) -> u64 {
        let active = self.enabled && self.allow_writes;
        u64::from(u32::from_le_bytes(self.color))
            | ((self.material as u64) << 32)
            | (u64::from(active) << 40)
    }

    pub(crate) fn unpack(value: u64) -> (bool, usize, u32) {
        (
            (value & (1 << 40)) != 0,
            ((value >> 32) & 0xff) as usize,
            value as u32,
        )
    }
}

pub fn sync_settings(state: &GameState) {
    // The host calls this from its initialized Present/render callback.
    *LAST_ERROR.lock() = unsafe { native::sync_settings(state) }.err();
}

pub fn diag_summary() -> String {
    format!(
        "{} last_error={:?}",
        native::diag_summary(),
        *LAST_ERROR.lock()
    )
}

pub fn shutdown() {
    // Host shutdown runs while the game modules are still mapped.
    *LAST_ERROR.lock() = unsafe { native::shutdown() }.err();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_require_both_switches_and_mode_color_are_coherent() {
        for enabled in [false, true] {
            for allow_writes in [false, true] {
                for material in [Material::Plastic, Material::Flat, Material::Metallic] {
                    let config = Config {
                        enabled,
                        allow_writes,
                        material,
                        color: [12, 34, 56, 255],
                    };
                    assert_eq!(
                        Config::unpack(config.pack()),
                        (enabled && allow_writes, material as usize, 0xff38_220c)
                    );
                }
            }
        }
        assert!(!Config::unpack(Config::default().pack()).0);
    }

    #[test]
    fn unsupported_menu_mode_is_not_silently_metallic() {
        assert_eq!(Material::try_from(0), Ok(Material::Flat));
        assert_eq!(Material::try_from(1), Ok(Material::Plastic));
        assert_eq!(Material::try_from(2), Ok(Material::Metallic));
        assert_eq!(Material::try_from(3), Err(3));
        assert_eq!(Material::try_from(usize::MAX), Err(usize::MAX));
    }

    #[test]
    fn disabled_host_settings_reach_materials_without_installing_hooks() {
        let state = GameState::new();
        sync_settings(&state);
        assert!(!installed());
        let diagnostic = diag_summary();
        assert!(diagnostic.contains("beta enabled=false"));
        assert!(diagnostic.contains("last_error=None"));
        shutdown();
    }
}
