//! The summary of the state that event subscribers follow (see
//! [`tessera_core::events`]).

use std::collections::BTreeMap;

use tessera_core::events::{MonitorSummary, Summary, WindowSummary, WorkspaceSummary};
use tessera_win::monitor;
use tessera_win::position;
use tessera_win::window::Window;

use super::{Mode, Wm};

impl Wm {
    /// The state as subscribers see it, from what Tessera keeps in memory.
    /// `None` while windows are taken over at the start or the monitors are
    /// changing: what happens meanwhile is reported as one change once it
    /// is over.
    pub fn summary(&self) -> Option<Summary> {
        if self.adopting || self.settling {
            return None;
        }
        let desktop = self.current_desktop();
        let private = self.privacy.as_ref().map(|p| &p.hidden);
        let is_private = |w: &Window| private.is_some_and(|hidden| hidden.contains_key(w));

        let monitors = self
            .monitors
            .iter()
            .map(|m| {
                let ws = self.workspaces.get(&(m.id.clone(), desktop.clone()));
                MonitorSummary {
                    id: m.id.clone(),
                    layout: ws.map_or_else(
                        || self.config.config.general.default_layout.clone(),
                        |ws| ws.layout.clone(),
                    ),
                    paused: ws.is_some_and(|ws| ws.paused),
                    zone_modes: ws
                        .map_or_else(Vec::new, |ws| ws.zones().iter().map(|z| z.mode).collect()),
                }
            })
            .collect();

        let zone_mode = self.zone_mode();
        let spaces = self.spaces_enabled();
        let windows = self
            .windows
            .iter()
            .filter(|(w, _)| !is_private(w))
            .map(|(&window, tracked)| {
                let key = self.workspace_of(window);
                let zone = key
                    .as_ref()
                    .and_then(|key| self.workspaces[key].zone_of(window.id()));
                let monitor = match &key {
                    Some(key) => Some(key.0.clone()),
                    None => {
                        let handle = monitor::handle_for_window(window);
                        self.monitors
                            .iter()
                            .find(|m| m.handle == handle)
                            .map(|m| m.id.clone())
                    }
                };
                let workspace = if !spaces {
                    None
                } else if let Some(key) = &key {
                    let ws = &self.workspaces[key];
                    if zone_mode {
                        zone.and_then(|z| ws.group(z)).map(|g| g.number)
                    } else {
                        Some(ws.number).filter(|n| *n > 0)
                    }
                } else {
                    self.spaces.number_of(window.id())
                };
                let summary = WindowSummary {
                    exe: tracked.exe.clone(),
                    class: tracked.class.clone(),
                    title: tracked.title.clone(),
                    monitor,
                    zone: zone.and_then(|z| u8::try_from(z + 1).ok()),
                    floating: tracked.mode != Mode::Tiled,
                    minimized: tracked.minimized,
                    workspace,
                };
                (window.id(), summary)
            })
            .collect();

        let mut workspaces = BTreeMap::new();
        if spaces {
            let summary = |name: &Option<String>, monitor: &str, zone: Option<usize>, shown| {
                WorkspaceSummary {
                    name: name.clone(),
                    monitor: monitor.to_owned(),
                    zone: zone.and_then(|z| u8::try_from(z + 1).ok()),
                    shown,
                }
            };
            if zone_mode {
                for (key, zone, group) in self.shown_groups() {
                    workspaces.insert(group.number, summary(&group.name, &key.0, Some(zone), true));
                }
            } else {
                for (key, ws) in &self.workspaces {
                    if ws.number > 0 {
                        workspaces.insert(ws.number, summary(&ws.name, &key.0, None, true));
                    }
                }
                // Those of monitors that are gone wait for them.
                for (monitor, _, ws) in self.parked.workspaces() {
                    if ws.number > 0 {
                        workspaces
                            .entry(ws.number)
                            .or_insert_with(|| summary(&ws.name, monitor, None, false));
                    }
                }
            }
            for hidden in self.spaces.iter() {
                let ws = &hidden.workspace;
                workspaces
                    .entry(hidden.number())
                    .or_insert_with(|| summary(&ws.name, &hidden.location.0, hidden.zone, false));
            }
        }

        Some(Summary {
            desktop: self
                .desktop_ids
                .iter()
                .position(|id| *id == desktop)
                .map(|i| (i + 1, desktop.clone())),
            focus: position::foreground()
                .filter(|w| self.windows.contains_key(w) && !is_private(w))
                .map(|w| w.id()),
            monitors,
            windows,
            workspaces,
            sharing: self.shared,
            private_hidden: self.privacy.is_some(),
        })
    }
}
