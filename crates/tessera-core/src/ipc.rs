//! Protocol between `tesserac` and the daemon.
//!
//! Per connection the client sends exactly one [`Request`] as a JSON line and
//! receives exactly one [`Response`] as a JSON line in return.

use serde::{Deserialize, Serialize};

use crate::geometry::Rect;
use crate::tree::ZoneMode;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Request {
    /// An action in text form, e.g. `"focus left"`.
    Action {
        action: String,
    },
    /// Snapshot of monitors and managed windows.
    QueryState,
    /// Set the layout on a monitor (current desktop).
    SetLayout {
        monitor: String,
        layout: String,
    },
    /// Save the arrangement on the current desktop as a scene (replacing
    /// one with the same name).
    SaveScene {
        name: String,
        #[serde(default)]
        auto: bool,
        #[serde(default)]
        launch: bool,
    },
    ApplyScene {
        name: String,
    },
    DeleteScene {
        name: String,
    },
    /// All saved scenes.
    ListScenes,
    /// Keep the connection open and send one line per event (see
    /// [`crate::events`]), after [`Response::Ok`]; `events` are names from
    /// [`crate::events::EVENT_NAMES`], none or `all` for every event.
    Subscribe {
        #[serde(default)]
        events: Vec<String>,
    },
    /// Brings one of Tessera's own windows (zone editor, shortcuts or
    /// settings window, see [`app_id`]) to the front and, with `monitor`,
    /// places it exactly over that monitor's work area.
    ///
    /// Under Wayland a window can neither move itself nor raise another
    /// window, so on Linux these windows ask the daemon, the only one that
    /// places windows. On Windows they do both themselves and never send
    /// this. Answered with an error while no such window exists (yet), so
    /// that the sender can try again once its window is mapped.
    ShowOwnWindow {
        /// One of the [`app_id`] constants.
        app_id: String,
        /// Monitor ID ([`MonitorState::id`]).
        #[serde(default)]
        monitor: Option<String>,
    },
    /// Switches the global shortcuts off for `seconds` (0 switches them on
    /// again), so that the shortcuts window can record a combination that
    /// Tessera itself uses: on Linux the window only sees keys that the
    /// compositor does not grab as key bindings. The time limit makes sure
    /// that a window that crashes while recording cannot leave Tessera
    /// without its shortcuts.
    SuspendShortcuts {
        seconds: u32,
    },
}

/// Wayland app IDs of Tessera's own windows (each one a `tessera`
/// subcommand running as a process of its own). The daemon recognizes the
/// windows by them: they float, and [`Request::ShowOwnWindow`] only accepts
/// these.
pub mod app_id {
    /// `tessera editor`: the zone editor over a monitor's work area.
    pub const EDITOR: &str = "tessera-editor";
    /// `tessera shortcuts`.
    pub const SHORTCUTS: &str = "tessera-shortcuts";
    /// `tessera settings`.
    pub const SETTINGS: &str = "tessera-settings";
    /// All of them.
    pub const ALL: [&str; 3] = [EDITOR, SHORTCUTS, SETTINGS];
}

