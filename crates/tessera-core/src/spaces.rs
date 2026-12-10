//! Workspaces in the manner of i3: a monitor on a virtual desktop shows one
//! workspace at a time, and keeps others that are hidden. Each workspace
//! has a number that no other one has, on any monitor and desktop, and may
//! have a name.
//!
//! The workspaces that are shown are kept by the window manager, one per
//! monitor and desktop. The hidden ones are kept here, each with the
//! monitor and desktop it was last shown on; their windows are minimized.
//!
//! In workspace mode "zone" a workspace is a group of windows in one zone
//! of a monitor instead: every zone shows one. The groups that are shown
//! are tags on the zones of the monitor's workspace; a hidden one is kept
//! here as a workspace of one zone, with the zone it was last shown in.

use crate::tree::WindowId;
use crate::workspace::Workspace;

/// Monitor identifier and desktop GUID.
pub type Location = (String, String);

/// Longest name a workspace may have, in characters.
pub const MAX_NAME: usize = 40;

/// A workspace that is not shown.
#[derive(Debug, Clone)]
pub struct HiddenSpace {
    /// Where it was last shown.
    pub location: Location,
    /// The zone it was last shown in (0-based), for a group of windows
    /// (workspace mode "zone"); `None` for a monitor's workspace.
    pub zone: Option<usize>,
    pub workspace: Workspace,
    /// When it was hidden: the higher, the more recently.
    order: u64,
}

impl HiddenSpace {
    pub fn number(&self) -> u32 {
        self.workspace.number
    }
}

/// The hidden workspaces.
#[derive(Debug, Clone, Default)]
pub struct Spaces {
    hidden: Vec<HiddenSpace>,
    next_order: u64,
}

impl Spaces {
    pub fn is_empty(&self) -> bool {
        self.hidden.is_empty()
    }

    /// In the order of their numbers.
    pub fn iter(&self) -> impl Iterator<Item = &HiddenSpace> {
        self.hidden.iter()
    }

    pub fn numbers(&self) -> impl Iterator<Item = u32> + '_ {
        self.hidden.iter().map(HiddenSpace::number)
    }

    /// Hides `workspace`, which was shown at `location`. One that is kept
    /// under its number already is replaced.
    pub fn hide(&mut self, location: Location, workspace: Workspace) {
        self.hide_in(location, None, workspace);
    }

    /// Hides `workspace`, which was shown at `location` and, for a group
    /// of windows, in `zone`.
    pub fn hide_in(&mut self, location: Location, zone: Option<usize>, workspace: Workspace) {
        self.hidden.retain(|h| h.number() != workspace.number);
        self.next_order += 1;
        let at = self
            .hidden
            .iter()
            .position(|h| h.number() > workspace.number)
            .unwrap_or(self.hidden.len());
        self.hidden.insert(
            at,
            HiddenSpace {
                location,
                zone,
                workspace,
                order: self.next_order,
            },
        );
    }

    /// Takes the workspace with this number out, to be shown or moved.
    pub fn take(&mut self, number: u32) -> Option<HiddenSpace> {
        let index = self.hidden.iter().position(|h| h.number() == number)?;
        Some(self.hidden.remove(index))
    }

    pub fn get(&self, number: u32) -> Option<&HiddenSpace> {
        self.hidden.iter().find(|h| h.number() == number)
    }

    pub fn get_mut(&mut self, number: u32) -> Option<&mut HiddenSpace> {
        self.hidden.iter_mut().find(|h| h.number() == number)
    }

    /// The number of the hidden workspace that holds window `id`.
    pub fn number_of(&self, id: WindowId) -> Option<u32> {
        self.hidden
            .iter()
            .find(|h| h.workspace.contains(id))
            .map(HiddenSpace::number)
    }

    pub fn contains(&self, id: WindowId) -> bool {
        self.number_of(id).is_some()
    }

    /// Takes window `id` out of the hidden workspace it is in, for good
    /// (closed, moved elsewhere); returns that workspace's number.
    pub fn remove_window(&mut self, id: WindowId) -> Option<u32> {
        let hidden = self.hidden.iter_mut().find(|h| h.workspace.contains(id))?;
        hidden.workspace.remove(id);
        Some(hidden.number())
    }

    /// The workspace hidden most recently at `location`: the one that comes
    /// back there when the workspace shown there leaves.
    pub fn latest_at(&self, location: &Location) -> Option<u32> {
        self.latest_in(location, None)
    }

    /// The group hidden most recently in zone `zone` at `location` (or,
    /// with `None`, the monitor's workspace; see [`latest_at`](Self::latest_at)).
    pub fn latest_in(&self, location: &Location, zone: Option<usize>) -> Option<u32> {
        self.hidden
            .iter()
            .filter(|h| h.location == *location && h.zone == zone)
            .max_by_key(|h| h.order)
            .map(HiddenSpace::number)
    }

    /// A monitor has a new identifier.
    pub fn rename_monitor(&mut self, from: &str, to: &str) {
        for hidden in &mut self.hidden {
            if hidden.location.0 == from {
                hidden.location.0 = to.to_owned();
            }
        }
    }

    /// The desktop `from` was removed; Windows moved its windows to `to`.
    pub fn move_desktop(&mut self, from: &str, to: &str) {
        for hidden in &mut self.hidden {
            if hidden.location.1 == from {
                hidden.location.1 = to.to_owned();
            }
        }
    }

    /// Drops the workspaces that are of no use any more (see
    /// [`disposable`]); returns their numbers.
    pub fn drop_disposable(&mut self) -> Vec<u32> {
        let gone: Vec<u32> = self
            .hidden
            .iter()
            .filter(|h| disposable(&h.workspace))
            .map(HiddenSpace::number)
            .collect();
        self.hidden.retain(|h| !disposable(&h.workspace));
        gone
    }
}

