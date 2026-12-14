//! Popup menus, e.g. for an entry of the task bar. Drawn by Tessera in the
//! colours of its task bar (not by Windows), into one layered window that
//! holds the menu and the submenu open in it.
//!
//! [`popup`] blocks like `TrackPopupMenu`: it runs its own message loop
//! until an entry is chosen or the menu is closed (a press beside it, Esc,
//! another window taking the focus). What a menu is and how it reacts
//! (sizes, places, the selection, submenus) is `menu/model.rs`, shared with
//! Linux; here are the window, the drawing and the message loop.

use std::cell::RefCell;

use tessera_core::config::Color;
use tessera_core::geometry::Rect;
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

mod model;
pub use model::{Item, Style};
use model::{MenuKey, MenuState, SUBMENU_MS, row_rects};

const WHITE: Color = Color::rgb(255, 255, 255);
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
    let format = window
        .text_format(
            12.5 * style.dpi as f32 / 96.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            false,
        )
        .ok()?;
    let state = MenuState::open(items, (x, y), work_area_at(x, y), style.dpi, |label| {
        window
            .text_width(label, &format)
            .map_or(0, |w| w.ceil() as i32)
    });
    let mut menu = Menu {
        window,
        format,
        style: *style,
        state,
        origin: (0, 0),
        timer: None,
    };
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
    while MENU.with(|m| m.borrow().as_ref().is_some_and(|m| m.state.done.is_none())) {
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
    menu.and_then(|m| m.state.done).flatten()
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

struct Menu {
    window: LayeredWindow,
    format: IDWriteTextFormat,
    style: Style,
    state: MenuState,
    /// Top left of the window in screen coordinates.
    origin: (i32, i32),
    /// The entry the submenu timer runs for (`MenuState::pending` when it
    /// was last started).
    timer: Option<(usize, usize)>,
}

impl Menu {
    /// Starts the submenu timer again if the entry it is for changed, or
    /// stops it.
    fn sync_timer(&mut self) {
        if self.timer == self.state.pending {
            return;
        }
        self.timer = self.state.pending;
        let hwnd = self.window.hwnd();
        // SAFETY: own window.
        unsafe {
            if self.timer.is_some() {
                SetTimer(Some(hwnd), SUBMENU_TIMER, SUBMENU_MS, None);
            } else {
                let _ = KillTimer(Some(hwnd), SUBMENU_TIMER);
            }
        }
    }

    fn on_key(&mut self, key: u16) {
        let key = match key {
            k if k == VK_UP.0 => MenuKey::Up,
            k if k == VK_DOWN.0 => MenuKey::Down,
            k if k == VK_RIGHT.0 => MenuKey::Right,
            k if k == VK_LEFT.0 => MenuKey::Left,
            k if k == VK_ESCAPE.0 => MenuKey::Escape,
            k if k == VK_RETURN.0 || k == VK_SPACE.0 => MenuKey::Choose,
            k if k == VK_MENU.0 || k == VK_F10.0 => MenuKey::Close,
            _ => return,
        };
        self.state.on_key(key);
    }

    fn draw(&mut self) {
        let Some(area) = self.state.area() else {
            return;
        };
        self.origin = (area.x, area.y);
        let (levels, metrics, style, format) = (
            &self.state.levels,
            &self.state.metrics,
            self.style,
            &self.format,
        );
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
            self.state.done = Some(None);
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
        if menu.state.done.is_some() {
            return false;
        }
        let point = || {
            let x = i32::from(lparam.0 as u16 as i16);
            let y = i32::from((lparam.0 >> 16) as u16 as i16);
            (menu.origin.0 + x, menu.origin.1 + y)
        };
        let before = menu.state.look();
        match msg {
            WM_MOUSEMOVE => {
                let (x, y) = point();
                menu.state.on_move(x, y);
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
                let (x, y) = point();
                menu.state.on_press(x, y);
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                let (x, y) = point();
                menu.state.on_release(x, y);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => menu.on_key(wparam.0 as u16),
            WM_TIMER if wparam.0 == SUBMENU_TIMER => menu.state.on_timer(),
            WM_ACTIVATE if u32::from(wparam.0 as u16) == WA_INACTIVE => {
                menu.state.done = Some(None);
            }
            WM_CANCELMODE => menu.state.done = Some(None),
            WM_CAPTURECHANGED if lparam.0 != hwnd.0 as isize => {
                menu.state.done = Some(None);
            }
            _ => return false,
        }
        menu.sync_timer();
        if menu.state.done.is_none() && menu.state.look() != before {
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
