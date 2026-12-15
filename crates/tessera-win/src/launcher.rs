//! The app launcher's window: a search field and up to nine results,
//! just below the top of the work area (Tessera's task bar) over a zone; it
//! slides out of that edge when it opens. Unlike Tessera's other displays it takes the
//! keyboard focus, so that typing works as in any text field (dead keys,
//! AltGr); what is typed comes back as [`Event::Launcher`].

use std::cell::Cell;

use tessera_core::config::Color;
use tessera_core::geometry::Rect;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, IDWriteTextFormat,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_BACK, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN,
    VK_SHIFT, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, SC_KEYMENU, WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_KEYDOWN, WM_LBUTTONUP,
    WM_SYSCOMMAND,
};
use windows::core::w;

use crate::events::{self, Event};
use crate::icon::Icon;
use crate::layered::{LayeredWindow, Options};
use crate::position;
use crate::window::Window;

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

#[derive(Default)]
pub struct LauncherWindow {
    window: Option<LayeredWindow>,
    /// Top of the first row and height of a row, relative to the window,
    /// for clicks.
    rows_top: i32,
    row_height: i32,
    rows: usize,
}

thread_local! {
    /// High surrogate of a character outside the BMP, waiting for its low
    /// one (`WM_CHAR` delivers UTF-16 units).
    static SURROGATE: Cell<Option<u16>> = const { Cell::new(None) };
    /// Rows the window shows, for clicks: top, height, count.
    static ROWS: Cell<(i32, i32, usize)> = const { Cell::new((0, 0, 0)) };
}

impl LauncherWindow {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_visible(&self) -> bool {
        self.window.as_ref().is_some_and(LayeredWindow::is_visible)
    }

    /// Draws `view` and shows the window (without the focus, see
    /// [`LauncherWindow::focus`]).
    pub fn show(&mut self, view: &View) -> anyhow::Result<()> {
        if self.window.is_none() {
            self.window = Some(LayeredWindow::new(Options {
                class: w!("Tessera.Launcher"),
                title: w!("Tessera Launcher"),
                click_through: false,
                topmost: true,
                activatable: true,
                wndproc: Some(wndproc),
                user_data: 0,
            })?);
        }
        let window = self.window.as_mut().expect("just created");
        let layout = Layout::new(view);
        let formats = Formats::new(window, layout.scale)?;
        let query_width = if view.query.is_empty() {
            0.0
        } else {
            window.text_width(view.query, &formats.query)?
        };
        let shortcut_width = window.text_width("Ctrl+9", &formats.shortcut)?;
        window.present(layout.shown, |p| {
            let r = layout.rect;
            p.fill(r, view.background, 1.0, layout.radius)?;

            // The search field with a caret after the text.
            let field = layout.field;
            if view.query.is_empty() {
                p.text(view.placeholder, field, &formats.query, WHITE, 0.45)?;
            } else {
                p.text(view.query, field, &formats.query, WHITE, 1.0)?;
            }
            let caret_x = (field.x as f32 + query_width + 1.0).min(field.right() as f32);
            let caret_half = layout.px(13.0) as f32;
            let (_, cy) = field.center();
            p.line(
                (caret_x, cy as f32 - caret_half),
                (caret_x, cy as f32 + caret_half),
                view.highlight,
                1.0,
                layout.px(2.0) as f32,
            )?;

            if view.rows.is_empty() {
                if !view.empty.is_empty() {
                    let line = layout.row(0);
                    let text = Rect::new(
                        line.x + layout.text_left,
                        line.y,
                        line.width - layout.text_left,
                        line.height,
                    );
                    p.text(view.empty, text, &formats.title, WHITE, 0.6)?;
                }
                return Ok(());
            }
            let separator_y = (layout.rows_top - layout.gap / 2) as f32;
            p.line(
                (r.x as f32 + layout.padding as f32, separator_y),
                ((r.right() - layout.padding) as f32, separator_y),
                WHITE,
                0.15,
                1.0,
            )?;
            for (i, row) in view.rows.iter().enumerate() {
                let line = layout.row(i);
                if i == view.selected {
                    p.fill(line, view.highlight, 0.55, layout.px(6.0) as f32)?;
                }
                if let Some(icon) = row.icon {
                    let size = layout.icon;
                    let icon_rect = Rect::new(
                        line.x + layout.px(10.0),
                        line.y + (line.height - size) / 2,
                        size,
                        size,
                    );
                    let bitmap = p.bitmap(icon.width, icon.height, &icon.pixels)?;
                    p.image(&bitmap, icon_rect, 1.0);
                }
                let shortcut_left = line.right() - layout.px(10.0) - shortcut_width.ceil() as i32;
                let text_width = shortcut_left - layout.px(8.0) - line.x - layout.text_left;
                let text_x = line.x + layout.text_left;
                if row.detail.is_empty() {
                    let title = Rect::new(text_x, line.y, text_width, line.height);
                    p.text(row.title, title, &formats.title, WHITE, 1.0)?;
                } else {
                    let half = line.height / 2;
                    let title = Rect::new(text_x, line.y + layout.px(3.0), text_width, half);
                    let detail =
                        Rect::new(text_x, line.y + half, text_width, half - layout.px(3.0));
                    p.text(row.title, title, &formats.title, WHITE, 1.0)?;
                    p.text(row.detail, detail, &formats.detail, WHITE, 0.6)?;
                }
                if view.numbered && i < 9 {
                    let shortcut = Rect::new(
                        shortcut_left,
                        line.y,
                        line.right() - shortcut_left,
                        line.height,
                    );
                    let label = format!("Ctrl+{}", i + 1);
                    p.text(&label, shortcut, &formats.shortcut, WHITE, 0.45)?;
                }
            }
            Ok(())
        })?;
        self.rows_top = layout.rows_top - layout.shown.y;
        self.row_height = layout.row_height;
        self.rows = view.rows.len();
        ROWS.set((self.rows_top, self.row_height, self.rows));
        Ok(())
    }

