//! A short text in a small popup, e.g. the reading of an indicator of the
//! task bar while the pointer rests on it. Drawn in the colours of the task
//! bar (`render::taskbar::draw_tooltip`); never takes the focus or a click:
//! a click-through shell surface above the windows ([`Layer::Tooltip`]).

use tessera_core::config::Color;
use tessera_core::geometry::{Rect, scale_px};

use crate::render::taskbar::{draw_tooltip, tooltip_size};
use crate::river;
use crate::river::surface::{Layer, Surface, scale_rect, scaled_dpi};

#[derive(Default)]
pub struct Tooltip {
    /// Made when first shown.
    surface: Option<Surface>,
}

impl Tooltip {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_visible(&self) -> bool {
        self.surface.as_ref().is_some_and(Surface::is_visible)
    }

    /// Shows `text` below `anchor` (above it where the monitor `bounds`
    /// ends), on `background`. Coordinates are logical pixels.
    pub fn show(
        &mut self,
        text: &str,
        anchor: Rect,
        bounds: Rect,
        dpi: u32,
        background: Color,
    ) -> anyhow::Result<()> {
        if !river::is_connected() {
            return Ok(());
        }
        if self.surface.is_none() {
            self.surface = Some(Surface::shell(Layer::Tooltip, None)?);
        }
        let surface = self.surface.as_mut().expect("made above");
        let size = tooltip_size(text, dpi);
        let rect = place(anchor, size, scale_px(4, dpi), bounds);
        let scale = Surface::scale_at(rect);
        let physical = scaled_dpi(f64::from(dpi) / 96.0 * scale);
        let pixmap = draw_tooltip(text, scale_rect(rect, scale), physical, background);
        surface.present(rect, &pixmap)
    }

    pub fn hide(&mut self) {
        if let Some(surface) = &mut self.surface {
            surface.hide();
        }
    }
}

/// Where a popup of `size` goes: centered below `anchor`, moved as far as
/// needed to stay within `bounds`; above it where there is no room below.
/// The same as `tessera-win`'s `preview::place`.
pub(crate) fn place(anchor: Rect, size: (i32, i32), distance: i32, bounds: Rect) -> Rect {
    let x = anchor.x + (anchor.width - size.0) / 2;
    let x = x.min(bounds.right() - size.0).max(bounds.x);
    let below = anchor.bottom() + distance;
    let y = if below + size.1 > bounds.bottom() {
        (anchor.y - distance - size.1).max(bounds.y)
    } else {
        below
    };
    Rect::new(x, y, size.0, size.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popups_go_below_their_anchor_and_stay_on_the_monitor() {
        let bounds = Rect::new(0, 0, 1000, 800);
        let anchor = Rect::new(100, 0, 50, 30);
        assert_eq!(
            place(anchor, (80, 26), 4, bounds),
            Rect::new(85, 34, 80, 26)
        );
        // At the edge: moved in.
        let edge = Rect::new(980, 0, 20, 30);
        assert_eq!(place(edge, (80, 26), 4, bounds).right(), 1000);
        // No room below: above.
        let low = Rect::new(100, 780, 50, 20);
        assert_eq!(place(low, (80, 26), 4, bounds).bottom(), 776);
    }
}
