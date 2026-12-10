//! Popup menus, e.g. for an entry of the task bar. Drawn by Tessera in the
//! colours of its task bar (not by Windows), into one layered window that
//! holds the menu and the submenu open in it.
//!
//! [`popup`] blocks like `TrackPopupMenu`: it runs its own message loop
//! until an entry is chosen or the menu is closed (a press beside it, Esc,
//! another window taking the focus). The pure parts (sizes, places,
//! moving the selection) are below the window code and tested.

use std::cell::RefCell;

use tessera_core::config::Color;
use tessera_core::geometry::{Rect, scale_px};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::DirectWrite::{DWRITE_FONT_WEIGHT_NORMAL, IDWriteTextFormat};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, VK_DOWN, VK_ESCAPE, VK_F10, VK_LEFT, VK_MENU,
    VK_RETURN, VK_RIGHT, VK_SPACE, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DispatchMessageW, GetMessageW, KillTimer, MSG, PostQuitMessage,
    SetForegroundWindow, SetTimer, TranslateMessage, WA_INACTIVE, WM_ACTIVATE, WM_CANCELMODE,
    WM_CAPTURECHANGED, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_TIMER,
};
use windows::core::w;

use crate::layered::{LayeredWindow, Options};

/// A line of a menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Entry {
        /// What [`popup`] returns when it is chosen; not 0.
        id: u32,
        label: String,
        checked: bool,
        enabled: bool,
    },
    Separator,
    Submenu {
        label: String,
        items: Vec<Item>,
    },
}

impl Item {
    pub fn entry(id: u32, label: impl Into<String>) -> Self {
        Self::Entry {
            id,
            label: label.into(),
            checked: false,
            enabled: true,
        }
    }

    fn label(&self) -> &str {
        match self {
            Self::Entry { label, .. } | Self::Submenu { label, .. } => label,
            Self::Separator => "",
        }
    }

    /// Can be selected: an entry that is enabled, or a submenu.
    fn selectable(&self) -> bool {
        match self {
            Self::Entry { enabled, .. } => *enabled,
            Self::Submenu { items, .. } => !items.is_empty(),
            Self::Separator => false,
        }
    }
}

/// How a menu looks: the colours of the task bar it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub background: Color,
    pub highlight: Color,
    pub dpi: u32,
}

const WHITE: Color = Color::rgb(255, 255, 255);
/// The pointer resting this long on an entry opens its submenu (or closes
/// the one open beside another entry); passing over entries on the way to
/// a submenu does not close it.
const SUBMENU_MS: u32 = 250;
const SUBMENU_TIMER: usize = 1;

