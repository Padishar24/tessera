//! The launcher's window: search field and results.
//!
//! A shell surface in the top layer (`river::surface`), drawn by
//! `render::launcher` at the monitor's scale. Like on Windows, showing it
//! does not give it the keyboard; [`LauncherWindow::focus`] does (river's
//! `focus_shell_surface` in the next manage sequence), and hiding it gives
//! the keyboard back to the focused window.
//!
//! Input reaches the daemon as [`Event::Launcher`], as on Windows:
//! - keys typed while it has the keyboard, translated by [`translate_key`]
//!   (the same keys as the Windows window procedure, including key repeat);
//! - a click on a result row: [`LauncherInput::Pick`];
//! - losing the keyboard while shown (a click on a window, a new window, a
//!   lock screen): [`LauncherInput::Deactivated`].
//!
//! [`clipboard_text`] reads the clipboard for Ctrl+V.

use std::cell::Cell;
use std::io::Read;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use tessera_core::config::Color;
use tessera_core::geometry::Rect;

use crate::events::{self, Event};
use crate::icon::Icon;
use crate::render::launcher::draw_launcher;
use crate::river;
use crate::river::surface::{
    Button, Key, Layer, Surface, SurfaceEvent, scale_rect, scaled_dpi, unscale_rect,
};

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
    /// The rows show their shortcut (`Ctrl+1` …); the window switcher's
    /// do not.
    pub numbered: bool,
    pub background: Color,
    pub highlight: Color,
}

/// What the input handler needs to know about the launcher as shown.
#[derive(Default)]
struct Shown {
    visible: Cell<bool>,
    /// Top of the first row relative to the surface, row height (both in
    /// physical pixels) and number of rows, for clicks.
    rows: Cell<(i32, i32, usize)>,
    /// Physical pixels per logical pixel.
    scale: Cell<f64>,
}

impl Shown {
    /// The row under a click at `y` (logical, relative to the surface), as
    /// `render::launcher::LauncherFrame::row_at` computes it.
    fn row_at(&self, y: f64) -> Option<usize> {
        let (top, height, count) = self.rows.get();
        let y = (y * self.scale.get()).floor() as i32;
        (height > 0 && y >= top)
            .then(|| ((y - top) / height) as usize)
            .filter(|&i| i < count)
    }
}

#[derive(Default)]
pub struct LauncherWindow {
    /// Created when first shown.
    surface: Option<Surface>,
    shown: Rc<Shown>,
}

impl LauncherWindow {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_visible(&self) -> bool {
        self.surface.as_ref().is_some_and(Surface::is_visible)
    }

    /// Draws `view` and shows the window (without the focus, see
    /// [`LauncherWindow::focus`]).
    pub fn show(&mut self, view: &View) -> anyhow::Result<()> {
        if !river::is_connected() {
            anyhow::bail!("The launcher needs the river connection");
        }
        let surface = match &mut self.surface {
            Some(surface) => surface,
            None => {
                let shown = self.shown.clone();
                self.surface.insert(Surface::shell(
                    Layer::Launcher,
                    Some(Box::new(move |event| on_input(&shown, event))),
                )?)
            }
        };
        let scale = Surface::scale_at(view.work_area);
        let physical = View {
            work_area: scale_rect(view.work_area, scale),
            anchor: scale_rect(view.anchor, scale),
            dpi: scaled_dpi(f64::from(view.dpi) / 96.0 * scale),
            ..*view
        };
        let frame = draw_launcher(&physical);
        let rect = unscale_rect(frame.rect, scale);
        if rect.is_empty() {
            surface.hide();
        } else {
            surface.present(rect, &frame.pixmap)?;
        }
        self.shown
            .rows
            .set((frame.rows_top, frame.row_height, frame.rows));
        self.shown.scale.set(scale);
        self.shown.visible.set(true);
        Ok(())
    }

    /// Gives the launcher the keyboard focus.
    pub fn focus(&self) -> bool {
        self.surface.as_ref().is_some_and(Surface::focus)
    }

    /// Has the launcher the keyboard focus?
    pub fn has_focus(&self) -> bool {
        self.surface.as_ref().is_some_and(Surface::has_focus)
    }

    /// Hides the launcher; the focused window gets the keyboard back.
    pub fn hide(&mut self) {
        self.shown.visible.set(false);
        self.shown.rows.set((0, 0, 0));
        if let Some(surface) = &mut self.surface {
            surface.hide();
        }
    }
}

