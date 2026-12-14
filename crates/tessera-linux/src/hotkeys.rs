//! Global keyboard shortcuts: river key bindings (`river_xkb_binding_v1`).
//!
//! Every shortcut becomes one binding per keysym of its key (see
//! [`keysym::keysyms_for`]) with the river modifier mask of its modifiers.
//! river compares a binding's mask with *all* modifiers of the keyboard,
//! locked ones included, so a shortcut is bound once more for Caps Lock,
//! NumLock and both on: otherwise `Win+H` would stop working whenever NumLock
//! is on.
//!
//! Capturing for the window hints binds the letters (plain, with Shift and
//! with Ctrl), Escape and Backspace; these bindings exist all the time and
//! are only enabled while capturing, and the shortcuts are disabled
//! meanwhile so that nothing is matched twice. As on Windows a capture ends
//! with Escape and by itself after ten seconds, so the keyboard can never
//! stay captured.
//!
//! river reports binding presses on the main thread (see `river::on_key`);
//! the callback of [`Hotkeys::start`] runs there and passes the event on to
//! the daemon like the Windows hook does from its thread.
//!
//! Not yet like Windows: a key mode does not swallow the plain keys it does
//! not bind (river's `ensure_next_key_eaten` could do that).

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use tessera_core::action::Action;
use tessera_core::keys::{Key, KeyCombo, Modifiers};

use crate::keysym::{self, modifier, sym};
use crate::river::{self, BindingId, KeyState};

/// A capture ends by itself after this time, even if the daemon does not
/// end it (hangs, misses the end).
const CAPTURE_TIME: Duration = Duration::from_secs(10);

/// The locked modifiers a binding is repeated for: none, Caps Lock, NumLock
/// and both.
const LOCKS: [u32; 4] = [
    0,
    modifier::CAPS_LOCK,
    modifier::MOD2,
    modifier::CAPS_LOCK | modifier::MOD2,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookEvent {
    /// A shortcut was pressed.
    Action(Action),
    /// A key pressed while capturing (window hints).
    Key { vk: u16, mods: Modifiers },
}

struct State {
    on_event: Box<dyn Fn(HookEvent) + Send>,
    /// The shortcuts' bindings.
    actions: HashMap<BindingId, Action>,
    /// The capture bindings with the keysym and modifier mask they stand for.
    capture_keys: HashMap<BindingId, (u32, u32)>,
    /// Until when a capture runs.
    capture_until: Option<Instant>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Runs as long as the value lives. Only use on the main thread.
pub struct Hotkeys(());

impl Hotkeys {
    /// `on_event` runs on the main thread, when river reports a binding.
    pub fn start(on_event: impl Fn(HookEvent) + Send + 'static) -> anyhow::Result<Self> {
        let mut capture_keys = HashMap::new();
        let letters = (u32::from(b'a')..=u32::from(b'z'))
            .flat_map(|k| [(k, 0), (k, modifier::SHIFT), (k, modifier::CTRL)]);
        let others = [(sym::ESCAPE, 0), (sym::BACKSPACE, 0)];
        for (keysym, mask) in letters.chain(others) {
            for lock in LOCKS {
                let id = river::bind_key(keysym, mask | lock);
                river::set_key_enabled(id, false);
                capture_keys.insert(id, (keysym, mask));
            }
        }
        STATE.set(Some(State {
            on_event: Box::new(on_event),
            actions: HashMap::new(),
            capture_keys,
            capture_until: None,
        }));
        river::on_key(on_key);
        Ok(Self(()))
    }

    /// Windows drops a slow keyboard hook; bindings under river stay.
    pub fn reinstall(&self) {}

    /// Starts or ends capturing the keyboard: while it runs, the hint keys
    /// are reported as [`HookEvent::Key`]. [`Action::Hint`] starts a capture
    /// by itself.
    pub fn set_capture(&self, capture: bool) {
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                set_capture(state, capture);
            }
        });
    }

    /// Replaces all shortcuts (`in_mode`: those of a key mode). Returns
    /// messages for combinations that cannot be bound.
    pub fn set_bindings(&self, bindings: &[(KeyCombo, Action)], _in_mode: bool) -> Vec<String> {
        let mut errors = Vec::new();
        STATE.with_borrow_mut(|state| {
            let Some(state) = state else {
                return;
            };
            for (id, _) in state.actions.drain() {
                river::unbind_key(id);
            }
            let enabled = state.capture_until.is_none();
            for (combo, action) in bindings {
                let keysyms = keysym::keysyms_for(combo.key);
                if keysyms.is_empty() {
                    errors.push(format!("`{combo}`: the key has no keysym on Linux"));
                    continue;
                }
                let mask = keysym::river_modifiers(combo.mods);
                for keysym in keysyms {
                    for lock in LOCKS {
                        let id = river::bind_key(keysym, mask | lock);
                        if !enabled {
                            river::set_key_enabled(id, false);
                        }
                        state.actions.insert(id, *action);
                    }
                }
            }
        });
        errors
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        river::on_key(|_, _| {});
        if let Some(state) = STATE.take() {
            for id in state
                .actions
                .into_keys()
                .chain(state.capture_keys.into_keys())
            {
                river::unbind_key(id);
            }
        }
    }
}

/// Switches between capturing (capture bindings on, shortcuts off) and not.
fn set_capture(state: &mut State, capture: bool) {
    let was = state.capture_until.is_some();
    state.capture_until = capture.then(|| Instant::now() + CAPTURE_TIME);
    if was != capture {
        for &id in state.capture_keys.keys() {
            river::set_key_enabled(id, capture);
        }
        for &id in state.actions.keys() {
            river::set_key_enabled(id, !capture);
        }
    }
}

/// A binding was pressed: a capture key or a shortcut.
fn on_key(id: BindingId, key_state: KeyState) {
    if key_state != KeyState::Pressed {
        return;
    }
    STATE.with_borrow_mut(|state| {
        let Some(state) = state else {
            return;
        };
        if let Some(&(keysym, mask)) = state.capture_keys.get(&id) {
            if state
                .capture_until
                .is_none_or(|until| Instant::now() > until)
            {
                set_capture(state, false);
                return;
            }
            if keysym == sym::ESCAPE {
                set_capture(state, false);
            }
            if let Some((vk, mods)) = keysym::capture_key(keysym, mask) {
                (state.on_event)(HookEvent::Key { vk, mods });
            }
        } else if let Some(&action) = state.actions.get(&id) {
            // No key pressed right after it may slip through to the window
            // before the daemon reacts.
            if action == Action::Hint {
                set_capture(state, true);
            }
            (state.on_event)(HookEvent::Action(action));
        }
    });
}

/// Does the key exist (has it a keysym)?
pub fn key_exists(key: Key) -> bool {
    !keysym::keysyms_for(key).is_empty()
}

/// The key for a virtual-key code as written in `config.toml`.
pub fn key_for_vk(vk: u16) -> Key {
    Key::Vk(vk)
}
