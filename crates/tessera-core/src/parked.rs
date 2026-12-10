//! Workspaces of monitors that are not connected.
//!
//! When a monitor goes away (undocking, standby, a cable), its windows move
//! to the primary monitor. The workspaces they came from are kept here, for
//! every desktop and not only the visible one, and come back with the
//! monitor: the windows that are still there return to their zones, splits
//! and stacks.
//!
//! The monitor may have another identifier when it returns (see
//! [`monitor_id`](crate::monitor_id)), so it is recognized by its model as
//! well - but only among the monitors that were just connected. One that
//! stayed is never taken for a twin of the same model that left.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::monitor_id::{MonitorKey, model_of};
use crate::tree::WindowId;
use crate::workspace::Workspace;

/// How long a window counts as a guest in the workspace it was moved to.
/// The monitors of a dock disappear within seconds of each other; a window
/// that has been somewhere for longer lives there.
const GUEST_TIME: Duration = Duration::from_secs(30);

#[derive(Debug)]
struct Entry<D> {
    monitor: String,
    model: Option<String>,
    desktop: D,
    workspace: Workspace,
}

/// The parked workspaces; `D` identifies a desktop.
#[derive(Debug)]
pub struct Parked<D> {
    entries: Vec<Entry<D>>,
    /// Windows that sit in a workspace only because their own monitor went
    /// away, with that workspace and the time they got there.
    guests: HashMap<WindowId, (String, D, Instant)>,
}

impl<D> Default for Parked<D> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            guests: HashMap::new(),
        }
    }
}

impl<D: PartialEq> Parked<D> {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Keeps the workspace of `desktop` on the monitor `monitor`, which is
    /// gone. `model` is the model code of the monitor if it is known.
    ///
    /// Windows that only just came there as guests are left out: when the
    /// monitors of a dock disappear one after the other, the windows of the
    /// first pass through the second, and they belong to the first.
    pub fn park(
        &mut self,
        monitor: &str,
        model: Option<&str>,
        desktop: D,
        mut workspace: Workspace,
        now: Instant,
    ) {
        self.guests
            .retain(|_, (_, _, since)| now.saturating_duration_since(*since) < GUEST_TIME);
        for id in workspace.windows() {
            let guest = self
                .guests
                .get(&id)
                .is_some_and(|(m, d, _)| m == monitor && *d == desktop);
            if guest {
                workspace.remove(id);
            }
        }
        self.entries
            .retain(|e| !(e.monitor == monitor && e.desktop == desktop));
        self.entries.push(Entry {
            monitor: monitor.to_owned(),
            model: model.or_else(|| model_of(monitor)).map(str::to_owned),
            desktop,
            workspace,
        });
    }

    /// Notes that a window moves into the workspace of `desktop` on
    /// `monitor` because its own monitor went away.
    pub fn displaced(&mut self, id: WindowId, monitor: &str, desktop: D, now: Instant) {
        self.guests.insert(id, (monitor.to_owned(), desktop, now));
    }

    /// A monitor that is still connected has a new identifier.
    pub fn monitor_renamed(&mut self, from: &str, to: &str) {
        for (monitor, _, _) in self.guests.values_mut() {
            if monitor == from {
                to.clone_into(monitor);
            }
        }
    }

