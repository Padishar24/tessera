//! Global keyboard shortcuts: river key bindings (`river_xkb_binding_v1`).
//!
//! Every shortcut becomes one binding per keysym of its key (see
//! [`keysym::keysyms_for`]) with the river modifier mask of its modifiers.
//! river compares that mask exactly with the modifiers that are *held or
//! latched*; locked ones (Caps Lock, NumLock) are not part of it: river
//! takes them from wlroots' `wlr_keyboard_get_modifiers`, which leaves the
//! locked mask out (wlroots 0.20 `types/wlr_keyboard.c`). So one binding per
//! keysym is enough, and `Win+H` works with NumLock or Caps Lock on.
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
//! A `switch-window` shortcut (Alt+Tab) runs as long as its modifiers are
//! held: once one of them (other than Shift) is let go, river's
//! `modifiers_update` ends it with [`HookEvent::Released`].
//!
//! # Key modes
//!
//! As on Windows, a key mode swallows the keys without Super, Ctrl or Alt
//! that it does not bind, so that they do not type into the window, and a
//! capture swallows every key. river does that with
//! `ensure_next_key_eaten` (see [`river::set_eat_keys`]).

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use tessera_core::action::Action;
use tessera_core::keys::{Key, KeyCombo, Modifiers};

use crate::keysym::{self, modifier, sym};
use crate::river::{self, BindingId, EatKeys, KeyEvent};

/// A capture ends by itself after this time, even if the daemon does not
/// end it (hangs, misses the end).
const CAPTURE_TIME: Duration = Duration::from_secs(10);

/// The modifiers whose release ends a `switch-window` shortcut: Shift only
/// turns the direction round.
const HOLD_MODIFIERS: u32 = modifier::CTRL | modifier::MOD1 | modifier::MOD4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookEvent {
    /// A shortcut was pressed.
    Action(Action),
    /// A key pressed while capturing (window hints).
    Key { vk: u16, mods: Modifiers },
    /// The modifiers of the last [`Action::SwitchWindow`] shortcut were let
    /// go: switch to the window chosen.
    Released,
}

struct State {
    on_event: Box<dyn Fn(HookEvent) + Send>,
    /// The shortcuts' bindings, with their river modifier masks.
    actions: HashMap<BindingId, (Action, u32)>,
    /// A `switch-window` shortcut runs until one of these modifiers is let
    /// go; its binding, whose key may still repeat.
    hold: Option<(u32, BindingId)>,
    /// The capture bindings with the keysym and modifier mask they stand for.
    capture_keys: HashMap<BindingId, (u32, u32)>,
    /// Until when a capture runs.
    capture_until: Option<Instant>,
    /// The shortcuts are those of a key mode.
    in_mode: bool,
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
            let id = river::bind_key(keysym, mask);
            river::set_key_enabled(id, false);
            capture_keys.insert(id, (keysym, mask));
        }
        STATE.set(Some(State {
            on_event: Box::new(on_event),
            actions: HashMap::new(),
            capture_keys,
            capture_until: None,
            in_mode: false,
            hold: None,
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

    /// Replaces all shortcuts (`in_mode`: those of a key mode, which also
    /// swallows the plain keys it does not bind). Returns messages for
    /// combinations that cannot be bound.
    pub fn set_bindings(&self, bindings: &[(KeyCombo, Action)], in_mode: bool) -> Vec<String> {
        let mut errors = Vec::new();
        STATE.with_borrow_mut(|state| {
            let Some(state) = state else {
                return;
            };
            for (id, _) in state.actions.drain() {
                river::unbind_key(id);
            }
            state.in_mode = in_mode;
            update_eat(state);
            let enabled = state.capture_until.is_none();
            for (combo, action) in bindings {
                let keysyms = keysym::keysyms_for(combo.key);
                if keysyms.is_empty() {
                    errors.push(format!("`{combo}`: the key has no keysym on Linux"));
                    continue;
                }
                let mask = keysym::river_modifiers(combo.mods);
                for keysym in keysyms {
                    let id = river::bind_key(keysym, mask);
                    if !enabled {
                        river::set_key_enabled(id, false);
                    }
                    state.actions.insert(id, (*action, mask));
                }
            }
        });
        errors
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        river::on_key(|_| {});
        river::set_eat_keys(EatKeys::Never);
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
        update_eat(state);
    }
}

/// Tells river which unbound keys to eat: all while capturing (on Windows
/// the hook swallows every key then), the plain ones in a key mode.
fn update_eat(state: &State) {
    river::set_eat_keys(if state.capture_until.is_some() {
        EatKeys::All
    } else if state.in_mode {
        EatKeys::Plain
    } else {
        EatKeys::Never
    });
}

/// A binding was pressed (a capture key or a shortcut), or river ate an
/// unbound key.
fn on_key(key: KeyEvent) {
    STATE.with_borrow_mut(|state| {
        let Some(state) = state else {
            return;
        };
        let (id, repeated) = match key {
            KeyEvent::Pressed(id) => (id, false),
            KeyEvent::Repeated(id) => (id, true),
            KeyEvent::Released(_) | KeyEvent::StopRepeat(_) => return,
            KeyEvent::Modifiers(held) => {
                if let Some((hold, id)) = state.hold
                    && held & hold != hold
                {
                    state.hold = None;
                    // Tab still held must not start the switcher again.
                    river::stop_binding_repeat(id);
                    (state.on_event)(HookEvent::Released);
                }
                return;
            }
            KeyEvent::Eaten => {
                // A capture that ran out stops eating keys with the next
                // one, even if the daemon never ended it.
                if state
                    .capture_until
                    .is_some_and(|until| Instant::now() > until)
                {
                    set_capture(state, false);
                }
                return;
            }
        };
        if let Some(&(keysym, mask)) = state.capture_keys.get(&id) {
            if repeated {
                return;
            }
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
        } else if let Some(&(action, mask)) = state.actions.get(&id) {
            if repeated {
                (state.on_event)(HookEvent::Action(action));
                return;
            }
            // No key pressed right after it may slip through to the window
            // before the daemon reacts.
            if action == Action::Hint {
                set_capture(state, true);
            }
            (state.on_event)(HookEvent::Action(action));
            // river does not repeat a held binding's key; it repeats here
            // for steps that add up (volume, brightness, the switcher's
            // selection), not for what would happen again and again
            // (closing windows, screenshots, the launcher).
            match action {
                Action::SwitchWindow(_) => {
                    let hold = mask & HOLD_MODIFIERS;
                    if hold == 0 {
                        // Nothing to let go of: switch at once.
                        (state.on_event)(HookEvent::Released);
                    } else {
                        state.hold = Some((hold, id));
                        river::repeat_binding(id);
                    }
                }
                Action::Volume(_) | Action::Brightness(_) => river::repeat_binding(id),
                _ => {}
            }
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