/// May a workspace that is not shown be dropped? One without windows and
/// without a name: it is made anew when it is wanted again. Windows that
/// were minimized there keep it, they return to their places.
pub fn disposable(workspace: &Workspace) -> bool {
    workspace.name.is_none() && workspace.is_empty() && !workspace.has_windows_out()
}

/// The lowest number from 1 on that is not in `used`.
pub fn lowest_free(used: impl IntoIterator<Item = u32>) -> u32 {
    let mut used: Vec<u32> = used.into_iter().collect();
    used.sort_unstable();
    used.dedup();
    let mut number = 1;
    for n in used {
        if n == number {
            number += 1;
        } else if n > number {
            break;
        }
    }
    number
}

/// A name as typed: without spaces around it and at most [`MAX_NAME`]
/// characters long. `None` for an empty one (the workspace has no name).
pub fn clean_name(text: &str) -> Option<String> {
    let name: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_NAME)
        .collect();
    let name = name.trim_end().to_owned();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rect;

    fn space(number: u32, windows: &[WindowId]) -> Workspace {
        let mut ws = Workspace::single(Rect::new(0, 0, 1000, 800), 0);
        ws.number = number;
        for &id in windows {
            ws.insert(id, None, None);
        }
        ws
    }

    fn at(monitor: &str, desktop: &str) -> Location {
        (monitor.to_owned(), desktop.to_owned())
    }

    #[test]
    fn lowest_free_number_fills_gaps() {
        assert_eq!(lowest_free([]), 1);
        assert_eq!(lowest_free([1, 2, 3]), 4);
        assert_eq!(lowest_free([2, 3]), 1);
        assert_eq!(lowest_free([3, 1, 1, 5]), 2);
    }

    #[test]
    fn hidden_spaces_are_kept_by_number() {
        let mut spaces = Spaces::default();
        spaces.hide(at("A", "d1"), space(3, &[30]));
        spaces.hide(at("A", "d1"), space(1, &[10, 11]));
        assert_eq!(spaces.numbers().collect::<Vec<_>>(), [1, 3]);
        assert_eq!(spaces.number_of(11), Some(1));
        assert_eq!(spaces.number_of(99), None);
        let taken = spaces.take(1).expect("hidden");
        assert_eq!(taken.location, at("A", "d1"));
        assert_eq!(taken.workspace.windows(), [10, 11]);
        assert!(spaces.get(1).is_none());
        // Hidden again under the same number: replaced, not doubled.
        spaces.hide(at("B", "d1"), space(3, &[31]));
        assert_eq!(spaces.numbers().collect::<Vec<_>>(), [3]);
        assert_eq!(spaces.number_of(31), Some(3));
    }

    #[test]
    fn the_space_hidden_last_at_a_place_comes_back_first() {
        let mut spaces = Spaces::default();
        spaces.hide(at("A", "d1"), space(2, &[1]));
        spaces.hide(at("A", "d1"), space(5, &[2]));
        spaces.hide(at("B", "d1"), space(7, &[3]));
        assert_eq!(spaces.latest_at(&at("A", "d1")), Some(5));
        assert_eq!(spaces.latest_at(&at("B", "d1")), Some(7));
        assert_eq!(spaces.latest_at(&at("A", "d2")), None);
        spaces.take(5);
        assert_eq!(spaces.latest_at(&at("A", "d1")), Some(2));
    }

    #[test]
    fn groups_come_back_per_zone() {
        let mut spaces = Spaces::default();
        spaces.hide_in(at("A", "d1"), Some(0), space(2, &[1]));
        spaces.hide_in(at("A", "d1"), Some(1), space(5, &[2]));
        spaces.hide_in(at("A", "d1"), Some(0), space(7, &[3]));
        assert_eq!(spaces.latest_in(&at("A", "d1"), Some(0)), Some(7));
        assert_eq!(spaces.latest_in(&at("A", "d1"), Some(1)), Some(5));
        assert_eq!(spaces.latest_in(&at("A", "d1"), Some(2)), None);
        // A monitor's workspace is not a group in a zone.
        assert_eq!(spaces.latest_at(&at("A", "d1")), None);
        spaces.take(7);
        assert_eq!(spaces.latest_in(&at("A", "d1"), Some(0)), Some(2));
        assert_eq!(spaces.get(5).expect("hidden").zone, Some(1));
    }

    #[test]
    fn closed_windows_leave_their_space_and_empty_unnamed_ones_go() {
        let mut spaces = Spaces::default();
        spaces.hide(at("A", "d1"), space(1, &[10]));
        let mut named = space(2, &[20]);
        named.name = Some("Mail".into());
        spaces.hide(at("A", "d1"), named);
        spaces.hide(at("A", "d1"), space(3, &[30, 31]));
        assert_eq!(spaces.remove_window(10), Some(1));
        assert_eq!(spaces.remove_window(20), Some(2));
        assert_eq!(spaces.remove_window(30), Some(3));
        assert_eq!(spaces.remove_window(99), None);
        assert_eq!(spaces.drop_disposable(), [1]);
        assert_eq!(spaces.numbers().collect::<Vec<_>>(), [2, 3]);
    }

    #[test]
    fn a_space_with_minimized_windows_is_kept() {
        let mut ws = space(4, &[40, 41]);
        ws.take_out(40);
        ws.remove(41);
        assert!(ws.is_empty());
        assert!(!disposable(&ws));
        ws.remove(40);
        assert!(disposable(&ws));
    }

    #[test]
    fn monitors_and_desktops_follow_renames() {
        let mut spaces = Spaces::default();
        spaces.hide(at("A", "d1"), space(1, &[1]));
        spaces.hide(at("B", "d2"), space(2, &[2]));
        spaces.rename_monitor("A", "A2");
        spaces.move_desktop("d2", "d1");
        assert_eq!(spaces.get(1).expect("hidden").location, at("A2", "d1"));
        assert_eq!(spaces.get(2).expect("hidden").location, at("B", "d1"));
    }

    #[test]
    fn names_are_trimmed_and_limited() {
        assert_eq!(clean_name("  Mail  "), Some("Mail".into()));
        assert_eq!(clean_name("Code   and\tdocs"), Some("Code and docs".into()));
        assert_eq!(clean_name("   "), None);
        let long = "x".repeat(MAX_NAME + 10);
        assert_eq!(clean_name(&long).map(|n| n.chars().count()), Some(MAX_NAME));
    }
}