    /// The parked monitors that are back, as pairs of the identifier they
    /// were parked under and the one they have now. `live` are all
    /// connected monitors, `fresh` those among them that were just
    /// connected.
    ///
    /// The same identifier always counts (unless the models contradict
    /// each other: a GDI name can stand for another monitor later on). A
    /// changed identifier is recognized by the model, among the `fresh`
    /// monitors only, and only if exactly one parked and one fresh monitor
    /// of that model are left.
    pub fn returning(
        &self,
        live: &[MonitorKey<'_>],
        fresh: &[MonitorKey<'_>],
    ) -> Vec<(String, String)> {
        let same_model = |a: Option<&str>, b: Option<&str>| matches!((a, b), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b));
        let mut stored: Vec<MonitorKey<'_>> = Vec::new();
        for entry in &self.entries {
            if !stored.iter().any(|key| key.id == entry.monitor) {
                stored.push(MonitorKey {
                    id: &entry.monitor,
                    model: entry.model.as_deref(),
                });
            }
        }
        let mut pairs: Vec<(String, String)> = Vec::new();
        stored.retain(|s| {
            let found = live.iter().any(|l| {
                l.id == s.id
                    && (s.model.is_none() || l.model.is_none() || same_model(s.model, l.model))
            });
            if found {
                pairs.push((s.id.to_owned(), s.id.to_owned()));
            }
            !found
        });
        let fresh: Vec<&MonitorKey<'_>> = fresh
            .iter()
            .filter(|f| !pairs.iter().any(|(_, to)| to == f.id))
            .collect();
        for s in &stored {
            let rivals = stored
                .iter()
                .filter(|other| same_model(other.model, s.model))
                .count();
            let candidates: Vec<&&MonitorKey<'_>> = fresh
                .iter()
                .filter(|f| same_model(f.model, s.model))
                .collect();
            if let ([f], 1) = (candidates.as_slice(), rivals) {
                pairs.push((s.id.to_owned(), f.id.to_owned()));
            }
        }
        pairs
    }

    /// Takes out the workspaces of the monitor parked as `monitor`, in the
    /// order they were parked. Windows that `keep` rejects (closed, no
    /// longer tiled, on another desktop now) are removed from them first.
    /// The windows that remain are guests nowhere any more.
    pub fn take(
        &mut self,
        monitor: &str,
        keep: impl Fn(&D, WindowId) -> bool,
    ) -> Vec<(D, Workspace)> {
        let (taken, left): (Vec<_>, Vec<_>) = std::mem::take(&mut self.entries)
            .into_iter()
            .partition(|e| e.monitor == monitor);
        self.entries = left;
        taken
            .into_iter()
            .map(|mut entry| {
                for id in entry.workspace.windows() {
                    if keep(&entry.desktop, id) {
                        self.guests.remove(&id);
                    } else {
                        entry.workspace.remove(id);
                    }
                }
                (entry.desktop, entry.workspace)
            })
            .collect()
    }

    /// The parked workspaces with the monitor and desktop they belong to.
    pub fn workspaces(&self) -> impl Iterator<Item = (&str, &D, &Workspace)> {
        self.entries
            .iter()
            .map(|e| (e.monitor.as_str(), &e.desktop, &e.workspace))
    }

    /// The numbers of the parked workspaces: they are not given to others.
    pub fn numbers(&self) -> impl Iterator<Item = u32> + '_ {
        self.entries.iter().map(|e| e.workspace.number)
    }

    /// A window is gone for good.
    pub fn forget_window(&mut self, id: WindowId) {
        self.guests.remove(&id);
        for entry in &mut self.entries {
            entry.workspace.remove(id);
        }
    }

