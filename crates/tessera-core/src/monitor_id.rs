//! Identifying physical monitors, and recognizing one under a different
//! identifier.
//!
//! Windows reports a monitor by its device path, e.g.
//! `\\?\DISPLAY#DELD12C#4&3157e5c&2&UID8263#{e6f07b5f-...}`. The `UID` part
//! depends on the port: the same monitor gets a different path on another
//! docking station or dock output. Right after docking, and at times for
//! the laptop panel, Windows reports no path at all, and the GDI name
//! (`\\.\DISPLAY2`) stands in for it.
//!
//! So a monitor that reports a serial number in its EDID is identified by
//! it, the same on every port: `DISPLAY#DELD12C#GSR6KK3` (see
//! [`stable_ids`]). Windows keeps the EDID of every monitor it has seen in
//! the registry ([`RegisteredMonitor`]), which also tells the serial while
//! the path is missing. Other monitors keep their device path. Where that
//! leaves two identifiers for one monitor, the model code (EDID
//! manufacturer and product, `DELD12C`) serves as a fallback whenever it is
//! unambiguous.
//!
//! # Linux
//!
//! On Linux (river, wlr-output-management) a monitor comes with its
//! connector name (`DP-1`, `eDP-1`, `HDMI-A-2`) and the make, model and
//! serial number that wlroots read from its EDID, e.g. `Dell Inc.`,
//! `DELL U2720Q`, `ABC123`. There is no device path and no registry, so
//! [`linux_id`] builds the identifier from these alone:
//!
//! | known                    | identifier                          |
//! |--------------------------|-------------------------------------|
//! | serial number            | `OUTPUT#Dell Inc. DELL U2720Q#ABC123` |
//! | make or model, no serial | `OUTPUT#Dell Inc. DELL U2720Q##DP-1`  |
//! | nothing                  | `DP-1`                              |
//!
//! The middle part, make and model, is the model key: [`model_of`] returns
//! it, so a monitor whose identifier changed (no serial number, another
//! port) is still recognized by it like a Windows one by its model code.
//! [`serial_of`] returns the serial number of the first form only. With a
//! serial number the identifier is the same on every port, like
//! [`serial_id`] on Windows; without one it includes the connector, like a
//! Windows device path includes the port. The bare connector name stands in
//! while nothing else is known, like the GDI name on Windows. The prefix
//! keeps the forms apart from the Windows ones (a model key is not a model
//! code, so a monitor never gets the same identifier on both systems
//! anyway). Serial numbers that are no serial numbers (empty, `0`,
//! `0x00000000`, `Unknown`, ...) count as missing, see [`linux_id`].

/// Interface class of monitors: the last part of their device paths.
const MONITOR_INTERFACE: &str = "{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";

/// A monitor that Windows has seen at some time, as kept in the registry
/// (`HKLM\SYSTEM\CurrentControlSet\Enum\DISPLAY\<model>\<instance>`): one
/// entry per port it was connected to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredMonitor {
    /// The device path it has on that port.
    pub path: String,
    /// Model code, e.g. `DELD12C`.
    pub model: String,
    /// Serial number from its EDID, if it reports one (see
    /// [`edid_serial`]).
    pub serial: Option<String>,
}

impl RegisteredMonitor {
    pub fn new(model: &str, instance: &str, serial: Option<String>) -> Self {
        Self {
            path: format!(r"\\?\DISPLAY#{model}#{instance}#{MONITOR_INTERFACE}"),
            model: model.to_owned(),
            serial,
        }
    }
}

/// What Windows reports about a connected monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reported<'a> {
    /// Device path; `None` while Windows does not report it.
    pub path: Option<&'a str>,
    /// Model code from the EDID, if known.
    pub model: Option<&'a str>,
    /// GDI name, e.g. `\\.\DISPLAY2`.
    pub device: &'a str,
}

/// Identifier of a monitor that reports a serial number. [`model_of`]
/// takes the model from it, as from a device path.
pub fn serial_id(model: &str, serial: &str) -> String {
    format!("DISPLAY#{model}#{serial}")
}

/// Serial number contained in an identifier made by [`serial_id`] or by
/// [`linux_id`] from a serial number; `None` for device paths, GDI names,
/// connector names and Linux identifiers without a serial number.
pub fn serial_of(id: &str) -> Option<&str> {
    let rest = id
        .strip_prefix("DISPLAY#")
        .or_else(|| id.strip_prefix(LINUX_PREFIX))?;
    let mut parts = rest.split('#');
    let (_model, serial) = (parts.next()?, parts.next()?);
    (parts.next().is_none() && !serial.is_empty()).then_some(serial)
}

