//! Windows of other programs, as river reports them.
//!
//! TODO(river): answer from the shadow model of the river connection; until
//! then no window exists.

use tessera_core::geometry::Rect;

/// A toplevel window: river's `river_window_v1`, numbered by Tessera. Only use
/// on the main thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Window(pub u32);

/// A surface of Tessera's own (task bar, overlay) that other calls can name
/// as their owner, like a Win32 window handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Surface(pub u32);

/// Why a window is hidden without being minimized. Under river nothing hides
/// a window but Tessera itself, so this is always [`Cloak::None`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cloak {
    None,
    OtherDesktop,
    Hidden,
}

/// Invisible borders around the visible area of a window. River draws the
/// borders itself, so a window has none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Borders {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Borders {
    pub const fn between(visible: Rect, outer: Rect) -> Self {
        Self {
            left: visible.x - outer.x,
            top: visible.y - outer.y,
            right: outer.right() - visible.right(),
            bottom: outer.bottom() - visible.bottom(),
        }
    }

    pub fn normal_from_maximized(self) -> Self {
        self
    }

    /// Window rectangle whose visible area is `visible`.
    pub const fn grow(self, visible: Rect) -> Rect {
        Rect::new(
            visible.x - self.left,
            visible.y - self.top,
            visible.width + self.left + self.right,
            visible.height + self.top + self.bottom,
        )
    }

    /// Visible area of a window whose rectangle is `outer`.
    pub const fn shrink(self, outer: Rect) -> Rect {
        Rect::new(
            outer.x + self.left,
            outer.y + self.top,
            outer.width - self.left - self.right,
            outer.height - self.top - self.bottom,
        )
    }
}

/// Windows parks minimized windows at -32000; nothing does that here.
pub const fn is_iconic_rect(_rect: Rect) -> bool {
    false
}

impl Window {
    /// For IPC and logs: the window's number.
    pub fn id(self) -> u64 {
        u64::from(self.0)
    }

    pub fn from_id(id: u64) -> Self {
        Self(u32::try_from(id).unwrap_or(u32::MAX))
    }

    pub fn exists(self) -> bool {
        false
    }

    pub fn title(self) -> String {
        String::new()
    }

    /// The Wayland app_id, which stands in for the window class.
    pub fn class(self) -> String {
        String::new()
    }

    /// Wayland does not tell clients the process of a window.
    pub fn process_id(self) -> u32 {
        0
    }

    pub fn exe_path(self) -> Option<String> {
        None
    }

    pub fn owner(self) -> Option<Window> {
        None
    }

    /// The app_id as well: rules that match `exe` match it on Linux.
    pub fn exe(self) -> String {
        self.class()
    }

    pub fn is_visible(self) -> bool {
        false
    }

    pub fn is_minimized(self) -> bool {
        false
    }

    pub fn is_maximized(self) -> bool {
        false
    }

    pub fn can_be_moved(self) -> bool {
        true
    }

    pub fn is_resizable(self) -> bool {
        true
    }

    pub fn cloak(self) -> Cloak {
        Cloak::None
    }

    pub fn rect(self) -> Rect {
        Rect::default()
    }

    pub fn min_size(self) -> Option<(i32, i32)> {
        None
    }

    pub fn outer_rect(self) -> Option<Rect> {
        None
    }

    pub fn borders(self) -> Option<Borders> {
        Some(Borders::default())
    }

    pub fn normal_rect(self) -> Rect {
        self.rect()
    }

    pub fn is_top_level(self) -> bool {
        true
    }

    pub fn manageable(self) -> Result<(), &'static str> {
        Err("not connected to river")
    }
}

/// All windows river has announced.
pub fn enumerate() -> Vec<Window> {
    Vec::new()
}
