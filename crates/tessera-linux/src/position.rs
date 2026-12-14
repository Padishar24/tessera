//! Moving, focusing, minimizing and closing windows.
//!
//! river accepts these changes only inside its manage and render sequences.
//! Each call here changes the shadow model at once (so that the following
//! reads see the result, as with the Win32 calls these replace) and queues
//! what river must be told; the model sends it with the running manage
//! sequence or asks river for the next one (`manage_dirty`). See
//! `river::model` for the details.

use tessera_core::config::{Color, DragModifier};
use tessera_core::geometry::Rect;

use crate::river::{self, model::MinimizeFocus, modifiers};
use crate::window::Window;

/// Moves and sizes `window` so that it fills `rect` (border included). A
/// maximized window is restored first; a fullscreen one goes there when
/// fullscreen ends.
pub fn set_rect(window: Window, rect: Rect) {
    river::with_model(|m| m.set_rect(window.0, rect));
}

/// Places `window` directly below `above` in the stacking order.
pub fn place_below(window: Window, above: Window) {
    river::with_model(|m| m.place_below(window.0, above.0));
}

/// Fills the work area of the window's monitor.
pub fn maximize(window: Window) {
    river::with_model(|m| m.maximize(window.0));
}

/// Hides the window as minimized; the window that had the focus before
/// gets it.
pub fn minimize(window: Window) {
    river::with_model(|m| m.minimize(window.0, MinimizeFocus::Next, false));
}

/// Like [`minimize`]: the focus only moves if this window has it.
pub fn minimize_quietly(window: Window) {
    minimize(window);
}

/// Minimizes without moving the focus, even if this window has it (the
/// caller gives it elsewhere, e.g. when hiding a whole workspace).
pub fn minimize_inactive(window: Window) {
    river::with_model(|m| m.minimize(window.0, MinimizeFocus::Keep, false));
}

/// Shows a minimized window again without giving it the focus.
pub fn show_quietly(window: Window) {
    river::with_model(|m| m.restore(window.0));
}

/// Asks the window to close, like its close button; it may ask about unsaved
/// changes first.
pub fn close(window: Window) {
    river::with_model(|m| m.close(window.0));
}

/// The window with the keyboard focus. Under river it is the one Tessera
/// last focused (river leaves focus entirely to the window manager); clicks
/// focus windows too.
pub fn foreground() -> Option<Window> {
    river::read(|m| m.focused()).map(Window)
}

/// Gives the window the keyboard focus and raises it (restoring it if
/// minimized).
pub fn focus(window: Window) -> bool {
    river::with_model(|m| m.focus(window.0))
}

/// There is no desktop window to focus under river: clears the focus.
pub fn focus_shell() -> bool {
    river::with_model(|m| m.clear_focus());
    river::is_connected()
}

pub fn is_shell(_window: Window) -> bool {
    false
}

/// Where the pointer is, as river last reported it (it reports the position
/// with every manage sequence, and pointer operations update it).
pub fn cursor_pos() -> (i32, i32) {
    river::read(|m| m.cursor_pos()).unwrap_or((0, 0))
}

/// Moves the pointer to the middle of `window` if that is on another monitor
/// than the pointer, so that the next click or turn of the wheel lands where
/// the focus went. Not during a drag. `true` if the pointer moves.
pub fn move_cursor_to(window: Window) -> bool {
    river::with_model(|m| m.move_cursor_to(window.0))
}

/// Is the key held that shows the zones while dragging? river reports the
/// state of Shift, Ctrl and Alt (`river_xkb_bindings_seat_v1`, version 3).
pub fn drag_modifier_held(modifier: DragModifier) -> bool {
    let mask = match modifier {
        DragModifier::Always => return true,
        DragModifier::Shift => modifiers::SHIFT,
        DragModifier::Ctrl => modifiers::CTRL,
        DragModifier::Alt => modifiers::MOD1,
    };
    river::read(|m| m.modifiers()) & mask != 0
}

/// Colors the border river draws around the window; `None` removes it.
pub fn set_border_color(window: Window, color: Option<Color>) {
    river::with_model(|m| m.set_border(window.0, color));
}

/// Only for Win32 handles of the editor's own window; Wayland clients cannot
/// read or set their position.
pub fn raw_window_rect(_hwnd: isize) -> Rect {
    Rect::default()
}

pub fn set_raw_window_rect(_hwnd: isize, _rect: Rect) {}
