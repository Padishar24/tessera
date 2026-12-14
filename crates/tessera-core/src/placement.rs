//! What Tessera remembers across restarts (`placement.json`): for every
//! monitor setup it has seen, the arrangement of each monitor on each
//! virtual desktop - layout, pause, zone modes and where each window was,
//! minimized ones included, as well as windows that are not open right now.
//!
//! A setup is the set of connected monitors, by their identifiers (see
//! [`crate::monitor_id`]). The same monitor can be arranged differently
//! depending on what else is connected: the laptop panel alone holds every
//! window, next to two monitors it may hold none.
//!
//! Windows are recognized by program, window class and, where it still
//! fits, title (see [`SavedState::take_window`]); their handles are new
//! after a restart.
//!
//! Versions before 1.12 kept one entry per monitor, whatever else was
//! connected, in `state.json`. Those entries are read once and serve as the
//! fallback for monitors that no setup has an entry for yet.

use serde::{Deserialize, Serialize};

use crate::rules::WindowProps;
use crate::scene::{Scene, SceneMonitor, SceneWindow};
use crate::state::{SavedSpace, SavedState, SavedWindow, SavedWorkspace};

/// Format of `placement.json`.
pub const VERSION: u32 = 1;
/// Setups kept; the ones used longest ago are dropped beyond that.
pub const KEEP_SETUPS: usize = 20;
/// Windows kept per workspace that are not open: closed ones, and those not
/// started again since Tessera started. The ones that left last are kept.
pub const KEEP_ABSENT: usize = 20;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlacementStore {
    pub version: u32,
    /// The most recently used first.
    pub setups: Vec<Setup>,
    /// From `state.json` of an earlier version: one entry per monitor and
    /// desktop, whatever else was connected. Used for monitors that the
    /// setup has no entry for.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fallback: Vec<SavedWorkspace>,
    /// The workspaces with their numbers and names, whatever the setup;
    /// the hidden ones with their windows.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub spaces: Vec<SavedSpace>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Setup {
    /// Identifiers of its monitors, sorted.
    pub monitors: Vec<String>,
    /// Per monitor and desktop, sorted by both.
    pub workspaces: Vec<SavedWorkspace>,
}

impl PlacementStore {
    /// The text of `placement.json`. Zone modes that older versions do
    /// not know are written so that they can still read the file (see
    /// [`crate::tree::modes_for_file`]).
    pub fn to_json(&self) -> String {
        let mut file = self.clone();
        file.workspaces_mut()
            .for_each(SavedWorkspace::modes_for_file);
        serde_json::to_string_pretty(&file).expect("placement is serializable")
    }

    /// Reads `placement.json` (see [`to_json`](Self::to_json)).
    pub fn from_json(text: &str) -> serde_json::Result<Self> {
        let mut store: PlacementStore = serde_json::from_str(text)?;
        store
            .workspaces_mut()
            .for_each(SavedWorkspace::modes_from_file);
        Ok(store)
    }

    fn workspaces_mut(&mut self) -> impl Iterator<Item = &mut SavedWorkspace> {
        let spaces = self.spaces.iter_mut().map(|s| &mut s.workspace);
        self.setups
            .iter_mut()
            .flat_map(|s| &mut s.workspaces)
            .chain(&mut self.fallback)
            .chain(spaces)
    }
}

/// A window that is open, with the workspace it is in (or was minimized
/// from), if any.
#[derive(Debug, Clone, Copy)]
pub struct LiveWindow<'a> {
    pub monitor: &'a str,
    pub desktop: &'a str,
    pub props: WindowProps<'a>,
}

/// The key of a setup: its monitors' identifiers, sorted.
pub fn setup_key<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut key: Vec<String> = ids.into_iter().map(str::to_owned).collect();
    key.sort_unstable();
    key.dedup();
    key
}

