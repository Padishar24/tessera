//! The main thread's loop: sleeps until another thread wakes it
//! ([`Waker`]) or a timer ([`Timers`]) is due, then hands over to the daemon.
//!
//! Timers repeat like Win32's `SetTimer` until they are killed or set again.
//!
//! TODO(river): also wait on the Wayland connection (calloop), so that river's
//! manage and render sequences are handled here.

use std::collections::HashMap;
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::events::{self, Event};

#[derive(Default)]
struct State {
    /// Something happened that the daemon should look at.
    woken: bool,
    /// Exit code, once [`quit`] was called.
    quit: Option<i32>,
    /// Timer id → (next time it is due, interval).
    timers: HashMap<usize, (Instant, Duration)>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

fn shared() -> &'static Shared {
    static SHARED: OnceLock<Shared> = OnceLock::new();
    SHARED.get_or_init(|| Shared {
        state: Mutex::new(State::default()),
        wake: Condvar::new(),
    })
}

fn lock() -> MutexGuard<'static, State> {
    shared()
        .state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// The receiver of system notifications (on Windows a message-only window).
pub struct MessageWindow(());

impl MessageWindow {
    pub fn new() -> anyhow::Result<Self> {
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
        shared().wake.notify_one();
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
        lock().woken = true;
        shared().wake.notify_one();
    }
}

/// Waits until woken or a timer is due and returns the timers that are due.
/// The exit code as the error once [`quit`] was called.
fn wait() -> Result<Vec<usize>, i32> {
    let mut state = lock();
    loop {
        if let Some(code) = state.quit {
            return Err(code);
        }
        let now = Instant::now();
        let mut due: Vec<usize> = Vec::new();
        for (id, (at, interval)) in &mut state.timers {
            if *at <= now {
                due.push(*id);
                // Like WM_TIMER: elapsed periods are not made up for.
                *at = now + *interval;
            }
        }
        if state.woken || !due.is_empty() {
            state.woken = false;
            due.sort_unstable();
            return Ok(due);
        }
        let next = state.timers.values().map(|(at, _)| *at).min();
        state = match next {
            Some(at) => {
                let timeout = at.saturating_duration_since(now);
                shared()
                    .wake
                    .wait_timeout(state, timeout)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => shared()
                .wake
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner),
        };
    }
}

/// Runs until [`quit`] is called. `after_message` runs after every wake-up
/// (another thread's [`Waker::wake`], due timers).
pub fn run(mut after_message: impl FnMut()) -> i32 {
    loop {
        match wait() {
            Ok(due) => {
                for id in due {
                    events::push(Event::Timer(id));
                }
                after_message();
            }
            Err(code) => {
                lock().quit = None;
                return code;
            }
        }
    }
}

/// Ends [`run`] once the current wake-up has been handled.
pub fn quit(exit_code: i32) {
    lock().quit = Some(exit_code);
    shared().wake.notify_one();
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
