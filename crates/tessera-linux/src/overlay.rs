//! The zones shown while a window is dragged or a layout changes.
//!
//! A click-through shell surface over the monitor, above all windows
//! (`river::surface`), drawn by `render::overlay` at the monitor's scale.
//! As on Windows it is drawn again only when the scene changes. Without a
//! river connection (tests) it only remembers the scene.

use tessera_core::config::Color;
use tessera_core::geometry::Rect;

use crate::render::overlay::draw_overlay;
use crate::river;
use crate::river::surface::{Layer, Surface, scale_rect, scaled_dpi};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    pub zone: Color,
    pub highlight: Color,
    pub opacity: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub monitor: Rect,
    pub dpi: u32,
    pub zones: Vec<Rect>,
    pub highlight: Option<usize>,
    pub preview: Option<Rect>,
    pub style: Style,
}

impl Scene {
    /// The scene in physical pixels at `scale`, for drawing.
    fn scaled(&self, scale: f64) -> Self {
        Self {
            monitor: scale_rect(self.monitor, scale),
            dpi: scaled_dpi(f64::from(self.dpi) / 96.0 * scale),
            zones: self.zones.iter().map(|z| scale_rect(*z, scale)).collect(),
            highlight: self.highlight,
            preview: self.preview.map(|p| scale_rect(p, scale)),
            style: self.style,
        }
    }
}

pub struct ZoneOverlay {
    shown: Option<Scene>,
    /// Created when first shown.
    surface: Option<Surface>,
}

impl ZoneOverlay {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self {
            shown: None,
            surface: None,
        })
    }

    pub fn is_visible(&self) -> bool {
        self.shown.is_some()
    }

    /// Draws the scene and shows the overlay (only on changes).
    pub fn show(&mut self, scene: Scene) -> anyhow::Result<()> {
        if self.shown.as_ref() == Some(&scene) {
            return Ok(());
        }
        if !river::is_connected() {
            self.shown = Some(scene);
            return Ok(());
        }
        let surface = match &mut self.surface {
            Some(surface) => surface,
            None => self.surface.insert(Surface::shell(Layer::Overlay, None)?),
        };
        if scene.monitor.is_empty() {
            surface.hide();
        } else {
            let scale = Surface::scale_at(scene.monitor);
            let pixmap = draw_overlay(&scene.scaled(scale));
            surface.present(scene.monitor, &pixmap)?;
        }
        self.shown = Some(scene);
        Ok(())
    }

    pub fn hide(&mut self) {
        self.shown = None;
        if let Some(surface) = &mut self.surface {
            surface.hide();
        }
    }
}
