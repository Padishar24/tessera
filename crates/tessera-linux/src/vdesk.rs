//! Windows' virtual desktops. River has none: Tessera's own workspaces take
//! their place, so every call reports that desktops cannot be controlled
//! and the daemon runs without them, as on Windows when the undocumented
//! interface breaks.
//!
//! TODO: export Tessera's workspaces through `river-workspace-v1`, so that
//! bars like waybar show them.

use crate::window::Window;

fn unavailable() -> String {
    crate::unsupported("Virtual desktops")
}

#[derive(Debug, Clone)]
pub struct DesktopInfo {
    pub index: u32,
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub desktops: Vec<DesktopInfo>,
    pub current: u32,
}

pub fn probe() -> Result<ProbeResult, String> {
    Err(unavailable())
}

pub fn os_build() -> Option<String> {
    None
}

pub fn init_com() -> anyhow::Result<()> {
    Ok(())
}

pub struct DesktopManager(());

impl DesktopManager {
    pub fn new() -> anyhow::Result<Self> {
        anyhow::bail!(unavailable())
    }

    pub fn window_desktop(&self, _window: Window) -> Option<String> {
        None
    }

    pub fn is_on_current_desktop(&self, _window: Window) -> Option<bool> {
        None
    }
}

pub fn current_desktop() -> Option<String> {
    None
}

pub fn desktop_ids() -> Result<Vec<String>, String> {
    Err(unavailable())
}

pub fn switch_to(_index: usize) -> Result<(), String> {
    Err(unavailable())
}

pub fn move_window(_window: Window, _index: usize) -> Result<String, String> {
    Err(unavailable())
}

pub fn create_named(_name: &str) -> Result<String, String> {
    Err(unavailable())
}

pub fn create() -> Result<(), String> {
    Err(unavailable())
}

pub fn remove(_index: usize, _fallback: usize) -> Result<(), String> {
    Err(unavailable())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopNotice {
    Switched,
    Created,
    Removed { removed: String, fallback: String },
    WindowMoved(u64),
    Stopped,
}

pub struct DesktopListener(());

pub fn listen(
    _on_notice: impl Fn(DesktopNotice) + Send + 'static,
) -> Result<DesktopListener, String> {
    Err(unavailable())
}