/// Identifiers of the connected monitors, in the order given:
///
/// 1. With a serial number: [`serial_id`]. The serial is that of the
///    device path in the registry or, while the path is missing, the one
///    that all registered instances of the model agree on.
/// 2. Otherwise the device path; while it is missing, that of the only
///    registered instance of the model (the laptop panel).
/// 3. Otherwise the GDI name, which only stands in until more is known.
///
/// Two monitors never get the same identifier (two units with the same
/// made-up serial, or a serial guessed from the model): those fall back to
/// what Windows reports for them.
pub fn stable_ids(reported: &[Reported<'_>], registry: &[RegisteredMonitor]) -> Vec<String> {
    let mut ids: Vec<String> = reported.iter().map(|r| stable_id(r, registry)).collect();
    for _ in 0..ids.len() {
        let shared: Vec<usize> = (0..ids.len())
            .filter(|&i| (0..ids.len()).any(|j| j != i && ids[j] == ids[i]))
            .collect();
        if shared.is_empty() {
            break;
        }
        for i in shared {
            let r = reported[i];
            ids[i] = r.path.unwrap_or(r.device).to_owned();
        }
    }
    ids
}

fn stable_id(reported: &Reported<'_>, registry: &[RegisteredMonitor]) -> String {
    fn of_model<'r>(
        registry: &'r [RegisteredMonitor],
        model: &'r str,
    ) -> impl Iterator<Item = &'r RegisteredMonitor> {
        registry
            .iter()
            .filter(move |e| e.model.eq_ignore_ascii_case(model))
    }
    let model = reported.model.or_else(|| reported.path.and_then(model_of));
    let serial = match reported.path {
        Some(path) => registry
            .iter()
            .find(|e| e.path.eq_ignore_ascii_case(path))
            .and_then(|e| Some((e.model.as_str(), e.serial.as_deref()?))),
        None => model.and_then(|model| {
            let mut entries = of_model(registry, model);
            let first = entries.next()?;
            let serial = first.serial.as_deref()?;
            entries
                .all(|e| e.serial.as_deref() == Some(serial))
                .then_some((first.model.as_str(), serial))
        }),
    };
    if let Some((model, serial)) = serial {
        return serial_id(model, serial);
    }
    if let Some(path) = reported.path {
        return path.to_owned();
    }
    if let Some(model) = model {
        let mut entries = of_model(registry, model);
        if let (Some(only), None) = (entries.next(), entries.next()) {
            return only.path.clone();
        }
    }
    reported.device.to_owned()
}

/// The identifier that a stored one stands for today: the device path of a
/// monitor that reports a serial number becomes its [`serial_id`]; anything
/// else stays as it is.
pub fn current_id(stored: &str, registry: &[RegisteredMonitor]) -> String {
    registry
        .iter()
        .find(|e| e.path.eq_ignore_ascii_case(stored))
        .and_then(|e| Some(serial_id(&e.model, e.serial.as_deref()?)))
        .unwrap_or_else(|| stored.to_owned())
}

/// Does the stored identifier `stored` stand for the monitor `id`?
pub fn refers_to(stored: &str, id: &str, registry: &[RegisteredMonitor]) -> bool {
    stored == id || current_id(stored, registry) == id
}

/// Serial number from an EDID: the text of its serial number descriptor
/// (tag `0xFF`). The binary serial of the header is not used: many
/// monitors put 0, 1 or `0x01010101` there.
pub fn edid_serial(edid: &[u8]) -> Option<String> {
    let base = edid.get(..128)?;
    [54, 72, 90, 108].into_iter().find_map(|start| {
        let descriptor = &base[start..start + 18];
        if descriptor[..3] != [0, 0, 0] || descriptor[3] != 0xFF {
            return None;
        }
        let text: String = descriptor[5..]
            .iter()
            .take_while(|&&b| b != b'\n' && b != 0)
            .map(|&b| char::from(b))
            .collect();
        let text = text.trim();
        let printable = text.chars().all(|c| c.is_ascii_graphic() || c == ' ');
        (!text.is_empty() && printable).then(|| text.replace('#', "_"))
    })
}

/// Start of every Linux identifier with more than a connector name (see
/// [`linux_id`]).
const LINUX_PREFIX: &str = "OUTPUT#";

/// What wlr-output-management reports about a connected monitor (an output
/// of river), all as given: an unknown value is an empty string.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinuxOutput<'a> {
    /// Manufacturer from the EDID, e.g. `Dell Inc.` (or the PNP code `DEL`
    /// when wlroots does not know the name).
    pub make: &'a str,
    /// Model from the EDID, e.g. `DELL U2720Q` (or the product code in hex).
    pub model: &'a str,
    /// Serial number from the EDID: the serial number descriptor or, without
    /// one, the binary serial in hex (`0x00000000` and the like).
    pub serial: &'a str,
    /// Connector name, e.g. `DP-1`; unique among the connected monitors.
    pub connector: &'a str,
}

