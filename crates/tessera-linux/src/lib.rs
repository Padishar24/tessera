//! Linux platform layer for Tessera: the window manager client of the river
//! Wayland compositor (`river-window-management-v1`).
//!
//! Mirrors the module API of `tessera-win` (same modules, types and
//! functions), so the daemon and the editor use either crate as `platform`
//! (see the `extern crate` lines at their crate roots) and the compiler
//! checks that both offer the same. What Linux does not have (yet) keeps its
//! API here and does nothing or reports an error.
#![cfg(target_os = "linux")]

pub mod apps;
pub mod autostart;
pub mod brightness;
pub mod clock;
mod dbus;
pub mod events;
pub mod explorer;
pub mod health;
pub mod hints;
pub mod hotkeys;
pub mod icon;
pub mod instance;
pub mod keysym;
pub mod launcher;
pub mod menu;
pub mod monitor;
pub mod msgloop;
pub mod overlay;
pub mod package;
pub mod pipe;
pub mod position;
pub mod power;
pub mod preview;
pub mod recorder;
pub mod render;
pub mod river;
pub mod screenshot;
pub mod sensors;
pub mod shell;
mod systray;
pub mod tabbar;
pub mod taskbar;
pub mod tooltip;
pub mod vdesk;
pub mod window;
mod xdg_autostart;

/// Error text of a feature the Linux backend does not have (yet).
pub(crate) fn unsupported(what: &str) -> String {
    format!("{what} is not supported on Linux yet")
}