/// Input to the launcher's surface.
fn on_input(shown: &Shown, event: SurfaceEvent) {
    let input = match event {
        SurfaceEvent::Key(key) => translate_key(&key),
        SurfaceEvent::Click {
            y,
            button: Button::Left,
            ..
        } => shown.row_at(y).map(LauncherInput::Pick),
        // Hiding it takes the keyboard away too; that is no deactivation.
        SurfaceEvent::Unfocused if shown.visible.get() => Some(LauncherInput::Deactivated),
        _ => None,
    };
    if let Some(input) = input {
        events::push(Event::Launcher(input));
    }
}

/// xkb keysyms the launcher reacts to (`xkbcommon-keysyms.h`).
mod keysyms {
    pub const BACKSPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const RETURN: u32 = 0xff0d;
    pub const ESCAPE: u32 = 0xff1b;
    pub const UP: u32 = 0xff52;
    pub const DOWN: u32 = 0xff54;
    pub const PRIOR: u32 = 0xff55;
    pub const NEXT: u32 = 0xff56;
    pub const KP_ENTER: u32 = 0xff8d;
    pub const KP_UP: u32 = 0xff97;
    pub const KP_DOWN: u32 = 0xff99;
    pub const KP_PRIOR: u32 = 0xff9a;
    pub const KP_NEXT: u32 = 0xff9b;
    /// Shift+Tab.
    pub const ISO_LEFT_TAB: u32 = 0xfe20;
    pub const LOWER_V: u32 = 0x76;
    pub const UPPER_V: u32 = 0x56;
}

/// evdev codes of the digit keys 1 and 9 (`KEY_1`, `KEY_9`).
const KEY_1: u32 = 2;
const KEY_9: u32 = 10;

/// What a key press means to the launcher, exactly as the Windows window
/// procedure decides: Escape, Enter (Shift+Enter: a new instance),
/// Backspace (Ctrl: a word), Up/Down (also Page Up/Down, Tab and
/// Shift+Tab), Ctrl+1 … Ctrl+9 to pick a row and Ctrl+V to paste; else the
/// character the key types, unless Ctrl or Alt is held.
///
/// Ctrl+digit goes by the key's position (the digit row), like the virtual
/// keys `1` … `9` on Windows, so it works on layouts whose digits need
/// Shift (AZERTY). Ctrl+V goes by the keysym; xkb falls back to the Latin
/// keysym with Ctrl held on non-Latin layouts.
pub fn translate_key(key: &Key) -> Option<LauncherInput> {
    use keysyms::*;
    let plain_ctrl = key.ctrl && !key.alt;
    let input = match key.keysym {
        ESCAPE => LauncherInput::Key(LauncherKey::Escape),
        RETURN | KP_ENTER => LauncherInput::Key(LauncherKey::Enter { new: key.shift }),
        BACKSPACE if plain_ctrl => LauncherInput::Key(LauncherKey::BackspaceWord),
        BACKSPACE => LauncherInput::Key(LauncherKey::Backspace),
        UP | KP_UP | PRIOR | KP_PRIOR | ISO_LEFT_TAB => LauncherInput::Key(LauncherKey::Up),
        TAB if key.shift => LauncherInput::Key(LauncherKey::Up),
        DOWN | KP_DOWN | NEXT | KP_NEXT | TAB => LauncherInput::Key(LauncherKey::Down),
        _ if plain_ctrl && (KEY_1..=KEY_9).contains(&key.code) => {
            LauncherInput::Pick((key.code - KEY_1) as usize)
        }
        LOWER_V | UPPER_V if plain_ctrl => LauncherInput::Key(LauncherKey::Paste),
        _ if key.ctrl || key.alt => return None,
        _ => LauncherInput::Char(key.ch.filter(|c| !c.is_control())?),
    };
    Some(input)
}

/// How long `wl-paste` may take.
const WL_PASTE_TIMEOUT: Duration = Duration::from_secs(1);

