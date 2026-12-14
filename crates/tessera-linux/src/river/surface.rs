//! Tessera's own surfaces under river: the zone overlay, the launcher, the
//! window-hint badges and the tab bars.
//!
//! A [`Surface`] is a `wl_surface` with a river role (a shell surface above
//! all windows, or a decoration above one window), a few `wl_shm` buffers
//! and an optional handler for the input it receives. The displays draw a
//! [`Pixmap`] with `crate::render` and hand it to [`Surface::present`] with
//! the rectangle it goes to; [`Surface::hide`] takes it away. Nothing about
//! Wayland leaks into their public APIs.
//!
//! # Frames
//!
//! river accepts the position and stacking of a surface only inside a
//! manage or render sequence, so `present` copies the pixels into a free
//! buffer at once but leaves the rest to the shadow model
//! (`model::Model::present_surface`): in the next sequence the surface is
//! moved, put back on top if windows were raised above it, and its buffer
//! is committed after `sync_next_commit`, so that all of it shows in the
//! same frame. Outside a sequence river is asked for one (`manage_dirty`),
//! like for any other change of Tessera's.
//!
//! # Scale
//!
//! Coordinates are river's logical pixels. For sharp text a display draws
//! at the scale of the output it appears on ([`Surface::scale_at`]: the
//! output's fractional scale where `wp_viewporter` is available, else 1)
//! with [`scale_rect`] and [`scaled_dpi`], and presents the physical-pixel
//! pixmap at its logical rectangle; the viewport maps one onto the other.
//!
//! # Input
//!
//! Shell surfaces with input get clicks ([`SurfaceEvent::Click`]) and, while
//! they have the keyboard focus ([`Surface::focus`]), keys
//! ([`SurfaceEvent::Key`], repeated while held). Surfaces without input are
//! click-through (an empty input region).

use tessera_core::geometry::Rect;
use tiny_skia::Pixmap;

use super::model::SurfaceKind;
use crate::window::Window;

/// Stacking of the shell surfaces among each other: higher layers stay
/// above lower ones (the launcher above hint badges above the zone
/// overlay); all are above every window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    Overlay = 0,
    Hints = 1,
    Launcher = 2,
}

/// A mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

/// A key pressed while a surface had the keyboard focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    /// The xkb keysym with the current modifiers and layout (0: none).
    pub keysym: u32,
    /// The character the key types, if any (ignoring Ctrl).
    pub ch: Option<char>,
    /// The evdev key code, independent of the layout.
    pub code: u32,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// Input to a surface, for its handler.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SurfaceEvent {
    /// The surface got the keyboard focus.
    Focused,
    /// The surface lost the keyboard focus.
    Unfocused,
    /// A key was pressed (or repeats while held).
    Key(Key),
    /// A key was released.
    KeyReleased { code: u32 },
    /// A button was released over the surface at `x`, `y` (logical pixels
    /// relative to its top left corner).
    Click { x: f64, y: f64, button: Button },
}

/// What handles a surface's input.
pub type Handler = Box<dyn FnMut(SurfaceEvent)>;

/// One of Tessera's surfaces, see the module documentation. Destroyed when
/// dropped.
pub struct Surface {
    id: u32,
}

impl Surface {
    /// A shell surface above all windows, in `layer`. With `handler` it
    /// takes clicks and can take the keyboard; without, it is click-through.
    pub fn shell(layer: Layer, handler: Option<Handler>) -> anyhow::Result<Self> {
        Self::create(SurfaceKind::Shell { layer: layer as u8 }, handler)
    }

    /// A decoration drawn above `window`: it moves with the window in the
    /// same frame. Fails if the window is gone.
    pub fn decoration(window: Window, handler: Option<Handler>) -> anyhow::Result<Self> {
        Self::create(SurfaceKind::Decoration { window: window.0 }, handler)
    }

