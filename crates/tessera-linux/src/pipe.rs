//! Unix domain socket for control via `tesserac` and the editor: the Linux
//! counterpart of the named pipe on Windows, with the same protocol.
//! Line-based: one request line and one response line per connection. The
//! server passes the lines through unchanged; the client [`call`] speaks the
//! JSON protocol from [`tessera_core::ipc`].
//!
//! A request the handler answers with [`Reply::Stream`] keeps its
//! connection: it goes to the [`EventHub`], which writes the events to it
//! until the client leaves (see [`tessera_core::events`]).
//!
//! The socket lives in [`runtime_dir`] (`$XDG_RUNTIME_DIR/tessera`), a
//! folder only its owner may enter, so only the same user reaches the
//! daemon. Both ends also compare the user of the other end
//! (`SO_PEERCRED`), like the Windows client checks the session of the pipe
//! server.
//!
//! Unlike a named pipe, the socket file outlives a daemon that ended: a
//! client then gets "connection refused", which means [`IpcError::NotRunning`]
//! just like a missing file, and the next daemon replaces the file.

use std::collections::VecDeque;
use std::fs::{self, DirBuilder};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::Context;
use tessera_core::ipc::{Request, Response};

/// Upper limit for a request line.
const MAX_REQUEST: u64 = 64 * 1024;
/// Subscribers at the same time; further ones are refused.
const MAX_SUBSCRIBERS: usize = 16;
/// Events not yet read by a subscriber, in bytes: one that falls further
/// behind is disconnected.
const MAX_PENDING: usize = 1024 * 1024;
/// A subscriber that reads nothing for this long while events wait for it
/// is disconnected.
const STALL_LIMIT: Duration = Duration::from_secs(10);
/// How often an idle subscriber is checked for having left.
const ALIVE_CHECK: Duration = Duration::from_secs(1);
/// How long the server waits for a client to send its request, and for it
/// to take the response. Every connection has a thread of its own, so a
/// slow client delays nobody else; this only frees the thread of one that
/// never sends or never reads.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a handler may take, beyond the `timeout` of [`call`], before
/// the client gives up waiting for the response (the daemon itself waits up
/// to 5 s for its main thread and then answers with an error).
const HANDLING_ALLOWANCE: Duration = Duration::from_secs(10);
/// File name of the socket in [`runtime_dir`].
const SOCKET_NAME: &str = "tessera.sock";

/// Folder for the socket and the lock files of [`crate::instance`]:
/// `$XDG_RUNTIME_DIR/tessera`, or `<temp>/tessera-<uid>` where the session
/// has no runtime folder (e.g. a plain `ssh` login). Only computes the
/// path; [`ensure_runtime_dir`] creates it.
pub(crate) fn runtime_dir() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
        // The specification requires an absolute path; a relative one is
        // ignored like a missing one.
        Some(dir) if dir.is_absolute() => dir.join("tessera"),
        _ => std::env::temp_dir().join(format!("tessera-{}", own_uid())),
    }
}

/// Creates `dir` (mode 0700) if needed and makes sure that only we can
/// enter it: it must be a real folder (no symbolic link) owned by us. That
/// matters for the fallback in the shared temporary folder, where another
/// user could have created it first.
pub(crate) fn ensure_runtime_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != own_uid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a folder of this user", dir.display()),
        ));
    }
    if meta.mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn own_uid() -> u32 {
    rustix::process::getuid().as_raw()
}

/// The path of the socket, as a string (for messages).
pub fn pipe_name() -> String {
    socket_path().display().to_string()
}

fn socket_path() -> PathBuf {
    runtime_dir().join(SOCKET_NAME)
}

/// What the handler of [`serve`] makes of a request line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// The response line; the connection ends.
    Line(String),
    /// `ack` as the first line, then the events of the [`EventHub`] whose
    /// name is in `events` (every event if it is empty) until the client
    /// leaves.
    Stream { ack: String, events: Vec<String> },
}

