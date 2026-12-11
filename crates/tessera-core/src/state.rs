//! State that survives a restart (`state.json`): layout and pause per
//! workspace as well as the zone and the stack of each window.
//!
//! Window handles are new after a restart; windows are therefore recognized
//! by program, window class and (if possible) title.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::rules::WindowProps;
use crate::tree::{SavedTree, WindowId, ZoneMode, modes_for_file, modes_from_file};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedState {
    pub workspaces: Vec<SavedWorkspace>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedWorkspace {
    pub monitor: String,
    pub desktop: String,
    pub layout: String,
    pub paused: bool,
    /// Mode of each zone (auto, stack, columns, ...), in zone order.
    pub zones: Vec<ZoneMode>,
    /// Only in the file: the modes of `zones` if one is newer than older
    /// versions know (see [`crate::tree::modes_for_file`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<ZoneMode>,
    pub windows: Vec<SavedWindow>,
    /// How the windows of each zone were arranged (splits, stacks),
    /// with windows by their position in `windows`. Empty: not known.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub trees: Vec<SavedTree>,
    /// The other layouts used on this monitor and desktop and how the
    /// windows were arranged in them, for switching back to them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub other_layouts: Vec<SavedLayout>,
}

/// A layout used before, with the arrangement it had (see
/// [`SavedWorkspace::other_layouts`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedLayout {
    pub layout: String,
    pub zones: Vec<ZoneMode>,
    /// Only in the file (see [`SavedWorkspace::modes`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<ZoneMode>,
    pub trees: Vec<SavedTree>,
}

impl SavedWorkspace {
    /// For the file (see [`crate::tree::modes_for_file`]).
    pub(crate) fn modes_for_file(&mut self) {
        modes_for_file(&mut self.zones, &mut self.modes);
        for other in &mut self.other_layouts {
            modes_for_file(&mut other.zones, &mut other.modes);
        }
    }

    /// From the file (see [`crate::tree::modes_from_file`]).
    pub(crate) fn modes_from_file(&mut self) {
        modes_from_file(&mut self.zones, &mut self.modes);
        for other in &mut self.other_layouts {
            modes_from_file(&mut other.zones, &mut other.modes);
        }
    }

    /// Without the arrangements, whose windows are positions in `windows`:
    /// for a copy whose windows are taken away one by one.
    pub fn without_trees(mut self) -> Self {
        self.trees.clear();
        self.other_layouts.clear();
        self
    }

