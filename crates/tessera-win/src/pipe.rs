//! Named pipe for control via `tesserac` and the editor. Line-based:
//! one request line and one response line per connection. The server passes
//! the lines through unchanged; the client [`call`] speaks the JSON protocol
//! from [`tessera_core::ipc`].
//!
//! A request the handler answers with [`Reply::Stream`] keeps its
//! connection: it goes to the [`EventHub`], which writes the events to it
//! until the client leaves (see [`tessera_core::events`]).

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAGS_AND_ATTRIBUTES, FlushFileBuffers, PIPE_ACCESS_DUPLEX,
    SECURITY_ANONYMOUS,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
    PIPE_NOWAIT, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, PeekNamedPipe, SetNamedPipeHandleState, WaitNamedPipeW,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::core::HSTRING;

use tessera_core::ipc::{Request, Response};

/// Upper limit for a request line.
const MAX_REQUEST: u64 = 64 * 1024;
const BUFFER_SIZE: u32 = 64 * 1024;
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

/// Pipe name per user session, so parallel RDP sessions don't interfere.
pub fn pipe_name() -> String {
    let mut session = 0;
    // SAFETY: output parameter points to a local variable.
    let _ = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) };
    format!(r"\\.\pipe\tessera-{session}")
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
/// Fails if the pipe already exists (another process holds the name).
pub fn serve(
    handler: impl Fn(&str) -> Reply + Send + 'static,
    hub: &EventHub,
) -> anyhow::Result<()> {
    serve_on(&pipe_name(), handler, hub.clone())
}

fn create_instance(name: &HSTRING, first: bool) -> io::Result<File> {
    let flags = if first {
        PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE
    } else {
        PIPE_ACCESS_DUPLEX | FILE_FLAGS_AND_ATTRIBUTES(0)
    };
    // SAFETY: ownership of the handle passes to the `File`, which closes it.
    unsafe {
        let handle = CreateNamedPipeW(
            name,
            flags,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            // Subscribers keep their instance.
            PIPE_UNLIMITED_INSTANCES,
            BUFFER_SIZE,
            BUFFER_SIZE,
            0,
            None,
        );
        if handle.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        Ok(File::from_raw_handle(handle.0))
    }
}

fn serve_on(
    name: &str,
    handler: impl Fn(&str) -> Reply + Send + 'static,
    hub: EventHub,
) -> anyhow::Result<()> {
    let name = HSTRING::from(name);
    let first = create_instance(&name, true)?;
    std::thread::Builder::new()
        .name("ipc".into())
        .spawn(move || {
            let mut pipe = first;
            loop {
                match serve_one(&pipe, &handler, &hub) {
                    Ok(None) => {}
                    Ok(Some(events)) => match create_instance(&name, false) {
                        // The connected instance stays with the subscriber;
                        // the next client gets a new one.
                        Ok(next) => hub.add(std::mem::replace(&mut pipe, next), events),
                        Err(e) => {
                            tracing::warn!("IPC: no pipe for further clients: {e}");
                            // SAFETY: valid pipe handle owned by `pipe`.
                            let _ = unsafe { DisconnectNamedPipe(HANDLE(pipe.as_raw_handle())) };
                        }
                    },
                    Err(e) => tracing::warn!("IPC connection failed: {e}"),
                }
            }
        })?;
    Ok(())
}