/// Starts the server thread. `handler` receives the request line and returns
/// the response; requests are handled one after another.
///
/// Fails if another daemon answers on the socket. A socket file nobody
/// answers on is left over from a daemon that ended and is replaced.
pub fn serve(
    handler: impl Fn(&str) -> Reply + Send + 'static,
    hub: &EventHub,
) -> anyhow::Result<()> {
    let path = socket_path();
    if let Some(dir) = path.parent() {
        ensure_runtime_dir(dir).with_context(|| dir.display().to_string())?;
    }
    serve_on(&path, handler, hub.clone())
}

fn serve_on(
    path: &Path,
    handler: impl Fn(&str) -> Reply + Send + 'static,
    hub: EventHub,
) -> anyhow::Result<()> {
    remove_stale_socket(path)?;
    let listener = UnixListener::bind(path).with_context(|| path.display().to_string())?;
    // One request at a time, like the single pipe instance on Windows; the
    // handler need not be `Sync`.
    let handler = Arc::new(Mutex::new(handler));
    std::thread::Builder::new()
        .name("ipc".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let stream = match stream {
                    Ok(stream) => stream,
                    Err(e) => {
                        tracing::warn!("IPC connection failed: {e}");
                        continue;
                    }
                };
                let (handler, hub) = (Arc::clone(&handler), hub.clone());
                let started =
                    std::thread::Builder::new()
                        .name("ipc-client".into())
                        .spawn(move || {
                            let handle = |line: &str| {
                                let handler =
                                    handler.lock().unwrap_or_else(PoisonError::into_inner);
                                handler(line)
                            };
                            match serve_one(&stream, handle, &hub) {
                                Ok(None) => {}
                                Ok(Some(events)) => hub.add(stream, events),
                                Err(e) => tracing::warn!("IPC connection failed: {e}"),
                            }
                        });
                if let Err(e) = started {
                    tracing::warn!("IPC: no thread for a client: {e}");
                }
            }
        })?;
    Ok(())
}

/// Removes the socket file at `path` if no daemon answers on it. Fails if
/// one does, or if something other than a socket is in the way.
fn remove_stale_socket(path: &Path) -> anyhow::Result<()> {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok(());
    };
    anyhow::ensure!(
        meta.file_type().is_socket(),
        "{} exists and is not a socket",
        path.display()
    );
    match UnixStream::connect(path) {
        Ok(_) => anyhow::bail!("another Tessera daemon listens on {}", path.display()),
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
            fs::remove_file(path).with_context(|| path.display().to_string())?;
            tracing::debug!("IPC: stale socket {} removed", path.display());
            Ok(())
        }
        Err(_) => Ok(()),
    }
}

/// Serves the client of one connection. `Some(events)` if it subscribed:
/// it is still connected.
fn serve_one(
    stream: &UnixStream,
    handler: impl Fn(&str) -> Reply,
    hub: &EventHub,
) -> io::Result<Option<Vec<String>>> {
    check_peer(stream)?;
    stream.set_read_timeout(Some(CLIENT_TIMEOUT))?;
    stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
    let mut line = String::new();
    if BufReader::new(stream.take(MAX_REQUEST)).read_line(&mut line)? == 0 {
        // Closed without a request, e.g. the check of a starting daemon
        // whether one is running already.
        return Ok(None);
    }
    let (mut response, events) = match handler(line.trim_end()) {
        Reply::Line(response) => (response, None),
        Reply::Stream { .. } if hub.subscribers() >= MAX_SUBSCRIBERS => {
            let refused = Response::Error {
                message: format!("no more than {MAX_SUBSCRIBERS} subscribers"),
            };
            let line = serde_json::to_string(&refused).expect("response is serializable");
            (line, None)
        }
        Reply::Stream { ack, events } => (ack, Some(events)),
    };
    response.push('\n');
    let mut writer = stream;
    writer.write_all(response.as_bytes())?;
    if events.is_none() {
        // Dropping the stream closes it; the client reads to the end.
        return Ok(None);
    }
    stream.set_read_timeout(None)?;
    stream.set_write_timeout(None)?;
    Ok(events)
}

