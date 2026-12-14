//! Volume, network and media for the task bar.
//!
//! TODO: PipeWire/PulseAudio volume, NetworkManager and MPRIS over D-Bus.

/// On Windows initializes COM for the thread; nothing to do here.
pub struct ComThread(());

impl ComThread {
    pub fn init() -> Self {
        Self(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Volume {
    pub percent: u8,
    pub muted: bool,
}

pub struct Audio(());

impl Audio {
    pub fn new() -> anyhow::Result<Self> {
        anyhow::bail!(crate::unsupported("Reading the volume"))
    }

    pub fn read(&self) -> Option<Volume> {
        None
    }

    pub fn toggle_mute(&self) {}

    pub fn change(&self, _percent: i32) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Wired,
    Wireless,
    Mobile,
    Other,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Network {
    pub link: Link,
    pub internet: bool,
}

pub struct NetworkReader(());

impl NetworkReader {
    pub fn new() -> anyhow::Result<Self> {
        anyhow::bail!(crate::unsupported("Reading the network"))
    }

    pub fn read(&self) -> Option<Network> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub app: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCommand {
    PlayPause,
    Next,
    Previous,
}

#[derive(Default)]
pub struct MediaReader(());

impl MediaReader {
    pub fn new() -> Self {
        Self(())
    }

    pub fn read(&mut self) -> Option<Media> {
        None
    }

    pub fn command(&mut self, _command: MediaCommand) {}
}
