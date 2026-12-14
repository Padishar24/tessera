//! The zones shown while a window is dragged or a layout changes.
//!
//! TODO(river): a shell surface over the monitor, drawn into wl_shm.

use tessera_core::config::Color;
use tessera_core::geometry::Rect;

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

pub struct ZoneOverlay {
    shown: Option<Scene>,
}

impl ZoneOverlay {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self { shown: None })
    }

    pub fn is_visible(&self) -> bool {
        self.shown.is_some()
    }

    pub fn show(&mut self, scene: Scene) -> anyhow::Result<()> {
        self.shown = Some(scene);
        Ok(())
    }

    pub fn hide(&mut self) {
        self.shown = None;
    }
}
