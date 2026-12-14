//! Moving, focusing, minimizing and closing windows.
//!
//! TODO(river): queue these as requests for river's next manage/render
//! sequence (`propose_dimensions`, `set_position`, `focus_window`, `hide`,
//! `close`, `set_borders`) and request one with `manage_dirty`.

use tessera_core::config::{Color, DragModifier};
use tessera_core::geometry::Rect;

use crate::window::Window;

pub fn set_rect(_window: Window, _rect: Rect) {}

pub fn place_below(_window: Window, _above: Window) {}

pub fn maximize(_window: Window) {}

pub fn minimize(_window: Window) {}

pub fn minimize_quietly(_window: Window) {}

pub fn minimize_inactive(_window: Window) {}

pub fn show_quietly(_window: Window) {}

pub fn close(_window: Window) {}

pub fn foreground() -> Option<Window> {
    None
}

pub fn focus(_window: Window) -> bool {
    false
}

/// There is no desktop window to focus under river: clears the focus.
pub fn focus_shell() -> bool {
    false
}

pub fn is_shell(_window: Window) -> bool {
    false
}

pub fn cursor_pos() -> (i32, i32) {
    (0, 0)
}

pub fn move_cursor_to(_window: Window) -> bool {
    false
}

pub fn drag_modifier_held(_modifier: DragModifier) -> bool {
    false
}

pub fn set_border_color(_window: Window, _color: Option<Color>) {}

/// Only for Win32 handles of the editor's own window; Wayland clients cannot
/// read or set their position.
pub fn raw_window_rect(_hwnd: isize) -> Rect {
    Rect::default()
}

pub fn set_raw_window_rect(_hwnd: isize, _rect: Rect) {}