/// Text on the clipboard, on one line (runs of white space become one
/// space, as on Windows).
///
/// Read with river's data control (see `river::clipboard_text`), which
/// needs neither the keyboard focus nor an input serial. If river does not
/// offer it, `wl-paste` (wl-clipboard) is tried.
pub fn clipboard_text() -> Option<String> {
    let text = match river::clipboard_text() {
        Ok(text) => text,
        Err(_) => wl_paste(),
    }?;
    Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// The clipboard's text from `wl-paste`, if installed and quick.
fn wl_paste() -> Option<String> {
    let mut child = Command::new("wl-paste")
        .args(["--no-newline", "--type", "text"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + WL_PASTE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut text = String::new();
    child.stdout.take()?.read_to_string(&mut text).ok()?;
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(keysym: u32, ch: Option<char>, code: u32) -> Key {
        Key {
            keysym,
            ch,
            code,
            shift: false,
            ctrl: false,
            alt: false,
        }
    }

    fn ctrl(mut k: Key) -> Key {
        k.ctrl = true;
        k
    }

    fn shift(mut k: Key) -> Key {
        k.shift = true;
        k
    }

    #[test]
    fn keys_translate_like_on_windows() {
        use keysyms::*;
        let k = |keysym| key(keysym, None, 0);
        assert_eq!(
            translate_key(&k(ESCAPE)),
            Some(LauncherInput::Key(LauncherKey::Escape))
        );
        assert_eq!(
            translate_key(&k(RETURN)),
            Some(LauncherInput::Key(LauncherKey::Enter { new: false }))
        );
        assert_eq!(
            translate_key(&shift(k(KP_ENTER))),
            Some(LauncherInput::Key(LauncherKey::Enter { new: true }))
        );
        assert_eq!(
            translate_key(&k(BACKSPACE)),
            Some(LauncherInput::Key(LauncherKey::Backspace))
        );
        assert_eq!(
            translate_key(&ctrl(k(BACKSPACE))),
            Some(LauncherInput::Key(LauncherKey::BackspaceWord))
        );
        for up in [UP, PRIOR, ISO_LEFT_TAB] {
            assert_eq!(
                translate_key(&k(up)),
                Some(LauncherInput::Key(LauncherKey::Up))
            );
        }
        assert_eq!(
            translate_key(&shift(k(TAB))),
            Some(LauncherInput::Key(LauncherKey::Up))
        );
        for down in [DOWN, NEXT, TAB] {
            assert_eq!(
                translate_key(&k(down)),
                Some(LauncherInput::Key(LauncherKey::Down))
            );
        }
    }

    #[test]
    fn ctrl_digits_pick_by_position_and_ctrl_v_pastes() {
        // Ctrl+1 on QWERTY and on AZERTY (where the key types `&`).
        assert_eq!(
            translate_key(&ctrl(key(0x31, Some('1'), 2))),
            Some(LauncherInput::Pick(0))
        );
        assert_eq!(
            translate_key(&ctrl(key(0x26, Some('&'), 2))),
            Some(LauncherInput::Pick(0))
        );
        assert_eq!(
            translate_key(&ctrl(key(0x39, Some('9'), 10))),
            Some(LauncherInput::Pick(8))
        );
        assert_eq!(
            translate_key(&ctrl(key(0x76, Some('v'), 47))),
            Some(LauncherInput::Key(LauncherKey::Paste))
        );
        assert_eq!(
            translate_key(&shift(ctrl(key(0x56, Some('V'), 47)))),
            Some(LauncherInput::Key(LauncherKey::Paste))
        );
    }

    #[test]
    fn characters_are_typed_without_ctrl_and_alt() {
        assert_eq!(
            translate_key(&key(0x61, Some('a'), 30)),
            Some(LauncherInput::Char('a'))
        );
        assert_eq!(
            translate_key(&shift(key(0x41, Some('A'), 30))),
            Some(LauncherInput::Char('A'))
        );
        // AltGr is not Alt under xkb: `@` on a German keyboard.
        assert_eq!(
            translate_key(&key(0x40, Some('@'), 16)),
            Some(LauncherInput::Char('@'))
        );
        // Digits without Ctrl are typed.
        assert_eq!(
            translate_key(&key(0x31, Some('1'), 2)),
            Some(LauncherInput::Char('1'))
        );
        assert_eq!(translate_key(&ctrl(key(0x61, Some('a'), 30))), None);
        let mut alt = key(0x61, Some('a'), 30);
        alt.alt = true;
        assert_eq!(translate_key(&alt), None);
        // Keys without a character (F1) and control characters are not.
        assert_eq!(translate_key(&key(0xffbe, None, 59)), None);
        assert_eq!(translate_key(&key(0xffff, Some('\u{7f}'), 111)), None);
    }

    #[test]
    fn clicks_pick_the_row_under_them() {
        let shown = Shown::default();
        shown.rows.set((60, 40, 3));
        shown.scale.set(2.0);
        // Logical 30 is physical 60: the first row.
        assert_eq!(shown.row_at(30.0), Some(0));
        assert_eq!(shown.row_at(29.0), None);
        assert_eq!(shown.row_at(50.0), Some(1));
        assert_eq!(shown.row_at(89.5), Some(2));
        assert_eq!(shown.row_at(90.0), None);
    }
}