/// The other end of `stream` must run as the same user. The folder of the
/// socket already ensures that; this guards against a folder whose
/// permissions were changed.
fn check_peer(stream: &UnixStream) -> io::Result<()> {
    let peer = rustix::net::sockopt::socket_peercred(stream)?;
    if peer.uid.as_raw() != own_uid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("the other end runs as user {}", peer.uid.as_raw()),
        ));
    }
    Ok(())
}

/// Passes events to the subscribers: a thread of its own writes them
/// without ever waiting for a client, so [`EventHub::publish`] never
/// blocks. A subscriber that falls too far behind or leaves is
/// disconnected.
#[derive(Clone)]
pub struct EventHub {
    tx: Sender<HubMessage>,
    count: Arc<AtomicUsize>,
    /// Started with the first subscriber.
    thread: Arc<Mutex<Option<Receiver<HubMessage>>>>,
}

enum HubMessage {
    Add(UnixStream, Vec<String>),
    Event(&'static str, Arc<str>),
}

struct Subscriber {
    stream: UnixStream,
    /// Names of the events it wants; empty: all.
    events: Vec<String>,
    pending: VecDeque<u8>,
    /// When it last took some of `pending`.
    progress: Instant,
    checked: Instant,
}

impl Default for EventHub {
    fn default() -> Self {
        Self::new()
    }
}

impl EventHub {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            count: Arc::new(AtomicUsize::new(0)),
            thread: Arc::new(Mutex::new(Some(rx))),
        }
    }

    /// Clients subscribed right now.
    pub fn subscribers(&self) -> usize {
        self.count.load(Ordering::Relaxed)
    }

    /// Sends `line` (without line break) to every subscriber of events
    /// called `name`.
    pub fn publish(&self, name: &'static str, line: &str) {
        if self.subscribers() > 0 {
            let _ = self.tx.send(HubMessage::Event(name, line.into()));
        }
    }

    fn add(&self, stream: UnixStream, events: Vec<String>) {
        // Counted right away, so that events published meanwhile are sent.
        self.count.fetch_add(1, Ordering::Relaxed);
        let rx = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(rx) = rx {
            let count = Arc::clone(&self.count);
            let started = std::thread::Builder::new()
                .name("ipc-events".into())
                .spawn(move || run_hub(&rx, &count));
            if let Err(e) = started {
                tracing::warn!("IPC: events cannot be sent: {e}");
            }
        }
        let _ = self.tx.send(HubMessage::Add(stream, events));
    }
}