/// The longest time [`Request::SuspendShortcuts`] switches the shortcuts
/// off; longer requests are cut to this.
pub const MAX_SHORTCUT_SUSPENSION_SECS: u32 = 60;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Response {
    Ok,
    Error { message: String },
    State(StateSnapshot),
    Scenes { scenes: Vec<SceneSummary> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneSummary {
    pub name: String,
    pub auto: bool,
    pub launch: bool,
    /// Display names of the scene's monitors.
    pub monitors: Vec<String>,
    pub windows: usize,
    /// Exactly the scene's monitors are connected right now.
    pub current_monitors: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StateSnapshot {
    pub monitors: Vec<MonitorState>,
    pub windows: Vec<WindowState>,
    /// Foreground window, if it is managed.
    pub foreground: Option<u64>,
    /// GUID of the current virtual desktop.
    pub current_desktop: Option<String>,
    /// GUIDs of all virtual desktops in order.
    pub desktops: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorState {
    /// Stable identifier, stays the same across restarts: model and EDID
    /// serial number, or else the device path (see [`crate::monitor_id`]).
    pub id: String,
    /// Display name, e.g. `DELL U2720Q`.
    pub name: String,
    /// GDI device name, e.g. `\\.\DISPLAY1`.
    pub device: String,
    pub rect: Rect,
    pub work_area: Rect,
    pub dpi: u32,
    pub primary: bool,
    /// The laptop's own panel.
    #[serde(default)]
    pub internal: bool,
    /// Tiling is paused on this monitor.
    pub paused: bool,
    /// Active layout on the current desktop.
    pub layout: String,
    /// Zones of the layout (empty as long as the monitor has not had a window yet).
    pub zones: Vec<Rect>,
    /// Mode of each zone (same order as `zones`).
    pub zone_modes: Vec<ZoneMode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ShowState {
    Normal,
    Minimized,
    Maximized,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub hwnd: u64,
    pub exe: String,
    pub class: String,
    pub title: String,
    /// Visible area without invisible borders.
    pub rect: Rect,
    pub show: ShowState,
    /// Frame is resizable.
    pub resizable: bool,
    /// Lies in a tiling tree (otherwise floating or minimized).
    pub tiled: bool,
    /// Zone (1-based), if tiled.
    pub zone: Option<u8>,
    /// Identifier of the monitor containing the largest part of the window.
    pub monitor: Option<String>,
    /// GUID of the virtual desktop.
    pub desktop: Option<String>,
    /// The shell hides the window because it is on another desktop.
    pub on_other_desktop: bool,
    pub rule_float: bool,
    pub rule_zone: Option<u8>,
    /// Workspace a rule sends the window to when it opens.
    #[serde(default)]
    pub rule_workspace: Option<u32>,
    /// Name of the scratchpad the window belongs to.
    #[serde(default)]
    pub scratchpad: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_json_shape() {
        let action = Request::Action {
            action: "focus left".into(),
        };
        assert_eq!(
            serde_json::to_string(&action).unwrap(),
            r#"{"type":"action","action":"focus left"}"#
        );
        assert_eq!(
            serde_json::to_string(&Request::QueryState).unwrap(),
            r#"{"type":"query-state"}"#
        );
        assert_eq!(
            serde_json::from_str::<Request>(r#"{"type":"subscribe"}"#).unwrap(),
            Request::Subscribe { events: vec![] }
        );
        assert_eq!(
            serde_json::to_string(&Request::Subscribe {
                events: vec!["focus".into()]
            })
            .unwrap(),
            r#"{"type":"subscribe","events":["focus"]}"#
        );
        assert_eq!(
            serde_json::from_str::<Request>(r#"{"type":"show-own-window","app_id":"x"}"#).unwrap(),
            Request::ShowOwnWindow {
                app_id: "x".into(),
                monitor: None
            }
        );
        assert_eq!(
            serde_json::to_string(&Request::SuspendShortcuts { seconds: 15 }).unwrap(),
            r#"{"type":"suspend-shortcuts","seconds":15}"#
        );
    }

    #[test]
    fn response_roundtrip() {
        let state = Response::State(StateSnapshot {
            current_desktop: Some("abc".into()),
            ..Default::default()
        });
        for response in [
            Response::Ok,
            Response::Error {
                message: "broken".into(),
            },
            state,
            Response::Scenes {
                scenes: vec![SceneSummary {
                    name: "desk".into(),
                    auto: true,
                    launch: false,
                    monitors: vec!["DELL U2720Q".into()],
                    windows: 3,
                    current_monitors: true,
                }],
            },
        ] {
            let json = serde_json::to_string(&response).unwrap();
            assert_eq!(serde_json::from_str::<Response>(&json).unwrap(), response);
        }
    }
}
