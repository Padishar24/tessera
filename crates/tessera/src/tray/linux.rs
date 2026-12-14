//! No tray icon on Linux yet: the same API without effect.

/// Stands in for the tray icon.
pub struct Tray(());

pub fn create(_autostart: bool) -> anyhow::Result<Tray> {
    Ok(Tray(()))
}

/// No menu, so `handler` is never called.
pub fn set_handler(_handler: Option<impl Fn(String) + Send + Sync + 'static>) {}

impl Tray {
    pub fn set_autostart(&self, _enabled: bool) {}

    pub fn set_scenes(&self, _scenes: &[(String, bool)]) {}
}
