//! Icons of windows and apps.
//!
//! TODO: the freedesktop icon theme lookup for the app's `Icon=`.

use crate::window::Window;

/// Icon pixels: premultiplied BGRA, top-down, 4 bytes per pixel.
#[derive(Debug, Clone)]
pub struct Icon {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Icon of `window` for drawing at `size` px on a monitor with `dpi`.
pub fn load(_window: Window, _size: u32, _dpi: u32) -> Option<Icon> {
    None
}
