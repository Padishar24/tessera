//! State that survives a restart (`state.json`): layout and pause per
//! workspace as well as the zone and the stack of each window.
//!
//! Window handles are new after a restart; windows are therefore recognized
//! by program, window class and (if possible) title.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::rules::WindowProps;
use crate::tree::{WindowId, ZoneMode};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedState {
    pub workspaces: Vec<SavedWorkspace>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedWorkspace {
    pub monitor: String,
    pub desktop: String,
    pub layout: String,
    pub paused: bool,
    /// Mode of each zone (auto, stack, columns, rows), in zone order.
    pub zones: Vec<ZoneMode>,
    pub windows: Vec<SavedWindow>,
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
}

impl SavedState {
    pub fn workspace(&self, monitor: &str, desktop: &str) -> Option<&SavedWorkspace> {
        self.workspaces
            .iter()
            .find(|w| w.monitor == monitor && w.desktop == desktop)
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
        }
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
    fn json_roundtrip_and_missing_fields() {
        let stacked = SavedWindow {
            stack: Some(SavedStack {
                group: 1,
                index: 2,
                active: true,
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

    fn member(group: usize, index: usize, active: bool) -> SavedStack {
        SavedStack {
            group,
            index,
            active,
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
            })
        );
        // Between the two: after its predecessor; the visible one stays.
        assert_eq!(
            stacks.join("ws", 0, member(0, 1, false), 11, all),
            Some(StackPlace {
                target: 10,
                after: true,
                front: Some(10),
            })
        );
        // At the end.
        assert_eq!(
            stacks.join("ws", 0, member(0, 3, false), 13, all),
            Some(StackPlace {
                target: 12,
                after: true,
                front: Some(10),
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