impl PlacementStore {
    /// The store of a version that only had `state.json`.
    pub fn from_state(state: SavedState) -> Self {
        Self {
            version: VERSION,
            setups: Vec::new(),
            fallback: state.workspaces,
            spaces: Vec::new(),
        }
    }

    pub fn setup(&self, key: &[String]) -> Option<&Setup> {
        self.setups.iter().find(|s| s.monitors == key)
    }

    /// Has an arrangement been learned for this setup?
    pub fn knows(&self, key: &[String]) -> bool {
        self.setup(key).is_some()
    }

    /// Stores the arrangement of a setup, as the most recently used one.
    pub fn remember(&mut self, key: &[String], mut workspaces: Vec<SavedWorkspace>) {
        workspaces.sort_by(|a, b| (&a.monitor, &a.desktop).cmp(&(&b.monitor, &b.desktop)));
        self.setups.retain(|s| s.monitors != key);
        self.setups.insert(
            0,
            Setup {
                monitors: key.to_vec(),
                workspaces,
            },
        );
        self.setups.truncate(KEEP_SETUPS);
        self.version = VERSION;
    }

    /// What a window may claim in this setup when it is tiled for the first
    /// time: the setup's entries, and for monitors and desktops it has none
    /// for, the fallback. Entries that belong to a window that is open
    /// (`live`) are left out.
    pub fn claimable(&self, key: &[String], live: &[LiveWindow<'_>]) -> SavedState {
        // Entries are taken away from this copy as windows claim them:
        // the arrangements, which refer to them by position, do not fit it.
        let mut workspaces: Vec<SavedWorkspace> = self
            .setup(key)
            .into_iter()
            .flat_map(|s| s.workspaces.iter().cloned())
            .map(SavedWorkspace::without_trees)
            .collect();
        for entry in &self.fallback {
            let covered = workspaces
                .iter()
                .any(|w| w.monitor == entry.monitor && w.desktop == entry.desktop);
            if key.contains(&entry.monitor) && !covered {
                workspaces.push(entry.clone());
            }
        }
        let mut state = SavedState { workspaces };
        remove_matched(&mut state.workspaces, live);
        state
    }

    /// The arrangement of a setup on one desktop as a scene, for applying
    /// it to the open windows. `None` if nothing was learned for it.
    /// Places of windows that were closed are left out: they would take
    /// an open window of their program away from its own place.
    pub fn as_scene(&self, key: &[String], desktop: &str) -> Option<Scene> {
        let monitors: Vec<SceneMonitor> = self
            .setup(key)?
            .workspaces
            .iter()
            .filter(|w| w.desktop == desktop)
            .map(|w| SceneMonitor {
                id: w.monitor.clone(),
                name: String::new(),
                layout: w.layout.clone(),
                zones: w.zones.clone(),
                modes: Vec::new(),
                windows: w
                    .windows
                    .iter()
                    .filter(|window| !window.closed)
                    .map(|window| SceneWindow {
                        exe: window.exe.clone(),
                        class: window.class.clone(),
                        zone: window.zone + 1,
                        path: String::new(),
                    })
                    .collect(),
            })
            .collect();
        (!monitors.is_empty()).then(|| Scene {
            name: "learned".into(),
            auto: false,
            launch: false,
            monitors,
        })
    }

    /// The desktops a setup has entries for.
    pub fn desktops(&self, key: &[String]) -> Vec<String> {
        let mut desktops: Vec<String> = self
            .setup(key)
            .into_iter()
            .flat_map(|s| &s.workspaces)
            .map(|w| w.desktop.clone())
            .collect();
        desktops.sort_unstable();
        desktops.dedup();
        desktops
    }

    /// A monitor has a new identifier.
    pub fn rename_monitor(&mut self, from: &str, to: &str) {
        for setup in &mut self.setups {
            if !setup.monitors.iter().any(|m| m == from) {
                continue;
            }
            for monitor in &mut setup.monitors {
                if monitor == from {
                    to.clone_into(monitor);
                }
            }
            setup.monitors.sort_unstable();
            setup.monitors.dedup();
            rename_in(&mut setup.workspaces, from, to);
        }
        // Two setups that are the same one now: the more recent one stays.
        let mut seen: Vec<Vec<String>> = Vec::new();
        self.setups.retain(|s| {
            let new = !seen.contains(&s.monitors);
            if new {
                seen.push(s.monitors.clone());
            }
            new
        });
        rename_in(&mut self.fallback, from, to);
    }

    /// Takes over what the fallback holds for the monitor that is now
    /// identified as `id` under other identifiers (see
    /// [`SavedState::adopt`]). Returns how many entries were renamed.
    pub fn adopt(&mut self, id: &str, path: Option<&str>, refers: impl Fn(&str) -> bool) -> usize {
        let mut fallback = SavedState {
            workspaces: std::mem::take(&mut self.fallback),
        };
        let renamed = fallback.adopt(id, path, refers);
        self.fallback = fallback.workspaces;
        renamed
    }

    /// Entries saved under identifiers that a monitor only had for a
    /// moment (GDI names that stand in for it) tell nothing about which
    /// monitor it was.
    pub fn drop_entries(&mut self, stand_in: impl Fn(&str) -> bool) {
        self.setups
            .retain(|s| !s.monitors.iter().any(|m| stand_in(m)));
        self.fallback.retain(|w| !stand_in(&w.monitor));
    }

    /// A virtual desktop was removed; its windows are on another one now.
    pub fn forget_desktop(&mut self, desktop: &str) {
        for setup in &mut self.setups {
            setup.workspaces.retain(|w| w.desktop != desktop);
        }
        self.fallback.retain(|w| w.desktop != desktop);
    }
}

/// The arrangement of a setup as it is now: the workspaces as they are
/// (`live`), each followed by the windows that were placed there and are
/// not open (`absent`, in the order they left; the last
/// [`KEEP_ABSENT`] of them). `absent` holds only entries that no open
/// window took: matching them against the open windows again would let a
/// window that has its place already use up the entry of a closed window
/// of its program. They are marked as closed. Workspaces of `absent` that
/// `keep` rejects (monitors that are not part of the setup) are dropped.
pub fn snapshot(
    mut live: Vec<SavedWorkspace>,
    absent: &SavedState,
    keep: impl Fn(&str) -> bool,
) -> Vec<SavedWorkspace> {
    let mut absent = absent.workspaces.clone();
    absent.retain(|w| keep(&w.monitor));
    for gone in absent {
        let mut gone = gone.without_trees();
        let mut windows = std::mem::take(&mut gone.windows);
        let excess = windows.len().saturating_sub(KEEP_ABSENT);
        windows.drain(..excess);
        for window in &mut windows {
            window.closed = true;
        }
        match live
            .iter_mut()
            .find(|w| w.monitor == gone.monitor && w.desktop == gone.desktop)
        {
            Some(workspace) => workspace.windows.extend(windows),
            None => live.push(SavedWorkspace { windows, ..gone }),
        }
    }
    live
}

fn rename_in(workspaces: &mut Vec<SavedWorkspace>, from: &str, to: &str) {
    let taken: Vec<String> = workspaces
        .iter()
        .filter(|w| w.monitor == to)
        .map(|w| w.desktop.clone())
        .collect();
    // An entry under the new identifier is more recent.
    workspaces.retain(|w| !(w.monitor == from && taken.contains(&w.desktop)));
    for w in workspaces.iter_mut().filter(|w| w.monitor == from) {
        to.clone_into(&mut w.monitor);
    }
}

/// Removes one entry for each open window: the one of the same program in
/// the same workspace with the same title if there is one, otherwise with
/// the same title elsewhere, otherwise of the same program in the same
/// workspace, otherwise of the same program anywhere.
fn remove_matched(workspaces: &mut [SavedWorkspace], live: &[LiveWindow<'_>]) {
    let mut matched = vec![false; live.len()];
    for pass in 0..4 {
        let same_title = pass < 2;
        let same_place = pass % 2 == 0;
        for (i, window) in live.iter().enumerate() {
            if matched[i] {
                continue;
            }
            let found = workspaces.iter_mut().find_map(|w| {
                if same_place && (w.monitor != window.monitor || w.desktop != window.desktop) {
                    return None;
                }
                let index = w.windows.iter().position(|saved| {
                    same_program(saved, window.props)
                        && (!same_title || saved.title == window.props.title)
                })?;
                Some((w, index))
            });
            if let Some((w, index)) = found {
                w.windows.remove(index);
                matched[i] = true;
            }
        }
    }
}

fn same_program(saved: &SavedWindow, window: WindowProps<'_>) -> bool {
    saved.exe.eq_ignore_ascii_case(window.exe) && saved.class == window.class
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::ZoneMode;

    fn window(exe: &str, title: &str, zone: usize) -> SavedWindow {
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

    fn workspace(monitor: &str, desktop: &str, windows: Vec<SavedWindow>) -> SavedWorkspace {
        SavedWorkspace {
            monitor: monitor.into(),
            desktop: desktop.into(),
            layout: "single".into(),
            paused: false,
            zones: vec![ZoneMode::Auto],
            windows,
            ..SavedWorkspace::default()
        }
    }

    fn live<'a>(monitor: &'a str, exe: &'a str, title: &'a str) -> LiveWindow<'a> {
        LiveWindow {
            monitor,
            desktop: "d",
            props: WindowProps {
                exe,
                class: "Cls",
                title,
            },
        }
    }

    fn titles(state: &[SavedWorkspace]) -> Vec<(String, String)> {
        state
            .iter()
            .flat_map(|w| {
                w.windows
                    .iter()
                    .map(move |window| (w.monitor.clone(), window.title.clone()))
            })
            .collect()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(m, t)| ((*m).to_owned(), (*t).to_owned()))
            .collect()
    }

