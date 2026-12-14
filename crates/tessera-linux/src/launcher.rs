//! The launcher's window: search field and results.
//!
//! TODO(river): a shell surface with the keyboard focus, drawn into wl_shm.

use tessera_core::config::Color;
use tessera_core::geometry::Rect;

use crate::icon::Icon;

/// What was typed into the launcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LauncherInput {
    /// A character for the search field.
    Char(char),
    Key(LauncherKey),
    /// The `n`-th result (0-based) was clicked, or chosen with `Ctrl+n+1`.
    Pick(usize),
    /// The launcher lost the keyboard focus.
    Deactivated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LauncherKey {
    Escape,
    /// `Enter`; with `new`, `Shift+Enter`: start another instance rather
    /// than switch to the running one.
    Enter {
        new: bool,
    },
    Backspace,
    /// `Ctrl+Backspace`: the last word.
    BackspaceWord,
    Up,
    Down,
    /// `Ctrl+V`: text from the clipboard.
    Paste,
}

/// A line of results.
pub struct Row<'a> {
    pub title: &'a str,
    /// Smaller, below the title; empty for none.
    pub detail: &'a str,
    pub icon: Option<&'a Icon>,
}

/// What the launcher shows.
pub struct View<'a> {
    /// Work area of the monitor it appears on: it hangs from its top edge.
    pub work_area: Rect,
    /// Centered over this (the zone), as far as the work area allows.
    pub anchor: Rect,
    /// How far it has slid out, 0.0 – 1.0.
    pub progress: f32,
    pub dpi: u32,
    pub query: &'a str,
    /// Shown while nothing is typed.
    pub placeholder: &'a str,
    pub rows: &'a [Row<'a>],
    /// Shown instead of rows when there are none, e.g. "No app found".
    pub empty: &'a str,
    pub selected: usize,
    pub background: Color,
    pub highlight: Color,
}

#[derive(Default)]
pub struct LauncherWindow(());

impl LauncherWindow {
    pub fn new() -> Self {
        Self(())
    }

    pub fn is_visible(&self) -> bool {
        false
    }

    pub fn show(&mut self, _view: &View) -> anyhow::Result<()> {
        anyhow::bail!(crate::unsupported("The launcher"))
    }

    pub fn focus(&self) -> bool {
        false
    }

    pub fn has_focus(&self) -> bool {
        false
    }

    pub fn hide(&mut self) {}
}

/// Text on the clipboard.
pub fn clipboard_text() -> Option<String> {
    None
}
