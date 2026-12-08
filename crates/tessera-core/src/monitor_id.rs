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

/// Serial number contained in an identifier made by [`serial_id`]; `None`
/// for device paths and GDI names.
pub fn serial_of(id: &str) -> Option<&str> {
    let mut parts = id.strip_prefix("DISPLAY#")?.split('#');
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

/// Model code contained in a monitor device path
/// (`\\?\DISPLAY#<model>#...`); `None` for GDI names and anything else.
pub fn model_of(id: &str) -> Option<&str> {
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
