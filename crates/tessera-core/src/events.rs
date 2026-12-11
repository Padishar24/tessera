//! Events for subscribers (`tesserac subscribe`): what changed, found by
//! comparing a [`Summary`] of the state before and after.
//!
//! A subscriber sends `{"type":"subscribe","events":[...]}` on the pipe and
//! then reads one JSON line per event (see [`Event`]), after a first line
//! with the [`Response`](crate::ipc::Response) to the request.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::tree::ZoneMode;

/// What subscribers can follow of the state, taken after every change.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
    /// The current virtual desktop: 1-based number and GUID.
    pub desktop: Option<(usize, String)>,
    /// The managed window that has the focus.
    pub focus: Option<u64>,
    /// The connected monitors, on the current desktop.
    pub monitors: Vec<MonitorSummary>,
    /// The managed windows by handle, without the private windows hidden
    /// for screen sharing.
    pub windows: BTreeMap<u64, WindowSummary>,
    /// The workspaces by number (with workspaces on).
    pub workspaces: BTreeMap<u32, WorkspaceSummary>,
    /// The screen is shared (or cast).
    pub sharing: bool,
    /// The private windows are hidden.
    pub private_hidden: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MonitorSummary {
    pub id: String,
    pub layout: String,
    pub paused: bool,
    pub zone_modes: Vec<ZoneMode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowSummary {
    pub exe: String,
    pub class: String,
    pub title: String,
    pub monitor: Option<String>,
    /// Zone (1-based), if tiled.
    pub zone: Option<u8>,
    pub floating: bool,
    pub minimized: bool,
    /// Number of the workspace it belongs to.
    pub workspace: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    pub name: Option<String>,
    /// The monitor it is shown on or was last shown on.
    pub monitor: String,
    /// Zone (1-based) of a group of windows (workspace mode "zone").
    pub zone: Option<u8>,
    pub shown: bool,
}

/// One line of the stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum Event {
    /// Another window got the focus; `hwnd` is `None` if it is no managed
    /// window (e.g. the desktop or the Start menu).
    Focus {
        hwnd: Option<u64>,
        #[serde(flatten)]
        window: Option<WindowSummary>,
    },
    WindowOpened {
        hwnd: u64,
        #[serde(flatten)]
        window: WindowSummary,
    },
    WindowClosed {
        hwnd: u64,
        exe: String,
    },
    /// It went to another monitor, zone or workspace, was floated, tiled,
    /// minimized or restored.
    WindowMoved {
        hwnd: u64,
        #[serde(flatten)]
        window: WindowSummary,
    },
    TitleChanged {
        hwnd: u64,
        title: String,
    },
    WorkspaceShown {
        number: u32,
        #[serde(flatten)]
        workspace: WorkspaceSummary,
    },
    WorkspaceHidden {
        number: u32,
        #[serde(flatten)]
        workspace: WorkspaceSummary,
    },
    WorkspaceRenamed {
        number: u32,
        name: Option<String>,
    },
    /// It went to another monitor or zone.
    WorkspaceMoved {
        number: u32,
        #[serde(flatten)]
        workspace: WorkspaceSummary,
    },
    WorkspaceRemoved {
        number: u32,
    },
    LayoutChanged {
        monitor: String,
        layout: String,
    },
    ZoneModeChanged {
        monitor: String,
        /// 1-based.
        zone: u8,
        mode: ZoneMode,
    },
    PauseChanged {
        monitor: String,
        paused: bool,
    },
    DesktopSwitched {
        /// 1-based.
        number: usize,
        id: String,
    },
    MonitorsChanged {
        monitors: Vec<String>,
    },
    ScreenSharing {
        active: bool,
    },
    PrivateWindows {
        hidden: bool,
    },
    ConfigReloaded {
        /// Parts of the configuration that were left out.
        warnings: usize,
    },
}

/// The name of every event, as in [`Event::name`] and `subscribe`.
pub const EVENT_NAMES: [&str; 18] = [
    "focus",
    "window-opened",
    "window-closed",
    "window-moved",
    "title-changed",
    "workspace-shown",
    "workspace-hidden",
    "workspace-renamed",
    "workspace-moved",
    "workspace-removed",
    "layout-changed",
    "zone-mode-changed",
    "pause-changed",
    "desktop-switched",
    "monitors-changed",
    "screen-sharing",
    "private-windows",
    "config-reloaded",
];

