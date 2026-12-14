//! Linux: placing and raising the editor's windows through the daemon.
//!
//! A Wayland client can neither read nor set the position of its window,
//! nor raise a window of another process: only the window manager places
//! windows, and under river that is Tessera's daemon. So the windows carry
//! a fixed app ID (`tessera_core::ipc::app_id`), by which the daemon finds
//! them, and ask it with [`Request::ShowOwnWindow`]. The daemon lets them
//! float (they are Tessera's own windows) and otherwise leaves them where
//! river first put them: centered on the monitor with the pointer, at the
//! size they asked for.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tessera_core::ipc::{Request, Response};

use platform::pipe::{self, IpcError};

/// How often and how far apart [`place`] asks: the window becomes known to
/// the daemon only once river has mapped it, a moment after the first
/// frame.
const ATTEMPTS: u32 = 40;
const RETRY: Duration = Duration::from_millis(100);
const IPC_TIMEOUT: Duration = Duration::from_secs(2);

/// Counts the calls of [`place`]: a request still retrying for an earlier
/// monitor must not move the window back after a newer one.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Asks the daemon in the background to raise the window `app_id` and put
/// it exactly over `monitor`'s work area; retries until the window is
/// known. Without a running daemon nothing happens: the window stays where
/// the compositor put it.
pub fn place(app_id: &'static str, monitor: String) {
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let request = Request::ShowOwnWindow {
        app_id: app_id.to_owned(),
        monitor: Some(monitor),
    };
    let spawned = std::thread::Builder::new()
        .name("place-window".into())
        .spawn(move || {
            for _ in 0..ATTEMPTS {
                if GENERATION.load(Ordering::SeqCst) != generation {
                    return;
                }
                match pipe::call(&request, IPC_TIMEOUT) {
                    Ok(Response::Ok) => return,
                    Err(IpcError::NotRunning) => {
                        tracing::info!("Tessera is not running: the window is not placed");
                        return;
                    }
                    Ok(Response::Error { message }) => {
                        tracing::debug!("Window not placed yet: {message}");
                    }
                    other => tracing::debug!("Window not placed yet: {other:?}"),
                }
                std::thread::sleep(RETRY);
            }
            tracing::warn!("The daemon did not place the window `{app_id}`");
        });
    if let Err(e) = spawned {
        tracing::warn!("Window not placed: {e}");
    }
}

/// Asks the daemon once to bring the already open window `app_id` to the
/// front, for a second start of the same window. `false` if it could not.
pub fn raise(app_id: &str) -> bool {
    let request = Request::ShowOwnWindow {
        app_id: app_id.to_owned(),
        monitor: None,
    };
    match pipe::call(&request, IPC_TIMEOUT) {
        Ok(Response::Ok) => true,
        other => {
            tracing::debug!("Window `{app_id}` not raised: {other:?}");
            false
        }
    }
}
