//! Tessera as river's window manager (`river-window-management-v1`).
//!
//! Three parts:
//! - `protocols`: Rust bindings generated from the vendored protocol XML.
//! - `conn`: the Wayland connection, which only translates between protocol
//!   messages and the model's [`Input`]s and `Request`s.
//! - [`model`]: the shadow state and all decisions about what to send when
//!   (see its documentation for the manage/render sequence rules).
//!
//! This module ties them together on the main thread. The model and the
//! connection live in thread-locals, so that `Window::title()`,
//! `position::set_rect()` and the other platform calls reach them without
//! being handed anything, just like the Win32 calls they replace. The
//! message loop (`msgloop::run`) drives it: [`poll`] waits for river (and the
//! loop's other file descriptors), [`process`] handles what river sent and
//! runs the daemon inside each manage sequence, and [`commit`] asks river for
//! a manage sequence when the daemon changed something outside of one.
//!
//! # Key bindings (for `hotkeys`)
//!
//! [`bind_key`] defines a binding from an xkbcommon keysym and a
//! [`modifiers`] mask and returns its [`BindingId`]; [`set_key_enabled`]
//! switches it on and off (key modes, capturing the hint keys) and
//! [`unbind_key`] removes it. river only accepts these in a manage sequence;
//! the model queues them and asks for one, and creates bindings once river
//! has announced a seat. [`on_key`] installs the handler that hears presses
//! and releases, on the main thread, right before the manage sequence river
//! starts for them, so the daemon's reaction lands in that same sequence.
//! [`set_eat_keys`] lets river eat the keys no binding matches (key modes,
//! capturing).
//!
//! # Pointer bindings
//!
//! Super+drag (move) and Super+right-drag (resize) are the model's own
//! pointer bindings (see `model::POINTER_BINDINGS`): a press over a window
//! starts the same interactive operation a title bar drag asks for, so the
//! daemon hears the usual `MoveSizeStart` … `MoveSizeEnd`. Nothing to do
//! here.
//!
//! # Tessera's surfaces
//!
//! [`surface::Surface`] is the overlay, launcher, hint badge or tab bar
//! under river (see there). Input to a surface is translated by the
//! connection and handed to the surface's handler here, on the main thread
//! after the dispatch; key repeat is done here too, with a deadline the
//! message loop waits for ([`repeat_timeout`], [`fire_repeats`]).
//! [`clipboard_text`] reads the clipboard for the launcher.
//!
//! # Modal loops
//!
//! The task bar's menus block until an entry is chosen, like
//! `TrackPopupMenu` on Windows: [`run_modal`] keeps river's sequences
//! answered (without the daemon, whose events wait for the menu to close)
//! and the surfaces' input flowing meanwhile. If the daemon opened the menu
//! inside a manage sequence, that sequence is ended first, so that river
//! can show the menu at all; the rest of the daemon's reaction then goes
//! out with a manage sequence of its own (see [`finish_manage`]).

mod conn;
pub mod model;
mod protocols;
pub mod surface;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Read;
use std::os::fd::BorrowedFd;
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::bail;
use rustix::event::{PollFd, PollFlags};

use crate::events;
use conn::{Conn, SurfaceInput};
use model::{Input, Model};
use surface::{Handler, SurfaceEvent};

pub use model::BindingId;
pub use model::EatKeys;
pub use model::KeyEvent;
pub use model::modifiers;

/// How often the daemon may react to its own reactions within one manage
/// sequence (it focuses a window, hears `Foreground`, …).
const MAX_ROUNDS: usize = 4;

/// How long [`clipboard_text`] waits for the clipboard's owner.
const CLIPBOARD_TIMEOUT: Duration = Duration::from_millis(500);

/// Repeat of a held binding's key when river did not tell the keyboard's:
/// the usual delay and rate (600 ms, 25 per second).
const BINDING_REPEAT_DEFAULT: (Duration, Duration) =
    (Duration::from_millis(600), Duration::from_millis(40));

