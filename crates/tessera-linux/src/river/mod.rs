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

mod conn;
pub mod model;
mod protocols;

use std::cell::{Cell, RefCell};
use std::os::fd::BorrowedFd;
use std::time::Duration;

use anyhow::bail;
use rustix::event::{PollFd, PollFlags};

use crate::events;
use conn::Conn;
use model::{Input, Model};

pub use model::BindingId;
pub use model::modifiers;

/// How often the daemon may react to its own reactions within one manage
/// sequence (it focuses a window, hears `Foreground`, …).
const MAX_ROUNDS: usize = 4;

/// A key binding was pressed or released.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    Pressed,
    Released,
}

type KeyHandler = Box<dyn FnMut(BindingId, KeyState)>;

thread_local! {
    static MODEL: RefCell<Model> = RefCell::new(Model::default());
    static CONN: RefCell<Option<Conn>> = const { RefCell::new(None) };
    /// The first manage sequence, opened by [`connect`], still waits for the
    /// daemon.
    static OPEN_MANAGE: Cell<bool> = const { Cell::new(false) };
    static KEY_HANDLER: RefCell<Option<KeyHandler>> = const { RefCell::new(None) };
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

/// Hands key binding presses and releases to the handler of [`on_key`].
fn deliver_keys() {
    let keys = with_model(Model::take_keys);
    if keys.is_empty() {
        return;
    }
    // Taken out while it runs, so that it may call into this module.
    let Some(mut handler) = KEY_HANDLER.take() else {
        return;
    };
    for (id, pressed) in keys {
        let state = if pressed {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        handler(id, state);
    }
    KEY_HANDLER.with_borrow_mut(|h| {
        if h.is_none() {
            *h = Some(handler);
        }
    });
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

/// Installs the handler for key binding presses and releases (replacing an
/// earlier one). It runs on the main thread.
pub fn on_key(handler: impl FnMut(BindingId, KeyState) + 'static) {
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
