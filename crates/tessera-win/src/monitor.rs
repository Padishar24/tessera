//! Monitors with a stable identifier.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::mem::size_of;

use tessera_core::geometry::Rect;
use tessera_core::monitor_id::{
    MonitorKey, RegisteredMonitor, Reported, edid_serial, model_of, stable_ids,
};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Device_IDW, CM_Get_Parent, CM_LOCATE_DEVNODE_PHANTOM, CM_Locate_DevNodeW, CR_SUCCESS,
    MAX_DEVICE_ID_LEN,
};
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED,
    DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME,
    DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
    QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{ERROR_SUCCESS, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MONITORINFOEXW, MonitorFromWindow,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_BINARY, RegCloseKey, RegEnumKeyExW,
    RegGetValueW, RegOpenKeyExW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::{BOOL, HSTRING, PWSTR};

use crate::window::Window;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Monitor {
    pub handle: HMONITOR,
    /// Identifies the physical monitor: by the serial number of its EDID,
    /// the same on every port, or else by its device path (see
    /// [`tessera_core::monitor_id::stable_ids`]). Only the GDI name while
    /// neither is known.
    pub id: String,
    /// Device path as Windows reports it; depends on the port. `None`
    /// right after docking and at times for the laptop panel.
    pub path: Option<String>,
    /// Display name, e.g. `DELL U2720Q`.
    pub name: String,
    /// Model code from the EDID, e.g. `DELD12C`; recognizes the monitor
    /// when its identifier changes (another port without a serial number)
    /// or is not known yet (see [`tessera_core::monitor_id`]).
    pub model: Option<String>,
    /// GDI device name, e.g. `\\.\DISPLAY1`.
    pub device: String,
    pub rect: Rect,
    pub work_area: Rect,
    pub dpi: u32,
    pub primary: bool,
    /// The built-in panel of a laptop.
    pub internal: bool,
    /// Shown on a Miracast receiver, alone or duplicated on a screen of
    /// its own: what is on it can be seen by others.
    pub cast: bool,
    /// Shown only on a Miracast receiver (extended, or "second screen
    /// only").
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
    /// GDI name that stands in for it?
    pub fn is_identified(&self) -> bool {
        self.id != self.device
    }
}

/// Stable identification of a monitor from the display config API.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct TargetInfo {
    /// Device path, empty if unknown.
    path: String,
    name: String,
    model: Option<String>,
    /// The laptop's own panel.
    internal: bool,
    /// One of its targets is a Miracast receiver.
    cast: bool,
    /// All of its targets are.
    cast_only: bool,
}

impl TargetInfo {
    /// A source shown on two targets (duplicated): the identity of the
    /// real monitor wins over a cast, and that of the laptop's own panel
    /// over a projector, so that it stays the same while a presentation
    /// runs. Otherwise the one Windows reports a device path for, and of
    /// two such always the same one.
    fn merge(self, other: TargetInfo) -> TargetInfo {
        let (cast, cast_only) = (self.cast || other.cast, self.cast_only && other.cast_only);
        let rank = |t: &TargetInfo| (!t.cast_only, t.internal, !t.path.is_empty());
        let keep = match rank(&other).cmp(&rank(&self)) {
            Ordering::Greater => other,
            Ordering::Equal if other.path < self.path => other,
            _ => self,
        };
        TargetInfo {
            cast,
            cast_only,
            ..keep
        }
    }
}

/// Output technologies of a laptop's own panel.
fn is_internal(technology: DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY) -> bool {
    [
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS,
    ]
    .contains(&technology)
}

/// All active monitors, the primary one first, then from left to right.
pub fn enumerate() -> Vec<Monitor> {
    enumerate_with(&registered())
}

/// [`enumerate`] with the monitors from [`registered`].
pub fn enumerate_with(registry: &[RegisteredMonitor]) -> Vec<Monitor> {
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
    let reported: Vec<Reported<'_>> = monitors
        .iter()
        .map(|m| Reported {
            path: m.path.as_deref(),
            model: m.model.as_deref(),
            device: &m.device,
        })
        .collect();
    let ids = stable_ids(&reported, registry);
    for (monitor, id) in monitors.iter_mut().zip(ids) {
        monitor.id = id;
    }
    monitors.sort_by_key(|m| (!m.primary, m.rect.x, m.rect.y));
    monitors
}

/// Registry key with one subkey per model and below that one per port
/// (instance), each with the EDID under `Device Parameters`.
const DISPLAY_DEVICES: &str = r"SYSTEM\CurrentControlSet\Enum\DISPLAY";

/// Every monitor Windows has seen, on every port, with the serial number
/// of its EDID.
pub fn registered() -> Vec<RegisteredMonitor> {
    let mut found = Vec::new();
    let Some(root) = RegKey::open(HKEY_LOCAL_MACHINE, DISPLAY_DEVICES) else {
        return found;
    };
    for model in root.subkeys() {
        let Some(instances) = RegKey::open(root.0, &model) else {
            continue;
        };
        for instance in instances.subkeys() {
            let edid = instances.binary(&format!(r"{instance}\Device Parameters"), "EDID");
            let serial = edid.as_deref().and_then(edid_serial);
            found.push(RegisteredMonitor::new(&model, &instance, serial));
        }
    }
    found
}

