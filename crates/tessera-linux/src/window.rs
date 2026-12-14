//! Windows of other programs, as river reports them.
//!
//! Every read answers from the shadow model of the river connection
//! (`river::model`), synchronously and without asking river: river reports
//! all changes on its own, and Tessera is the only one that moves windows.

use tessera_core::geometry::Rect;

use crate::river;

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

/// Invisible borders around the visible area of a window. river draws the
/// borders itself (outside the content; the model keeps room for them inside
/// Tessera's rectangle), so a window has no invisible ones.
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
        river::read(|m| m.exists(self.0))
    }

    pub fn title(self) -> String {
        river::read(|m| m.title(self.0))
    }

    /// The Wayland app_id, which stands in for the window class.
    pub fn class(self) -> String {
        river::read(|m| m.app_id(self.0))
    }

    /// The process that created the window, as river reports it; racy (the
    /// number may be reused), so only for display and matching. 0 if unknown.
    pub fn process_id(self) -> u32 {
        river::read(|m| m.pid(self.0)).unwrap_or(0)
    }

    /// The program file of the window's process, via `/proc` (see
    /// [`Window::process_id`] for why this is only a hint).
    pub fn exe_path(self) -> Option<String> {
        let pid = self.process_id();
        if pid == 0 {
            return None;
        }
        std::fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .map(|path| path.to_string_lossy().into_owned())
    }

    /// The parent window (river's `parent`): dialogs and file pickers have one.
    pub fn owner(self) -> Option<Window> {
        river::read(|m| m.parent(self.0)).map(Window)
    }

    /// The app_id as well: rules that match `exe` match it on Linux.
    pub fn exe(self) -> String {
        self.class()
    }

    /// Every window river announced and that is not closed. Minimized
    /// windows count as visible, as on Windows.
    pub fn is_visible(self) -> bool {
        self.exists()
    }

    pub fn is_minimized(self) -> bool {
        river::read(|m| m.is_minimized(self.0))
    }

    /// Maximized, or fullscreen (river places those itself).
    pub fn is_maximized(self) -> bool {
        river::read(|m| m.is_maximized(self.0))
    }

    /// The window manager places every window under river.
    pub fn can_be_moved(self) -> bool {
        true
    }

    /// `false` for windows that want the same minimum and maximum size.
    pub fn is_resizable(self) -> bool {
        river::read(|m| m.is_resizable(self.0))
    }

    pub fn cloak(self) -> Cloak {
        Cloak::None
    }

    /// The window's rectangle including the border river draws around it
    /// (the area Tessera gave it). After `position::set_rect` this is the
    /// new rectangle right away, before river has applied it.
    pub fn rect(self) -> Rect {
        river::read(|m| m.rect(self.0))
    }

    /// The smallest size the window asked for, border included.
    pub fn min_size(self) -> Option<(i32, i32)> {
        river::read(|m| m.min_size(self.0))
    }

    /// No invisible frame: the same as [`Window::rect`].
    pub fn outer_rect(self) -> Option<Rect> {
        self.exists().then(|| self.rect())
    }

    pub fn borders(self) -> Option<Borders> {
        Some(Borders::default())
    }

    /// The rectangle before maximize or fullscreen.
    pub fn normal_rect(self) -> Rect {
        river::read(|m| m.normal_rect(self.0))
    }

    pub fn is_top_level(self) -> bool {
        true
    }

    /// Whether Tessera should manage (tile) the window. Dialogs, file
    /// pickers and other windows with a parent are left alone; river places
    /// them over their parent.
    pub fn manageable(self) -> Result<(), &'static str> {
        if !river::is_connected() {
            return Err("not connected to river");
        }
        if !self.exists() {
            return Err("no longer exists");
        }
        if self.owner().is_some() {
            return Err("has a parent window (dialog/popup)");
        }
        Ok(())
    }
}

/// All windows river has announced, the most recently focused first.
pub fn enumerate() -> Vec<Window> {
    river::read(|m| m.windows())
        .into_iter()
        .map(Window)
        .collect()
}