    #[test]
    fn setups_are_kept_apart_and_the_recent_ones_stay() {
        let docked = setup_key(["wide", "laptop", "side"]);
        let alone = setup_key(["laptop"]);
        assert_eq!(docked, ["laptop", "side", "wide"]);
        let mut store = PlacementStore::default();
        store.remember(&docked, vec![workspace("laptop", "d", vec![])]);
        store.remember(
            &alone,
            vec![workspace("laptop", "d", vec![window("a.exe", "A", 0)])],
        );
        assert!(store.knows(&docked) && store.knows(&alone));
        assert_eq!(store.setups[0].monitors, alone);
        assert!(
            store.setup(&docked).unwrap().workspaces[0]
                .windows
                .is_empty()
        );
        // Remembered again: in front.
        store.remember(&docked, vec![]);
        assert_eq!(store.setups[0].monitors, docked);
        assert_eq!(store.setups.len(), 2);
        for i in 0..KEEP_SETUPS {
            store.remember(&setup_key([format!("m{i}").as_str()]), vec![]);
        }
        assert_eq!(store.setups.len(), KEEP_SETUPS);
        assert!(!store.knows(&alone));
    }

    #[test]
    fn open_windows_do_not_leave_their_entries_to_others() {
        let key = setup_key(["wide", "laptop"]);
        let mut store = PlacementStore::default();
        store.remember(
            &key,
            vec![
                workspace(
                    "wide",
                    "d",
                    vec![
                        window("mail.exe", "Inbox", 1),
                        window("code.exe", "a", 0),
                        window("code.exe", "b", 1),
                    ],
                ),
                workspace("laptop", "d", vec![window("chat.exe", "Chat", 0)]),
            ],
        );
        // Mail is open on the laptop now, with another title; one editor is
        // open where the first one was, with the second one's title.
        let open = [
            live("laptop", "mail.exe", "Draft"),
            live("wide", "code.exe", "b"),
        ];
        let state = store.claimable(&key, &open);
        assert_eq!(
            titles(&state.workspaces),
            pairs(&[("laptop", "Chat"), ("wide", "a")])
        );
        // Layout and modes stay for the workspaces themselves.
        assert_eq!(state.workspaces.len(), 2);
        // Arrangements refer to windows by position: none in this copy,
        // from which entries are taken.
        store.setups[0].workspaces[0].trees = vec![crate::tree::SavedTree::default()];
        let state = store.claimable(&key, &[]);
        assert!(state.workspaces.iter().all(|w| w.trees.is_empty()));
        assert!(!store.setups[0].workspaces[0].trees.is_empty());
    }