/// Shows a menu at a point on the screen and returns the id of the chosen
/// entry (`None`: closed without a choice).
///
/// Blocks until the menu is closed; messages are still dispatched
/// meanwhile. The menu takes the focus for that time; `owner` gets it
/// afterwards, the caller gives it on from there.
pub fn popup(owner: HWND, x: i32, y: i32, items: &[Item], style: &Style) -> Option<u32> {
    if items.is_empty() || MENU.with(|m| m.borrow().is_some()) {
        return None;
    }
    let window = LayeredWindow::new(Options {
        class: w!("Tessera.Menu"),
        title: w!("Tessera menu"),
        click_through: false,
        topmost: true,
        activatable: true,
        wndproc: Some(wndproc),
        user_data: 0,
    })
    .ok()?;
    let hwnd = window.hwnd();
    let metrics = Metrics::new(style.dpi);
    let format = window
        .text_format(
            12.5 * style.dpi as f32 / 96.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            false,
        )
        .ok()?;
    let mut menu = Menu {
        window,
        format,
        style: *style,
        metrics,
        bounds: work_area_at(x, y),
        levels: Vec::new(),
        origin: (0, 0),
        pending: None,
        done: None,
    };
    menu.open_root(items, x, y);
    menu.draw();
    MENU.with(|m| *m.borrow_mut() = Some(menu));

    // SAFETY: own window; the capture lets a press beside the menu close
    // it, the focus lets it take keys.
    unsafe {
        let _ = SetForegroundWindow(hwnd);
        SetCapture(hwnd);
    }
    let mut quit = None;
    let mut msg = MSG::default();
    while MENU.with(|m| m.borrow().as_ref().is_some_and(|m| m.done.is_none())) {
        // SAFETY: standard message loop on the thread that owns the windows.
        unsafe {
            let got = GetMessageW(&mut msg, None, 0, 0).0;
            if got <= 0 {
                quit = Some(msg.wParam.0 as i32);
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    let menu = MENU.with(|m| m.borrow_mut().take());
    // SAFETY: own windows; the capture is ours to give up.
    unsafe {
        if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
        let _ = KillTimer(Some(hwnd), SUBMENU_TIMER);
        let _ = SetForegroundWindow(owner);
        if let Some(code) = quit {
            // The main loop is to end too.
            PostQuitMessage(code);
        }
    }
    // The window goes with it.
    menu.and_then(|m| m.done).flatten()
}

thread_local! {
    /// The menu shown, for its window procedure.
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
}

/// The work area of the monitor at a point.
fn work_area_at(x: i32, y: i32) -> Rect {
    // SAFETY: pure queries; `info` is a local output buffer.
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let r = info.rcWork;
            Rect::from_ltrb(r.left, r.top, r.right, r.bottom)
        } else {
            Rect::new(x - 2000, y - 2000, 4000, 4000)
        }
    }
}

/// A menu or submenu that is open.
struct Level {
    items: Vec<Item>,
    rect: Rect,
    selected: Option<usize>,
    /// In the menu before: the entry this submenu belongs to.
    parent: Option<usize>,
}

struct Menu {
    window: LayeredWindow,
    format: IDWriteTextFormat,
    style: Style,
    metrics: Metrics,
    /// The work area of the monitor the menu is on.
    bounds: Rect,
    levels: Vec<Level>,
    /// Top left of the window in screen coordinates.
    origin: (i32, i32),
    /// Entry (level, index) the pointer rests on, whose submenu opens (or
    /// whose level loses its submenu) when the timer fires.
    pending: Option<(usize, usize)>,
    /// `Some` once closed: the id chosen, if any.
    done: Option<Option<u32>>,
}

impl Menu {
    fn size_of(&self, items: &[Item]) -> (i32, i32) {
        let widths: Vec<i32> = items
            .iter()
            .map(|item| {
                self.window
                    .text_width(item.label(), &self.format)
                    .map_or(0, |w| w.ceil() as i32)
            })
            .collect();
        panel_size(items, &widths, &self.metrics)
    }

    fn open_root(&mut self, items: &[Item], x: i32, y: i32) {
        let size = self.size_of(items);
        self.levels = vec![Level {
            items: items.to_vec(),
            rect: place_root((x, y), size, self.bounds),
            selected: None,
            parent: None,
        }];
    }

    /// Opens the submenu of entry `row` of level `level` (closing deeper
    /// ones); with `select`, its first entry is selected (keyboard).
    fn open_submenu(&mut self, level: usize, row: usize, select: bool) {
        self.levels.truncate(level + 1);
        let parent = &self.levels[level];
        let Some(Item::Submenu { items, .. }) = parent.items.get(row) else {
            return;
        };
        let items = items.clone();
        let parent_rect = parent.rect;
        let row_rect = row_rects(&parent.items, parent_rect, &self.metrics)[row];
        self.levels[level].selected = Some(row);
        let size = self.size_of(&items);
        let rect = place_submenu(parent_rect, row_rect, size, self.bounds, &self.metrics);
        let selected = if select {
            step(&items, None, true)
        } else {
            None
        };
        self.levels.push(Level {
            items,
            rect,
            selected,
            parent: Some(row),
        });
    }

    fn set_timer(&mut self, at: Option<(usize, usize)>) {
        self.pending = at;
        let hwnd = self.window.hwnd();
        // SAFETY: own window.
        unsafe {
            if at.is_some() {
                SetTimer(Some(hwnd), SUBMENU_TIMER, SUBMENU_MS, None);
            } else {
                let _ = KillTimer(Some(hwnd), SUBMENU_TIMER);
            }
        }
    }

    fn on_timer(&mut self) {
        let pending = self.pending.take();
        self.set_timer(None);
        let Some((level, row)) = pending else {
            return;
        };
        if level >= self.levels.len() {
            return;
        }
        let is_submenu = matches!(
            self.levels[level].items.get(row),
            Some(Item::Submenu { .. })
        );
        if is_submenu {
            self.open_submenu(level, row, false);
        } else {
            self.levels.truncate(level + 1);
        }
    }

    fn on_move(&mut self, x: i32, y: i32) {
        let Some((level, row)) = hit(&self.levels, &self.metrics, x, y) else {
            return;
        };
        // Back in a submenu: its entry in the menu before stays selected.
        for l in 1..=level {
            self.levels[l - 1].selected = self.levels[l].parent;
        }
        let Some(row) = row else {
            return;
        };
        let item = &self.levels[level].items[row];
        let selectable = item.selectable();
        let wants = matches!(item, Item::Submenu { .. }) && selectable;
        self.levels[level].selected = selectable.then_some(row);
        let open_here = self
            .levels
            .get(level + 1)
            .is_some_and(|sub| sub.parent == Some(row));
        let deeper = self.levels.len() > level + 1;
        if open_here {
            self.set_timer(None);
        } else if deeper || wants {
            if self.pending != Some((level, row)) {
                self.set_timer(Some((level, row)));
            }
        } else {
            self.set_timer(None);
        }
    }

    /// A button was released at `x`/`y`.
    fn on_release(&mut self, x: i32, y: i32) {
        if let Some((level, Some(row))) = hit(&self.levels, &self.metrics, x, y) {
            self.choose(level, row);
        }
    }

    /// A button was pressed at `x`/`y`: beside the menu it closes it.
    fn on_press(&mut self, x: i32, y: i32) {
        if hit(&self.levels, &self.metrics, x, y).is_none() {
            self.done = Some(None);
        }
    }

    fn choose(&mut self, level: usize, row: usize) {
        match &self.levels[level].items[row] {
            Item::Entry {
                id, enabled: true, ..
            } => self.done = Some(Some(*id)),
            Item::Submenu { items, .. } if !items.is_empty() => {
                self.set_timer(None);
                self.open_submenu(level, row, false);
            }
            _ => {}
        }
    }

    fn on_key(&mut self, key: u16) {
        let deepest = self.levels.len() - 1;
        let level = &mut self.levels[deepest];
        match key {
            k if k == VK_UP.0 || k == VK_DOWN.0 => {
                level.selected = step(&level.items, level.selected, k == VK_DOWN.0);
                self.set_timer(None);
            }
            k if k == VK_RIGHT.0 => {
                if let Some(row) = level.selected
                    && matches!(level.items[row], Item::Submenu { .. })
                {
                    self.open_submenu(deepest, row, true);
                }
            }
            k if k == VK_LEFT.0 => {
                if deepest > 0 {
                    self.levels.pop();
                }
            }
            k if k == VK_ESCAPE.0 => {
                if deepest > 0 {
                    self.levels.pop();
                } else {
                    self.done = Some(None);
                }
            }
            k if k == VK_RETURN.0 || k == VK_SPACE.0 => {
                if let Some(row) = level.selected {
                    if matches!(level.items[row], Item::Submenu { .. }) {
                        self.open_submenu(deepest, row, true);
                    } else {
                        self.choose(deepest, row);
                    }
                }
            }
            k if k == VK_MENU.0 || k == VK_F10.0 => self.done = Some(None),
            _ => {}
        }
    }

    fn draw(&mut self) {
        let Some(area) = self.levels.iter().map(|l| l.rect).reduce(|a, b| {
            Rect::from_ltrb(
                a.x.min(b.x),
                a.y.min(b.y),
                a.right().max(b.right()),
                a.bottom().max(b.bottom()),
            )
        }) else {
            return;
        };
        self.origin = (area.x, area.y);
        let (levels, metrics, style, format) =
            (&self.levels, &self.metrics, self.style, &self.format);
        let result = self.window.present(area, |p| {
            let s = metrics.scale;
            for level in levels {
                p.fill(level.rect, style.background, 1.0, metrics.radius)?;
                p.stroke(level.rect, WHITE, 0.16, 1.0, metrics.radius)?;
                let rows = row_rects(&level.items, level.rect, metrics);
                for (i, (item, row)) in level.items.iter().zip(&rows).enumerate() {
                    let (_, cy) = row.center();
                    let cy = cy as f32;
                    if let Item::Separator = item {
                        p.line(
                            ((row.x + metrics.padding) as f32, cy),
                            ((row.right() - metrics.padding) as f32, cy),
                            WHITE,
                            0.15,
                            1.0,
                        )?;
                        continue;
                    }
                    if level.selected == Some(i) {
                        p.fill(*row, style.highlight, 0.55, metrics.radius / 2.0)?;
                    }
                    let alpha = if item.selectable() { 1.0 } else { 0.4 };
                    let text = Rect::new(
                        row.x + metrics.text_left,
                        row.y,
                        row.width - metrics.text_left - metrics.text_right,
                        row.height,
                    );
                    p.text(item.label(), text, format, WHITE, alpha)?;
                    if let Item::Entry { checked: true, .. } = item {
                        let cx = (row.x + metrics.text_left / 2) as f32;
                        p.line(
                            (cx - 4.5 * s, cy),
                            (cx - 1.5 * s, cy + 3.0 * s),
                            WHITE,
                            alpha,
                            1.6 * s,
                        )?;
                        p.line(
                            (cx - 1.5 * s, cy + 3.0 * s),
                            (cx + 4.5 * s, cy - 4.0 * s),
                            WHITE,
                            alpha,
                            1.6 * s,
                        )?;
                    }
                    if let Item::Submenu { .. } = item {
                        let ax = (row.right() - metrics.text_right / 2) as f32;
                        p.line(
                            (ax - 2.0 * s, cy - 4.0 * s),
                            (ax + 2.0 * s, cy),
                            WHITE,
                            alpha,
                            1.4 * s,
                        )?;
                        p.line(
                            (ax + 2.0 * s, cy),
                            (ax - 2.0 * s, cy + 4.0 * s),
                            WHITE,
                            alpha,
                            1.4 * s,
                        )?;
                    }
                }
            }
            Ok(())
        });
        if let Err(e) = result {
            tracing::warn!("Menu not drawn: {e:#}");
            self.done = Some(None);
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let handled = MENU.with(|m| {
        // Busy (a message sent while drawing): nothing of ours to do.
        let Ok(mut slot) = m.try_borrow_mut() else {
            return false;
        };
        let Some(menu) = slot.as_mut() else {
            return false;
        };
        if menu.done.is_some() {
            return false;
        }
        let point = || {
            let x = i32::from(lparam.0 as u16 as i16);
            let y = i32::from((lparam.0 >> 16) as u16 as i16);
            (menu.origin.0 + x, menu.origin.1 + y)
        };
        let before = (
            menu.levels.len(),
            menu.levels.iter().map(|l| l.selected).collect::<Vec<_>>(),
        );
        match msg {
            WM_MOUSEMOVE => {
                let (x, y) = point();
                menu.on_move(x, y);
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
                let (x, y) = point();
                menu.on_press(x, y);
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                let (x, y) = point();
                menu.on_release(x, y);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => menu.on_key(wparam.0 as u16),
            WM_TIMER if wparam.0 == SUBMENU_TIMER => menu.on_timer(),
            WM_ACTIVATE if u32::from(wparam.0 as u16) == WA_INACTIVE => menu.done = Some(None),
            WM_CANCELMODE => menu.done = Some(None),
            WM_CAPTURECHANGED if lparam.0 != hwnd.0 as isize => menu.done = Some(None),
            _ => return false,
        }
        let after = (
            menu.levels.len(),
            menu.levels.iter().map(|l| l.selected).collect::<Vec<_>>(),
        );
        if menu.done.is_none() && after != before {
            menu.draw();
        }
        true
    });
    if handled {
        return LRESULT(0);
    }
    // SAFETY: forwarding to the default procedure.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

// ----- Sizes, places, selection ------------------------------------------------

/// Sizes in physical pixels for a dpi.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Metrics {
    scale: f32,
    row: i32,
    separator: i32,
    /// Room around the entries.
    padding: i32,
    /// Room before the label (for the check mark) and after it (for the
    /// arrow of a submenu).
    text_left: i32,
    text_right: i32,
    min_width: i32,
    radius: f32,
}

impl Metrics {
    fn new(dpi: u32) -> Self {
        let px = |v: u32| scale_px(v, dpi);
        let scale = dpi as f32 / 96.0;
        Self {
            scale,
            row: px(28),
            separator: px(9),
            padding: px(4),
            text_left: px(28),
            text_right: px(28),
            min_width: px(150),
            radius: 6.0 * scale,
        }
    }
}

fn row_height(item: &Item, m: &Metrics) -> i32 {
    match item {
        Item::Separator => m.separator,
        _ => m.row,
    }
}

/// Size of a menu whose labels are `widths` wide.
fn panel_size(items: &[Item], widths: &[i32], m: &Metrics) -> (i32, i32) {
    let text = widths.iter().copied().max().unwrap_or(0);
    let width = (text + m.text_left + m.text_right).max(m.min_width) + 2 * m.padding;
    let height = items.iter().map(|i| row_height(i, m)).sum::<i32>() + 2 * m.padding;
    (width, height)
}

/// The rects of the entries of a menu at `rect`.
fn row_rects(items: &[Item], rect: Rect, m: &Metrics) -> Vec<Rect> {
    let mut y = rect.y + m.padding;
    items
        .iter()
        .map(|item| {
            let height = row_height(item, m);
            let row = Rect::new(rect.x + m.padding, y, rect.width - 2 * m.padding, height);
            y += height;
            row
        })
        .collect()
}

/// Place of a menu of `size` opened at `point`: below and right of it,
/// or above and left where the monitor ends.
fn place_root((x, y): (i32, i32), (w, h): (i32, i32), bounds: Rect) -> Rect {
    let x = if x + w > bounds.right() { x - w } else { x };
    let y = if y + h > bounds.bottom() { y - h } else { y };
    let x = x.min(bounds.right() - w).max(bounds.x);
    let y = y.min(bounds.bottom() - h).max(bounds.y);
    Rect::new(x, y, w, h)
}

/// Place of a submenu of `size` for the entry `row` of the menu `parent`:
/// right of it, level with the entry, or left of it where the monitor
/// ends.
fn place_submenu(parent: Rect, row: Rect, (w, h): (i32, i32), bounds: Rect, m: &Metrics) -> Rect {
    let x = if parent.right() + w > bounds.right() {
        parent.x - w
    } else {
        parent.right()
    };
    let y = row.y - m.padding;
    let x = x.min(bounds.right() - w).max(bounds.x);
    let y = y.min(bounds.bottom() - h).max(bounds.y);
    Rect::new(x, y, w, h)
}

/// The entry under a point: (level, entry), the entry `None` on a
/// separator or the room around the entries; `None` beside all menus.
/// Deeper menus lie on top.
fn hit(levels: &[Level], m: &Metrics, x: i32, y: i32) -> Option<(usize, Option<usize>)> {
    let (index, level) = levels
        .iter()
        .enumerate()
        .rev()
        .find(|(_, l)| l.rect.contains_point(x, y))?;
    let row = row_rects(&level.items, level.rect, m)
        .iter()
        .position(|r| r.contains_point(x, y))
        .filter(|&i| !matches!(level.items[i], Item::Separator));
    Some((index, row))
}

/// The next entry that can be selected after (or before) `from`, around
/// the end; the first (last) one without a selection.
fn step(items: &[Item], from: Option<usize>, down: bool) -> Option<usize> {
    let n = items.len();
    if n == 0 {
        return None;
    }
    let start = match (from, down) {
        (Some(i), true) => i + 1,
        (Some(i), false) => i + n - 1,
        (None, true) => 0,
        (None, false) => n - 1,
    };
    (0..n)
        .map(|k| {
            if down {
                (start + k) % n
            } else {
                (start + n - k) % n
            }
        })
        .find(|&i| items[i].selectable())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<Item> {
        vec![
            Item::entry(1, "Float"),
            Item::Submenu {
                label: "Move to desktop".into(),
                items: vec![Item::entry(100, "Desktop 1")],
            },
            Item::Entry {
                id: 2,
                label: "Here".into(),
                checked: true,
                enabled: false,
            },
            Item::Separator,
            Item::entry(3, "Close"),
        ]
    }

    #[test]
    fn a_menu_is_as_wide_as_its_longest_label() {
        let m = Metrics::new(96);
        let items = items();
        // Short labels: the smallest width.
        assert_eq!(panel_size(&items, &[20, 30, 10, 0, 25], &m).0, 150 + 8);
        // A long one: it and the room before and after it.
        assert_eq!(
            panel_size(&items, &[200, 30, 10, 0, 25], &m).0,
            200 + 56 + 8
        );
        // Four entries and a separator.
        assert_eq!(panel_size(&items, &[0; 5], &m).1, 4 * 28 + 9 + 8);
        // Twice as large at 192 dpi.
        let m2 = Metrics::new(192);
        assert_eq!(panel_size(&items, &[0; 5], &m2).1, 2 * (4 * 28 + 9 + 8));
    }

    #[test]
    fn menus_stay_on_the_monitor() {
        let bounds = Rect::new(0, 32, 1920, 1048);
        // Below and right of the pointer.
        assert_eq!(
            place_root((100, 40), (200, 300), bounds),
            Rect::new(100, 40, 200, 300)
        );
        // At the right edge: left of it; at the bottom: above it.
        assert_eq!(
            place_root((1900, 1000), (200, 300), bounds),
            Rect::new(1700, 700, 200, 300)
        );
        // Monitors left of the primary one have negative coordinates.
        let left = Rect::new(-1920, 0, 1920, 1200);
        assert_eq!(place_root((-1910, 10), (200, 300), left).x, -1910);

        let m = Metrics::new(96);
        let parent = Rect::new(100, 40, 200, 300);
        let row = Rect::new(104, 72, 192, 28);
        // Right of the menu, its first entry level with the entry.
        assert_eq!(
            place_submenu(parent, row, (180, 100), bounds, &m),
            Rect::new(300, 68, 180, 100)
        );
        // No room at the right: left of it.
        let parent = Rect::new(1700, 40, 200, 300);
        assert_eq!(place_submenu(parent, row, (180, 100), bounds, &m).x, 1520);
        // Near the bottom it moves up.
        let low = Rect::new(104, 1050, 192, 28);
        assert_eq!(
            place_submenu(Rect::new(100, 800, 200, 300), low, (180, 100), bounds, &m).y,
            980
        );
    }

    #[test]
    fn the_selection_skips_what_cannot_be_chosen() {
        let items = items();
        assert_eq!(step(&items, None, true), Some(0));
        assert_eq!(step(&items, Some(0), true), Some(1));
        // Past the disabled entry and the separator.
        assert_eq!(step(&items, Some(1), true), Some(4));
        // Around the end.
        assert_eq!(step(&items, Some(4), true), Some(0));
        assert_eq!(step(&items, None, false), Some(4));
        assert_eq!(step(&items, Some(4), false), Some(1));
        assert_eq!(step(&items, Some(0), false), Some(4));
        assert_eq!(step(&[Item::Separator], None, true), None);
    }

    #[test]
    fn entries_are_found_under_the_pointer() {
        let m = Metrics::new(96);
        let root = Level {
            items: items(),
            rect: Rect::new(100, 40, 200, 4 * 28 + 9 + 8),
            selected: None,
            parent: None,
        };
        let sub = Level {
            items: vec![Item::entry(100, "Desktop 1")],
            rect: Rect::new(290, 68, 180, 36),
            selected: None,
            parent: Some(1),
        };
        let levels = vec![root, sub];
        // First entry, then the separator (no entry) and the last one.
        assert_eq!(hit(&levels, &m, 150, 50), Some((0, Some(0))));
        assert_eq!(hit(&levels, &m, 150, 40 + 4 + 3 * 28 + 4), Some((0, None)));
        assert_eq!(
            hit(&levels, &m, 150, 40 + 4 + 3 * 28 + 9 + 5),
            Some((0, Some(4)))
        );
        // The submenu lies on top where they overlap.
        assert_eq!(hit(&levels, &m, 295, 80), Some((1, Some(0))));
        // Beside both.
        assert_eq!(hit(&levels, &m, 600, 80), None);
        assert_eq!(hit(&levels, &m, 50, 50), None);
    }
}
