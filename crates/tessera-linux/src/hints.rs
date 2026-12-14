//! Badges with the labels of the window hints.
//!
//! One click-through shell surface per badge, above all windows (and above
//! the zone overlay), drawn by `render::hints` at the scale of the monitor
//! the window is on. The keys are typed elsewhere (river key bindings, see
//! `hotkeys`); the badges only show what is left to type.

use tessera_core::config::Color;
use tessera_core::geometry::Rect;

use crate::render::hints::draw_hint;
use crate::river;
use crate::river::surface::{Layer, Surface, scale_rect, scaled_dpi, unscale_rect};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub label: String,
    pub title: String,
    pub window: Rect,
    pub dpi: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HintStyle {
    pub background: Color,
    pub highlight: Color,
}

#[derive(Default)]
pub struct HintOverlay {
    /// Created as needed; the ones not needed now are hidden.
    badges: Vec<Surface>,
}

impl HintOverlay {
    pub fn new() -> Self {
        Self::default()
    }

    /// Shows a badge for every hint whose label starts with `typed`, with
    /// the letters still to be typed.
    pub fn show(&mut self, hints: &[Hint], typed: &str, style: HintStyle) -> anyhow::Result<()> {
        if !river::is_connected() {
            anyhow::bail!("Window hints need the river connection");
        }
        let mut shown = 0;
        for hint in hints {
            let scale = Surface::scale_at(hint.window);
            let physical = Hint {
                window: scale_rect(hint.window, scale),
                dpi: scaled_dpi(f64::from(hint.dpi) / 96.0 * scale),
                ..hint.clone()
            };
            let Some(badge) = draw_hint(&physical, typed, style) else {
                continue;
            };
            if shown == self.badges.len() {
                self.badges.push(Surface::shell(Layer::Hints, None)?);
            }
            self.badges[shown].present(unscale_rect(badge.rect, scale), &badge.pixmap)?;
            shown += 1;
        }
        for badge in self.badges.iter_mut().skip(shown) {
            badge.hide();
        }
        Ok(())
    }

    pub fn hide(&mut self) {
        for badge in &mut self.badges {
            badge.hide();
        }
    }
}