    #[test]
    fn the_old_state_fills_in_for_monitors_without_an_entry() {
        let mut store = PlacementStore::from_state(SavedState {
            workspaces: vec![
                workspace("wide", "d", vec![window("code.exe", "old", 0)]),
                workspace("home", "d", vec![window("game.exe", "x", 0)]),
                workspace("laptop", "d", vec![window("chat.exe", "old", 0)]),
            ],
        });
        let key = setup_key(["wide", "laptop"]);
        store.remember(
            &key,
            vec![workspace("laptop", "d", vec![window("chat.exe", "new", 0)])],
        );
        let state = store.claimable(&key, &[]);
        assert_eq!(
            titles(&state.workspaces),
            pairs(&[("laptop", "new"), ("wide", "old")])
        );
        // A setup that was never seen: the fallback alone.
        let state = store.claimable(&setup_key(["home"]), &[]);
        assert_eq!(titles(&state.workspaces), pairs(&[("home", "x")]));
    }

    #[test]
    fn a_snapshot_keeps_the_windows_that_are_not_open() {
        let live_ws = vec![workspace(
            "wide",
            "d",
            vec![window("code.exe", "a", 0), window("mail.exe", "Inbox", 1)],
        )];
        let mut absent = SavedState {
            workspaces: vec![
                // A second mail window was closed while the inbox stays
                // open: the inbox has its own place, this one keeps its.
                workspace(
                    "wide",
                    "d",
                    vec![window("mail.exe", "Draft", 1), window("notes.exe", "n", 1)],
                ),
                // A desktop without open windows keeps its entry.
                workspace("wide", "other", vec![window("db.exe", "q", 0)]),
                // Not part of the setup.
                workspace("gone", "d", vec![window("x.exe", "x", 0)]),
            ],
        };
        let result = snapshot(live_ws.clone(), &absent, |m| m != "gone");
        assert_eq!(
            titles(&result),
            pairs(&[
                ("wide", "a"),
                ("wide", "Inbox"),
                ("wide", "Draft"),
                ("wide", "n"),
                ("wide", "q")
            ])
        );
        assert_eq!(result[0].windows[2].zone, 1);
        assert_eq!(result[1].desktop, "other");

        // Only the last ones that left are kept.
        absent.workspaces[0].windows = (0..KEEP_ABSENT + 3)
            .map(|i| window("tool.exe", &format!("t{i}"), 0))
            .collect();
        let result = snapshot(live_ws, &absent, |m| m != "gone");
        assert_eq!(result[0].windows.len(), 2 + KEEP_ABSENT);
        assert_eq!(result[0].windows[2].title, "t3");
    }

