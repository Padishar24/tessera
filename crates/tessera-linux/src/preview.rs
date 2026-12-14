//! The picture of a window over its task bar entry.
//!
//! TODO: ext-image-copy-capture of the window.

use tessera_core::config::Color;
use tessera_core::geometry::Rect;

use crate::window::Window;

pub struct Preview(());

impl Preview {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self(()))
    }

    pub fn source(&self) -> Option<Window> {
        None
    }

    pub fn show(
        &mut self,
        _source: Window,
        _anchor: Rect,
        _bounds: Rect,
        _dpi: u32,
        _background: Color,
    ) -> bool {
        false
    }

    pub fn hide(&mut self) {}
}