fn run_hub(rx: &Receiver<HubMessage>, count: &AtomicUsize) {
    let mut subscribers: Vec<Subscriber> = Vec::new();
    loop {
        let waiting = subscribers.iter().any(|s| !s.pending.is_empty());
        let timeout = if waiting {
            Duration::from_millis(50)
        } else {
            ALIVE_CHECK
        };
        let first = match rx.recv_timeout(timeout) {
            Ok(message) => Some(message),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        for message in first
            .into_iter()
            .chain(std::iter::from_fn(|| rx.try_recv().ok()))
        {
            match message {
                HubMessage::Add(stream, events) => {
                    // Writes no longer wait for the client.
                    if let Err(e) = stream.set_nonblocking(true) {
                        tracing::warn!("IPC: subscriber refused: {e}");
                        disconnect(&stream);
                        count.fetch_sub(1, Ordering::Relaxed);
                        continue;
                    }
                    tracing::debug!(?events, "IPC: subscriber connected");
                    subscribers.push(Subscriber {
                        stream,
                        events,
                        pending: VecDeque::new(),
                        progress: Instant::now(),
                        checked: Instant::now(),
                    });
                }
                HubMessage::Event(name, line) => {
                    for s in &mut subscribers {
                        if s.events.is_empty() || s.events.iter().any(|e| e == name) {
                            if s.pending.is_empty() {
                                s.progress = Instant::now();
                            }
                            s.pending.extend(line.as_bytes());
                            s.pending.push_back(b'\n');
                        }
                    }
                }
            }
        }
        let before = subscribers.len();
        subscribers.retain_mut(|s| {
            let keep = s.flush();
            if !keep {
                disconnect(&s.stream);
            }
            keep
        });
        if subscribers.len() != before {
            count.fetch_sub(before - subscribers.len(), Ordering::Relaxed);
            tracing::debug!(left = subscribers.len(), "IPC: subscriber disconnected");
        }
    }
    for s in &subscribers {
        disconnect(&s.stream);
    }
}

impl Subscriber {
    /// Writes what the socket takes now. `false` if the subscriber is to be
    /// disconnected: it left, or it reads too slowly.
    fn flush(&mut self) -> bool {
        if self.pending.len() > MAX_PENDING {
            tracing::info!("IPC: a subscriber reads too slowly and is disconnected");
            return false;
        }
        while !self.pending.is_empty() {
            let (front, _) = self.pending.as_slices();
            // A write to a client that left fails with `EPIPE`; the Rust
            // runtime ignores `SIGPIPE`, so it does not end the process.
            match (&self.stream).write(front) {
                // The socket buffer is full: the client reads too slowly.
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Ok(0) | Err(_) => return false,
                Ok(n) => {
                    self.pending.drain(..n);
                    self.progress = Instant::now();
                }
            }
        }
        if !self.pending.is_empty() {
            if self.progress.elapsed() > STALL_LIMIT {
                tracing::info!("IPC: a subscriber stopped reading and is disconnected");
                return false;
            }
            return true;
        }
        if self.checked.elapsed() >= ALIVE_CHECK {
            self.checked = Instant::now();
            return self.alive();
        }
        true
    }

    /// Whether the client still has its end open. It sends nothing after
    /// the request, so reading reports its end: "would block" while it is
    /// connected, end of file once it closed it. Whatever it sends anyway
    /// is discarded.
    fn alive(&self) -> bool {
        let mut buffer = [0; 256];
        loop {
            match (&self.stream).read(&mut buffer) {
                Ok(0) => return false,
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return true,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
    }
}

fn disconnect(stream: &UnixStream) {
    let _ = stream.shutdown(Shutdown::Both);
}

/// Error while talking to the daemon. The texts are meant for users.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    /// No socket, or nobody listens on it.
    #[error("Tessera is not running.")]
    NotRunning,
    /// The daemon did not answer before the timeout expired.
    #[error("Daemon not reachable: daemon is busy")]
    Busy,
    #[error("Daemon not reachable: {0}")]
    Io(#[source] io::Error),
    /// Response line is not valid protocol JSON.
    #[error("Unintelligible response from daemon: {0}")]
    BadResponse(#[source] serde_json::Error),
    /// The daemon refused the request.
    #[error("{0}")]
    Refused(String),
    /// The daemon closed a subscription (it stopped).
    #[error("The connection to Tessera ended.")]
    Ended,
}

impl From<io::Error> for IpcError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            // No socket file, or one left over from a daemon that ended.
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => Self::NotRunning,
            // A read timeout on a socket reports "would block".
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Self::Busy,
            _ => Self::Io(e),
        }
    }
}

/// Sends a request to the daemon and returns its response.
///
/// There are no pipe instances to wait for: connecting succeeds at once
/// while the daemon listens. `timeout` limits instead the wait for the
/// daemon to get to the request (it handles one at a time), with an
/// allowance for the handling itself; then [`IpcError::Busy`].
pub fn call(request: &Request, timeout: Duration) -> Result<Response, IpcError> {
    let line = serde_json::to_string(request).expect("request is serializable");
    let answer = exchange(&socket_path(), &line, timeout)?;
    serde_json::from_str(&answer).map_err(IpcError::BadResponse)
}

/// Subscribes to events (`request` is a [`Request::Subscribe`]) and passes
/// each event line to `on_line` until it returns `false` (then `Ok`) or the
/// daemon ends the connection ([`IpcError::Ended`]). `timeout` applies to
/// the acknowledgement, not to the events, which may be far apart.
pub fn subscribe(
    request: &Request,
    timeout: Duration,
    on_line: impl FnMut(&str) -> bool,
) -> Result<(), IpcError> {
    let line = serde_json::to_string(request).expect("request is serializable");
    subscribe_on(&socket_path(), &line, timeout, on_line)
}

fn subscribe_on(
    path: &Path,
    line: &str,
    timeout: Duration,
    mut on_line: impl FnMut(&str) -> bool,
) -> Result<(), IpcError> {
    let mut stream = connect(path, timeout)?;
    stream.write_all(line.as_bytes())?;
    stream.write_all(b"\n")?;
    let mut reader = BufReader::new(stream);
    let mut ack = String::new();
    if reader.read_line(&mut ack)? == 0 {
        return Err(IpcError::Ended);
    }
    match serde_json::from_str(ack.trim_end()).map_err(IpcError::BadResponse)? {
        Response::Ok => {}
        Response::Error { message } => return Err(IpcError::Refused(message)),
        _ => return Err(IpcError::Refused("unexpected response".into())),
    }
    reader.get_ref().set_read_timeout(None)?;
    let mut event = String::new();
    loop {
        event.clear();
        match reader.read_line(&mut event) {
            Ok(0) => return Err(IpcError::Ended),
            Ok(_) => {
                if !on_line(event.trim_end()) {
                    return Ok(());
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
                ) =>
            {
                return Err(IpcError::Ended);
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Connects to the socket at `path`. `ErrorKind::NotFound` or
/// `ConnectionRefused` if no daemon is running. Reads and writes give up
/// after `timeout` plus [`HANDLING_ALLOWANCE`] with "would block".
fn connect(path: &Path, timeout: Duration) -> io::Result<UnixStream> {
    let stream = UnixStream::connect(path)?;
    check_peer(&stream)?;
    let limit = timeout.saturating_add(HANDLING_ALLOWANCE);
    stream.set_read_timeout(Some(limit))?;
    stream.set_write_timeout(Some(limit))?;
    Ok(stream)
}

/// Sends a request line to the daemon and returns the response line.
fn exchange(path: &Path, line: &str, timeout: Duration) -> io::Result<String> {
    let mut stream = connect(path, timeout)?;
    stream.write_all(line.as_bytes())?;
    stream.write_all(b"\n")?;
    let mut response = String::new();
    BufReader::new(stream).read_line(&mut response)?;
    Ok(response.trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_errors_are_classified() {
        let not_found = io::Error::new(io::ErrorKind::NotFound, "gone");
        assert!(matches!(IpcError::from(not_found), IpcError::NotRunning));
        let refused = io::Error::new(io::ErrorKind::ConnectionRefused, "stale");
        assert!(matches!(IpcError::from(refused), IpcError::NotRunning));
        let timed_out = io::Error::new(io::ErrorKind::TimedOut, "busy");
        assert!(matches!(IpcError::from(timed_out), IpcError::Busy));
        let would_block = io::Error::new(io::ErrorKind::WouldBlock, "busy");
        assert!(matches!(IpcError::from(would_block), IpcError::Busy));
        let other = io::Error::new(io::ErrorKind::BrokenPipe, "aborted");
        assert!(matches!(IpcError::from(other), IpcError::Io(_)));
    }

    /// A fresh folder per test (short, socket paths are limited to 108
    /// bytes), removed when the value is dropped.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            use std::sync::atomic::AtomicU32;
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "tessera-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            ensure_runtime_dir(&dir).unwrap();
            Self(dir)
        }

        fn socket(&self) -> PathBuf {
            self.0.join(SOCKET_NAME)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A server whose handler answers `sub <names>` with a subscription
    /// and anything else with `echo <line>`.
    fn test_server() -> (TestDir, PathBuf, EventHub) {
        let dir = TestDir::new();
        let path = dir.socket();
        let hub = EventHub::new();
        serve_on(
            &path,
            |line: &str| match line.strip_prefix("sub") {
                Some(names) => Reply::Stream {
                    ack: r#"{"type":"ok"}"#.into(),
                    events: names.split_whitespace().map(str::to_owned).collect(),
                },
                None => Reply::Line(format!("echo {line}")),
            },
            hub.clone(),
        )
        .unwrap();
        (dir, path, hub)
    }

    fn wait_for(what: impl Fn() -> bool) -> bool {
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            if what() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn runtime_dir_is_private() {
        let dir = TestDir::new();
        let meta = fs::metadata(&dir.0).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o700);
        // Too open permissions are tightened.
        fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o755)).unwrap();
        ensure_runtime_dir(&dir.0).unwrap();
        assert_eq!(fs::metadata(&dir.0).unwrap().mode() & 0o777, 0o700);
        // A symbolic link is not accepted in its place.
        let link = dir.0.join("link");
        std::os::unix::fs::symlink(&dir.0, &link).unwrap();
        assert!(ensure_runtime_dir(&link).is_err());
    }

    #[test]
    fn a_request_gets_its_response() {
        let (_dir, path, _hub) = test_server();
        assert_eq!(
            exchange(&path, "hello", Duration::from_secs(5)).unwrap(),
            "echo hello"
        );
    }

    #[test]
    fn call_speaks_the_json_protocol() {
        let dir = TestDir::new();
        let path = dir.socket();
        serve_on(
            &path,
            |line: &str| {
                let reply = match serde_json::from_str::<Request>(line) {
                    Ok(Request::QueryState) => Response::Ok,
                    other => Response::Error {
                        message: format!("{other:?}"),
                    },
                };
                Reply::Line(serde_json::to_string(&reply).unwrap())
            },
            EventHub::new(),
        )
        .unwrap();
        let line = serde_json::to_string(&Request::QueryState).unwrap();
        let answer = exchange(&path, &line, Duration::from_secs(5)).unwrap();
        assert!(matches!(
            serde_json::from_str(&answer).unwrap(),
            Response::Ok
        ));
    }

    #[test]
    fn no_daemon_means_not_running() {
        let dir = TestDir::new();
        let path = dir.socket();
        let missing = exchange(&path, "x", Duration::from_secs(1)).unwrap_err();
        assert!(matches!(IpcError::from(missing), IpcError::NotRunning));
        // A socket file nobody listens on, left over from a daemon.
        drop(UnixListener::bind(&path).unwrap());
        let stale = exchange(&path, "x", Duration::from_secs(1)).unwrap_err();
        assert!(matches!(IpcError::from(stale), IpcError::NotRunning));
    }

    #[test]
    fn a_stale_socket_is_replaced_but_a_live_one_is_not() {
        let dir = TestDir::new();
        let path = dir.socket();
        drop(UnixListener::bind(&path).unwrap());
        serve_on(&path, |_: &str| Reply::Line("one".into()), EventHub::new()).unwrap();
        assert_eq!(exchange(&path, "x", Duration::from_secs(5)).unwrap(), "one");
        // The first server still answers: a second one must not take over.
        assert!(serve_on(&path, |_: &str| Reply::Line("two".into()), EventHub::new()).is_err());
        assert_eq!(exchange(&path, "x", Duration::from_secs(5)).unwrap(), "one");
        // Nor does it delete something that is not a socket.
        let file = dir.0.join("plain");
        fs::write(&file, "").unwrap();
        assert!(serve_on(&file, |_: &str| Reply::Line(String::new()), EventHub::new()).is_err());
        assert!(file.exists());
    }

    #[test]
    fn a_silent_client_does_not_block_others() {
        let (_dir, path, _hub) = test_server();
        // Connects and sends nothing.
        let _silent = UnixStream::connect(&path).unwrap();
        assert_eq!(
            exchange(&path, "next", Duration::from_secs(5)).unwrap(),
            "echo next"
        );
    }

    #[test]
    fn subscribers_get_their_events_and_requests_still_work() {
        let (_dir, path, hub) = test_server();
        let (tx, rx) = mpsc::channel();
        let client = path.clone();
        let reader = std::thread::spawn(move || {
            subscribe_on(
                &client,
                "sub focus closed",
                Duration::from_secs(5),
                |line| {
                    tx.send(line.to_owned()).unwrap();
                    line != "last"
                },
            )
        });
        assert!(wait_for(|| hub.subscribers() == 1));
        // Requests are served while the subscriber stays connected.
        assert_eq!(
            exchange(&path, "hello", Duration::from_secs(5)).unwrap(),
            "echo hello"
        );
        hub.publish("focus", "one");
        hub.publish("title", "not wanted");
        hub.publish("closed", "two");
        hub.publish("focus", "last");
        let got: Vec<String> = (0..3)
            .map(|_| rx.recv_timeout(Duration::from_secs(10)).unwrap())
            .collect();
        assert_eq!(got, ["one", "two", "last"]);
        assert!(reader.join().unwrap().is_ok());
        // It left: the hub notices without another event.
        assert!(wait_for(|| hub.subscribers() == 0));
    }

    #[test]
    fn a_subscriber_that_stops_reading_is_disconnected() {
        let (_dir, path, hub) = test_server();
        let mut stream = connect(&path, Duration::from_secs(5)).unwrap();
        stream.write_all(b"sub\n").unwrap();
        let mut reader = BufReader::new(stream);
        let mut ack = String::new();
        reader.read_line(&mut ack).unwrap();
        assert!(wait_for(|| hub.subscribers() == 1));
        // Far more than the socket and the hub hold, never read.
        let line = "x".repeat(1000);
        for _ in 0..3000 {
            hub.publish("focus", &line);
        }
        assert!(wait_for(|| hub.subscribers() == 0));
        // Its end of the socket is closed by the server.
        let mut rest = Vec::new();
        let _ = reader.read_to_end(&mut rest);
        assert!(rest.len() < 3000 * 1001);
        // Others can still connect.
        assert_eq!(
            exchange(&path, "again", Duration::from_secs(5)).unwrap(),
            "echo again"
        );
    }

    #[test]
    fn subscribers_beyond_the_limit_are_refused() {
        let (_dir, path, hub) = test_server();
        let mut held = Vec::new();
        for _ in 0..MAX_SUBSCRIBERS {
            let mut stream = connect(&path, Duration::from_secs(5)).unwrap();
            stream.write_all(b"sub\n").unwrap();
            let mut reader = BufReader::new(stream);
            let mut ack = String::new();
            reader.read_line(&mut ack).unwrap();
            held.push(reader);
        }
        assert!(wait_for(|| hub.subscribers() == MAX_SUBSCRIBERS));
        let result = subscribe_on(&path, "sub", Duration::from_secs(5), |_| true);
        assert!(matches!(result, Err(IpcError::Refused(m)) if m.contains("subscribers")));
    }

    #[test]
    fn a_daemon_refusal_reaches_the_subscriber() {
        let dir = TestDir::new();
        let path = dir.socket();
        serve_on(
            &path,
            |_: &str| Reply::Line(r#"{"type":"error","message":"unknown event `x`"}"#.into()),
            EventHub::new(),
        )
        .unwrap();
        let result = subscribe_on(&path, "sub x", Duration::from_secs(5), |_| true);
        assert!(matches!(result, Err(IpcError::Refused(m)) if m == "unknown event `x`"));
    }

    #[test]
    fn messages_unchanged() {
        assert_eq!(IpcError::NotRunning.to_string(), "Tessera is not running.");
        assert_eq!(
            IpcError::Busy.to_string(),
            "Daemon not reachable: daemon is busy"
        );
        let io = io::Error::new(io::ErrorKind::BrokenPipe, "aborted");
        assert_eq!(
            IpcError::Io(io).to_string(),
            "Daemon not reachable: aborted"
        );
    }
}