impl Event {
    pub fn name(&self) -> &'static str {
        match self {
            Event::Focus { .. } => "focus",
            Event::WindowOpened { .. } => "window-opened",
            Event::WindowClosed { .. } => "window-closed",
            Event::WindowMoved { .. } => "window-moved",
            Event::TitleChanged { .. } => "title-changed",
            Event::WorkspaceShown { .. } => "workspace-shown",
            Event::WorkspaceHidden { .. } => "workspace-hidden",
            Event::WorkspaceRenamed { .. } => "workspace-renamed",
            Event::WorkspaceMoved { .. } => "workspace-moved",
            Event::WorkspaceRemoved { .. } => "workspace-removed",
            Event::LayoutChanged { .. } => "layout-changed",
            Event::ZoneModeChanged { .. } => "zone-mode-changed",
            Event::PauseChanged { .. } => "pause-changed",
            Event::DesktopSwitched { .. } => "desktop-switched",
            Event::MonitorsChanged { .. } => "monitors-changed",
            Event::ScreenSharing { .. } => "screen-sharing",
            Event::PrivateWindows { .. } => "private-windows",
            Event::ConfigReloaded { .. } => "config-reloaded",
        }
    }

    /// One line of the stream, without the line break.
    pub fn to_line(&self) -> String {
        serde_json::to_string(self).expect("events are serializable")
    }
}

/// Checks the event names of a subscription: empty or `all` means every
/// event. Returns the names, without `all`.
pub fn check_names(names: &[String]) -> Result<Vec<String>, String> {
    let mut checked = Vec::new();
    for name in names {
        let name = name.trim().to_ascii_lowercase();
        if name == "all" {
            return Ok(Vec::new());
        }
        if !EVENT_NAMES.contains(&name.as_str()) {
            return Err(format!(
                "unknown event `{name}` (known: all, {})",
                EVENT_NAMES.join(", ")
            ));
        }
        if !checked.contains(&name) {
            checked.push(name);
        }
    }
    Ok(checked)
}

/// Where a window is, for [`Event::WindowMoved`].
fn place(w: &WindowSummary) -> (&Option<String>, Option<u8>, bool, bool, Option<u32>) {
    (&w.monitor, w.zone, w.floating, w.minimized, w.workspace)
}