/// Identifier and model key of a monitor on Linux, from what
/// wlr-output-management reports about it:
///
/// - with a serial number `OUTPUT#<make> <model>#<serial>`, the same on
///   every port (a monitor moved from `DP-1` to `DP-2` keeps it);
/// - without one `OUTPUT#<make> <model>##<connector>`, which changes with
///   the port; the model key still recognizes the monitor then, as long as
///   it is unambiguous (see [`match_monitors`]);
/// - with neither make nor model nor serial number just the connector
///   name, which only stands in until more is known (the backend's
///   `is_identified` tells it by `id == connector`).
///
/// The model key (`<make> <model>`, also what [`model_of`] returns for the
/// identifier) is `None` if neither is known. `#` in any of the values
/// becomes `_` (it separates the parts), runs of white space become one
/// space, and make or model `Unknown` count as unknown.
///
/// Serial numbers that do not tell one unit from another count as missing:
/// empty, `Unknown` and the like, and binary serials that monitors are
/// known to leave unset (`0`, `1`, `0x01010101`, all bits set) in any
/// spelling (`0x00000000`, `000000`). Two units with the same made-up
/// serial number are kept apart by [`linux_ids`].
pub fn linux_id(
    make: &str,
    model: &str,
    serial: &str,
    connector: &str,
) -> (String, Option<String>) {
    let key = linux_model_key(make, model);
    let id = match (clean_serial(serial), &key) {
        (Some(serial), key) => format!("{LINUX_PREFIX}{}#{serial}", key.as_deref().unwrap_or("")),
        (None, Some(key)) => format!("{LINUX_PREFIX}{key}##{}", clean_text(connector)),
        (None, None) => connector.to_owned(),
    };
    (id, key)
}

/// Identifiers and model keys of the connected monitors on Linux, in the
/// order given: [`linux_id`] of each, except that two monitors never get
/// the same identifier. Twins with the same made-up serial number (one that
/// [`linux_id`] does not recognize as such) both fall back to the form with
/// the connector, as on Windows to the device path (see [`stable_ids`]).
pub fn linux_ids(outputs: &[LinuxOutput<'_>]) -> Vec<(String, Option<String>)> {
    let mut ids: Vec<(String, Option<String>)> = outputs
        .iter()
        .map(|o| linux_id(o.make, o.model, o.serial, o.connector))
        .collect();
    let shared: Vec<usize> = (0..ids.len())
        .filter(|&i| (0..ids.len()).any(|j| j != i && ids[j].0 == ids[i].0))
        .collect();
    for i in shared {
        let o = outputs[i];
        ids[i] = linux_id(o.make, o.model, "", o.connector);
    }
    ids
}

/// `<make> <model>` of a Linux identifier, whichever of the two is known.
fn linux_model_key(make: &str, model: &str) -> Option<String> {
    let known = |text: &str| {
        let text = clean_text(text);
        (!text.is_empty() && !text.eq_ignore_ascii_case("unknown")).then_some(text)
    };
    match (known(make), known(model)) {
        (Some(make), Some(model)) => Some(format!("{make} {model}")),
        (one, other) => one.or(other),
    }
}

/// The serial number as it goes into an identifier, `None` if it does not
/// tell one unit from another (see [`linux_id`]).
fn clean_serial(serial: &str) -> Option<String> {
    const MISSING: &[&str] = &["unknown", "none", "n/a", "na", "null", "default", "serial"];
    let serial = clean_text(serial);
    if serial.is_empty() || MISSING.iter().any(|m| serial.eq_ignore_ascii_case(m)) {
        return None;
    }
    let digits = serial
        .strip_prefix("0x")
        .or_else(|| serial.strip_prefix("0X"))
        .unwrap_or(&serial);
    let hex = !digits.is_empty() && digits.chars().all(|c| c.is_ascii_hexdigit());
    if hex {
        let significant = digits.trim_start_matches('0');
        let unset = significant.is_empty()
            || significant == "1"
            || significant.eq_ignore_ascii_case("1010101")
            || (digits.len() >= 8 && digits.chars().all(|c| c.eq_ignore_ascii_case(&'f')));
        if unset {
            return None;
        }
    }
    Some(serial)
}

/// A value as it goes into a Linux identifier: printable, without `#`
/// (the separator), white space trimmed and collapsed.
fn clean_text(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .replace('#', "_")
}

/// Model key of a Linux identifier without its prefix: `<key>#<serial>` or
/// `<key>##<connector>`.
fn linux_model_of(rest: &str) -> Option<&str> {
    let parts: Vec<&str> = rest.split('#').collect();
    let well_formed = match parts.as_slice() {
        [_, serial] => !serial.is_empty(),
        [_, serial, connector] => serial.is_empty() && !connector.is_empty(),
        _ => false,
    };
    let model = parts[0];
    (well_formed && !model.is_empty()).then_some(model)
}

/// A monitor as far as matching is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorKey<'a> {
    pub id: &'a str,
    /// Model code, e.g. `DELD12C`.
    pub model: Option<&'a str>,
}

