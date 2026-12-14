//! Requests of `tesserac` and the editor to the daemon, and events for
//! subscribers.
//!
//! TODO: Unix socket `$XDG_RUNTIME_DIR/tessera/tessera.sock` with the same
//! JSON lines as the named pipe on Windows.

use std::io;
use std::time::Duration;

use tessera_core::ipc::{Request, Response};

/// Where the daemon listens.
pub fn pipe_name() -> String {
    String::new()
}

/// The handler's answer to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// One line, then the connection ends.
    Line(String),
    /// A subscription: the acknowledgement, the events since, and from then
    /// on what is published on the [`EventHub`].
    Stream { ack: String, events: Vec<String> },
}

pub fn serve(
    _handler: impl Fn(&str) -> Reply + Send + 'static,
    _hub: &EventHub,
) -> anyhow::Result<()> {
    Ok(())
}

/// Hands published events to the subscribed clients.
#[derive(Clone, Default)]
pub struct EventHub(());

impl EventHub {
    pub fn new() -> Self {
        Self(())
    }

    pub fn subscribers(&self) -> usize {
        0
    }

    pub fn publish(&self, _name: &'static str, _line: &str) {}
}

#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error("Tessera is not running.")]
    NotRunning,
    #[error("Daemon not reachable: daemon is busy")]
    Busy,
    #[error("Daemon not reachable: {0}")]
    Io(#[source] io::Error),
    #[error("Unintelligible response from daemon: {0}")]
    BadResponse(#[source] serde_json::Error),
    #[error("{0}")]
    Refused(String),
    #[error("The connection to Tessera ended.")]
    Ended,
}

impl From<io::Error> for IpcError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

pub fn call(_request: &Request, _timeout: Duration) -> Result<Response, IpcError> {
    Err(IpcError::NotRunning)
}

pub fn subscribe(
    _request: &Request,
    _timeout: Duration,
    _on_line: impl FnMut(&str) -> bool,
) -> Result<(), IpcError> {
    Err(IpcError::NotRunning)
}