/// An open registry key, closed on drop.
struct RegKey(HKEY);

impl RegKey {
    fn open(parent: HKEY, path: &str) -> Option<Self> {
        let mut key = HKEY::default();
        // SAFETY: the result is written to a local handle, closed in Drop.
        let opened = unsafe {
            RegOpenKeyExW(parent, &HSTRING::from(path), Some(0), KEY_READ, &mut key).is_ok()
        };
        opened.then_some(Self(key))
    }

    /// Names of the subkeys.
    fn subkeys(&self) -> Vec<String> {
        let mut names = Vec::new();
        // Key names have at most 255 characters.
        let mut buf = [0u16; 256];
        for index in 0.. {
            let mut len = buf.len() as u32;
            // SAFETY: the buffer and its length in characters match.
            let result = unsafe {
                RegEnumKeyExW(
                    self.0,
                    index,
                    Some(PWSTR(buf.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if result.is_err() {
                break;
            }
            names.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        names
    }

    /// A binary value of the subkey `subkey`.
    fn binary(&self, subkey: &str, value: &str) -> Option<Vec<u8>> {
        // EDIDs have 128 bytes per block, rarely more than four.
        let mut data = vec![0u8; 1024];
        let mut size = data.len() as u32;
        // SAFETY: the buffer and its size in bytes match.
        let read = unsafe {
            RegGetValueW(
                self.0,
                &HSTRING::from(subkey),
                &HSTRING::from(value),
                RRF_RT_REG_BINARY,
                None,
                Some(data.as_mut_ptr().cast()),
                Some(&mut size),
            )
            .is_ok()
        };
        read.then(|| {
            data.truncate(size as usize);
            data
        })
    }
}

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: opened by `RegKey::open`, closed only here.
        let _ = unsafe { RegCloseKey(self.0) };
    }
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
    let path = Some(target.path).filter(|p| !p.is_empty());
    let name = if target.name.is_empty() {
        device.clone()
    } else {
        target.name
    };
    let model = target
        .model
        .or_else(|| path.as_deref().and_then(model_of).map(str::to_owned));
    Some(Monitor {
        handle,
        // Set by `enumerate_with`, which knows all monitors.
        id: device.clone(),
        path,
        name,
        model,
        rect: to_rect(info.monitorInfo.rcMonitor),
        work_area: to_rect(info.monitorInfo.rcWork),
        dpi,
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        device,
        internal: target.internal,
        cast: target.cast,
        cast_only: target.cast_only,
    })
}

/// GDI device name -> device path, display name, model and whether it is
/// cast via the display config API.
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

            if DisplayConfigGetDeviceInfo(&mut source.header) != ERROR_SUCCESS.0 as i32 {
                continue;
            }
            // From the path itself: the name of a receiver that was just
            // connected may not be known yet.
            let technology = path.targetInfo.outputTechnology;
            let mut miracast = technology == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST;
            let internal = is_internal(technology);
            let info = if DisplayConfigGetDeviceInfo(&mut target.header) == ERROR_SUCCESS.0 as i32 {
                let edid_valid = target.flags.Anonymous.value & EDID_IDS_VALID != 0;
                let device_path = wide_to_string(&target.monitorDevicePath);
                // Windows does not always report Miracast as the technology
                // (a receiver behind the Wi-Fi Direct device): the monitor
                // is a child of that device then.
                if !miracast && parent_of(&device_path).is_some_and(|p| is_miracast_parent(&p)) {
                    tracing::debug!(
                        technology = technology.0,
                        path = device_path,
                        "Miracast receiver by its parent device"
                    );
                    miracast = true;
                }
                TargetInfo {
                    path: device_path,
                    name: wide_to_string(&target.monitorFriendlyDeviceName),
                    model: edid_valid
                        .then(|| model_code(target.edidManufactureId, target.edidProductCodeId)),
                    internal,
                    cast: miracast,
                    cast_only: miracast,
                }
            } else {
                TargetInfo {
                    internal,
                    cast: miracast,
                    cast_only: miracast,
                    ..TargetInfo::default()
                }
            };
            let gdi = wide_to_string(&source.viewGdiDeviceName);
            let merged = match names.remove(&gdi) {
                Some(known) => TargetInfo::merge(known, info),
                None => info,
            };
            names.insert(gdi, merged);
        }
    }
    names
}

