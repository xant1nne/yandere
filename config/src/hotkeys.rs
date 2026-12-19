// Config block: no numeric constants; VK_INSERT (0x2D) comes from
// MenuSettings::default() when an invalid (>0xFF) key code is finalized.

use crate::Settings;

/// Edge state of a key after an update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyState {
    Up,
    Pressed,
    Down,
    Released,
}

/// Tracks the previous state of one virtual key code.
#[derive(Clone, Debug)]
pub struct Keybind {
    pub key: u32,
    prev: bool,
}

impl Keybind {
    /// Creates a released keybind for `key`.
    pub fn new(key: u32) -> Self {
        Self { key, prev: false }
    }

    /// Feeds the current physical state and returns the resulting edge.
    pub fn update(&mut self, down: bool) -> KeyState {
        let state = match (self.prev, down) {
            (false, false) => KeyState::Up,
            (false, true) => KeyState::Pressed,
            (true, true) => KeyState::Down,
            (true, false) => KeyState::Released,
        };
        self.prev = down;
        state
    }

    /// True while the key is held down.
    pub fn is_down(&self) -> bool {
        self.prev
    }
}

/// Resets invalid (>0xFF) key codes in `settings` back to their defaults and
/// migrates deprecated settings so old profiles keep working.
pub fn finalize_binds(settings: &mut Settings) {
    let defaults = Settings::default();
    if settings.menu.toggle_key > 0xFF {
        settings.menu.toggle_key = defaults.menu.toggle_key;
    }
    // One-shot legacy Auto Peek -> Quick Peek Assist migration. `auto_peek` is
    // cleared afterwards so later loads cannot reactivate the legacy controller.
    let legacy = settings.misc.movement.auto_peek;
    if legacy && !settings.combat.quickpeek.enabled {
        let key = settings.misc.movement.auto_peek_bind.key;
        // Legacy runtime required a held nonzero key regardless of its stored mode.
        if key != 0 && key <= 0xFF {
            settings.combat.quickpeek.enabled = true;
            if settings.combat.quickpeek.bind.key == 0 {
                settings.combat.quickpeek.bind = crate::settings::MovementBind { key, mode: 1 };
            }
        }
    }
    settings.misc.movement.auto_peek = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_edges() {
        let mut bind = Keybind::new(0x2D);
        assert_eq!(bind.update(false), KeyState::Up);
        assert_eq!(bind.update(true), KeyState::Pressed);
        assert!(bind.is_down());
        assert_eq!(bind.update(true), KeyState::Down);
        assert_eq!(bind.update(false), KeyState::Released);
        assert!(!bind.is_down());
    }

    #[test]
    fn invalid_binds_are_reset() {
        let mut settings = Settings::default();
        settings.menu.toggle_key = 0x1234;
        finalize_binds(&mut settings);
        assert_eq!(
            settings.menu.toggle_key,
            Settings::default().menu.toggle_key
        );
    }

    #[test]
    fn legacy_peek_migrates_its_actual_hold_semantics_once() {
        let mut settings = Settings::default();
        settings.misc.movement.auto_peek = true;
        settings.misc.movement.auto_peek_bind = crate::settings::MovementBind { key: 5, mode: 0 };
        finalize_binds(&mut settings);
        assert!(settings.combat.quickpeek.enabled);
        assert_eq!(
            settings.combat.quickpeek.bind,
            crate::settings::MovementBind { key: 5, mode: 1 }
        );
        assert!(!settings.misc.movement.auto_peek);
        settings.combat.quickpeek.enabled = false;
        finalize_binds(&mut settings);
        assert!(!settings.combat.quickpeek.enabled);
    }

    #[test]
    fn inactive_legacy_keys_do_not_enable_an_always_armed_peek() {
        for key in [0, 0x100] {
            let mut settings = Settings::default();
            settings.misc.movement.auto_peek = true;
            settings.misc.movement.auto_peek_bind.key = key;
            finalize_binds(&mut settings);
            assert!(!settings.combat.quickpeek.enabled);
        }
    }

    #[test]
    fn existing_quick_peek_profile_takes_precedence_over_legacy_controls() {
        let mut settings = Settings::default();
        settings.combat.quickpeek.enabled = true;
        settings.combat.quickpeek.bind = crate::settings::MovementBind { key: 6, mode: 2 };
        settings.misc.movement.auto_peek = true;
        settings.misc.movement.auto_peek_bind.key = 5;
        finalize_binds(&mut settings);
        assert_eq!(
            settings.combat.quickpeek.bind,
            crate::settings::MovementBind { key: 6, mode: 2 }
        );
    }
}