    /// A desktop was removed; its windows are on another one now.
    pub fn forget_desktop(&mut self, desktop: &D) {
        self.entries.retain(|e| e.desktop != *desktop);
        self.guests.retain(|_, (_, d, _)| d != desktop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rect;
    use crate::workspace::{DropSide, DropTarget};

    // The same monitors on the two outputs of a dock, and the laptop.
    const S3422_OLD: &str =
        r"\\?\DISPLAY#DELD12C#4&3157e5c&2&UID8263#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const S3422_NEW: &str =
        r"\\?\DISPLAY#DELD12C#4&3157e5c&2&UID24648#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const U2412_OLD: &str =
        r"\\?\DISPLAY#DELA07B#4&3157e5c&2&UID12615#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const U2412_NEW: &str =
        r"\\?\DISPLAY#DELA07B#4&3157e5c&2&UID29000#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const LAPTOP: &str =
        r"\\?\DISPLAY#BOE0B44#4&3157e5c&2&UID8388688#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";

    fn key<'a>(id: &'a str, model: &'a str) -> MonitorKey<'a> {
        MonitorKey {
            id,
            model: Some(model),
        }
    }

    /// Two zones; `left` and `right` are their windows.
    fn workspace(left: &[WindowId], right: &[WindowId]) -> Workspace {
        let zones = [Rect::new(0, 0, 800, 1000), Rect::new(800, 0, 800, 1000)];
        let mut ws = Workspace::new("two", &zones, 0);
        for &id in left {
            ws.insert(id, Some(0), None);
        }
        for &id in right {
            ws.insert(id, Some(1), None);
        }
        ws
    }

    fn pair(from: &str, to: &str) -> (String, String) {
        (from.to_owned(), to.to_owned())
    }

    #[test]
    fn every_desktop_returns_to_a_monitor_with_a_new_identifier() {
        let mut parked = Parked::default();
        let now = Instant::now();
        // A stack on the second desktop, which is not the visible one.
        let mut second = workspace(&[21, 22], &[23]);
        second.insert_at(
            24,
            DropTarget {
                zone: 1,
                beside: Some((23, DropSide::Stack)),
            },
        );
        let wide = [
            ("d1", workspace(&[11], &[12, 13])),
            ("d2", second),
            ("d3", workspace(&[], &[31])),
        ];
        for (desktop, ws) in &wide {
            parked.park(S3422_OLD, None, *desktop, ws.clone(), now);
        }
        parked.park(U2412_OLD, None, "d2", workspace(&[41], &[]), now);

        // Only the laptop is left: nothing returns.
        let laptop = [key(LAPTOP, "BOE0B44")];
        assert_eq!(parked.returning(&laptop, &[]), vec![]);

        // Docked again, on other outputs.
        let fresh = [key(S3422_NEW, "DELD12C"), key(U2412_NEW, "DELA07B")];
        let live = [fresh[0], fresh[1], laptop[0]];
        assert_eq!(
            parked.returning(&live, &fresh),
            vec![pair(S3422_OLD, S3422_NEW), pair(U2412_OLD, U2412_NEW)]
        );
        // Each desktop as it was, with its splits and stacks.
        assert_eq!(parked.take(S3422_OLD, |_, _| true), wide.to_vec());
        assert_eq!(
            parked.take(U2412_OLD, |_, _| true),
            vec![("d2", workspace(&[41], &[]))]
        );
        assert!(parked.is_empty());
    }

    #[test]
    fn a_monitor_that_stayed_is_no_twin_that_returned() {
        let mut parked = Parked::default();
        let now = Instant::now();
        parked.park("second", Some("DELA07B"), "d1", workspace(&[1], &[]), now);
        // The first of two identical monitors stayed all along.
        let first = key("first", "DELA07B");
        assert_eq!(parked.returning(&[first], &[]), vec![]);
        // The second one is back on another port.
        let back = key("other port", "DELA07B");
        assert_eq!(
            parked.returning(&[first, back], &[back]),
            vec![pair("second", "other port")]
        );
        // Both gone and both back on other ports: no telling which is which.
        parked.park("first", Some("DELA07B"), "d1", workspace(&[2], &[]), now);
        let (a, b) = (key("port a", "DELA07B"), key("port b", "DELA07B"));
        assert_eq!(parked.returning(&[a, b], &[a, b]), vec![]);
        // With its old identifier a monitor is always recognized.
        let same = key("second", "DELA07B");
        assert_eq!(
            parked.returning(&[a, same], &[a, same]),
            vec![pair("second", "second"), pair("first", "port a")]
        );
    }

    #[test]
    fn a_gdi_name_does_not_stand_for_another_model() {
        let mut parked = Parked::default();
        let now = Instant::now();
        parked.park(
            r"\\.\DISPLAY2",
            Some("DELD12C"),
            "d1",
            workspace(&[1], &[]),
            now,
        );
        let other = key(r"\\.\DISPLAY2", "DELA07B");
        assert_eq!(parked.returning(&[other], &[other]), vec![]);
        let itself = key(r"\\.\DISPLAY2", "DELD12C");
        assert_eq!(
            parked.returning(&[itself], &[itself]),
            vec![pair(r"\\.\DISPLAY2", r"\\.\DISPLAY2")]
        );
    }

    #[test]
    fn monitors_that_leave_one_after_the_other_keep_their_own_windows() {
        let mut parked = Parked::default();
        let now = Instant::now();
        // The left monitor goes first; its windows pass through the right one.
        parked.park("left", None, "d1", workspace(&[1, 2], &[]), now);
        parked.displaced(1, "right", "d1", now);
        parked.displaced(2, "right", "d1", now);
        // In the meantime the right one got its device path.
        parked.monitor_renamed("right", "right path");
        parked.park("right path", None, "d1", workspace(&[1, 3], &[2, 4]), now);
        parked.displaced(3, "laptop", "d1", now);
        // Each gets its own windows back, whichever returns first.
        assert_eq!(
            parked.take("right path", |_, _| true),
            vec![("d1", workspace(&[3], &[4]))]
        );
        assert_eq!(
            parked.take("left", |_, _| true),
            vec![("d1", workspace(&[1, 2], &[]))]
        );
    }

    #[test]
    fn windows_minimized_when_the_monitor_went_away_get_their_places_back() {
        // As recorded on undocking: Windows minimizes most windows of the
        // monitor, some before Tessera notices that it is gone, some after
        // their move to the laptop; on docking it restores them in any order.
        let zones = [Rect::new(0, 0, 800, 1000), Rect::new(800, 0, 800, 1000)];
        let original = workspace(&[1, 2, 3], &[4]);
        let mut ws = original.clone();
        let zone_of_3 = ws.take_out(3).expect("tiled");
        let zone_of_4 = ws.take_out(4).expect("tiled");
        let mut parked = Parked::default();
        let now = Instant::now();
        parked.park("dell", None, "d1", ws, now);
        parked.displaced(1, "laptop", "d1", now);
        parked.displaced(2, "laptop", "d1", now);
        // 2 was minimized on the laptop: it stays in the workspace, which
        // keeps its place when the monitor is back (`Wm::keep_places`).
        let mut taken = parked.take("dell", |_, _| true);
        assert_eq!(taken.len(), 1);
        let (_, mut back) = taken.remove(0);
        let zone_of_2 = back.take_out(2).expect("tiled");
        // The layout is applied again.
        back.set_zones(&zones, 0);
        assert_eq!(back.windows(), [1]);
        for (id, zone) in [(4, zone_of_4), (2, zone_of_2), (3, zone_of_3)] {
            assert!(back.put_back(id, zone), "window {id}");
        }
        assert_eq!(back.placements(), original.placements());

        // A monitor whose only window was minimized: its empty workspace
        // still comes back with the place.
        let original = workspace(&[5], &[]);
        let mut ws = original.clone();
        let zone_of_5 = ws.take_out(5).expect("tiled");
        parked.park("u2412", None, "d1", ws, now);
        let (_, mut back) = parked.take("u2412", |_, _| true).remove(0);
        back.set_zones(&zones, 0);
        assert!(back.put_back(5, zone_of_5));
        assert_eq!(back.placements(), original.placements());
    }

    #[test]
    fn a_window_that_stayed_for_long_is_no_guest() {
        // One monitor was switched off this morning; its window has been
        // on the other one ever since.
        let mut parked = Parked::default();
        let now = Instant::now();
        parked.park("off", None, "d1", workspace(&[1], &[]), now);
        parked.displaced(1, "main", "d1", now);
        let later = now + Duration::from_secs(3600);
        parked.park("main", None, "d1", workspace(&[1, 2], &[]), later);
        assert_eq!(
            parked.take("main", |_, _| true),
            vec![("d1", workspace(&[1, 2], &[]))]
        );
    }

    #[test]
    fn windows_that_are_gone_do_not_return() {
        let mut parked = Parked::default();
        let now = Instant::now();
        let mut ws = workspace(&[1, 2], &[3]);
        ws.last_focus = Some(2);
        parked.park("left", None, "d1", ws, now);
        parked.park("left", None, "d2", workspace(&[5], &[6]), now);
        // Closed while parked.
        parked.forget_window(3);
        // 2 is floating now, 5 was moved to another desktop.
        let taken = parked.take("left", |desktop, id| {
            id != 2 && !(*desktop == "d2" && id == 5)
        });
        assert_eq!(
            taken,
            vec![("d1", workspace(&[1], &[])), ("d2", workspace(&[], &[6]))]
        );
        assert_eq!(taken[0].1.last_focus, None);
    }

    #[test]
    fn a_window_returns_to_whichever_of_its_monitors_comes_back() {
        // At the office on one monitor, at home on another one.
        let mut parked = Parked::default();
        let now = Instant::now();
        parked.park("office", None, "d1", workspace(&[1, 2], &[]), now);
        parked.displaced(1, "laptop", "d1", now);
        parked.displaced(2, "laptop", "d1", now);
        parked.park("home", None, "d1", workspace(&[], &[1]), now);
        assert_eq!(
            parked.take("office", |_, _| true),
            vec![("d1", workspace(&[1, 2], &[]))]
        );
        assert_eq!(
            parked.take("home", |_, _| true),
            vec![("d1", workspace(&[], &[1]))]
        );
    }

    #[test]
    fn a_removed_desktop_is_forgotten_and_a_newer_state_replaces_the_old() {
        let mut parked = Parked::default();
        let now = Instant::now();
        parked.park("left", None, "d1", workspace(&[1], &[]), now);
        parked.park("left", None, "d2", workspace(&[2], &[]), now);
        parked.park("left", None, "d1", workspace(&[], &[1]), now);
        parked.forget_desktop(&"d2");
        assert_eq!(
            parked.take("left", |_, _| true),
            vec![("d1", workspace(&[], &[1]))]
        );
    }
}
