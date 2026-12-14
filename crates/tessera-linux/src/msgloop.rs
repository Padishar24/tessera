//! The main thread's loop: waits for river, for another thread waking it
//! ([`Waker`]), for a due timer ([`Timers`]) or for SIGTERM/SIGINT, then
//! hands over to the daemon.
//!
//! One `poll(2)` waits on all of them: the Wayland connection, an eventfd
//! for the [`Waker`] and a pipe the signal handler writes to. Timers become
//! the poll's timeout. Timers repeat like Win32's `SetTimer` until they are
//! killed or set again.
//!
//! The daemon (`after_message` of [`run`]) runs
//! - inside every manage sequence river starts, after river's events have
//!   become `events::Event`s, so that its reaction is part of the same frame
//!   (see `river::process`);
//! - after a wake-up or due timers, and when events are waiting that came
//!   outside a manage sequence (window sizes reported while rendering). If it
//!   changed anything then, river is asked for a manage sequence to carry the
//!   changes (see `river::commit`).
//!
//! Key repeat on Tessera's own surfaces (the launcher) is a deadline of the
//! river module that the loop's timeout includes (`river::repeat_timeout`).
//!
//! Without a river connection (unit tests) the loop still runs timers and
//! wake-ups.

use std::collections::HashMap;
use std::io::{ErrorKind, Read};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use rustix::event::{EventfdFlags, eventfd};

use crate::events::{self, Event};
use crate::river;

#[derive(Default)]
struct State {
    /// Exit code, once [`quit`] was called.
    quit: Option<i32>,
    /// Timer id → (next time it is due, interval).
    timers: HashMap<usize, (Instant, Duration)>,
}

fn lock() -> MutexGuard<'static, State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE
        .get_or_init(|| Mutex::new(State::default()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Set by [`Waker::wake`]: the daemon has something to look at. A plain
/// write to the eventfd (a timer was set) only makes the loop recompute its
/// timeout.
static WOKEN: AtomicBool = AtomicBool::new(false);

/// The eventfd that interrupts the loop's `poll`.
fn wake_fd() -> Option<&'static OwnedFd> {
    static FD: OnceLock<Option<OwnedFd>> = OnceLock::new();
    FD.get_or_init(|| {
        eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)
            .inspect_err(|e| tracing::error!("No eventfd, wake-ups are lost: {e}"))
            .ok()
    })
    .as_ref()
}

fn interrupt() {
    if let Some(fd) = wake_fd() {
        // Fails only if the counter is about to overflow, i.e. a wake-up is
        // pending anyway.
        let _ = rustix::io::write(fd, &1u64.to_ne_bytes());
    }
}

/// The read end of the pipe that SIGTERM and SIGINT write to (registered
/// once, on the first [`run`]).
fn signal_pipe() -> Option<&'static UnixStream> {
    static PIPE: OnceLock<Option<UnixStream>> = OnceLock::new();
    PIPE.get_or_init(|| {
        let register = || -> std::io::Result<UnixStream> {
            let (read, write) = UnixStream::pair()?;
            read.set_nonblocking(true)?;
            signal_hook::low_level::pipe::register(
                signal_hook::consts::SIGTERM,
                write.try_clone()?,
            )?;
            signal_hook::low_level::pipe::register(signal_hook::consts::SIGINT, write)?;
            Ok(read)
        };
        register()
            .inspect_err(|e| {
                tracing::warn!("SIGTERM/SIGINT not handled, state is not saved on them: {e}");
            })
            .ok()
    })
    .as_ref()
}

/// The receiver of system notifications (on Windows a message-only window).
/// Creating it connects to river as its window manager.
pub struct MessageWindow(());

impl MessageWindow {
    /// Connects to river. Fails with a message for the user if Tessera does
    /// not run as river's window manager (another compositor, or another
    /// window manager already runs).
    pub fn new() -> anyhow::Result<Self> {
        // Unit tests run the loop without a compositor.
        if !cfg!(test) {
            river::connect()?;
        }
        Ok(Self(()))
    }

    /// Waking up from standby is not reported yet (TODO: logind's
    /// `PrepareForSleep` over D-Bus).
    pub fn watch_power(&mut self) -> bool {
        false
    }

    /// Windows asking for attention are not reported yet (TODO: river's
    /// xdg-activation requests).
    pub fn watch_shell(&self) -> bool {
        false
    }

    pub fn waker(&self) -> Waker {
        Waker(())
    }

    pub fn timers(&self) -> Timers {
        Timers(())
    }
}

/// Like destroying the message window on Windows: its timers end.
impl Drop for MessageWindow {
    fn drop(&mut self) {
        lock().timers.clear();
    }
}

