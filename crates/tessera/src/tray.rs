//! The tray icon with Tessera's menu: on Windows from `tray-icon`, on Linux
//! not yet (TODO: a StatusNotifierItem over D-Bus with `ksni`, shown by
//! waybar's tray). The daemon learns the chosen entries by their ids below.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::{Tray, create, set_handler};
#[cfg(windows)]
pub use windows::{Tray, create, set_handler};

pub const OPEN_CONFIG: &str = "open-config";
pub const RELOAD_CONFIG: &str = "reload-config";
pub const OPEN_EDITOR: &str = "open-editor";
pub const OPEN_SHORTCUTS: &str = "open-shortcuts";
pub const OPEN_SETTINGS: &str = "open-settings";
pub const OPEN_LOGS: &str = "open-logs";
pub const AUTOSTART: &str = "autostart";
pub const SAVE_SCENE: &str = "save-scene";
/// Prefix of the menu items that apply a scene, followed by its name.
pub const SCENE_PREFIX: &str = "scene:";
pub const QUIT: &str = "quit";