/// A key binding held that repeats (the volume keys).
struct BindingRepeat {
    id: BindingId,
    next: Instant,
    interval: Duration,
}

/// A key held on a surface that repeats.
struct Repeating {
    surface: u32,
    event: SurfaceEvent,
    code: u32,
    next: Instant,
    interval: Duration,
}

type KeyHandler = Box<dyn FnMut(KeyEvent)>;

thread_local! {
    static MODEL: RefCell<Model> = RefCell::new(Model::default());
    static CONN: RefCell<Option<Conn>> = const { RefCell::new(None) };
    /// The first manage sequence, opened by [`connect`], still waits for the
    /// daemon.
    static OPEN_MANAGE: Cell<bool> = const { Cell::new(false) };
    static KEY_HANDLER: RefCell<Option<KeyHandler>> = const { RefCell::new(None) };
    /// The input handlers of Tessera's surfaces.
    static HANDLERS: RefCell<HashMap<u32, Rc<RefCell<Handler>>>> = RefCell::new(HashMap::new());
    static REPEAT: RefCell<Option<Repeating>> = const { RefCell::new(None) };
    static BINDING_REPEAT: RefCell<Option<BindingRepeat>> = const { RefCell::new(None) };
    /// The manage sequence the daemon runs in was ended by [`run_modal`].
    static MANAGE_ENDED: Cell<bool> = const { Cell::new(false) };
}

/// Changes the model; the events this causes go to the daemon's queue.
pub(crate) fn with_model<R>(f: impl FnOnce(&mut Model) -> R) -> R {
    let (result, events) = MODEL.with_borrow_mut(|m| {
        let result = f(m);
        (result, m.take_events())
    });
    for event in events {
        events::push(event);
    }
    result
}

/// Reads the model.
pub(crate) fn read<R>(f: impl FnOnce(&Model) -> R) -> R {
    MODEL.with_borrow(f)
}

fn with_conn<R>(f: impl FnOnce(&mut Conn) -> R) -> Option<R> {
    CONN.with_borrow_mut(|c| c.as_mut().map(f))
}

/// Is Tessera connected to river as its window manager?
pub fn is_connected() -> bool {
    CONN.with_borrow(Option::is_some)
}

/// Connects to river and reads the windows, monitors and seats that exist.
/// river's first manage sequence stays open until the message loop runs, so
/// that what the daemon does at its start (tiling the existing windows) is
/// part of it.
pub(crate) fn connect() -> anyhow::Result<()> {
    if is_connected() {
        return Ok(());
    }
    let (conn, inputs) = Conn::connect()?;
    CONN.set(Some(conn));
    for input in inputs {
        if input == Input::ManageStart {
            with_model(Model::begin_manage);
            OPEN_MANAGE.set(true);
        } else {
            with_model(|m| m.apply(input));
        }
    }
    let (windows, outputs) = read(|m| (m.windows().len(), m.outputs().len()));
    tracing::info!(windows, outputs, "Connected to river as its window manager");
    Ok(())
}