    fn create(kind: SurfaceKind, handler: Option<Handler>) -> anyhow::Result<Self> {
        if !super::is_connected() {
            anyhow::bail!("not connected to river");
        }
        let id = super::with_model(|m| m.add_surface(kind));
        let input = handler.is_some();
        let created = super::with_conn(|c| c.create_surface(id, kind, input))
            .unwrap_or_else(|| Err(anyhow::anyhow!("not connected to river")));
        if let Err(e) = created {
            super::with_model(|m| m.remove_surface(id));
            return Err(e);
        }
        if let Some(handler) = handler {
            super::set_handler(id, handler);
        }
        Ok(Self { id })
    }

    /// The scale to draw at for a surface at `rect` (logical pixels): the
    /// scale of the output under it, or 1 without `wp_viewporter`.
    pub fn scale_at(rect: Rect) -> f64 {
        if super::with_conn(|c| c.has_viewporter()).unwrap_or(false) {
            super::read(|m| m.scale_at(rect))
        } else {
            1.0
        }
    }

    /// Shows `pixmap` (physical pixels) at `rect` (logical pixels, global;
    /// for a decoration too, it then keeps its place relative to the
    /// window) with the next frame.
    pub fn present(&mut self, rect: Rect, pixmap: &Pixmap) -> anyhow::Result<()> {
        super::with_conn(|c| c.stage_buffer(self.id, pixmap, rect.width, rect.height))
            .unwrap_or_else(|| Err(anyhow::anyhow!("not connected to river")))?;
        super::with_model(|m| m.present_surface(self.id, rect));
        Ok(())
    }

    /// Moves the surface to `rect` with the next frame and shows it, with
    /// the pixels it showed last (`rect` must have the size they were
    /// presented at).
    pub fn move_to(&mut self, rect: Rect) {
        super::with_model(|m| m.present_surface(self.id, rect));
    }

    /// Hides the surface with the next frame; it loses the keyboard focus.
    pub fn hide(&mut self) {
        super::with_model(|m| m.hide_surface(self.id));
    }

    pub fn is_visible(&self) -> bool {
        super::read(|m| m.surface_visible(self.id))
    }

    /// Gives the (shown) shell surface the keyboard focus with the next
    /// manage sequence; the focused window gets it back when the surface is
    /// hidden. `false` if that is not possible (hidden, no seat).
    pub fn focus(&self) -> bool {
        super::with_model(|m| m.focus_surface(self.id))
    }

    /// Has the surface the keyboard focus (or is it about to get it)?
    pub fn has_focus(&self) -> bool {
        super::read(|m| m.surface_has_focus(self.id))
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        super::forget_surface(self.id);
    }
}

/// `r` scaled by `scale` (logical to physical pixels), its edges rounded
/// so that adjacent rectangles stay adjacent.
pub fn scale_rect(r: Rect, scale: f64) -> Rect {
    let edge = |v: i32| (f64::from(v) * scale).round() as i32;
    let (left, top) = (edge(r.x), edge(r.y));
    Rect::new(left, top, edge(r.right()) - left, edge(r.bottom()) - top)
}

/// `r` in physical pixels back in logical pixels.
pub fn unscale_rect(r: Rect, scale: f64) -> Rect {
    scale_rect(r, 1.0 / scale)
}

/// The DPI to draw with at `scale` (96 is 1.0, as on Windows).
pub fn scaled_dpi(scale: f64) -> u32 {
    (96.0 * scale).round().max(1.0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaling_keeps_adjacent_rectangles_adjacent() {
        let a = scale_rect(Rect::new(0, 0, 3, 10), 1.5);
        let b = scale_rect(Rect::new(3, 0, 3, 10), 1.5);
        assert_eq!(a.right(), b.x);
        assert_eq!(
            scale_rect(Rect::new(10, 20, 30, 40), 2.0),
            Rect::new(20, 40, 60, 80)
        );
        assert_eq!(
            unscale_rect(Rect::new(20, 40, 60, 80), 2.0),
            Rect::new(10, 20, 30, 40)
        );
        assert_eq!(scaled_dpi(1.25), 120);
    }
}
