//! Recognizing the same physical monitor under a different identifier.
//!
//! Monitors are identified by their device path, e.g.
//! `\\?\DISPLAY#DELD12C#4&3157e5c&2&UID8263#{e6f07b5f-...}`. The `UID` part
//! depends on the port: the same monitor gets a different path on another
//! docking station or dock output. Right after docking, Windows may also
//! report no path yet, and the GDI name (`\\.\DISPLAY2`) stands in for it.
//! The model code (EDID manufacturer and product, `DELD12C`) stays the same,
//! so it serves as a fallback whenever it is unambiguous.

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