    /// Gives the launcher the keyboard focus.
    pub fn focus(&self) -> bool {
        self.window
            .as_ref()
            .is_some_and(|w| position::focus(Window(w.hwnd())))
    }

    /// Has the launcher the keyboard focus?
    pub fn has_focus(&self) -> bool {
        self.window
            .as_ref()
            .is_some_and(|w| position::foreground() == Some(Window(w.hwnd())))
    }

    pub fn hide(&mut self) {
        if let Some(window) = &mut self.window {
            window.hide();
        }
        ROWS.set((0, 0, 0));
    }
}

const WHITE: Color = Color::rgb(255, 255, 255);

/// Sizes and positions in physical pixels.
struct Layout {
    scale: f32,
    /// The whole launcher; above the work area while it slides out.
    rect: Rect,
    /// The part of it that is out already: the window.
    shown: Rect,
    field: Rect,
    padding: i32,
    gap: i32,
    rows_top: i32,
    row_height: i32,
    icon: i32,
    text_left: i32,
    radius: f32,
}

impl Layout {
    fn new(view: &View) -> Self {
        let scale = view.dpi as f32 / 96.0;
        let px = |v: f32| (v * scale).round() as i32;
        let area = view.work_area;
        let width = px(680.0).min(area.width - px(40.0)).max(px(200.0));
        let padding = px(10.0);
        let gap = px(10.0);
        let field_height = px(48.0);
        let row_height = px(46.0);
        let lines = if view.rows.is_empty() {
            usize::from(!view.empty.is_empty())
        } else {
            view.rows.len()
        };
        let rows_height = if lines == 0 {
            0
        } else {
            gap + lines as i32 * row_height
        };
        let height = padding * 2 + field_height + rows_height;
        let (anchor_x, _) = view.anchor.center();
        let x = (anchor_x - width / 2).clamp(area.x, (area.right() - width).max(area.x));
        // It comes out of the edge of the work area (the task bar) and stops
        // a little below it; the gap stays transparent.
        let travel = height + px(6.0);
        let out = ((travel as f32 * view.progress.clamp(0.0, 1.0)).round() as i32).clamp(1, travel);
        let y = area.y + out - height;
        let rect = Rect::new(x, y, width, height);
        let shown = Rect::new(x, area.y, width, out);
        let field = Rect::new(
            x + padding + px(10.0),
            y + padding,
            width - 2 * padding - px(20.0),
            field_height,
        );
        Self {
            scale,
            rect,
            shown,
            field,
            padding,
            gap,
            rows_top: y + padding + field_height + gap,
            row_height,
            icon: px(32.0),
            text_left: px(54.0),
            radius: 10.0 * scale,
        }
    }

    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    fn row(&self, index: usize) -> Rect {
        Rect::new(
            self.rect.x + self.padding,
            self.rows_top + index as i32 * self.row_height,
            self.rect.width - 2 * self.padding,
            self.row_height,
        )
    }
}

struct Formats {
    query: IDWriteTextFormat,
    title: IDWriteTextFormat,
    detail: IDWriteTextFormat,
    shortcut: IDWriteTextFormat,
}

