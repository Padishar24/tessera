//! Monitors with a stable identifier.

use std::collections::HashMap;
use std::mem::size_of;

use tessera_core::geometry::Rect;
use tessera_core::monitor_id::{MonitorKey, model_of};
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
    QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{ERROR_SUCCESS, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MONITORINFOEXW, MonitorFromWindow,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::BOOL;

use crate::window::Window;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Monitor {
    pub handle: HMONITOR,
    /// Device path of the monitor; stays the same across reboots as long as it is
    /// connected to the same port. Falls back to the GDI name.
    pub id: String,
    /// Display name, e.g. `DELL U2720Q`.
    pub name: String,
    /// Model code from the EDID, e.g. `DELD12C`; recognizes the monitor
    /// when its device path changes (other port or dock) or is not known
    /// yet (see [`tessera_core::monitor_id`]).
    pub model: Option<String>,
    /// GDI device name, e.g. `\\.\DISPLAY1`.
    pub device: String,
    pub rect: Rect,
    pub work_area: Rect,
    pub dpi: u32,
    pub primary: bool,
}

impl Monitor {
    pub fn key(&self) -> MonitorKey<'_> {
        MonitorKey {
            id: &self.id,
            model: self.model.as_deref(),
        }
    }

    /// Is [`Monitor::id`] the device path? Right after docking, Windows
    /// may not report it yet; the GDI name then stands in.
    pub fn has_device_path(&self) -> bool {
        self.id != self.device
    }
}

/// Stable identification of a monitor from the display config API.
#[derive(Debug, Clone, Default)]
struct TargetInfo {
    /// Device path, empty if unknown.
    path: String,
    name: String,
    model: Option<String>,
}

/// All active monitors, the primary one first, then from left to right.
pub fn enumerate() -> Vec<Monitor> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        // SAFETY: lparam is the pointer to the Vec from `enumerate`.
        let handles = unsafe { &mut *(lparam.0 as *mut Vec<HMONITOR>) };
        handles.push(monitor);
        true.into()
    }

    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: the Vec lives for the entire synchronous call.
    let _ = unsafe {
        EnumDisplayMonitors(None, None, Some(collect), LPARAM(&raw mut handles as isize))
    };

    let names = display_config_names();
    let mut monitors: Vec<Monitor> = handles
        .into_iter()
        .filter_map(|h| describe(h, &names))
        .collect();
    monitors.sort_by_key(|m| (!m.primary, m.rect.x, m.rect.y));
    monitors
}

/// The monitor on which most of the window lies.
pub fn handle_for_window(window: Window) -> HMONITOR {
    // SAFETY: pure query.
    unsafe { MonitorFromWindow(window.0, MONITOR_DEFAULTTONEAREST) }
}

fn describe(handle: HMONITOR, names: &HashMap<String, TargetInfo>) -> Option<Monitor> {
    let mut info = MONITORINFOEXW {
        monitorInfo: MONITORINFO {
            cbSize: size_of::<MONITORINFOEXW>() as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: cbSize identifies the extended structure.
    let ok = unsafe { GetMonitorInfoW(handle, &raw mut info.monitorInfo).as_bool() };
    if !ok {
        return None;
    }
    let device = wide_to_string(&info.szDevice);

    let (mut dpi, mut dpi_y) = (96, 96);
    // SAFETY: output parameters point to local variables.
    let _ = unsafe { GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) };

    let to_rect = |r: RECT| Rect::from_ltrb(r.left, r.top, r.right, r.bottom);
    let target = names.get(&device).cloned().unwrap_or_default();
    let id = if target.path.is_empty() {
        device.clone()
    } else {
        target.path
    };
    let name = if target.name.is_empty() {
        device.clone()
    } else {
        target.name
    };
    let model = target.model.or_else(|| model_of(&id).map(str::to_owned));
    Some(Monitor {
        handle,
        id,
        name,
        model,
        rect: to_rect(info.monitorInfo.rcMonitor),
        work_area: to_rect(info.monitorInfo.rcWork),
        dpi,
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        device,
    })
}

/// GDI device name -> device path, display name and model via the display
/// config API.
fn display_config_names() -> HashMap<String, TargetInfo> {
    let mut names = HashMap::new();
    let (mut path_count, mut mode_count) = (0u32, 0u32);
    // SAFETY: buffer sizes are queried beforehand and passed exactly.
    unsafe {
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
            != ERROR_SUCCESS
        {
            return names;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            None,
        ) != ERROR_SUCCESS
        {
            return names;
        }
        paths.truncate(path_count as usize);

        for path in &paths {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            source.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            source.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            source.header.adapterId = path.sourceInfo.adapterId;
            source.header.id = path.sourceInfo.id;

            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            target.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            target.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
            target.header.adapterId = path.targetInfo.adapterId;
            target.header.id = path.targetInfo.id;

            if DisplayConfigGetDeviceInfo(&mut source.header) != ERROR_SUCCESS.0 as i32
                || DisplayConfigGetDeviceInfo(&mut target.header) != ERROR_SUCCESS.0 as i32
            {
                continue;
            }
            let edid_valid = target.flags.Anonymous.value & EDID_IDS_VALID != 0;
            names.insert(
                wide_to_string(&source.viewGdiDeviceName),
                TargetInfo {
                    path: wide_to_string(&target.monitorDevicePath),
                    name: wide_to_string(&target.monitorFriendlyDeviceName),
                    model: edid_valid
                        .then(|| model_code(target.edidManufactureId, target.edidProductCodeId)),
                },
            );
        }
    }
    names
}

/// `edidIdsValid` in `DISPLAYCONFIG_TARGET_DEVICE_NAME_FLAGS`.
const EDID_IDS_VALID: u32 = 0x4;

/// Model code as in the device path, e.g. `DELD12C`: three letters of the
/// PNP manufacturer ID (5 bits each, stored big-endian) and the product
/// code in hex.
fn model_code(manufacturer: u16, product: u16) -> String {
    let m = manufacturer.swap_bytes();
    let letter = |shift: u16| char::from(b'A' - 1 + ((m >> shift) & 0x1f) as u8);
    format!("{}{}{}{product:04X}", letter(10), letter(5), letter(0))
}

fn wide_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_code_from_edid_ids() {
        // Values as reported for a DELL S3422DWG and a BOE laptop panel.
        assert_eq!(model_code(0xAC10, 0xD12C), "DELD12C");
        assert_eq!(model_code(0xE509, 0x0B44), "BOE0B44");
    }
}