    #[test]
    fn a_renamed_monitor_takes_its_setups_along() {
        let mut store = PlacementStore::default();
        let old = setup_key([r"\\.\DISPLAY2", "laptop"]);
        let new = setup_key(["wide", "laptop"]);
        store.remember(
            &old,
            vec![workspace(
                r"\\.\DISPLAY2",
                "d",
                vec![window("a.exe", "old", 0)],
            )],
        );
        store.remember(
            &new,
            vec![workspace("wide", "d", vec![window("a.exe", "new", 0)])],
        );
        store.fallback = vec![workspace(r"\\.\DISPLAY2", "d", vec![])];
        store.rename_monitor(r"\\.\DISPLAY2", "wide");
        // Both are the same setup now; the more recent one stays.
        assert_eq!(store.setups.len(), 1);
        assert_eq!(store.setups[0].monitors, new);
        assert_eq!(
            titles(&store.setups[0].workspaces),
            pairs(&[("wide", "new")])
        );
        assert_eq!(store.fallback[0].monitor, "wide");

        let mut store = PlacementStore::default();
        store.remember(
            &old,
            vec![workspace(
                r"\\.\DISPLAY2",
                "d",
                vec![window("a.exe", "old", 0)],
            )],
        );
        store.rename_monitor(r"\\.\DISPLAY2", "wide");
        assert_eq!(store.setups[0].monitors, new);
        assert_eq!(store.setups[0].workspaces[0].monitor, "wide");
    }