/// Device instance ID of a monitor from its device interface path:
/// `\\?\DISPLAY#SNY8004#3&32797323&1&UID256#{e6f07b5f-...}` is
/// `DISPLAY\SNY8004\3&32797323&1&UID256`.
fn instance_id(device_path: &str) -> Option<String> {
    let rest = device_path.strip_prefix(r"\\?\")?;
    let (id, guid) = rest.rsplit_once('#')?;
    if !guid.starts_with('{') || id.is_empty() {
        return None;
    }
    Some(id.replace('#', r"\"))
}

/// Instance ID of the parent device of the monitor with this device path.
/// Also of a monitor that is no longer connected.
fn parent_of(device_path: &str) -> Option<String> {
    let id = HSTRING::from(instance_id(device_path)?);
    let (mut node, mut parent) = (0u32, 0u32);
    let mut buf = [0u16; MAX_DEVICE_ID_LEN as usize + 1];
    // SAFETY: output parameters point to local variables; the ID is
    // null-terminated.
    unsafe {
        if CM_Locate_DevNodeW(&mut node, &id, CM_LOCATE_DEVNODE_PHANTOM) != CR_SUCCESS
            || CM_Get_Parent(&mut parent, node, 0) != CR_SUCCESS
            || CM_Get_Device_IDW(parent, &mut buf, 0) != CR_SUCCESS
        {
            return None;
        }
    }
    Some(wide_to_string(&buf))
}

/// The software device Windows shows a Miracast receiver through, e.g.
/// `SWD\WiFiDirect\DE:98:40:F8:D2:71#Miracast`.
fn is_miracast_parent(parent: &str) -> bool {
    let upper = parent.to_ascii_uppercase();
    upper.starts_with(r"SWD\WIFIDIRECT\") || upper.ends_with("#MIRACAST")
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

    fn target(path: &str, miracast: bool) -> TargetInfo {
        TargetInfo {
            path: path.into(),
            name: path.into(),
            model: None,
            internal: false,
            cast: miracast,
            cast_only: miracast,
        }
    }

    #[test]
    fn a_duplicated_laptop_panel_keeps_its_identity() {
        let panel = TargetInfo {
            internal: true,
            ..target("z laptop", false)
        };
        let projector = target("a projector", false);
        for merged in [
            panel.clone().merge(projector.clone()),
            projector.clone().merge(panel.clone()),
        ] {
            assert_eq!(merged.path, "z laptop");
        }
        // Two external monitors: always the same one, whichever comes first.
        let other = target("b monitor", false);
        assert_eq!(projector.clone().merge(other.clone()).path, "a projector");
        assert_eq!(other.clone().merge(projector.clone()).path, "a projector");
        // Not one whose path Windows does not report yet.
        let unknown = target("", false);
        assert_eq!(unknown.clone().merge(other.clone()).path, "b monitor");
        assert_eq!(other.merge(unknown).path, "b monitor");
    }

    #[test]
    fn a_duplicated_cast_keeps_the_identity_of_the_real_monitor() {
        let screen = target("laptop", false);
        let receiver = target("receiver", true);
        for merged in [
            screen.clone().merge(receiver.clone()),
            receiver.clone().merge(screen.clone()),
        ] {
            assert_eq!(merged.path, "laptop");
            assert!(merged.cast);
            assert!(!merged.cast_only);
        }
        // Extended: the receiver is a screen of its own.
        assert!(receiver.cast_only);
        // Two ordinary monitors duplicated: nothing is cast.
        let merged = screen.clone().merge(target("projector", false));
        assert_eq!((merged.path.as_str(), merged.cast), ("laptop", false));
    }

    #[test]
    fn instance_id_from_device_path() {
        assert_eq!(
            instance_id(
                r"\\?\DISPLAY#SNY8004#3&32797323&1&UID256#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
            )
            .as_deref(),
            Some(r"DISPLAY\SNY8004\3&32797323&1&UID256")
        );
        assert_eq!(instance_id(r"\\.\DISPLAY1"), None);
        assert_eq!(instance_id(""), None);
    }

    #[test]
    fn miracast_parent_devices() {
        assert!(is_miracast_parent(
            r"SWD\WiFiDirect\DE:98:40:F8:D2:71#Miracast"
        ));
        assert!(is_miracast_parent(r"SWD\WIFIDIRECT\DE:98:40:F8:D2:71"));
        assert!(!is_miracast_parent(
            r"PCI\VEN_8086&DEV_A7A0&SUBSYS_0B141028&REV_04\3&11583659&0&10"
        ));
        assert!(!is_miracast_parent(r"USB\VID_17E9&PID_6006\1234"));
    }

    /// A Miracast receiver this machine was connected to; it stays known
    /// to Windows as a device that is not connected.
    #[test]
    #[ignore = "needs a machine that was connected to this receiver"]
    fn parent_of_a_known_receiver() {
        let parent = parent_of(
            r"\\?\DISPLAY#SNY8004#3&32797323&1&UID256#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}",
        );
        assert!(
            parent.as_deref().is_some_and(is_miracast_parent),
            "{parent:?}"
        );
    }

    #[test]
    fn model_code_from_edid_ids() {
        // Values as reported for a DELL S3422DWG and a BOE laptop panel.
        assert_eq!(model_code(0xAC10, 0xD12C), "DELD12C");
        assert_eq!(model_code(0xE509, 0x0B44), "BOE0B44");
    }
}