/// Serves the client of one connection. `Some(events)` if it subscribed:
/// it is still connected.
fn serve_one(
    pipe: &File,
    handler: &impl Fn(&str) -> Reply,
    hub: &EventHub,
) -> io::Result<Option<Vec<String>>> {
    let handle = HANDLE(pipe.as_raw_handle());
    // SAFETY: valid pipe handle, synchronous call.
    if let Err(e) = unsafe { ConnectNamedPipe(handle, None) } {
        // Client connected between Create and Connect - that is fine.
        if e.code() != ERROR_PIPE_CONNECTED.to_hresult() {
            return Err(e.into());
        }
    }

    let result = (|| {
        let mut line = String::new();
        BufReader::new(pipe.take(MAX_REQUEST)).read_line(&mut line)?;
        let (mut response, stream) = match handler(line.trim_end()) {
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
        let mut writer = pipe;
        writer.write_all(response.as_bytes())?;
        // SAFETY: waits until the client has read everything.
        unsafe { FlushFileBuffers(handle)? };
        Ok(stream)
    })();

    if matches!(result, Ok(Some(_))) {
        return result;
    }
    // SAFETY: disconnects the client; the pipe instance stays for the next one.
    unsafe { DisconnectNamedPipe(handle)? };
    result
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
    Add(File, Vec<String>),
    Event(&'static str, Arc<str>),
}

struct Subscriber {
    pipe: File,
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

    fn add(&self, pipe: File, events: Vec<String>) {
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
        let _ = self.tx.send(HubMessage::Add(pipe, events));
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
                HubMessage::Add(pipe, events) => {
                    let mode = PIPE_READMODE_BYTE | PIPE_NOWAIT;
                    // SAFETY: valid pipe handle owned by `pipe`; the mode
                    // is a local. Writes no longer wait for the client.
                    let set = unsafe {
                        SetNamedPipeHandleState(
                            HANDLE(pipe.as_raw_handle()),
                            Some(&raw const mode),
                            None,
                            None,
                        )
                    };
                    if let Err(e) = set {
                        tracing::warn!("IPC: subscriber refused: {e}");
                        disconnect(&pipe);
                        count.fetch_sub(1, Ordering::Relaxed);
                        continue;
                    }
                    tracing::debug!(?events, "IPC: subscriber connected");
                    subscribers.push(Subscriber {
                        pipe,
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
                disconnect(&s.pipe);
            }
            keep
        });
        if subscribers.len() != before {
            count.fetch_sub(before - subscribers.len(), Ordering::Relaxed);
            tracing::debug!(left = subscribers.len(), "IPC: subscriber disconnected");
        }
    }
    for s in &subscribers {
        disconnect(&s.pipe);
    }
}

impl Subscriber {
    /// Writes what the pipe takes now. `false` if the subscriber is to be
    /// disconnected: it left, or it reads too slowly.
    fn flush(&mut self) -> bool {
        if self.pending.len() > MAX_PENDING {
            tracing::info!("IPC: a subscriber reads too slowly and is disconnected");
            return false;
        }
        while !self.pending.is_empty() {
            let (front, _) = self.pending.as_slices();
            match (&self.pipe).write(front) {
                // The pipe is full: the client reads too slowly.
                Ok(0) => break,
                Ok(n) => {
                    self.pending.drain(..n);
                    self.progress = Instant::now();
                }
                Err(_) => return false,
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
            let mut available = 0;
            // SAFETY: valid pipe handle; output parameter is local. Fails
            // once the client has closed its end.
            let peeked = unsafe {
                PeekNamedPipe(
                    HANDLE(self.pipe.as_raw_handle()),
                    None,
                    0,
                    None,
                    Some(&raw mut available),
                    None,
                )
            };
            return peeked.is_ok();
        }
        true
    }
}

fn disconnect(pipe: &File) {
    // SAFETY: valid pipe handle owned by `pipe`; it is non-blocking or
    // nothing else uses it, so this does not wait.
    let _ = unsafe { DisconnectNamedPipe(HANDLE(pipe.as_raw_handle())) };
}

/// Error while talking to the daemon. The texts are meant for users.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    /// Pipe does not exist.
    #[error("Tessera is not running.")]
    NotRunning,
    /// Pipe stayed busy until the timeout expired.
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
            io::ErrorKind::NotFound => Self::NotRunning,
            io::ErrorKind::TimedOut => Self::Busy,
            _ => Self::Io(e),
        }
    }
}

/// Sends a request to the daemon and returns its response.
/// `timeout` limits the wait for a free pipe instance.
pub fn call(request: &Request, timeout: Duration) -> Result<Response, IpcError> {
    let line = serde_json::to_string(request).expect("request is serializable");
    let answer = exchange(&pipe_name(), &line, timeout)?;
    serde_json::from_str(&answer).map_err(IpcError::BadResponse)
}

/// Subscribes to events (`request` is a [`Request::Subscribe`]) and passes
/// each event line to `on_line` until it returns `false` (then `Ok`) or the
/// daemon ends the connection ([`IpcError::Ended`]).
pub fn subscribe(
    request: &Request,
    timeout: Duration,
    on_line: impl FnMut(&str) -> bool,
) -> Result<(), IpcError> {
    let line = serde_json::to_string(request).expect("request is serializable");
    subscribe_on(&pipe_name(), &line, timeout, on_line)
}

fn subscribe_on(
    name: &str,
    line: &str,
    timeout: Duration,
    mut on_line: impl FnMut(&str) -> bool,
) -> Result<(), IpcError> {
    let mut pipe = connect(name, timeout)?;
    pipe.write_all(line.as_bytes())?;
    pipe.write_all(b"\n")?;
    let mut reader = BufReader::new(pipe);
    let mut ack = String::new();
    if reader.read_line(&mut ack)? == 0 {
        return Err(IpcError::Ended);
    }
    match serde_json::from_str(ack.trim_end()).map_err(IpcError::BadResponse)? {
        Response::Ok => {}
        Response::Error { message } => return Err(IpcError::Refused(message)),
        _ => return Err(IpcError::Refused("unexpected response".into())),
    }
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
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return Err(IpcError::Ended),
            Err(e) => return Err(e.into()),
        }
    }
}

