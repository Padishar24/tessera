//! Screenshots: Windows has its own (Print, Win+Shift+S), so the action
//! `screenshot` opens the Snipping Tool's capture, whatever it is to show.

use tessera_core::action::Shot;
use tessera_core::geometry::Rect;

/// Opens the Snipping Tool's capture bar.
pub fn take(_shot: Shot, _window: Option<Rect>) -> anyhow::Result<()> {
    crate::shell::open("ms-screenclip:")
}
