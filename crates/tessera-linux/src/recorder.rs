//! Recording a key combination for the shortcuts window.
//!
//! On Windows a keyboard hook of the recording process sees every key. A
//! Wayland client only sees the keys typed into its own window, and not even
//! those that the compositor grabs as key bindings: while Tessera runs, a
//! combination such as `win+left` goes to the daemon's river binding and
//! never reaches the shortcuts window. So recording here works in two parts:
//!
//! - the shortcuts window has the keyboard focus while it records, and feeds
//!   the key presses of its own window into [`Recorder::press`] (it turns
//!   its toolkit's key events into a [`KeyCombo`]; this crate knows no
//!   toolkit);
//! - [`Recorder::start`] asks the daemon to switch its shortcuts off
//!   ([`Request::SuspendShortcuts`]) and dropping the recorder switches them
//!   on again, so that Tessera's own combinations reach the window, too. The
//!   daemon ends the suspension by itself after [`SUSPEND_SECS`], so a
//!   window that crashes while recording cannot leave Tessera without its
//!   shortcuts.
//!
//! Without a running daemon there is nothing to suspend; recording still
//! works.

use std::cell::Cell;
use std::time::Duration;

use tessera_core::ipc::{Request, Response};
use tessera_core::keys::{Key, KeyCombo};

use crate::pipe;

/// How long the daemon keeps its shortcuts off for one recording: a little
/// longer than the shortcuts window records (10 s), whose own limit ends
/// the recording, and so the suspension, first.
pub const SUSPEND_SECS: u32 = 15;
/// The daemon answers at once unless it is stuck; the window must not hang
/// with it.
const IPC_TIMEOUT: Duration = Duration::from_millis(500);
/// Virtual-key code of Escape, which cancels a recording.
const VK_ESCAPE: u16 = 0x1B;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recorded {
    /// The pressed combination; not checked yet (it may lack a modifier).
    Combo(KeyCombo),
    /// Escape without modifiers.
    Cancelled,
}

/// Records while the value lives. Only use on the thread of the window
/// that feeds it.
pub struct Recorder {
    /// The first key press since the start, until [`Recorder::poll`] takes
    /// it.
    first: Cell<Option<Recorded>>,
    /// A key was pressed: later ones do not count.
    pressed: Cell<bool>,
    /// Whether the daemon switched its shortcuts off for this recording.
    suspended: bool,
}

impl Recorder {
    /// Starts recording. `wake` is not needed: the key presses come from
    /// the window's own events, which wake its event loop anyway.
    pub fn start(_wake: impl Fn() + Send + 'static) -> anyhow::Result<Self> {
        let suspended = suspend_shortcuts(SUSPEND_SECS);
        Ok(Self {
            first: Cell::new(None),
            pressed: Cell::new(false),
            suspended,
        })
    }

    /// A key was pressed in the recording window, with the modifiers held
    /// (Super as `Modifiers::WIN`). Only the first press since the start
    /// counts, as with the keyboard hook on Windows.
    pub fn press(&self, combo: KeyCombo) {
        if self.pressed.replace(true) {
            return;
        }
        let recorded = if combo.key == Key::Vk(VK_ESCAPE) && combo.mods.is_empty() {
            Recorded::Cancelled
        } else {
            Recorded::Combo(combo)
        };
        self.first.set(Some(recorded));
    }

    /// The first key press since the start, if there was one.
    pub fn poll(&self) -> Option<Recorded> {
        self.first.take()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if self.suspended {
            suspend_shortcuts(0);
        }
    }
}

/// Asks the daemon to switch its shortcuts off for `seconds` (on again with
/// 0). Synchronous, so that switching them on again cannot overtake the
/// request of a recording started right after. `false` if the daemon does
/// not run or refused.
fn suspend_shortcuts(seconds: u32) -> bool {
    match pipe::call(&Request::SuspendShortcuts { seconds }, IPC_TIMEOUT) {
        Ok(Response::Ok) => true,
        Ok(Response::Error { message }) => {
            tracing::warn!("Shortcuts not suspended for recording: {message}");
            false
        }
        Ok(_) => false,
        Err(e) => {
            tracing::debug!("Shortcuts not suspended for recording: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessera_core::keys::Modifiers;

    fn recorder() -> Recorder {
        Recorder {
            first: Cell::new(None),
            pressed: Cell::new(false),
            suspended: false,
        }
    }

    #[test]
    fn first_press_counts() {
        let r = recorder();
        assert_eq!(r.poll(), None);
        let win_left = KeyCombo {
            mods: Modifiers::WIN,
            key: Key::Vk(0x25),
        };
        r.press(win_left);
        r.press(KeyCombo {
            mods: Modifiers::CTRL,
            key: Key::Vk(0x41),
        });
        assert_eq!(r.poll(), Some(Recorded::Combo(win_left)));
        assert_eq!(r.poll(), None);
    }

    #[test]
    fn plain_escape_cancels() {
        let r = recorder();
        r.press(KeyCombo {
            mods: Modifiers::NONE,
            key: Key::Vk(VK_ESCAPE),
        });
        assert_eq!(r.poll(), Some(Recorded::Cancelled));
        let r = recorder();
        let shift_escape = KeyCombo {
            mods: Modifiers::SHIFT,
            key: Key::Vk(VK_ESCAPE),
        };
        r.press(shift_escape);
        assert_eq!(r.poll(), Some(Recorded::Combo(shift_escape)));
    }
}