    #[test]
    fn a_learned_setup_applies_like_a_scene() {
        let key = setup_key(["wide", "laptop"]);
        let mut store = PlacementStore::default();
        let mut wide = workspace(
            "wide",
            "d",
            vec![window("chat.exe", "c", 0), window("mail.exe", "m", 1)],
        );
        wide.layout = "columns-2".into();
        wide.zones = vec![ZoneMode::Auto, ZoneMode::Stack];
        store.remember(
            &key,
            vec![
                wide,
                workspace("laptop", "d", vec![]),
                workspace("wide", "other", vec![window("db.exe", "q", 0)]),
            ],
        );
        let scene = store.as_scene(&key, "d").unwrap();
        assert_eq!(scene.monitors.len(), 2);
        let wide = scene.monitors.iter().find(|m| m.id == "wide").unwrap();
        assert_eq!(wide.layout, "columns-2");
        assert_eq!(wide.zones, [ZoneMode::Auto, ZoneMode::Stack]);
        let zones: Vec<(&str, usize)> = wide
            .windows
            .iter()
            .map(|w| (w.exe.as_str(), w.zone))
            .collect();
        assert_eq!(zones, [("chat.exe", 1), ("mail.exe", 2)]);
        assert!(store.as_scene(&key, "nowhere").is_none());
        assert!(store.as_scene(&setup_key(["laptop"]), "d").is_none());
        assert_eq!(store.desktops(&key), ["d", "other"]);
    }

    #[test]
    fn a_closed_window_does_not_take_an_open_one_away() {
        let key = setup_key(["narrow", "wide"]);
        let mut store = PlacementStore::default();
        // The inbox is open on the wide monitor; a second mail window was
        // closed on the narrow one, which comes first in the setup.
        let workspaces = snapshot(
            vec![workspace("wide", "d", vec![window("mail.exe", "Inbox", 1)])],
            &SavedState {
                workspaces: vec![workspace(
                    "narrow",
                    "d",
                    vec![window("mail.exe", "Reminder", 0)],
                )],
            },
            |_| true,
        );
        store.remember(&key, workspaces);
        let saved = store.setup(&key).unwrap();
        assert_eq!(saved.workspaces[0].monitor, "narrow");
        assert!(saved.workspaces[0].windows[0].closed);
        assert!(!saved.workspaces[1].windows[0].closed);

        let scene = store.as_scene(&key, "d").unwrap();
        let open = [WindowProps {
            exe: "mail.exe",
            class: "Cls",
            title: "Inbox",
        }];
        let assigned = scene.assign(&open);
        assert_eq!(assigned.len(), 1);
        assert_eq!(scene.monitors[assigned[0].monitor].id, "wide");
        // Its place still waits for it.
        let claimable = store.claimable(&key, &[]);
        assert_eq!(
            titles(&claimable.workspaces),
            pairs(&[("narrow", "Reminder"), ("wide", "Inbox")])
        );
    }