/// What changed from `old` to `new`, in an order a reader can follow:
/// monitors and desktop first, then workspaces, windows and the focus.
pub fn diff(old: &Summary, new: &Summary) -> Vec<Event> {
    let mut events = Vec::new();

    let ids = |s: &Summary| s.monitors.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
    if ids(old) != ids(new) {
        events.push(Event::MonitorsChanged { monitors: ids(new) });
    }
    if let Some((number, id)) = &new.desktop
        && old.desktop.as_ref().map(|d| &d.1) != Some(id)
    {
        events.push(Event::DesktopSwitched {
            number: *number,
            id: id.clone(),
        });
    }
    // Layouts and zones of the desktop that is shown now: after a switch
    // of desktops those of the other desktop are no change.
    let same_desktop = old.desktop.as_ref().map(|d| &d.1) == new.desktop.as_ref().map(|d| &d.1);
    if same_desktop {
        for monitor in &new.monitors {
            let Some(before) = old.monitors.iter().find(|m| m.id == monitor.id) else {
                continue;
            };
            if before.layout != monitor.layout {
                events.push(Event::LayoutChanged {
                    monitor: monitor.id.clone(),
                    layout: monitor.layout.clone(),
                });
            } else {
                for (i, mode) in monitor.zone_modes.iter().enumerate() {
                    if before.zone_modes.get(i).is_some_and(|m| m != mode) {
                        events.push(Event::ZoneModeChanged {
                            monitor: monitor.id.clone(),
                            zone: u8::try_from(i + 1).unwrap_or(u8::MAX),
                            mode: *mode,
                        });
                    }
                }
            }
            if before.paused != monitor.paused {
                events.push(Event::PauseChanged {
                    monitor: monitor.id.clone(),
                    paused: monitor.paused,
                });
            }
        }
    }

    for (&number, workspace) in &new.workspaces {
        let event = |workspace: &WorkspaceSummary| {
            let workspace = workspace.clone();
            if workspace.shown {
                Event::WorkspaceShown { number, workspace }
            } else {
                Event::WorkspaceHidden { number, workspace }
            }
        };
        match old.workspaces.get(&number) {
            None => events.push(event(workspace)),
            Some(before) => {
                if before.name != workspace.name {
                    events.push(Event::WorkspaceRenamed {
                        number,
                        name: workspace.name.clone(),
                    });
                }
                if before.shown != workspace.shown {
                    events.push(event(workspace));
                } else if workspace.shown
                    && (before.monitor != workspace.monitor || before.zone != workspace.zone)
                {
                    events.push(Event::WorkspaceMoved {
                        number,
                        workspace: workspace.clone(),
                    });
                }
            }
        }
    }
    for number in old.workspaces.keys() {
        if !new.workspaces.contains_key(number) {
            events.push(Event::WorkspaceRemoved { number: *number });
        }
    }

    for (hwnd, window) in &old.windows {
        if !new.windows.contains_key(hwnd) {
            events.push(Event::WindowClosed {
                hwnd: *hwnd,
                exe: window.exe.clone(),
            });
        }
    }
    for (&hwnd, window) in &new.windows {
        match old.windows.get(&hwnd) {
            None => events.push(Event::WindowOpened {
                hwnd,
                window: window.clone(),
            }),
            Some(before) => {
                if place(before) != place(window) {
                    events.push(Event::WindowMoved {
                        hwnd,
                        window: window.clone(),
                    });
                }
                if before.title != window.title {
                    events.push(Event::TitleChanged {
                        hwnd,
                        title: window.title.clone(),
                    });
                }
            }
        }
    }

    if old.focus != new.focus {
        events.push(Event::Focus {
            hwnd: new.focus,
            window: new.focus.and_then(|f| new.windows.get(&f).cloned()),
        });
    }
    if old.sharing != new.sharing {
        events.push(Event::ScreenSharing {
            active: new.sharing,
        });
    }
    if old.private_hidden != new.private_hidden {
        events.push(Event::PrivateWindows {
            hidden: new.private_hidden,
        });
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(exe: &str, zone: Option<u8>) -> WindowSummary {
        WindowSummary {
            exe: exe.into(),
            class: "Class".into(),
            title: format!("{exe} title"),
            monitor: Some("M1".into()),
            zone,
            floating: zone.is_none(),
            minimized: false,
            workspace: None,
        }
    }

    fn summary() -> Summary {
        Summary {
            desktop: Some((1, "D1".into())),
            focus: Some(1),
            monitors: vec![MonitorSummary {
                id: "M1".into(),
                layout: "single".into(),
                paused: false,
                zone_modes: vec![ZoneMode::Auto],
            }],
            windows: BTreeMap::from([(1, window("a.exe", Some(1))), (2, window("b.exe", None))]),
            workspaces: BTreeMap::from([(
                1,
                WorkspaceSummary {
                    name: None,
                    monitor: "M1".into(),
                    zone: None,
                    shown: true,
                },
            )]),
            sharing: false,
            private_hidden: false,
        }
    }

    #[test]
    fn nothing_changed_nothing_reported() {
        assert!(diff(&summary(), &summary()).is_empty());
    }

    #[test]
    fn windows_open_close_move_and_retitle() {
        let old = summary();
        let mut new = summary();
        new.windows.remove(&2);
        new.windows.insert(3, window("c.exe", Some(1)));
        let moved = new.windows.get_mut(&1).unwrap();
        moved.zone = Some(2);
        moved.title = "new title".into();
        let names: Vec<_> = diff(&old, &new).iter().map(Event::name).collect();
        // Closed ones first, the others in the order of their handles.
        assert_eq!(
            names,
            [
                "window-closed",
                "window-moved",
                "title-changed",
                "window-opened"
            ]
        );
    }

    #[test]
    fn focus_carries_the_window() {
        let old = summary();
        let mut new = summary();
        new.focus = Some(2);
        let events = diff(&old, &new);
        assert_eq!(
            events,
            [Event::Focus {
                hwnd: Some(2),
                window: Some(window("b.exe", None)),
            }]
        );
        let line = events[0].to_line();
        assert!(
            line.starts_with(r#"{"event":"focus","hwnd":2,"exe":"b.exe""#),
            "{line}"
        );
        new.focus = None;
        assert_eq!(
            diff(&old, &new)[0].to_line(),
            r#"{"event":"focus","hwnd":null}"#
        );
    }

    #[test]
    fn layouts_and_zone_modes_only_on_the_same_desktop() {
        let old = summary();
        let mut new = summary();
        new.monitors[0].zone_modes = vec![ZoneMode::Stack];
        new.monitors[0].paused = true;
        let names: Vec<_> = diff(&old, &new).iter().map(Event::name).collect();
        assert_eq!(names, ["zone-mode-changed", "pause-changed"]);

        new.monitors[0].layout = "columns-2".into();
        new.monitors[0].zone_modes = vec![ZoneMode::Auto, ZoneMode::Auto];
        let names: Vec<_> = diff(&old, &new).iter().map(Event::name).collect();
        assert_eq!(names, ["layout-changed", "pause-changed"]);

        new.desktop = Some((2, "D2".into()));
        let names: Vec<_> = diff(&old, &new).iter().map(Event::name).collect();
        assert_eq!(names, ["desktop-switched"]);
    }

    #[test]
    fn workspaces_shown_hidden_moved_renamed_removed() {
        let old = summary();
        let mut new = summary();
        new.workspaces.get_mut(&1).unwrap().shown = false;
        new.workspaces.insert(
            2,
            WorkspaceSummary {
                name: Some("Mail".into()),
                monitor: "M1".into(),
                zone: None,
                shown: true,
            },
        );
        let names: Vec<_> = diff(&old, &new).iter().map(Event::name).collect();
        assert_eq!(names, ["workspace-hidden", "workspace-shown"]);

        let mut moved = summary();
        let ws = moved.workspaces.get_mut(&1).unwrap();
        ws.monitor = "M2".into();
        ws.name = Some("Code".into());
        let names: Vec<_> = diff(&old, &moved).iter().map(Event::name).collect();
        assert_eq!(names, ["workspace-renamed", "workspace-moved"]);

        let mut gone = summary();
        gone.workspaces.clear();
        assert_eq!(diff(&old, &gone), [Event::WorkspaceRemoved { number: 1 }]);
    }

    #[test]
    fn monitors_sharing_and_privacy() {
        let old = summary();
        let mut new = summary();
        new.monitors.push(MonitorSummary {
            id: "M2".into(),
            layout: "single".into(),
            paused: false,
            zone_modes: Vec::new(),
        });
        new.sharing = true;
        new.private_hidden = true;
        let names: Vec<_> = diff(&old, &new).iter().map(Event::name).collect();
        assert_eq!(
            names,
            ["monitors-changed", "screen-sharing", "private-windows"]
        );
    }

    #[test]
    fn subscription_names_are_checked() {
        assert_eq!(check_names(&[]), Ok(vec![]));
        assert_eq!(
            check_names(&["Focus".into(), "focus".into(), "window-opened".into()]),
            Ok(vec!["focus".into(), "window-opened".into()])
        );
        assert_eq!(check_names(&["focus".into(), "all".into()]), Ok(vec![]));
        assert!(check_names(&["fokus".into()]).is_err());
    }

    #[test]
    fn every_event_has_a_listed_name() {
        let events = [
            Event::WindowClosed {
                hwnd: 1,
                exe: String::new(),
            },
            Event::ConfigReloaded { warnings: 0 },
            Event::ScreenSharing { active: true },
        ];
        for event in events {
            assert!(EVENT_NAMES.contains(&event.name()));
            let line = event.to_line();
            assert!(line.contains(&format!(r#""event":"{}""#, event.name())));
            assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), event);
        }
    }
}