    /// Which of the open windows `live` (id, zone, properties) each saved
    /// window is, by position in `windows`; each open window is matched
    /// once. Same title in the same zone first, then same title, then same
    /// program in the same zone, then same program. Windows that were not
    /// open when this was saved are left out.
    pub fn match_windows(
        &self,
        live: &[(WindowId, usize, WindowProps<'_>)],
    ) -> HashMap<usize, WindowId> {
        let mut matched: HashMap<usize, WindowId> = HashMap::new();
        let mut taken = vec![false; live.len()];
        for (same_title, same_zone) in [(true, true), (true, false), (false, true), (false, false)]
        {
            for (index, saved) in self.windows.iter().enumerate() {
                if saved.closed || matched.contains_key(&index) {
                    continue;
                }
                let found = live.iter().enumerate().position(|(i, (_, zone, props))| {
                    !taken[i]
                        && saved.exe.eq_ignore_ascii_case(props.exe)
                        && saved.class == props.class
                        && (!same_title || saved.title == props.title)
                        && (!same_zone || saved.zone == *zone)
                });
                if let Some(i) = found {
                    taken[i] = true;
                    matched.insert(index, live[i].0);
                }
            }
        }
        matched
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedWindow {
    pub exe: String,
    pub class: String,
    pub title: String,
    /// Zone (0-based).
    pub zone: usize,
    /// The stack the window was in, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stack: Option<SavedStack>,
    /// The window was not open when this was remembered: its place waits
    /// for it, but it does not move an open window there.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub closed: bool,
    /// Its handle, for windows of hidden workspaces: after a restart of
    /// Tessera (not of Windows) it still names the same window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hwnd: Option<WindowId>,
}

/// A workspace as remembered across restarts (see [`crate::spaces`]): its
/// number and name, and where it was. A hidden one keeps its windows and
/// their arrangement here; that of a workspace that is shown is learned
/// with its monitor setup like any other.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedSpace {
    pub number: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Shown on its monitor and desktop.
    pub visible: bool,
    /// The zone (0-based) of a group of windows (workspace mode "zone");
    /// none for a monitor's workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<usize>,
    #[serde(flatten)]
    pub workspace: SavedWorkspace,
}

/// Place of a window in a stack.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedStack {
    /// Number of the stack within its zone.
    pub group: usize,
    /// Position in the stack (0-based).
    pub index: usize,
    /// The visible window of the stack.
    pub active: bool,
    /// The stack is an overflow stack (see [`crate::tree::Node::Stack`]).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub overflow: bool,
}

impl SavedState {
    pub fn workspace(&self, monitor: &str, desktop: &str) -> Option<&SavedWorkspace> {
        self.workspaces
            .iter()
            .find(|w| w.monitor == monitor && w.desktop == desktop)
    }

    /// Takes over what was saved for the monitor that is now identified as
    /// `id` under other identifiers that `refers` to it: its device paths
    /// on other ports, from before monitors were identified by their serial
    /// number. Per desktop one entry is kept, under `id`: one saved as `id`
    /// already, else the one from the port the monitor is on now (`path`),
    /// else one with windows, else the first. The others are dropped.
    /// Returns how many entries were renamed.
    pub fn adopt(&mut self, id: &str, path: Option<&str>, refers: impl Fn(&str) -> bool) -> usize {
        let mut desktops: Vec<String> = self
            .workspaces
            .iter()
            .filter(|w| refers(&w.monitor))
            .map(|w| w.desktop.clone())
            .collect();
        desktops.sort_unstable();
        desktops.dedup();
        let mut renamed = 0;
        for desktop in desktops {
            let candidates: Vec<usize> = (0..self.workspaces.len())
                .filter(|&i| {
                    let w = &self.workspaces[i];
                    w.desktop == desktop && refers(&w.monitor)
                })
                .collect();
            let rank = |i: usize| {
                let w = &self.workspaces[i];
                (
                    w.monitor == id,
                    path.is_some_and(|p| w.monitor.eq_ignore_ascii_case(p)),
                    !w.windows.is_empty(),
                )
            };
            // The first of the best ones.
            let best = candidates
                .iter()
                .copied()
                .rev()
                .max_by_key(|&i| rank(i))
                .expect("at least one per desktop");
            if self.workspaces[best].monitor != id {
                id.clone_into(&mut self.workspaces[best].monitor);
                renamed += 1;
            }
            for i in candidates.into_iter().rev() {
                if i != best {
                    self.workspaces.remove(i);
                }
            }
        }
        renamed
    }

    /// Where a matching window last was. The entry is consumed so that
    /// multiple windows of the same program each get their own place back.
    /// Same title takes precedence.
    pub fn take_window(
        &mut self,
        monitor: &str,
        desktop: &str,
        window: WindowProps<'_>,
    ) -> Option<SavedWindow> {
        let ws = self
            .workspaces
            .iter_mut()
            .find(|w| w.monitor == monitor && w.desktop == desktop)?;
        let same_program =
            |w: &SavedWindow| w.exe.eq_ignore_ascii_case(window.exe) && w.class == window.class;
        let index = ws
            .windows
            .iter()
            .position(|w| same_program(w) && w.title == window.title)
            .or_else(|| ws.windows.iter().position(same_program))?;
        Some(ws.windows.remove(index))
    }

    /// For a window that opened on another monitor than where it last was:
    /// its entry on `desktop` is dropped, so that it is not left for another
    /// window of its program. Same title takes precedence.
    pub fn forget_window(&mut self, desktop: &str, window: WindowProps<'_>) {
        let same_program =
            |w: &SavedWindow| w.exe.eq_ignore_ascii_case(window.exe) && w.class == window.class;
        let find = |state: &Self, title: bool| {
            state
                .workspaces
                .iter()
                .enumerate()
                .filter(|(_, ws)| ws.desktop == desktop)
                .find_map(|(i, ws)| {
                    ws.windows
                        .iter()
                        .position(|w| same_program(w) && (!title || w.title == window.title))
                        .map(|j| (i, j))
                })
        };
        if let Some((i, j)) = find(self, true).or_else(|| find(self, false)) {
            self.workspaces[i].windows.remove(j);
        }
    }
}

/// Where a window joins the stack it was in during the last run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackPlace {
    /// A member that is back already.
    pub target: WindowId,
    /// Directly after `target` (otherwise before it).
    pub after: bool,
    /// The window that was visible if it is back (the joining one
    /// included), otherwise the first of those that are: the same one in
    /// whatever order they return.
    pub front: Option<WindowId>,
    /// It was an overflow stack.
    pub overflow: bool,
}

/// A member of a saved stack that is back.
#[derive(Debug, Clone, Copy)]
struct Member {
    index: usize,
    id: WindowId,
    active: bool,
}

/// The saved stacks as far as their windows have come back in this run.
/// The windows return one by one and in any order; each joins the members
/// that are there already at its old position.
#[derive(Debug, Default)]
pub struct RestoredStacks<K> {
    groups: HashMap<(K, usize, usize), Vec<Member>>,
}

impl<K: std::hash::Hash + Eq> RestoredStacks<K> {
    /// Notes that `id` was the member `stack` of a stack in zone `zone` of
    /// workspace `key`. Returns where it joins the members that are still
    /// there (`present`); `None` for the first one, which goes in like any
    /// other window.
    pub fn join(
        &mut self,
        key: K,
        zone: usize,
        stack: SavedStack,
        id: WindowId,
        present: impl Fn(WindowId) -> bool,
    ) -> Option<StackPlace> {
        let members = self.groups.entry((key, zone, stack.group)).or_default();
        // Members that were closed or moved away in the meantime.
        members.retain(|m| m.id != id && present(m.id));
        let before = members
            .iter()
            .filter(|m| m.index <= stack.index)
            .max_by_key(|m| m.index);
        let place = match before {
            Some(m) => Some((m.id, true)),
            None => members
                .iter()
                .min_by_key(|m| m.index)
                .map(|m| (m.id, false)),
        };
        members.push(Member {
            index: stack.index,
            id,
            active: stack.active,
        });
        let front = members
            .iter()
            .find(|m| m.active)
            .or_else(|| members.iter().min_by_key(|m| m.index))
            .map(|m| m.id);
        place.map(|(target, after)| StackPlace {
            target,
            after,
            front,
            overflow: stack.overflow,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props<'a>(exe: &'a str, title: &'a str) -> WindowProps<'a> {
        WindowProps {
            exe,
            class: "Cls",
            title,
        }
    }

    fn saved(exe: &str, title: &str, zone: usize) -> SavedWindow {
        SavedWindow {
            exe: exe.into(),
            class: "Cls".into(),
            title: title.into(),
            zone,
            stack: None,
            closed: false,
            hwnd: None,
        }
    }

    #[test]
    fn saved_windows_are_matched_to_open_ones_once() {
        let mut closed = saved("mail.exe", "Inbox", 0);
        closed.closed = true;
        let ws = SavedWorkspace {
            windows: vec![
                saved("code.exe", "a", 0),
                saved("code.exe", "b", 1),
                closed,
                saved("code.exe", "c", 1),
                saved("mail.exe", "Inbox", 0),
            ],
            ..SavedWorkspace::default()
        };
        let props = |exe, title| WindowProps {
            exe,
            class: "Cls",
            title,
        };
        // "b" kept its title but is in zone 0 now; the editor that was "a"
        // has another title. The open inbox is the one that was open.
        let live = [
            (10, 0, props("code.exe", "b")),
            (11, 1, props("code.exe", "renamed")),
            (12, 0, props("code.exe", "other")),
            (13, 0, props("mail.exe", "Inbox")),
        ];
        let ids = ws.match_windows(&live);
        assert_eq!(ids.get(&1), Some(&10));
        assert_eq!(ids.get(&0), Some(&12), "same program in the same zone");
        assert_eq!(ids.get(&3), Some(&11));
        assert_eq!(ids.get(&2), None);
        assert_eq!(ids.get(&4), Some(&13));
    }

    #[test]
    fn prefers_same_title_and_consumes_entries() {
        let mut state = SavedState {
            workspaces: vec![SavedWorkspace {
                monitor: "M".into(),
                desktop: "D".into(),
                layout: "columns-2".into(),
                paused: false,
                zones: vec![ZoneMode::Stack, ZoneMode::Auto],
                windows: vec![saved("code.exe", "a", 0), saved("code.exe", "b", 1)],
                ..SavedWorkspace::default()
            }],
        };
        let zone = |state: &mut SavedState, monitor: &str, exe: &str, title: &str| {
            state
                .take_window(monitor, "D", props(exe, title))
                .map(|w| w.zone)
        };
        assert_eq!(zone(&mut state, "M", "Code.exe", "b"), Some(1));
        assert_eq!(zone(&mut state, "M", "code.exe", "new"), Some(0));
        assert_eq!(zone(&mut state, "M", "code.exe", "a"), None);
        assert_eq!(zone(&mut state, "X", "code.exe", "a"), None);
    }

    #[test]
    fn a_window_elsewhere_forgets_its_entry_on_its_desktop() {
        let workspace = |monitor: &str, desktop: &str, windows| SavedWorkspace {
            monitor: monitor.into(),
            desktop: desktop.into(),
            layout: "single".into(),
            paused: false,
            zones: Vec::new(),
            windows,
            ..SavedWorkspace::default()
        };
        let mut state = SavedState {
            workspaces: vec![
                workspace("A", "D", vec![saved("mail.exe", "Inbox", 0)]),
                workspace("B", "D", vec![saved("mail.exe", "Draft", 0)]),
                workspace("B", "E", vec![saved("mail.exe", "Other", 0)]),
            ],
        };
        let titles = |state: &SavedState| {
            state
                .workspaces
                .iter()
                .flat_map(|w| w.windows.iter().map(|s| s.title.clone()))
                .collect::<Vec<_>>()
        };
        // Same title first, wherever on its desktop.
        state.forget_window("D", props("mail.exe", "Draft"));
        assert_eq!(titles(&state), ["Inbox", "Other"]);
        // Otherwise one of its program, only on its desktop.
        state.forget_window("D", props("mail.exe", "New"));
        assert_eq!(titles(&state), ["Other"]);
        state.forget_window("D", props("mail.exe", "New"));
        assert_eq!(titles(&state), ["Other"]);
    }

    #[test]
    fn a_monitor_takes_over_what_was_saved_for_it_on_other_ports() {
        use crate::monitor_id::{RegisteredMonitor, refers_to};
        let registry = vec![
            RegisteredMonitor::new("DELD12C", "4&3157e5c&2&UID24648", Some("GSR6KK3".into())),
            RegisteredMonitor::new("DELD12C", "4&3157e5c&2&UID8263", Some("GSR6KK3".into())),
            RegisteredMonitor::new(
                "DELA07B",
                "4&3157e5c&2&UID12615",
                Some("0FFXD48E3DGL".into()),
            ),
        ];
        let (old_port, this_port, other) = (
            registry[0].path.as_str(),
            registry[1].path.as_str(),
            registry[2].path.as_str(),
        );
        let entry = |monitor: &str, desktop: &str, windows: Vec<SavedWindow>| SavedWorkspace {
            monitor: monitor.into(),
            desktop: desktop.into(),
            layout: "single".into(),
            windows,
            ..Default::default()
        };
        let wide = "DISPLAY#DELD12C#GSR6KK3";
        let refers = |stored: &str| refers_to(stored, wide, &registry);
        // As state.json had it, sorted by identifier: the Dell from two dock
        // outputs, the stale and empty entry first.
        let mut state = SavedState {
            workspaces: vec![
                entry(other, "d1", vec![saved("chrome.exe", "mail", 0)]),
                entry(old_port, "d1", vec![]),
                entry(old_port, "d2", vec![saved("code.exe", "notes", 0)]),
                entry(this_port, "d1", vec![saved("claude.exe", "Claude", 1)]),
            ],
        };
        assert_eq!(state.adopt(wide, Some(this_port), refers), 2);
        let summary: Vec<(&str, &str, usize)> = state
            .workspaces
            .iter()
            .map(|w| (w.monitor.as_str(), w.desktop.as_str(), w.windows.len()))
            .collect();
        assert_eq!(
            summary,
            [(other, "d1", 1), (wide, "d2", 1), (wide, "d1", 1)]
        );
        assert_eq!(
            state.workspace(wide, "d1").unwrap().windows[0].exe,
            "claude.exe"
        );
        // Nothing left to take over.
        assert_eq!(state.adopt(wide, Some(this_port), refers), 0);

        // On a port without an entry of its own: the one with windows.
        let mut state = SavedState {
            workspaces: vec![
                entry(old_port, "d1", vec![]),
                entry(this_port, "d1", vec![saved("claude.exe", "Claude", 1)]),
            ],
        };
        assert_eq!(state.adopt(wide, None, refers), 1);
        assert_eq!(state.workspaces.len(), 1);
        assert_eq!(state.workspaces[0].windows.len(), 1);
    }

    #[test]
    fn json_roundtrip_and_missing_fields() {
        let stacked = SavedWindow {
            stack: Some(SavedStack {
                group: 1,
                index: 2,
                active: true,
                overflow: false,
            }),
            ..saved("b.exe", "s", 0)
        };
        let state = SavedState {
            workspaces: vec![SavedWorkspace {
                monitor: "M".into(),
                layout: "single".into(),
                windows: vec![saved("a.exe", "t", 2), stacked],
                ..Default::default()
            }],
        };
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<SavedState>(&json).unwrap(), state);
        // Windows outside stacks are written as before.
        assert_eq!(json.matches("\"stack\"").count(), 1);
        assert_eq!(
            serde_json::from_str::<SavedState>("{}").unwrap(),
            SavedState::default()
        );
        // State of a version that did not know stacks.
        let old = r#"{"workspaces":[{"monitor":"M","windows":[{"exe":"a.exe","zone":1}]}]}"#;
        let old: SavedState = serde_json::from_str(old).unwrap();
        assert_eq!(old.workspaces[0].windows[0].stack, None);
    }

    #[test]
    fn saved_spaces_roundtrip_flat() {
        let space = SavedSpace {
            number: 3,
            name: Some("Mail".into()),
            visible: false,
            zone: None,
            workspace: SavedWorkspace {
                monitor: "M".into(),
                desktop: "D".into(),
                layout: "single".into(),
                windows: vec![SavedWindow {
                    hwnd: Some(42),
                    ..saved("mail.exe", "Inbox", 0)
                }],
                ..Default::default()
            },
        };
        let json = serde_json::to_string(&space).unwrap();
        assert!(json.contains("\"monitor\":\"M\""), "flat: {json}");
        assert!(json.contains("\"hwnd\":42"));
        let top =
            |json: &str| serde_json::from_str::<serde_json::Value>(json).unwrap()["zone"].clone();
        assert!(top(&json).is_null(), "a monitor's workspace: {json}");
        assert_eq!(serde_json::from_str::<SavedSpace>(&json).unwrap(), space);
        // A group of windows in a zone keeps its zone.
        let group = SavedSpace {
            zone: Some(2),
            ..space.clone()
        };
        let json = serde_json::to_string(&group).unwrap();
        assert_eq!(top(&json), 2, "{json}");
        assert_eq!(serde_json::from_str::<SavedSpace>(&json).unwrap(), group);
        // Windows of workspaces that are shown are saved without handles.
        let plain = serde_json::to_string(&saved("a.exe", "t", 0)).unwrap();
        assert!(!plain.contains("hwnd"));
    }

    fn member(group: usize, index: usize, active: bool) -> SavedStack {
        SavedStack {
            group,
            index,
            active,
            overflow: false,
        }
    }

    #[test]
    fn stack_members_return_to_their_places_in_any_order() {
        let mut stacks = RestoredStacks::default();
        let all = |_| true;
        // The first one is alone and goes in like any window.
        assert_eq!(stacks.join("ws", 0, member(0, 2, false), 12, all), None);
        // Before the one that is there.
        assert_eq!(
            stacks.join("ws", 0, member(0, 0, true), 10, all),
            Some(StackPlace {
                target: 12,
                after: false,
                front: Some(10),
                overflow: false,
            })
        );
        // Between the two: after its predecessor; the visible one stays.
        assert_eq!(
            stacks.join("ws", 0, member(0, 1, false), 11, all),
            Some(StackPlace {
                target: 10,
                after: true,
                front: Some(10),
                overflow: false,
            })
        );
        // At the end.
        assert_eq!(
            stacks.join("ws", 0, member(0, 3, false), 13, all),
            Some(StackPlace {
                target: 12,
                after: true,
                front: Some(10),
                overflow: false,
            })
        );
    }

    #[test]
    fn stacks_are_kept_apart_and_forget_members_that_left() {
        let mut stacks = RestoredStacks::default();
        let all = |_| true;
        assert_eq!(stacks.join("ws", 0, member(0, 0, false), 1, all), None);
        // Another stack, zone or workspace: a stack of its own.
        assert_eq!(stacks.join("ws", 0, member(1, 1, false), 2, all), None);
        assert_eq!(stacks.join("ws", 1, member(0, 1, false), 3, all), None);
        assert_eq!(stacks.join("other", 0, member(0, 1, false), 4, all), None);
        // The only member has left its zone: the next one starts anew, and
        // without the window that was visible the first one is in front.
        assert_eq!(
            stacks.join("ws", 0, member(0, 1, false), 5, |id| id != 1),
            None
        );
        let place = stacks.join("ws", 0, member(0, 2, false), 6, all).unwrap();
        assert_eq!((place.target, place.after, place.front), (5, true, Some(5)));
    }
}
