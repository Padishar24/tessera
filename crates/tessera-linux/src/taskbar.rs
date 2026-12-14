//! Tessera's task bar.
//!
//! What a bar shows comes from `tessera-win`'s `taskbar/model.rs`, compiled
//! here as well, so both platforms build bars from the same types.
//!
//! TODO: a layer-shell surface per monitor, drawn into wl_shm. Until then
//! [`TaskBar::new`] fails, and the daemon runs without task bars.

use tessera_core::geometry::Rect;

use crate::menu;
use crate::window::{Surface, Window};

#[path = "../../tessera-win/src/taskbar/model.rs"]
mod model;
pub use model::*;

pub struct TaskBar(());

impl TaskBar {
    pub fn new(_id: usize) -> anyhow::Result<Self> {
        anyhow::bail!(crate::unsupported("Tessera's task bar"))
    }

    pub fn dock(&mut self, monitor: Rect, height: i32) -> Rect {
        Rect::new(monitor.x, monitor.y, monitor.width, height)
    }

    pub fn undock(&mut self) {}

    pub fn forget_registration(&mut self) {}

    pub fn strip(&self) -> Option<Rect> {
        None
    }

    pub fn show(&mut self, _bar: Bar) -> anyhow::Result<()> {
        Ok(())
    }

    pub fn hit_at(&self, _x: i32) -> Option<BarHit> {
        None
    }

    pub fn spot_at(&self, _x: i32) -> Option<Spot> {
        None
    }

    pub fn task_rect(&self, _window: Window) -> Option<Rect> {
        None
    }

    pub fn zone_button_rect(&self, _zone: usize) -> Option<Rect> {
        None
    }

    pub fn indicator_rect(&self, _kind: IndicatorKind) -> Option<Rect> {
        None
    }

    pub fn power_rect(&self) -> Option<Rect> {
        None
    }

    pub fn hwnd(&self) -> Surface {
        Surface::default()
    }

    pub fn menu(&self, _x: i32, _y: i32, _items: &[menu::Item]) -> Option<u32> {
        None
    }
}
