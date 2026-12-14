//! Badges with the labels of the window hints.
//!
//! TODO(river): shell surfaces drawn into wl_shm.

use tessera_core::config::Color;
use tessera_core::geometry::Rect;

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
pub struct HintOverlay(());

impl HintOverlay {
    pub fn new() -> Self {
        Self(())
    }

    pub fn show(&mut self, _hints: &[Hint], _typed: &str, _style: HintStyle) -> anyhow::Result<()> {
        anyhow::bail!(crate::unsupported("Window hints"))
    }

    pub fn hide(&mut self) {}
}