impl<'a> MonitorKey<'a> {
    /// Key of a stored identifier; the model is taken from the device path.
    pub fn from_id(id: &'a str) -> Self {
        Self {
            id,
            model: model_of(id),
        }
    }
}

/// Does the identifier only stand in for a monitor that is not identified
/// yet? On Windows that is a GDI name (`\\.\DISPLAY2`), which goes to
/// whichever monitor Windows enumerates first; on Linux a bare connector
/// name (`DP-1`, `eDP-1`, `HDMI-A-2`), which belongs to the port, not to
/// the monitor (see [`linux_id`]). What is remembered under such an
/// identifier tells nothing about a particular monitor.
pub fn is_stand_in(id: &str) -> bool {
    id.starts_with(r"\\.\") || is_connector_name(id)
}

/// A DRM connector name: letters, optionally further `-`-separated parts,
/// and a number at the end (`DP-1`, `eDP-1`, `HDMI-A-2`, `HEADLESS-1`).
fn is_connector_name(id: &str) -> bool {
    let Some((name, number)) = id.rsplit_once('-') else {
        return false;
    };
    let mut parts = name.split('-');
    !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
        && parts.next().is_some_and(|first| {
            !first.is_empty() && first.bytes().all(|b| b.is_ascii_alphabetic())
        })
        && parts.all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Model code contained in a monitor device path
/// (`\\?\DISPLAY#<model>#...`) or a [`serial_id`], or the model key of a
/// Linux identifier (see [`linux_id`]); `None` for GDI names, connector
/// names and anything else.
pub fn model_of(id: &str) -> Option<&str> {
    if let Some(rest) = id.strip_prefix(LINUX_PREFIX) {
        return linux_model_of(rest);
    }
    let mut parts = id.split('#');
    let prefix = parts.next()?;
    let model = parts.next()?;
    let is_display = prefix
        .len()
        .checked_sub("DISPLAY".len())
        .and_then(|start| prefix.get(start..))
        .is_some_and(|tail| tail.eq_ignore_ascii_case("DISPLAY"));
    (is_display && parts.next().is_some() && !model.is_empty()).then_some(model)
}

/// For each stored monitor, the index of the live monitor it stands for.
///
/// Identical identifiers match first. A stored monitor left over is then
/// matched by model, but only if exactly one stored and exactly one live
/// monitor of that model are left: with two identical monitors whose paths
/// both changed, there is no telling which is which.
pub fn match_monitors(stored: &[MonitorKey<'_>], live: &[MonitorKey<'_>]) -> Vec<Option<usize>> {
    let mut result = vec![None; stored.len()];
    let mut taken = vec![false; live.len()];
    for (i, s) in stored.iter().enumerate() {
        if let Some(j) = (0..live.len()).find(|&j| !taken[j] && live[j].id == s.id) {
            result[i] = Some(j);
            taken[j] = true;
        }
    }
    let same_model = |key: &MonitorKey<'_>, model: &str| {
        key.model.is_some_and(|m| m.eq_ignore_ascii_case(model))
    };
    for i in 0..stored.len() {
        let Some(model) = stored[i].model.filter(|_| result[i].is_none()) else {
            continue;
        };
        let stored_left = (0..stored.len())
            .filter(|&k| result[k].is_none() && same_model(&stored[k], model))
            .count();
        let live_left: Vec<usize> = (0..live.len())
            .filter(|&j| !taken[j] && same_model(&live[j], model))
            .collect();
        if let ([j], 1) = (live_left.as_slice(), stored_left) {
            result[i] = Some(*j);
            taken[*j] = true;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn gdi_names_and_connector_names_stand_in() {
        assert!(is_stand_in(r"\\.\DISPLAY2"));
        for connector in ["DP-1", "eDP-1", "HDMI-A-2", "HEADLESS-1", "DSI-1"] {
            assert!(is_stand_in(connector), "{connector}");
        }
        for id in [
            r"\\?\DISPLAY#DELD12C#4&3157e5c&2&UID8263#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}",
            "DISPLAY#DELD12C#GSR6KK3",
            "OUTPUT#Dell Inc. DELL U2720Q#ABC123",
            "OUTPUT#Dell Inc. DELL U2720Q##DP-1",
            "wide",
            "DP-",
            "-1",
        ] {
            assert!(!is_stand_in(id), "{id}");
        }
    }

    use super::*;

    const S3422_DOCK_A: &str =
        r"\\?\DISPLAY#DELD12C#4&3157e5c&2&UID24648#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const S3422_DOCK_B: &str =
        r"\\?\DISPLAY#DELD12C#4&3157e5c&2&UID8263#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const U2412_DOCK_A: &str =
        r"\\?\DISPLAY#DELA07B#4&3157e5c&2&UID29000#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const U2412_DOCK_B: &str =
        r"\\?\DISPLAY#DELA07B#4&3157e5c&2&UID12615#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const LAPTOP: &str =
        r"\\?\DISPLAY#BOE0B44#4&3157e5c&2&UID8388688#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";

    fn live<'a>(id: &'a str, model: &'a str) -> MonitorKey<'a> {
        MonitorKey {
            id,
            model: Some(model),
        }
    }

    #[test]
    fn model_from_device_path() {
        assert_eq!(model_of(S3422_DOCK_B), Some("DELD12C"));
        assert_eq!(model_of(LAPTOP), Some("BOE0B44"));
        assert_eq!(model_of(r"\\.\DISPLAY2"), None);
        assert_eq!(model_of("A"), None);
        assert_eq!(model_of(r"\\?\USB#VID_1234#x"), None);
        assert_eq!(model_of(r"\\?\DISPLAY##x"), None);
    }

    #[test]
    fn serial_from_serial_id_only() {
        assert_eq!(serial_of(&serial_id("DELD12C", "GSR6KK3")), Some("GSR6KK3"));
        assert_eq!(serial_of(S3422_DOCK_B), None);
        assert_eq!(serial_of(LAPTOP), None);
        assert_eq!(serial_of(r"\\.\DISPLAY2"), None);
        assert_eq!(serial_of("DISPLAY#DELD12C#"), None);
    }

    #[test]
    fn exact_ids_first_then_unambiguous_model() {
        let stored = [S3422_DOCK_A, U2412_DOCK_A, LAPTOP].map(MonitorKey::from_id);
        let now = [
            live(S3422_DOCK_B, "DELD12C"),
            live(U2412_DOCK_B, "DELA07B"),
            live(LAPTOP, "BOE0B44"),
        ];
        assert_eq!(
            match_monitors(&stored, &now),
            vec![Some(0), Some(1), Some(2)]
        );
    }

    #[test]
    fn gdi_fallback_id_matches_by_live_model() {
        // Right after docking: no device path yet, but the EDID model is known.
        let stored = [S3422_DOCK_B, U2412_DOCK_B].map(MonitorKey::from_id);
        let now = [
            live(r"\\.\DISPLAY3", "DELA07B"),
            live(r"\\.\DISPLAY2", "DELD12C"),
        ];
        assert_eq!(match_monitors(&stored, &now), vec![Some(1), Some(0)]);
        // Without a model nothing can be said.
        let unknown = [MonitorKey::from_id(r"\\.\DISPLAY2")];
        assert_eq!(match_monitors(&stored, &unknown), vec![None, None]);
    }

    fn registered(model: &str, instance: &str, serial: Option<&str>) -> RegisteredMonitor {
        RegisteredMonitor::new(model, instance, serial.map(Into::into))
    }

    /// The registry of the laptop this was written on: each Dell on two
    /// dock outputs with the same EDID, a projector seen on two ports.
    fn registry() -> Vec<RegisteredMonitor> {
        vec![
            registered("BOE0B44", "4&3157e5c&2&UID8388688", None),
            registered("DELA07B", "4&3157e5c&2&UID12615", Some("0FFXD48E3DGL")),
            registered("DELA07B", "4&3157e5c&2&UID29000", Some("0FFXD48E3DGL")),
            registered("DELD12C", "4&3157e5c&2&UID24648", Some("GSR6KK3")),
            registered("DELD12C", "4&3157e5c&2&UID8263", Some("GSR6KK3")),
            registered("SNY7105", "3&2ac7ed2f&4&UID256", None),
            registered("SNY7105", "4&3157e5c&2&UID4145", None),
        ]
    }

    fn reported<'a>(path: Option<&'a str>, model: &'a str, device: &'a str) -> Reported<'a> {
        Reported {
            path,
            model: Some(model),
            device,
        }
    }

    #[test]
    fn registered_paths_are_those_windows_reports() {
        assert_eq!(
            registered("BOE0B44", "4&3157e5c&2&UID8388688", None).path,
            LAPTOP
        );
        assert_eq!(
            registered("DELD12C", "4&3157e5c&2&UID8263", None).path,
            S3422_DOCK_B
        );
    }

    #[test]
    fn a_monitor_with_a_serial_number_is_the_same_on_every_port() {
        let registry = registry();
        let id = |path| stable_ids(&[reported(path, "DELD12C", r"\\.\DISPLAY2")], &registry);
        assert_eq!(id(Some(S3422_DOCK_A)), ["DISPLAY#DELD12C#GSR6KK3"]);
        assert_eq!(id(Some(S3422_DOCK_B)), ["DISPLAY#DELD12C#GSR6KK3"]);
        // Right after docking: no path yet, but the model has one serial.
        assert_eq!(id(None), ["DISPLAY#DELD12C#GSR6KK3"]);
        assert_eq!(model_of("DISPLAY#DELD12C#GSR6KK3"), Some("DELD12C"));
    }

    #[test]
    fn a_monitor_without_a_serial_number_keeps_its_device_path() {
        let registry = registry();
        // The laptop panel, also while Windows reports no path for it.
        for path in [Some(LAPTOP), None] {
            let ids = stable_ids(&[reported(path, "BOE0B44", r"\\.\DISPLAY1")], &registry);
            assert_eq!(ids, [LAPTOP]);
        }
        // Registered on two ports and no serial: only the path tells.
        let projector = &registry[6].path;
        let ids = stable_ids(
            &[reported(Some(projector), "SNY7105", r"\\.\DISPLAY3")],
            &registry,
        );
        assert_eq!(ids, [projector.as_str()]);
        let ids = stable_ids(&[reported(None, "SNY7105", r"\\.\DISPLAY3")], &registry);
        assert_eq!(ids, [r"\\.\DISPLAY3"]);
        // Nothing known: the GDI name stands in.
        let unknown = Reported {
            path: None,
            model: None,
            device: r"\\.\DISPLAY4",
        };
        assert_eq!(stable_ids(&[unknown], &registry), [r"\\.\DISPLAY4"]);
    }

    #[test]
    fn two_monitors_never_share_an_identifier() {
        // Twins with the same made-up serial.
        let registry = vec![
            registered("ABC0001", "port-a", Some("0000")),
            registered("ABC0001", "port-b", Some("0000")),
        ];
        let (a, b) = (registry[0].path.as_str(), registry[1].path.as_str());
        let both = [
            reported(Some(a), "ABC0001", r"\\.\DISPLAY1"),
            reported(Some(b), "ABC0001", r"\\.\DISPLAY2"),
        ];
        assert_eq!(stable_ids(&both, &registry), [a, b]);
        // One of them has no path yet: its serial is guessed from the model.
        let guessed = [both[0], reported(None, "ABC0001", r"\\.\DISPLAY2")];
        assert_eq!(stable_ids(&guessed, &registry), [a, r"\\.\DISPLAY2"]);
        // Twins with their own serials, both without a path yet.
        let registry = vec![
            registered("ABC0001", "port-a", Some("1")),
            registered("ABC0001", "port-b", Some("2")),
        ];
        let neither = [
            reported(None, "ABC0001", r"\\.\DISPLAY1"),
            reported(None, "ABC0001", r"\\.\DISPLAY2"),
        ];
        assert_eq!(
            stable_ids(&neither, &registry),
            [r"\\.\DISPLAY1", r"\\.\DISPLAY2"]
        );
    }

    #[test]
    fn stored_device_paths_stand_for_the_serial_number_today() {
        let registry = registry();
        let wide = "DISPLAY#DELD12C#GSR6KK3";
        assert_eq!(current_id(S3422_DOCK_A, &registry), wide);
        assert_eq!(current_id(&S3422_DOCK_B.to_lowercase(), &registry), wide);
        assert_eq!(current_id(wide, &registry), wide);
        assert_eq!(current_id(LAPTOP, &registry), LAPTOP);
        assert_eq!(current_id(r"\\.\DISPLAY2", &registry), r"\\.\DISPLAY2");
        assert!(refers_to(S3422_DOCK_B, wide, &registry));
        assert!(refers_to(wide, wide, &registry));
        assert!(!refers_to(U2412_DOCK_A, wide, &registry));
    }

    fn put_descriptor(edid: &mut [u8], start: usize, tag: u8, text: &str) {
        edid[start..start + 5].copy_from_slice(&[0, 0, 0, tag, 0]);
        let mut field = text.as_bytes().to_vec();
        field.push(b'\n');
        field.resize(13, b' ');
        edid[start + 5..start + 18].copy_from_slice(&field);
    }

    #[test]
    fn serial_number_from_the_edid_descriptor() {
        let mut edid = vec![0u8; 128];
        assert_eq!(edid_serial(&edid), None);
        put_descriptor(&mut edid, 54, 0xFC, "DELL S3422DWG");
        put_descriptor(&mut edid, 72, 0xFF, "GSR6KK3");
        assert_eq!(edid_serial(&edid).as_deref(), Some("GSR6KK3"));
        put_descriptor(&mut edid, 72, 0xFF, "A#1");
        assert_eq!(edid_serial(&edid).as_deref(), Some("A_1"));
        put_descriptor(&mut edid, 72, 0xFF, "  ");
        assert_eq!(edid_serial(&edid), None);
        assert_eq!(edid_serial(&edid[..100]), None);
    }

    // Linux: what wlr-output-management reports.

    const U2720Q: (&str, &str) = ("Dell Inc.", "DELL U2720Q");

    fn output<'a>(
        make_model: (&'a str, &'a str),
        serial: &'a str,
        connector: &'a str,
    ) -> LinuxOutput<'a> {
        LinuxOutput {
            make: make_model.0,
            model: make_model.1,
            serial,
            connector,
        }
    }

    #[test]
    fn linux_ids_by_serial_number_then_by_connector() {
        let (id, key) = linux_id("Dell Inc.", "DELL U2720Q", "ABC123", "DP-1");
        assert_eq!(id, "OUTPUT#Dell Inc. DELL U2720Q#ABC123");
        assert_eq!(key.as_deref(), Some("Dell Inc. DELL U2720Q"));
        assert_eq!(model_of(&id), key.as_deref());
        assert_eq!(serial_of(&id), Some("ABC123"));

        let (id, key) = linux_id("BOE", "0x0B44", "", "eDP-1");
        assert_eq!(id, "OUTPUT#BOE 0x0B44##eDP-1");
        assert_eq!(model_of(&id), Some("BOE 0x0B44"));
        assert_eq!(key.as_deref(), model_of(&id));
        assert_eq!(serial_of(&id), None);

        // Only one of make and model.
        let (id, key) = linux_id("", "Virtual-1", "", "Virtual-1");
        assert_eq!(id, "OUTPUT#Virtual-1##Virtual-1");
        assert_eq!(key.as_deref(), Some("Virtual-1"));
        let (id, _) = linux_id("Unknown", "LG ULTRAWIDE", "", "HDMI-A-2");
        assert_eq!(id, "OUTPUT#LG ULTRAWIDE##HDMI-A-2");

        // Nothing known: the connector name stands in.
        assert_eq!(linux_id("", "", "", "DP-3"), ("DP-3".to_owned(), None));
        assert_eq!(linux_id("unknown", " ", "0x00000000", "DP-3").0, "DP-3");
        assert_eq!(model_of("DP-3"), None);
        assert_eq!(serial_of("DP-3"), None);

        // A serial number without make and model still identifies.
        let (id, key) = linux_id("", "", "XYZ", "DP-4");
        assert_eq!((id.as_str(), key), ("OUTPUT##XYZ", None));
        assert_eq!(serial_of(&id), Some("XYZ"));
        assert_eq!(model_of(&id), None);
    }

    #[test]
    fn linux_values_are_cleaned_for_the_identifier() {
        let (id, key) = linux_id(" Dell  Inc. ", "DELL\tU2720Q", " A#1 ", "DP-1");
        assert_eq!(id, "OUTPUT#Dell Inc. DELL U2720Q#A_1");
        assert_eq!(key.as_deref(), Some("Dell Inc. DELL U2720Q"));
        let (id, key) = linux_id("Mak#er", "M#1", "", "DP-1");
        assert_eq!(id, "OUTPUT#Mak_er M_1##DP-1");
        assert_eq!(model_of(&id), key.as_deref());
    }

    #[test]
    fn made_up_serial_numbers_count_as_missing() {
        let without = linux_id(U2720Q.0, U2720Q.1, "", "DP-1").0;
        for bogus in [
            "",
            " ",
            "0",
            "000000",
            "0x00000000",
            "0X0000",
            "1",
            "0x00000001",
            "0x01010101",
            "01010101",
            "0xFFFFFFFF",
            "ffffffff",
            "Unknown",
            "UNKNOWN",
            "n/a",
            "None",
        ] {
            assert_eq!(
                linux_id(U2720Q.0, U2720Q.1, bogus, "DP-1").0,
                without,
                "{bogus:?}"
            );
        }
        for real in ["ABC123", "0x5A3B2C1D", "10", "CN0F1234", "F", "0xFF"] {
            let id = linux_id(U2720Q.0, U2720Q.1, real, "DP-1").0;
            assert_eq!(serial_of(&id), Some(real), "{real:?}");
        }
    }

    /// Keys of live Linux monitors, as the backend's `Monitor::key` makes
    /// them from [`linux_ids`].
    fn live_keys(ids: &[(String, Option<String>)]) -> Vec<MonitorKey<'_>> {
        ids.iter()
            .map(|(id, model)| MonitorKey {
                id,
                model: model.as_deref(),
            })
            .collect()
    }

    #[test]
    fn a_linux_monitor_with_a_serial_number_is_the_same_on_every_port() {
        let laptop = ("BOE", "0x0B44");
        let before = linux_ids(&[
            output(U2720Q, "ABC123", "DP-1"),
            output(laptop, "", "eDP-1"),
        ]);
        let after = linux_ids(&[
            output(laptop, "", "eDP-1"),
            output(U2720Q, "ABC123", "DP-2"),
        ]);
        assert_eq!(before[0], after[1]);
        assert_eq!(before[1], after[0]);
        let stored: Vec<_> = before
            .iter()
            .map(|(id, _)| MonitorKey::from_id(id))
            .collect();
        assert_eq!(
            match_monitors(&stored, &live_keys(&after)),
            vec![Some(1), Some(0)]
        );
    }

    #[test]
    fn a_linux_monitor_without_a_serial_number_is_recognized_by_its_model() {
        let lg = ("GSM", "LG ULTRAWIDE");
        let before = linux_id(lg.0, lg.1, "", "DP-1");
        let after = linux_id(lg.0, lg.1, "", "DP-2");
        assert_ne!(before.0, after.0);
        assert_eq!(before.1, after.1);
        let stored = [MonitorKey::from_id(&before.0)];
        let one = [after.clone()];
        assert_eq!(match_monitors(&stored, &live_keys(&one)), vec![Some(0)]);
        // Two of them on other ports: there is no telling which is which.
        let two = [after, linux_id(lg.0, lg.1, "", "DP-3")];
        assert_eq!(match_monitors(&stored, &live_keys(&two)), vec![None]);
    }

    #[test]
    fn two_linux_monitors_never_share_an_identifier() {
        // Twins with the same made-up serial number.
        let ids = linux_ids(&[
            output(U2720Q, "SERIAL0001", "DP-1"),
            output(U2720Q, "SERIAL0001", "DP-2"),
            output(U2720Q, "OWN", "DP-3"),
        ]);
        assert_eq!(ids[0].0, "OUTPUT#Dell Inc. DELL U2720Q##DP-1");
        assert_eq!(ids[1].0, "OUTPUT#Dell Inc. DELL U2720Q##DP-2");
        assert_eq!(ids[2].0, "OUTPUT#Dell Inc. DELL U2720Q#OWN");
        assert!(
            ids.iter()
                .all(|(_, key)| key.as_deref() == Some("Dell Inc. DELL U2720Q"))
        );
    }

    #[test]
    fn linux_and_windows_identifiers_are_told_apart() {
        // Windows forms are not taken for Linux ones and vice versa.
        assert_eq!(model_of("OUTPUT#M"), None);
        assert_eq!(model_of("OUTPUT#M#"), None);
        assert_eq!(model_of("OUTPUT#M##"), None);
        assert_eq!(model_of("OUTPUT#M#S#DP-1"), None);
        assert_eq!(model_of("OUTPUT#M#S#"), None);
        assert_eq!(serial_of("OUTPUT#M##DP-1"), None);
        assert_eq!(serial_of("OUTPUT#M#"), None);
        assert_eq!(model_of(r"\\?\OUTPUT#M#S"), None);
        assert_eq!(model_of(S3422_DOCK_A), Some("DELD12C"));
        assert_eq!(serial_of(&serial_id("DELD12C", "GSR6KK3")), Some("GSR6KK3"));
        // Linux identifiers stand for themselves: there is no registry.
        let id = linux_id(U2720Q.0, U2720Q.1, "ABC123", "DP-1").0;
        assert_eq!(current_id(&id, &[]), id);
        assert!(refers_to(&id, &id, &registry()));
    }

    #[test]
    fn two_identical_models_stay_unmatched() {
        let stored = [S3422_DOCK_A, S3422_DOCK_B].map(MonitorKey::from_id);
        let now = [live("X", "DELD12C")];
        assert_eq!(match_monitors(&stored, &now), vec![None, None]);
        let stored = [MonitorKey::from_id(S3422_DOCK_A)];
        let now = [live("X", "DELD12C"), live("Y", "DELD12C")];
        assert_eq!(match_monitors(&stored, &now), vec![None]);
        // An exact match takes one out of the ambiguity.
        let stored = [S3422_DOCK_A, S3422_DOCK_B].map(MonitorKey::from_id);
        let now = [live(S3422_DOCK_A, "DELD12C"), live("X", "dELd12c")];
        assert_eq!(match_monitors(&stored, &now), vec![Some(0), Some(1)]);
    }
}