impl Formats {
    fn new(window: &LayeredWindow, scale: f32) -> anyhow::Result<Self> {
        Ok(Self {
            query: window.text_format(20.0 * scale, DWRITE_FONT_WEIGHT_NORMAL, false)?,
            title: window.text_format(15.0 * scale, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?,
            detail: window.text_format(11.5 * scale, DWRITE_FONT_WEIGHT_NORMAL, false)?,
            shortcut: window.text_format(12.0 * scale, DWRITE_FONT_WEIGHT_NORMAL, false)?,
        })
    }
}

/// Text on the clipboard, on one line.
pub fn clipboard_text() -> Option<String> {
    // SAFETY: the clipboard is opened and closed here; the memory handle is
    // locked only while it is copied.
    unsafe {
        IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)).ok()?;
        OpenClipboard(None).ok()?;
        let text = GetClipboardData(u32::from(CF_UNICODETEXT.0))
            .ok()
            .and_then(|handle| {
                let memory = windows::Win32::Foundation::HGLOBAL(handle.0);
                let data = GlobalLock(memory) as *const u16;
                if data.is_null() {
                    return None;
                }
                let mut len = 0;
                while *data.add(len) != 0 {
                    len += 1;
                }
                let text = String::from_utf16_lossy(std::slice::from_raw_parts(data, len));
                let _ = GlobalUnlock(memory);
                Some(text)
            });
        let _ = CloseClipboard();
        text.map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
    }
}

fn key_down(vk: i32) -> bool {
    // SAFETY: pure query of the key state of this thread's messages.
    unsafe { GetKeyState(vk) < 0 }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let input = match msg {
        WM_CHAR => {
            let unit = wparam.0 as u16;
            if (0xD800..0xDC00).contains(&unit) {
                SURROGATE.set(Some(unit));
                None
            } else {
                let units = match SURROGATE.take() {
                    Some(high) if (0xDC00..0xE000).contains(&unit) => vec![high, unit],
                    _ => vec![unit],
                };
                char::decode_utf16(units)
                    .next()
                    .and_then(Result::ok)
                    .filter(|c| !c.is_control())
                    .map(LauncherInput::Char)
            }
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl = key_down(i32::from(VK_CONTROL.0));
            let shift = key_down(i32::from(VK_SHIFT.0));
            // AltGr is Ctrl+Alt: AltGr+7 types `{` on a German keyboard.
            let alt = key_down(i32::from(VK_MENU.0));
            let plain_ctrl = ctrl && !alt;
            match vk {
                v if v == VK_ESCAPE.0 => Some(LauncherInput::Key(LauncherKey::Escape)),
                v if v == VK_RETURN.0 => {
                    Some(LauncherInput::Key(LauncherKey::Enter { new: shift }))
                }
                v if v == VK_BACK.0 && plain_ctrl => {
                    Some(LauncherInput::Key(LauncherKey::BackspaceWord))
                }
                v if v == VK_BACK.0 => Some(LauncherInput::Key(LauncherKey::Backspace)),
                v if v == VK_UP.0 || v == VK_PRIOR.0 || (v == VK_TAB.0 && shift) => {
                    Some(LauncherInput::Key(LauncherKey::Up))
                }
                v if v == VK_DOWN.0 || v == VK_NEXT.0 || v == VK_TAB.0 => {
                    Some(LauncherInput::Key(LauncherKey::Down))
                }
                0x31..=0x39 if plain_ctrl => Some(LauncherInput::Pick(usize::from(vk - 0x31))),
                0x56 if plain_ctrl => Some(LauncherInput::Key(LauncherKey::Paste)),
                _ => None,
            }
        }
        // No menu bar: releasing Alt must not enter menu mode, which would
        // swallow the next key.
        WM_SYSCOMMAND if (wparam.0 & 0xFFF0) as u32 == SC_KEYMENU => return LRESULT(0),
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                events::push(Event::Launcher(LauncherInput::Deactivated));
            }
            None
        }
        WM_LBUTTONUP => {
            let y = i32::from((lparam.0 as u32 >> 16) as u16 as i16);
            let (top, height, count) = ROWS.get();
            (height > 0 && y >= top)
                .then(|| ((y - top) / height) as usize)
                .filter(|&i| i < count)
                .map(LauncherInput::Pick)
        }
        _ => None,
    };
    match input {
        Some(input) => {
            events::push(Event::Launcher(input));
            LRESULT(0)
        }
        // SAFETY: forwarding to the default procedure.
        None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