/// Waits until river sends something, one of `others` becomes readable or
/// `timeout` runs out (`None`: no limit). Returns which of `others` are
/// readable. Without a river connection it waits for `others` only.
pub(crate) fn poll(
    others: &[BorrowedFd<'_>],
    timeout: Option<Duration>,
) -> anyhow::Result<Vec<bool>> {
    if let Some(result) = with_conn(|c| c.poll(others, timeout)) {
        return result;
    }
    let mut fds: Vec<PollFd<'_>> = others
        .iter()
        .map(|fd| PollFd::from_borrowed_fd(*fd, PollFlags::IN))
        .collect();
    conn::poll(&mut fds, timeout)
}

/// Handles what river sent: updates the model, runs `after_message` (the
/// daemon) inside every manage sequence and answers the sequences. An error
/// means the connection is gone.
pub(crate) fn process(after_message: &mut dyn FnMut()) -> anyhow::Result<()> {
    if !is_connected() {
        return Ok(());
    }
    if OPEN_MANAGE.take() {
        finish_manage(after_message)?;
    }
    loop {
        let inputs = with_conn(Conn::take_inputs).unwrap_or_default();
        deliver_surface_inputs();
        if inputs.is_empty() {
            break;
        }
        for input in inputs {
            handle(input, after_message)?;
        }
    }
    commit()
}

fn handle(input: Input, after_message: &mut dyn FnMut()) -> anyhow::Result<()> {
    match input {
        Input::Unavailable => {
            bail!("river refuses Tessera as its window manager: another one is running")
        }
        Input::Finished => bail!("river has ended the window management session"),
        Input::ManageStart => {
            with_model(Model::begin_manage);
            finish_manage(after_message)?;
        }
        Input::RenderStart => {
            let requests = with_model(|m| {
                m.begin_render();
                m.finish_render()
            });
            if !requests.is_empty() {
                tracing::trace!(?requests, "render sequence");
            }
            with_conn(|c| {
                c.send(requests);
                c.render_finish();
            });
        }
        input => {
            tracing::trace!(?input, "from river");
            with_model(|m| m.apply(input));
            deliver_keys();
        }
    }
    Ok(())
}

/// Lets the daemon react to the events of the running manage sequence, then
/// sends everything outstanding and ends the sequence.
fn finish_manage(after_message: &mut dyn FnMut()) -> anyhow::Result<()> {
    for _ in 0..MAX_ROUNDS {
        after_message();
        if !events::has_pending() {
            break;
        }
    }
    if MANAGE_ENDED.take() {
        // A menu ended the sequence; what changed since needs a new one.
        return commit();
    }
    let requests = with_model(Model::finish_manage);
    if !requests.is_empty() {
        tracing::trace!(?requests, "manage sequence");
    }
    with_conn(|c| {
        c.send(requests);
        c.manage_finish();
        c.flush()
    })
    .unwrap_or(Ok(()))
}

/// Hands key binding presses and releases (and eaten keys) to the handler
/// of [`on_key`].
fn deliver_keys() {
    let keys = with_model(Model::take_keys);
    if keys.is_empty() {
        return;
    }
    for key in keys {
        // A released key, or another key pressed, ends a binding's repeat.
        if let KeyEvent::Released(id) | KeyEvent::StopRepeat(id) = key {
            stop_binding_repeat(id);
        }
        call_key_handler(key);
    }
}

/// Runs the handler of [`on_key`] for `key`.
fn call_key_handler(key: KeyEvent) {
    // Taken out while it runs, so that it may call into this module.
    let Some(mut handler) = KEY_HANDLER.take() else {
        return;
    };
    handler(key);
    KEY_HANDLER.with_borrow_mut(|h| {
        if h.is_none() {
            *h = Some(handler);
        }
    });
}

/// Installs the input handler of surface `id`.
fn set_handler(id: u32, handler: Handler) {
    HANDLERS.with_borrow_mut(|h| h.insert(id, Rc::new(RefCell::new(handler))));
}

/// A surface was dropped: its handler, its state in the model and its
/// Wayland objects go. Quietly does nothing while the thread ends.
fn forget_surface(id: u32) {
    let _ = HANDLERS.try_with(|h| h.borrow_mut().remove(&id));
    let _ = REPEAT.try_with(|r| {
        let mut r = r.borrow_mut();
        if r.as_ref().is_some_and(|r| r.surface == id) {
            *r = None;
        }
    });
    let _ = MODEL.try_with(|m| m.borrow_mut().remove_surface(id));
    let _ = CONN.try_with(|c| {
        if let Some(conn) = c.borrow_mut().as_mut() {
            conn.destroy_surface(id);
        }
    });
}

/// Hands the input to Tessera's surfaces to their handlers and keeps track
/// of the key to repeat.
fn deliver_surface_inputs() {
    let inputs = with_conn(Conn::take_surface_inputs).unwrap_or_default();
    for SurfaceInput {
        surface,
        event,
        repeat,
    } in inputs
    {
        REPEAT.with_borrow_mut(|r| match event {
            SurfaceEvent::Key(key) => {
                *r = repeat.map(|(delay, interval)| Repeating {
                    surface,
                    event,
                    code: key.code,
                    next: Instant::now() + delay,
                    interval,
                });
            }
            SurfaceEvent::KeyReleased { code } => {
                if r.as_ref().is_some_and(|r| r.code == code) {
                    *r = None;
                }
            }
            SurfaceEvent::Unfocused => *r = None,
            _ => {}
        });
        call_handler(surface, event);
    }
}

/// Runs the handler of `surface`, if it has one. It may create and drop
/// surfaces meanwhile.
fn call_handler(surface: u32, event: SurfaceEvent) {
    let Some(handler) = HANDLERS.with_borrow(|h| h.get(&surface).cloned()) else {
        return;
    };
    if let Ok(mut handler) = handler.try_borrow_mut() {
        handler(event);
    }
}

/// Runs a modal loop, e.g. for a popup menu: waits for river and handles
/// what it sends (answering its sequences, delivering the input to
/// Tessera's surfaces, repeating held keys) without running the daemon,
/// until `step` breaks. `step` runs before every wait and returns the time
/// it wants to run again by at the latest (`None`: only on input). Events
/// for the daemon pile up meanwhile and are handled after the loop, as the
/// Windows menu's own message loop does.
///
/// river sends nothing after `manage_start` until the sequence is finished,
/// so ending the daemon's sequence early here cannot reorder its events.
pub(crate) fn run_modal(
    mut step: impl FnMut() -> std::ops::ControlFlow<(), Option<Instant>>,
) -> anyhow::Result<()> {
    if !is_connected() {
        bail!("not connected to river");
    }
    // Set again at the end: the sequences answered in the loop must not
    // take it for theirs.
    let mut ended = MANAGE_ENDED.take();
    if read(Model::phase) == model::Phase::Manage {
        let requests = with_model(Model::finish_manage);
        with_conn(|c| {
            c.send(requests);
            c.manage_finish();
        });
        ended = true;
    }
    let result = modal_loop(&mut step);
    MANAGE_ENDED.set(ended);
    result
}

fn modal_loop(
    step: &mut dyn FnMut() -> std::ops::ControlFlow<(), Option<Instant>>,
) -> anyhow::Result<()> {
    commit()?;
    while let std::ops::ControlFlow::Continue(until) = step() {
        // What `step` changed (the menu drawn anew) goes out first.
        commit()?;
        let until = until.map(|at| at.saturating_duration_since(Instant::now()));
        let timeout = match (until, repeat_timeout()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        poll(&[], timeout)?;
        process(&mut || {})?;
        fire_repeats();
    }
    commit()
}

/// Time until a held key repeats, for the message loop's timeout.
pub(crate) fn repeat_timeout() -> Option<Duration> {
    let now = Instant::now();
    let surface = REPEAT.with_borrow(|r| r.as_ref().map(|r| r.next));
    let binding = BINDING_REPEAT.with_borrow(|r| r.as_ref().map(|r| r.next));
    surface
        .into_iter()
        .chain(binding)
        .min()
        .map(|next| next.saturating_duration_since(now))
}

/// The key of binding `id`, just pressed, repeats while it is held, at the
/// keyboard's delay and rate: the key handler hears [`KeyEvent::Repeated`].
/// Ends with its release, river's `stop_repeat` or [`stop_binding_repeat`].
pub fn repeat_binding(id: BindingId) {
    let (delay, interval) = with_conn(|c| c.key_repeat())
        .flatten()
        .unwrap_or(BINDING_REPEAT_DEFAULT);
    BINDING_REPEAT.set(Some(BindingRepeat {
        id,
        next: Instant::now() + delay,
        interval,
    }));
}

/// The key of binding `id` stops repeating, if it does.
pub fn stop_binding_repeat(id: BindingId) {
    BINDING_REPEAT.with_borrow_mut(|r| {
        if r.as_ref().is_some_and(|r| r.id == id) {
            *r = None;
        }
    });
}

/// Repeats the held key if it is time.
pub(crate) fn fire_repeats() {
    let due = REPEAT.with_borrow_mut(|r| {
        let r = r.as_mut()?;
        let now = Instant::now();
        if r.next > now {
            return None;
        }
        // Like the timers: periods missed are not made up for.
        r.next = now + r.interval;
        Some((r.surface, r.event))
    });
    if let Some((surface, event)) = due {
        call_handler(surface, event);
    }
    let due = BINDING_REPEAT.with_borrow_mut(|r| {
        let r = r.as_mut()?;
        let now = Instant::now();
        if r.next > now {
            return None;
        }
        r.next = now + r.interval;
        Some(r.id)
    });
    if let Some(id) = due {
        call_key_handler(KeyEvent::Repeated(id));
    }
}

/// The text on the clipboard, read with data control from its owner;
/// `None` if there is none (or no text), or if the owner does not answer
/// within half a second. `Err` if river offers no data control.
pub fn clipboard_text() -> anyhow::Result<Option<String>> {
    if !with_conn(|c| c.has_clipboard()).unwrap_or(false) {
        bail!("no data control");
    }
    let Some(pipe) = with_conn(Conn::receive_clipboard).flatten() else {
        return Ok(None);
    };
    let mut file = std::fs::File::from(pipe);
    let deadline = Instant::now() + CLIPBOARD_TIMEOUT;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            tracing::warn!("The clipboard's owner did not answer in time");
            return Ok(None);
        }
        let ready = {
            let mut fds = [PollFd::new(&file, PollFlags::IN)];
            conn::poll(&mut fds, Some(left))?[0]
        };
        if !ready {
            continue;
        }
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => {
                tracing::warn!("Reading the clipboard: {e}");
                return Ok(None);
            }
        }
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// After the daemon ran outside a manage sequence (timer, IPC, a size change
/// reported in a render sequence): asks river for a manage sequence if the
/// daemon changed something, and sends what is queued.
pub(crate) fn commit() -> anyhow::Result<()> {
    let dirty = with_model(Model::take_needs_manage);
    with_conn(|c| {
        if dirty {
            c.manage_dirty();
        }
        c.flush()
    })
    .unwrap_or(Ok(()))
}

/// Defines a key binding: an xkbcommon keysym with a [`modifiers`] mask.
/// It is enabled; river learns of it in the next manage sequence.
pub fn bind_key(keysym: u32, modifiers: u32) -> BindingId {
    with_model(|m| m.bind_key(keysym, modifiers))
}

/// Removes a key binding.
pub fn unbind_key(id: BindingId) {
    with_model(|m| m.unbind_key(id));
}

/// Switches a key binding on or off.
pub fn set_key_enabled(id: BindingId, enabled: bool) {
    with_model(|m| m.set_binding_enabled(id, enabled));
}

/// Which key presses that match no binding river eats (see
/// [`Model::set_eat_keys`]).
pub fn set_eat_keys(eat: EatKeys) {
    with_model(|m| m.set_eat_keys(eat));
}

/// Installs the handler for key binding presses and releases (replacing an
/// earlier one). It runs on the main thread.
pub fn on_key(handler: impl FnMut(KeyEvent) + 'static) {
    KEY_HANDLER.set(Some(Box::new(handler)));
}

/// The scale factor of a monitor (`MonitorHandle.0`), for drawing Tessera's
/// own surfaces sharply; 1.0 if unknown. Geometry is in logical pixels and
/// needs no scaling.
pub fn output_scale(output: u32) -> f64 {
    read(|m| {
        m.outputs()
            .iter()
            .find(|o| o.id == output)
            .map_or(1.0, |o| o.scale)
    })
}
