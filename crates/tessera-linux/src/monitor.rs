//! The monitors (river's outputs).
//!
//! TODO(river): from `river_output_v1` (position, dimensions) and
//! wlr-output-management (make, model, serial number).

use tessera_core::geometry::Rect;
use tessera_core::monitor_id::{MonitorKey, RegisteredMonitor};

use crate::window::Window;

/// Identifies a monitor while it is connected (river's output, numbered by
/// Tessera), like an `HMONITOR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct MonitorHandle(pub u32);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Monitor {
    pub handle: MonitorHandle,
    /// Identifies the physical monitor: by the serial number of its EDID, or
    /// else by make, model and connector.
    pub id: String,
    /// Not known on Linux.
    pub path: Option<String>,
    /// Display name, e.g. `DELL U2720Q`.
    pub name: String,
    /// Make and model from the EDID.
    pub model: Option<String>,
    /// Connector name, e.g. `DP-1`.
    pub device: String,
    pub rect: Rect,
    pub work_area: Rect,
    pub dpi: u32,
    pub primary: bool,
    /// The built-in panel of a laptop (`eDP-*`, `LVDS-*`).
    pub internal: bool,
    /// Miracast does not exist on Linux: always `false`.
    pub cast: bool,
    pub cast_only: bool,
}

impl Monitor {
    pub fn key(&self) -> MonitorKey<'_> {
        MonitorKey {
            id: &self.id,
            model: self.model.as_deref(),
        }
    }

    /// Is the monitor identified, i.e. is [`Monitor::id`] more than the
    /// connector name that stands in for it?
    pub fn is_identified(&self) -> bool {
        self.id != self.device
    }
}

pub fn enumerate() -> Vec<Monitor> {
    enumerate_with(&registered())
}

pub fn enumerate_with(_registry: &[RegisteredMonitor]) -> Vec<Monitor> {
    Vec::new()
}

/// The monitors Windows remembers in its registry; there is no such record
/// on Linux.
pub fn registered() -> Vec<RegisteredMonitor> {
    Vec::new()
}

pub fn handle_for_window(_window: Window) -> MonitorHandle {
    MonitorHandle::default()
}
