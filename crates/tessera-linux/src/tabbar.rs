//! The tabs above a stack of windows.
//!
//! TODO(river): a decoration surface above the stack's window
//! (`get_decoration_above`), drawn into wl_shm.

use tessera_core::config::Color;
use tessera_core::geometry::Rect;

use crate::window::Window;

#[derive(Debug, Clone, PartialEq)]
pub struct Tabs {
    pub rect: Rect,
    pub dpi: u32,
    pub titles: Vec<String>,
    pub windows: Vec<Window>,
    pub active: usize,
    pub background: Color,
    pub highlight: Color,
    pub close_buttons: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabHit {
    Tab(usize),
    Close(usize),
}

pub struct TabBar(());

impl TabBar {
    pub fn new(_id: usize) -> anyhow::Result<Self> {
        Ok(Self(()))
    }

    pub fn show(&mut self, _tabs: Tabs, _above: Window) -> anyhow::Result<()> {
        Ok(())
    }

    pub fn hide(&mut self) {}

    pub fn hit_at(&self, _x: i32) -> Option<TabHit> {
        None
    }
}
