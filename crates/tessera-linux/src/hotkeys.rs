//! Global keyboard shortcuts.
//!
//! TODO(river): one `river_xkb_binding_v1` per combination (virtual-key code
//! → keysym, Win → Super); key modes enable and disable sets of bindings;
//! capturing for the window hints binds the hint keys, Escape and Backspace.

use tessera_core::action::Action;
use tessera_core::keys::{Key, KeyCombo, Modifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookEvent {
    /// A shortcut was pressed.
    Action(Action),
    /// A key pressed while capturing (window hints).
    Key { vk: u16, mods: Modifiers },
}

pub struct Hotkeys {
    _on_event: Box<dyn Fn(HookEvent) + Send>,
}

impl Hotkeys {
    pub fn start(on_event: impl Fn(HookEvent) + Send + 'static) -> anyhow::Result<Self> {
        Ok(Self {
            _on_event: Box::new(on_event),
        })
    }

    /// Windows drops a slow keyboard hook; bindings under river stay.
    pub fn reinstall(&self) {}

    pub fn set_capture(&self, _capture: bool) {}

    /// Replaces all bindings. Returns messages for combinations that cannot
    /// be bound.
    pub fn set_bindings(&self, _bindings: &[(KeyCombo, Action)], _in_mode: bool) -> Vec<String> {
        Vec::new()
    }
}

/// Does the key exist on the current keyboard layout?
pub fn key_exists(_key: Key) -> bool {
    true
}

/// The key for a virtual-key code as written in `config.toml`.
pub fn key_for_vk(vk: u16) -> Key {
    Key::Vk(vk)
}
