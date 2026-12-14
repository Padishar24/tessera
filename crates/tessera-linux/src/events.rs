//! Events for the main thread: queued here by the platform layer and taken by
//! the daemon after every wake-up of the message loop (see [`drain`]).
//!
//! Under river, window and monitor events come from the shadow model of the
//! river connection (see `river::model`): river's own changes are handed over
//! at the start of the manage sequence river sends them with, so the daemon
//! reacts within that sequence; consequences of the daemon's own calls (it
//! focused a window: `Foreground`) and size changes that river reports in
//! render sequences are queued at once.

use std::cell::RefCell;
use std::collections::VecDeque;

use crate::launcher::LauncherInput;
use crate::msgloop::Waker;
use crate::window::Window;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowEvent {
    Shown,
    Hidden,
    Destroyed,
    Foreground,
    MoveSizeStart,
    MoveSizeEnd,
    MinimizeStart,
    MinimizeEnd,
    TitleChanged,
    /// Position, size or maximized state has changed.
    LocationChanged,
    Cloaked,
    Uncloaked,
}

/// What tells that the computer is awake again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    Resumed,
    DisplayOn,
    LidOpened,
}

/// The same events as on Windows (see `tessera-win`), so that the daemon
/// handles them alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Window(WindowEvent, Window),
    DisplayChanged,
    WorkAreaChanged,
    Timer(usize),
    Awake(Wake),
    TabClicked {
        bar: usize,
        x: i32,
        middle: bool,
    },
    Attention(Window),
    TaskBarClicked {
        bar: usize,
        x: i32,
        button: MouseButton,
    },
    TaskBarDragged {
        bar: usize,
        from: i32,
        x: i32,
        y: i32,
        dropped: bool,
    },
    TaskBarDragCanceled,
    TaskBarWheel {
        bar: usize,
        x: i32,
        steps: i32,
    },
    TaskBarHover {
        bar: usize,
        x: Option<i32>,
    },
    TaskBarsDisplaced {
        restarted: bool,
    },
    Launcher(LauncherInput),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

thread_local! {
    static QUEUE: RefCell<VecDeque<Event>> = const { RefCell::new(VecDeque::new()) };
}

/// Puts an event into the current thread's queue; the message loop hands it
/// to the daemon after its next wake-up.
pub(crate) fn push(event: Event) {
    QUEUE.with_borrow_mut(|q| q.push_back(event));
}

/// Takes all events accumulated so far.
pub fn drain() -> Vec<Event> {
    QUEUE.with_borrow_mut(|q| q.drain(..).collect())
}

/// Are events waiting for the daemon? The message loop then runs it again.
pub(crate) fn has_pending() -> bool {
    QUEUE.with_borrow(|q| !q.is_empty())
}

/// On Windows the WinEvent hooks; river reports window changes over the
/// Wayland connection instead (opened by `MessageWindow::new`), so there is
/// nothing to install.
pub struct EventHooks(());

impl EventHooks {
    pub fn install(_waker: Waker) -> anyhow::Result<Self> {
        Ok(Self(()))
    }
}