/// Opens the pipe `name`, waiting up to `timeout` for a free instance.
/// `ErrorKind::NotFound` if no daemon is running, `ErrorKind::TimedOut`
/// if the pipe stays busy until `timeout`.
fn connect(name: &str, timeout: Duration) -> io::Result<File> {
    let deadline = Instant::now() + timeout;
    let pipe = loop {
        // Anonymous: a server squatting on the name cannot impersonate us.
        let opened = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_ANONYMOUS.0)
            .open(name);
        match opened {
            Ok(pipe) => break pipe,
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "daemon is busy"));
                }
                // SAFETY: valid, null-terminated name.
                let _ =
                    unsafe { WaitNamedPipeW(&HSTRING::from(name), remaining.as_millis() as u32) };
            }
            Err(e) => return Err(e),
        }
    };
    check_server_session(&pipe)?;
    Ok(pipe)
}

/// Sends a request line to the daemon and returns the response line.
fn exchange(name: &str, line: &str, timeout: Duration) -> io::Result<String> {
    let mut pipe = connect(name, timeout)?;
    pipe.write_all(line.as_bytes())?;
    pipe.write_all(b"\n")?;
    let mut response = String::new();
    BufReader::new(pipe).read_line(&mut response)?;
    Ok(response.trim_end().to_owned())
}

/// The pipe name is global per machine: another user could create it before
/// the daemon starts. Only talk to a server in our own session.
fn check_server_session(pipe: &File) -> io::Result<()> {
    let session_of = |pid: u32| {
        let mut session = 0;
        // SAFETY: output parameter points to a local variable.
        unsafe { ProcessIdToSessionId(pid, &mut session) }.map(|()| session)
    };
    let mut server = 0;
    // SAFETY: valid pipe handle owned by `pipe`; output parameter is local.
    unsafe { GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut server) }?;
    // SAFETY: pure query.
    let own = unsafe { GetCurrentProcessId() };
    if session_of(server)? != session_of(own)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "pipe is held by a process in another session",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_errors_are_classified() {
        let not_found = io::Error::new(io::ErrorKind::NotFound, "gone");
        assert!(matches!(IpcError::from(not_found), IpcError::NotRunning));
        let timed_out = io::Error::new(io::ErrorKind::TimedOut, "busy");
        assert!(matches!(IpcError::from(timed_out), IpcError::Busy));
        let other = io::Error::new(io::ErrorKind::BrokenPipe, "aborted");
        assert!(matches!(IpcError::from(other), IpcError::Io(_)));
    }

    fn test_pipe() -> String {
        use std::sync::atomic::AtomicU32;
        static NEXT: AtomicU32 = AtomicU32::new(0);
        format!(
            r"\\.\pipe\tessera-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )
    }

    /// A server whose handler answers `sub <names>` with a subscription
    /// and anything else with `echo <line>`.
    fn test_server() -> (String, EventHub) {
        let name = test_pipe();
        let hub = EventHub::new();
        serve_on(
            &name,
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
        (name, hub)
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
    fn subscribers_get_their_events_and_requests_still_work() {
        let (name, hub) = test_server();
        let (tx, rx) = mpsc::channel();
        let client = name.clone();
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
            exchange(&name, "hello", Duration::from_secs(5)).unwrap(),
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
        let (name, hub) = test_server();
        let mut pipe = connect(&name, Duration::from_secs(5)).unwrap();
        pipe.write_all(b"sub\n").unwrap();
        let mut reader = BufReader::new(pipe);
        let mut ack = String::new();
        reader.read_line(&mut ack).unwrap();
        assert!(wait_for(|| hub.subscribers() == 1));
        // Far more than the pipe and the hub hold, never read.
        let line = "x".repeat(1000);
        for _ in 0..3000 {
            hub.publish("focus", &line);
        }
        assert!(wait_for(|| hub.subscribers() == 0));
        // Its end of the pipe is closed by the server.
        let mut rest = Vec::new();
        let _ = reader.read_to_end(&mut rest);
        assert!(rest.len() < 3000 * 1001);
        // Others can still connect.
        assert_eq!(
            exchange(&name, "again", Duration::from_secs(5)).unwrap(),
            "echo again"
        );
    }

    #[test]
    fn a_daemon_refusal_reaches_the_subscriber() {
        let name = test_pipe();
        serve_on(
            &name,
            |_: &str| Reply::Line(r#"{"type":"error","message":"unknown event `x`"}"#.into()),
            EventHub::new(),
        )
        .unwrap();
        let result = subscribe_on(&name, "sub x", Duration::from_secs(5), |_| true);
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
