//! The window switcher (action `switch-window`, Alt+Tab under river): the
//! windows of the current desktop in the order they were used, the one
//! used before selected. Pressing the shortcut again while its modifiers
//! are held selects the next one (with Shift, the one before); letting go
//! of them switches to the selected window. A quick Alt+Tab switches back
//! and forth without showing the list: it only appears if the modifiers are
//! still held after [`SHOW_AFTER_MS`].
//!
//! The list is drawn with the launcher's window, without the keyboard focus
//! (the shortcut's keys keep coming as key bindings); a click on a row
//! switches there.

use std::collections::HashMap;

use platform::icon::{self, Icon};
use platform::launcher::{LauncherInput, LauncherKey, LauncherWindow, Row, View};
use platform::window::{self, Window};
use tessera_core::action::Cycle;

use super::{Mode, SWITCHER_TIMER, Wm};

/// Icons are read at this size and scaled down to the row.
const ICON_SIZE: u32 = 48;
/// How long the modifiers have to be held before the list appears.
const SHOW_AFTER_MS: u32 = 150;
/// Rows shown at most; the selection scrolls through the rest.
const MAX_ROWS: usize = 9;
const PLACEHOLDER: &str = "Switch windows  \u{b7}  let go to switch";

#[derive(Default)]
pub(super) struct Switcher {
    window: LauncherWindow,
    session: Option<Session>,
}

/// The switcher runs: its modifiers are held.
struct Session {
    /// Most recently used first; the focused window, if any, is the first.
    windows: Vec<Window>,
    selected: usize,
    /// The monitor it appears on (identifier).
    monitor: String,
    /// The list is on the screen (after [`SHOW_AFTER_MS`]).
    shown: bool,
    icons: HashMap<Window, Option<Icon>>,
}

/// The selection `steps` away from `selected` among `count`, wrapping.
fn step(selected: usize, count: usize, cycle: Cycle) -> usize {
    match (cycle, count) {
        (_, 0) => 0,
        (Cycle::Next, _) => (selected + 1) % count,
        (Cycle::Prev, _) => (selected + count - 1) % count,
    }
}

/// The rows shown of `count` so that `selected` is among them: a window of
/// at most `max` rows, scrolled as little as possible.
fn visible(count: usize, selected: usize, max: usize) -> std::ops::Range<usize> {
    let start = (selected + 1)
        .saturating_sub(max)
        .min(count.saturating_sub(max));
    start..(start + max).min(count)
}

/// `windows` in the order the switcher lists them: `focused` first, then
/// the `history` from the most recent on, then the others as they are.
fn order(focused: Option<Window>, history: &[Window], others: &[Window]) -> Vec<Window> {
    let mut list: Vec<Window> = Vec::new();
    let candidates = focused
        .into_iter()
        .chain(history.iter().rev().copied())
        .chain(others.iter().copied());
    for window in candidates {
        if !list.contains(&window) {
            list.push(window);
        }
    }
    list
}

impl Wm {
    /// The shortcut was pressed: starts the switcher, or moves its
    /// selection while it runs.
    pub(super) fn switch_window(&mut self, cycle: Cycle) -> Result<(), String> {
        if let Some(session) = &mut self.switcher.session {
            session.selected = step(session.selected, session.windows.len(), cycle);
            if session.shown {
                self.draw_switcher();
            }
            return Ok(());
        }
        self.end_launcher(false);
        self.end_hints();
        let focused = self.focused().filter(|w| self.is_switchable(*w));
        let history: Vec<Window> = self
            .focus_history
            .iter()
            .copied()
            .filter(|w| w.exists() && self.is_switchable(*w))
            .collect();
        // Topmost first: what has not had the focus yet comes in the order
        // it is stacked.
        let others: Vec<Window> = window::enumerate()
            .into_iter()
            .filter(|w| self.is_switchable(*w) && !w.title().trim().is_empty())
            .collect();
        let windows = order(focused, &history, &others);
        if windows.is_empty() {
            return Err("no window to switch to on this desktop".into());
        }
        // From the focused window, one step; without one, the first.
        let selected = match focused {
            Some(_) => step(0, windows.len(), cycle),
            None => 0,
        };
        let monitor = self
            .current_key()
            .map(|key| key.0)
            .ok()
            .or_else(|| self.monitors.first().map(|m| m.id.clone()))
            .unwrap_or_default();
        self.switcher.session = Some(Session {
            windows,
            selected,
            monitor,
            shown: false,
            icons: HashMap::new(),
        });
        self.timers.set(SWITCHER_TIMER, SHOW_AFTER_MS);
        Ok(())
    }

    /// The modifiers are still held: the list appears.
    pub(super) fn show_switcher(&mut self) {
        self.timers.kill(SWITCHER_TIMER);
        let Some(session) = &mut self.switcher.session else {
            return;
        };
        session.shown = true;
        self.draw_switcher();
    }