    #[test]
    fn removed_desktops_and_stand_in_names_are_forgotten() {
        let mut store = PlacementStore::from_state(SavedState {
            workspaces: vec![
                workspace("wide", "d", vec![]),
                workspace(r"\\.\DISPLAY3", "d", vec![]),
            ],
        });
        store.remember(
            &setup_key(["wide"]),
            vec![
                workspace("wide", "d", vec![]),
                workspace("wide", "x", vec![]),
            ],
        );
        store.remember(&setup_key([r"\\.\DISPLAY3", "wide"]), vec![]);
        store.drop_entries(crate::monitor_id::is_stand_in);
        store.forget_desktop("x");
        assert_eq!(store.setups.len(), 1);
        assert_eq!(store.setups[0].workspaces.len(), 1);
        assert_eq!(store.fallback.len(), 1);
    }

    #[test]
    fn newer_zone_modes_are_written_so_that_older_versions_read_them() {
        let mut store = PlacementStore::from_state(SavedState::default());
        let mut wide = workspace("wide", "d", vec![window("a.exe", "t", 0)]);
        wide.zones = vec![ZoneMode::Master, ZoneMode::Stack];
        wide.other_layouts = vec![crate::state::SavedLayout {
            layout: "single".into(),
            zones: vec![ZoneMode::Rows],
            ..Default::default()
        }];
        store.remember(&setup_key(["wide"]), vec![wide]);
        let json = store.to_json();
        // What an older version sees: known modes only.
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let saved = &value["setups"][0]["workspaces"][0];
        assert_eq!(saved["zones"], serde_json::json!(["auto", "stack"]));
        assert_eq!(saved["modes"], serde_json::json!(["master", "stack"]));
        assert!(saved["other_layouts"][0].get("modes").is_none());
        assert!(!json.contains("centered"));
        // This version reads them back as they were.
        assert_eq!(PlacementStore::from_json(&json).unwrap(), store);
        // An older version changed the zones and dropped `modes`.
        let older = json.replace("\"auto\",\n", "\"columns\",\n");
        let read = PlacementStore::from_json(&older).unwrap();
        assert_eq!(
            read.setups[0].workspaces[0].zones,
            [ZoneMode::Columns, ZoneMode::Stack]
        );
    }

    #[test]
    fn json_roundtrip() {
        let mut store = PlacementStore::from_state(SavedState::default());
        store.remember(
            &setup_key(["wide"]),
            vec![workspace("wide", "d", vec![window("a.exe", "t", 0)])],
        );
        let json = serde_json::to_string(&store).unwrap();
        assert!(!json.contains("fallback"));
        assert_eq!(
            serde_json::from_str::<PlacementStore>(&json).unwrap(),
            store
        );
        assert_eq!(
            serde_json::from_str::<PlacementStore>("{}").unwrap(),
            PlacementStore::default()
        );
    }

    #[test]
    fn spaces_roundtrip_and_files_without_them() {
        // Written before there were numbered workspaces: no `spaces`, no
        // `hwnd`.
        let mut store = PlacementStore::from_state(SavedState::default());
        store.remember(
            &setup_key(["wide"]),
            vec![workspace("wide", "d", vec![window("a.exe", "t", 0)])],
        );
        let json = serde_json::to_string(&store).unwrap();
        assert!(!json.contains("\"spaces\"") && !json.contains("\"hwnd\""));
        let old = serde_json::from_str::<PlacementStore>(&json).unwrap();
        assert!(old.spaces.is_empty());
        assert_eq!(old, store);

        let mut hidden = workspace("wide", "d", vec![window("b.exe", "u", 1)]);
        hidden.windows[0].hwnd = Some(42);
        store.spaces = vec![SavedSpace {
            number: 3,
            name: Some("Mail".into()),
            visible: false,
            zone: None,
            workspace: hidden,
        }];
        let json = serde_json::to_string(&store).unwrap();
        assert_eq!(
            serde_json::from_str::<PlacementStore>(&json).unwrap(),
            store
        );
    }
}
