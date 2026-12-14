//! Records a key combination for the shortcuts window.
//!
//! TODO: on Wayland a client only sees the keys typed into its own window, so
//! the editor will record from its own key events instead.

use tessera_core::keys::KeyCombo;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recorded {
    Combo(KeyCombo),
    Cancelled,
}

pub struct Recorder(());

impl Recorder {
    pub fn start(_wake: impl Fn() + Send + 'static) -> anyhow::Result<Self> {
        anyhow::bail!(crate::unsupported("Recording shortcuts"))
    }

    pub fn poll(&self) -> Option<Recorded> {
        None
    }
}
