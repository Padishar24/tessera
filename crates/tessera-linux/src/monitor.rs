//! The monitors (river's outputs).
//!
//! Position and size come from `river_output_v1`, the work area from the
//! layer shell (what bars leave free), connector name and description from
//! `wl_output`, and make, model and EDID serial number from
//! wlr-output-management where the compositor offers it (see
//! `river::model::Model::outputs`).
//!
//! All coordinates are river's logical pixels, already scaled: Tessera's
//! pixel values (gaps, bar heights) must not be scaled again, so every
//! monitor reports 96 dpi. Tessera's own surfaces that need the real scale
//! for sharp drawing get it from `river::output_scale`.

use tessera_core::geometry::Rect;
use tessera_core::monitor_id::{LinuxOutput, MonitorKey, RegisteredMonitor, linux_ids};

use crate::river::{self, model::OutputSnapshot};
use crate::window::Window;

/// Identifies a monitor while it is connected (river's output, numbered by
/// Tessera), like an `HMONITOR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct MonitorHandle(pub u32);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Monitor {
    pub handle: MonitorHandle,
    /// Identifies the physical monitor: by the serial number of its EDID, or
    /// else by make, model and connector (see
    /// `tessera_core::monitor_id::linux_id`).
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

/// The connected monitors. The registry of Windows has no counterpart on
/// Linux; it is ignored.
pub fn enumerate_with(_registry: &[RegisteredMonitor]) -> Vec<Monitor> {
    let (outputs, primary) = river::read(|m| (m.outputs(), m.primary_output()));
    describe_all(&outputs, primary)
}

/// The monitors for river's outputs; identifiers as
/// [`tessera_core::monitor_id::linux_ids`] makes them (by EDID serial number,
/// else make, model and connector, else the bare connector).
fn describe_all(outputs: &[OutputSnapshot], primary: Option<u32>) -> Vec<Monitor> {
    let devices: Vec<String> = outputs
        .iter()
        .map(|o| {
            o.connector
                .clone()
                .unwrap_or_else(|| format!("output-{}", o.id))
        })
        .collect();
    let keys: Vec<LinuxOutput<'_>> = outputs
        .iter()
        .zip(&devices)
        .map(|(o, device)| LinuxOutput {
            make: o.make.as_deref().unwrap_or(""),
            model: o.model.as_deref().unwrap_or(""),
            serial: o.serial.as_deref().unwrap_or(""),
            connector: device,
        })
        .collect();
    let ids = linux_ids(&keys);
    outputs
        .iter()
        .zip(devices)
        .zip(ids)
        .map(|((output, device), (id, model))| {
            let name = model
                .clone()
                .or_else(|| output.description.clone())
                .unwrap_or_else(|| device.clone());
            let internal = ["eDP", "LVDS", "DSI"]
                .iter()
                .any(|prefix| device.starts_with(prefix));
            Monitor {
                handle: MonitorHandle(output.id),
                id,
                path: None,
                name,
                model,
                device,
                rect: output.rect,
                work_area: output.work_area,
                dpi: 96,
                primary: primary == Some(output.id),
                internal,
                cast: false,
                cast_only: false,
            }
        })
        .collect()
}

/// The monitors Windows remembers in its registry; there is no such record
/// on Linux.
pub fn registered() -> Vec<RegisteredMonitor> {
    Vec::new()
}

/// The monitor that contains the middle of the window (else the nearest).
pub fn handle_for_window(window: Window) -> MonitorHandle {
    MonitorHandle(river::read(|m| m.output_of_window(window.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output() -> OutputSnapshot {
        OutputSnapshot {
            id: 3,
            rect: Rect::new(0, 0, 2560, 1440),
            work_area: Rect::new(0, 30, 2560, 1410),
            connector: Some("DP-1".into()),
            description: Some("Dell Inc. DELL U2720Q ABC123 (DP-1)".into()),
            make: Some("Dell Inc.".into()),
            model: Some("DELL U2720Q".into()),
            serial: Some("ABC123".into()),
            scale: 1.5,
        }
    }

    #[test]
    fn identified_by_serial_named_by_make_and_model() {
        let m = &describe_all(&[output()], Some(3))[0];
        assert_eq!(m.handle, MonitorHandle(3));
        assert_eq!(m.id, "OUTPUT#Dell Inc. DELL U2720Q#ABC123");
        assert_eq!(m.model.as_deref(), Some("Dell Inc. DELL U2720Q"));
        assert_eq!(m.name, "Dell Inc. DELL U2720Q");
        assert_eq!(m.device, "DP-1");
        assert_eq!(m.work_area, Rect::new(0, 30, 2560, 1410));
        assert_eq!(m.dpi, 96);
        assert!(m.primary && !m.internal && m.is_identified());
    }

    #[test]
    fn without_serial_the_connector_completes_the_id() {
        let o = OutputSnapshot {
            serial: None,
            ..output()
        };
        let m = &describe_all(&[o], None)[0];
        assert_eq!(m.id, "OUTPUT#Dell Inc. DELL U2720Q##DP-1");
        assert!(!m.primary);
    }

    #[test]
    fn unknown_monitor_is_its_connector_and_laptop_panels_are_internal() {
        let o = OutputSnapshot {
            connector: Some("eDP-1".into()),
            description: None,
            make: None,
            model: None,
            serial: None,
            ..output()
        };
        let m = &describe_all(&[o], None)[0];
        assert_eq!((m.id.as_str(), m.name.as_str()), ("eDP-1", "eDP-1"));
        assert!(m.internal && !m.is_identified());
    }
}