    /// The modifiers were let go: switches to the selected window.
    pub fn end_switch(&mut self) {
        let Some(session) = self.switcher.session.take() else {
            return;
        };
        self.timers.kill(SWITCHER_TIMER);
        self.switcher.window.hide();
        let Some(&window) = session.windows.get(session.selected) else {
            return;
        };
        if window.exists() && self.focused() != Some(window) {
            self.activate(window);
        }
    }

    /// Ends the switcher without switching.
    pub(super) fn cancel_switch(&mut self) {
        if self.switcher.session.take().is_some() {
            self.timers.kill(SWITCHER_TIMER);
            self.switcher.window.hide();
        }
    }

    pub fn switcher_active(&self) -> bool {
        self.switcher.session.is_some()
    }

    /// Input to the switcher's list: a click on a row switches there.
    pub fn on_switcher_input(&mut self, input: LauncherInput) {
        let Some(session) = &mut self.switcher.session else {
            return;
        };
        match input {
            LauncherInput::Pick(row) => {
                let first = visible(session.windows.len(), session.selected, MAX_ROWS).start;
                if first + row < session.windows.len() {
                    session.selected = first + row;
                    self.end_switch();
                }
            }
            LauncherInput::Key(LauncherKey::Escape) | LauncherInput::Deactivated => {
                self.cancel_switch();
            }
            LauncherInput::Char(_) | LauncherInput::Key(_) => {}
        }
    }

    fn draw_switcher(&mut self) {
        let Some(session) = &mut self.switcher.session else {
            return;
        };
        let Some(monitor) = self
            .monitors
            .iter()
            .find(|m| m.id == session.monitor)
            .or(self.monitors.first())
        else {
            return;
        };
        let range = visible(session.windows.len(), session.selected, MAX_ROWS);
        let shown = &session.windows[range.clone()];
        for &window in shown {
            session
                .icons
                .entry(window)
                .or_insert_with(|| icon::load(window, ICON_SIZE, monitor.dpi));
        }
        let titles: Vec<String> = shown.iter().map(|w| w.title()).collect();
        let details: Vec<String> = shown
            .iter()
            .map(|w| {
                let mut detail = self
                    .windows
                    .get(w)
                    .map(|t| super::launcher::program_name(&t.exe))
                    .unwrap_or_default();
                let state = if w.is_minimized() {
                    Some("minimized")
                } else if self
                    .windows
                    .get(w)
                    .is_some_and(|t| t.mode == Mode::Floating)
                {
                    Some("floating")
                } else {
                    None
                };
                if let Some(state) = state {
                    if !detail.is_empty() {
                        detail.push_str(" \u{b7} ");
                    }
                    detail.push_str(state);
                }
                detail
            })
            .collect();
        let rows: Vec<Row> = shown
            .iter()
            .zip(titles.iter().zip(&details))
            .map(|(window, (title, detail))| Row {
                title,
                detail,
                icon: session.icons.get(window).and_then(Option::as_ref),
            })
            .collect();
        let appearance = &self.config.config.appearance;
        let view = View {
            work_area: monitor.work_area,
            anchor: monitor.work_area,
            progress: 1.0,
            dpi: monitor.dpi,
            query: "",
            placeholder: PLACEHOLDER,
            rows: &rows,
            empty: "",
            selected: session.selected - range.start,
            numbered: false,
            background: appearance.zone_color,
            highlight: appearance.zone_highlight_color,
        };
        if let Err(e) = self.switcher.window.show(&view) {
            tracing::warn!("The window switcher could not be drawn: {e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_wrap_around() {
        assert_eq!(step(0, 3, Cycle::Next), 1);
        assert_eq!(step(2, 3, Cycle::Next), 0);
        assert_eq!(step(0, 3, Cycle::Prev), 2);
        assert_eq!(step(0, 1, Cycle::Next), 0);
        assert_eq!(step(0, 0, Cycle::Prev), 0);
    }

    #[test]
    fn the_selection_stays_visible() {
        assert_eq!(visible(5, 0, 9), 0..5);
        assert_eq!(visible(20, 3, 9), 0..9);
        assert_eq!(visible(20, 8, 9), 0..9);
        assert_eq!(visible(20, 9, 9), 1..10);
        assert_eq!(visible(20, 19, 9), 11..20);
        assert_eq!(visible(0, 0, 9), 0..0);
    }

    #[test]
    fn most_recently_used_first() {
        let w = |id| Window::from_id(id);
        let history = [w(1), w(2), w(3)];
        let others = [w(4), w(3), w(5)];
        assert_eq!(
            order(Some(w(2)), &history, &others),
            [w(2), w(3), w(1), w(4), w(5)]
        );
        assert_eq!(order(None, &[], &others), [w(4), w(3), w(5)]);
    }
}
