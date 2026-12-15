//! Win32 platform layer for Tessera. Empty on other systems: there the
//! `tessera-linux` crate takes its place (as `platform`, see the manifests).
#![cfg(windows)]

pub mod apps;
pub mod autostart;
pub mod brightness;
pub mod clock;
pub mod events;
pub mod explorer;
pub mod health;
pub mod hints;
pub mod hotkeys;
pub mod icon;
pub mod instance;
pub mod launcher;
pub mod layered;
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
pub mod screenshot;
pub mod sensors;
pub mod shell;
pub mod tabbar;
pub mod taskbar;
pub mod tooltip;
pub mod vdesk;
pub mod window;
