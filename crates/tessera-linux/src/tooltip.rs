//! A tooltip for the task bar.

use tessera_core::config::Color;
use tessera_core::geometry::Rect;

#[derive(Default)]
pub struct Tooltip(());

impl Tooltip {
    pub fn new() -> Self {
        Self(())
    }

    pub fn is_visible(&self) -> bool {
        false
    }

    pub fn show(
        &mut self,
        _text: &str,
        _anchor: Rect,
        _bounds: Rect,
        _dpi: u32,
        _background: Color,
    ) -> anyhow::Result<()> {
        Ok(())
    }

    pub fn hide(&mut self) {}
}