/// Starts and stops timers whose [`Event::Timer`] reaches the main thread.
#[derive(Debug, Clone, Copy)]
pub struct Timers(());

impl Timers {
    /// Starts the timer `id` (again) to elapse every `ms` milliseconds.
    pub fn set(&self, id: usize, ms: u32) {
        let interval = Duration::from_millis(u64::from(ms.max(1)));
        lock()
            .timers
            .insert(id, (Instant::now() + interval, interval));
        // Another thread may have set it while the loop sleeps.
        interrupt();
    }

    pub fn kill(&self, id: usize) {
        lock().timers.remove(&id);
    }
}

/// Wakes the main thread from any thread.
#[derive(Debug, Clone, Copy)]
pub struct Waker(());

impl Waker {
    pub fn wake(&self) {
        WOKEN.store(true, Ordering::Release);
        interrupt();
    }
}

/// The timers that are due (restarted for their next period) and the time
/// until the next one.
fn due_timers() -> (Vec<usize>, Option<Duration>) {
    let mut state = lock();
    let now = Instant::now();
    let mut due: Vec<usize> = Vec::new();
    for (id, (at, interval)) in &mut state.timers {
        if *at <= now {
            due.push(*id);
            // Like WM_TIMER: elapsed periods are not made up for.
            *at = now + *interval;
        }
    }
    due.sort_unstable();
    let next = state
        .timers
        .values()
        .map(|(at, _)| at.saturating_duration_since(now))
        .min();
    (due, next)
}

fn take_quit() -> Option<i32> {
    lock().quit.take()
}

/// Reads everything that is waiting in a non-blocking descriptor.
fn drain(mut source: impl Read) {
    let mut buf = [0u8; 64];
    loop {
        match source.read(&mut buf) {
            Ok(n) if n > 0 => {}
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            _ => break,
        }
    }
}

/// Runs until [`quit`] is called. `after_message` runs inside every manage
/// sequence of river and after every other wake-up (another thread's
/// [`Waker::wake`], due timers). The connection to river breaking ends the
/// loop with exit code 1.
pub fn run(mut after_message: impl FnMut()) -> i32 {
    let signals = signal_pipe();
    loop {
        if let Some(code) = take_quit() {
            return code;
        }
        // river first: the manage sequence `MessageWindow::new` opened, or
        // events read with the last poll.
        if let Err(e) = river::process(&mut after_message) {
            tracing::error!("{e:#}");
            return 1;
        }
        if let Some(code) = take_quit() {
            return code;
        }

        let (_, timeout) = due_timers();
        // A key held in the launcher repeats on time.
        let timeout = match (timeout, river::repeat_timeout()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let mut fds: Vec<BorrowedFd<'_>> = Vec::with_capacity(2);
        if let Some(fd) = wake_fd() {
            fds.push(fd.as_fd());
        }
        if let Some(pipe) = signals {
            fds.push(pipe.as_fd());
        }
        let ready = match river::poll(&fds, timeout) {
            Ok(ready) => ready,
            Err(e) => {
                tracing::error!("{e:#}");
                return 1;
            }
        };
        let mut ready = ready.into_iter();
        if wake_fd().is_some() && ready.next() == Some(true) {
            let _ = rustix::io::read(wake_fd().expect("checked"), &mut [0u8; 8]);
        }
        if let Some(pipe) = signals
            && ready.next() == Some(true)
        {
            drain(pipe);
            tracing::info!("Terminated by a signal");
            quit(0);
        }

        if let Err(e) = river::process(&mut after_message) {
            tracing::error!("{e:#}");
            return 1;
        }
        river::fire_repeats();
        let woken = WOKEN.swap(false, Ordering::AcqRel);
        let (due, _) = due_timers();
        let timers = !due.is_empty();
        for id in due {
            events::push(Event::Timer(id));
        }
        if woken || timers || events::has_pending() {
            after_message();
            if let Err(e) = river::commit() {
                tracing::error!("{e:#}");
                return 1;
            }
        }
    }
}

/// Ends [`run`] once the current wake-up has been handled.
pub fn quit(exit_code: i32) {
    lock().quit = Some(exit_code);
    interrupt();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timers_repeat_and_quit_ends_the_loop() {
        let timers = MessageWindow::new().unwrap().timers();
        timers.set(7, 5);
        let mut ticks = 0;
        let code = run(|| {
            for event in events::drain() {
                if event == Event::Timer(7) {
                    ticks += 1;
                    if ticks == 3 {
                        timers.kill(7);
                        quit(42);
                    }
                }
            }
        });
        assert_eq!((code, ticks), (42, 3));
    }
}
