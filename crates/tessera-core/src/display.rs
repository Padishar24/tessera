//! When the monitors are read after the displays changed, and when the
//! automatic scene of a monitor setup is applied.
//!
//! Docking, closing the lid and waking up make Windows report several
//! changes in a row, some for states that last only an instant. The monitors
//! are read once Windows has been quiet for a moment. Monitors that are not
//! identified yet (only a GDI name stands in for them) are read again every
//! second for a while: Windows sometimes reports more only later, without a
//! notification. The automatic scene waits until all monitors are
//! identified.
//!
//! [`DisplayWatcher`] decides; the daemon feeds it the events and what
//! reading the monitors found, and runs the timers it asks for.

use crate::config::Displays;

/// Pause between attempts at identifying the monitors.
pub const RETRY_MS: u32 = 1_000;
/// Delay of the automatic scene after a monitor came or went: docking can
/// connect the monitors one after the other.
pub const SCENE_DELAY_MS: u32 = 2_000;

/// What reading the monitors found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MonitorsRefreshed {
    /// A monitor was connected or disconnected. A monitor that merely got
    /// a new identifier is no change.
    pub connections_changed: bool,
    /// Windows went back to a monitor that came back.
    pub windows_returned: bool,
}

/// The timers of the watcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timer {
    /// Windows has been quiet long enough: read the monitors
    /// ([`DisplayWatcher::settled`]).
    Settle,
    /// Try again to identify the monitors ([`DisplayWatcher::retry_due`]).
    Retry,
    /// Apply the automatic scene ([`DisplayWatcher::scene_due`]).
    Scene,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// (Re)start the timer with this delay in milliseconds.
    Set(Timer, u32),
    Kill(Timer),
}

/// After the monitors were read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AfterRead {
    pub commands: Vec<Command>,
    /// Some monitors could not be identified in time; their GDI names stay.
    pub gave_up: bool,
}

/// When an attempt at identifying the monitors is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryStep {
    /// Something changed: read the monitors.
    Read,
    /// Nothing changed yet: try again later.
    Wait(Command),
    /// Nothing changed in time; the GDI names stay.
    GiveUp,
}

/// When the delay of the automatic scene is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneStep {
    /// No monitor came or went since the last time.
    Nothing,
    /// Some monitors are not identified yet: ask again later.
    Wait(Command),
    /// Windows went back to their monitors instead.
    Skip,
    Apply,
}

/// See the [module documentation](self).
#[derive(Debug, Default)]
pub struct DisplayWatcher {
    timing: Displays,
    /// Windows reported a change: the monitors are read once it is over.
    changing: bool,
    /// Attempts so far at identifying the monitors.
    retries: u32,
    scene: SceneTrigger,
}

/// When the automatic scene of a monitor setup is applied: once after a
/// monitor was connected or disconnected, as soon as all monitors are
/// identified. Not if windows went back to a monitor that came back: they
/// are where they were on it, and the scene would only move them again.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct SceneTrigger {
    pending: bool,
    windows_returned: bool,
}

impl DisplayWatcher {
    pub fn new(timing: Displays) -> Self {
        Self {
            timing,
            ..Self::default()
        }
    }

    /// After the configuration was reloaded.
    pub fn set_timing(&mut self, timing: Displays) {
        self.timing = timing;
    }

    /// Windows reports a change of the displays, or that the computer is
    /// awake again.
    pub fn changed(&mut self) -> Command {
        self.changing = true;
        Command::Set(Timer::Settle, self.timing.settle_ms)
    }

    /// Windows has been quiet long enough: the monitors are read now.
    pub fn settled(&mut self) -> Command {
        self.changing = false;
        self.retries = 0;
        Command::Kill(Timer::Settle)
    }

    /// May the monitors be read? Not while a change is going on; they are
    /// read once it is over.
    pub fn may_read(&self) -> bool {
        !self.changing
    }

    /// The monitors were read; `identified`: all of them are.
    pub fn read(&mut self, refreshed: MonitorsRefreshed, identified: bool) -> AfterRead {
        let mut after = AfterRead::default();
        self.scene.pending |= refreshed.connections_changed;
        if self.scene.pending {
            self.scene.windows_returned |= refreshed.windows_returned;
        }
        if refreshed.connections_changed {
            after
                .commands
                .push(Command::Set(Timer::Scene, SCENE_DELAY_MS));
        }
        if identified {
            after.commands.push(Command::Kill(Timer::Retry));
        } else if self.retries < self.max_retries() {
            after.commands.push(Command::Set(Timer::Retry, RETRY_MS));
        } else {
            after.commands.push(Command::Kill(Timer::Retry));
            after.gave_up = true;
        }
        after
    }

    /// Another attempt at identifying the monitors; `unchanged`: they look
    /// as they did when last read.
    pub fn retry_due(&mut self, unchanged: bool) -> RetryStep {
        self.retries += 1;
        if !unchanged {
            RetryStep::Read
        } else if self.retries < self.max_retries() {
            RetryStep::Wait(Command::Set(Timer::Retry, RETRY_MS))
        } else {
            RetryStep::GiveUp
        }
    }

    /// The delay of the automatic scene is over; `identified`: all
    /// monitors are.
    pub fn scene_due(&mut self, identified: bool) -> SceneStep {
        if !self.scene.pending {
            return SceneStep::Nothing;
        }
        let identifying = !identified && self.retries < self.max_retries();
        if self.changing || identifying {
            return SceneStep::Wait(Command::Set(Timer::Scene, RETRY_MS));
        }
        let returned = self.scene.windows_returned;
        self.scene = SceneTrigger::default();
        if returned {
            SceneStep::Skip
        } else {
            SceneStep::Apply
        }
    }

    fn max_retries(&self) -> u32 {
        (self.timing.identify_seconds * 1_000).div_ceil(RETRY_MS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONNECTED: MonitorsRefreshed = MonitorsRefreshed {
        connections_changed: true,
        windows_returned: false,
    };
    const RETURNED: MonitorsRefreshed = MonitorsRefreshed {
        connections_changed: true,
        windows_returned: true,
    };
    const RENAMED: MonitorsRefreshed = MonitorsRefreshed {
        connections_changed: false,
        windows_returned: false,
    };

    fn watcher() -> DisplayWatcher {
        DisplayWatcher::new(Displays::default())
    }

    #[test]
    fn a_new_monitor_setup_gets_its_scene_once_identified() {
        let mut displays = watcher();
        assert!(
            displays
                .read(CONNECTED, false)
                .commands
                .contains(&Command::Set(Timer::Scene, SCENE_DELAY_MS))
        );
        assert!(matches!(displays.scene_due(false), SceneStep::Wait(_)));
        // The identifiers arrive: the same monitors, new identifiers.
        let after = displays.read(RENAMED, true);
        assert_eq!(after.commands, [Command::Kill(Timer::Retry)]);
        assert_eq!(displays.scene_due(true), SceneStep::Apply);
        assert_eq!(displays.scene_due(true), SceneStep::Nothing);
    }

    #[test]
    fn a_new_identifier_alone_applies_no_scene() {
        let mut displays = watcher();
        let after = displays.read(RENAMED, true);
        assert!(
            !after
                .commands
                .iter()
                .any(|c| matches!(c, Command::Set(Timer::Scene, _)))
        );
        assert_eq!(displays.scene_due(true), SceneStep::Nothing);
    }

    #[test]
    fn windows_that_went_back_are_not_moved_by_the_scene() {
        let mut displays = watcher();
        // Docking: the monitors arrive one after the other, the windows of
        // one of them return.
        displays.read(RETURNED, true);
        displays.read(CONNECTED, true);
        assert_eq!(displays.scene_due(true), SceneStep::Skip);
        // The next change of the setup is judged on its own.
        displays.read(CONNECTED, true);
        assert_eq!(displays.scene_due(true), SceneStep::Apply);
    }

    #[test]
    fn monitors_are_read_once_windows_is_quiet() {
        let mut displays = watcher();
        assert!(displays.may_read());
        // Every change restarts the quiet time.
        for _ in 0..3 {
            assert_eq!(displays.changed(), Command::Set(Timer::Settle, 500));
            assert!(!displays.may_read());
        }
        // A scene that is due meanwhile waits too.
        displays.read(CONNECTED, true);
        displays.changed();
        assert!(matches!(displays.scene_due(true), SceneStep::Wait(_)));
        assert_eq!(displays.settled(), Command::Kill(Timer::Settle));
        assert!(displays.may_read());
        assert_eq!(displays.scene_due(true), SceneStep::Apply);
    }

    #[test]
    fn monitors_that_stay_unidentified_are_given_up_on() {
        let mut displays = DisplayWatcher::new(Displays {
            settle_ms: 500,
            identify_seconds: 3,
        });
        displays.read(CONNECTED, false);
        // Nothing changes for three attempts.
        assert!(matches!(displays.retry_due(true), RetryStep::Wait(_)));
        assert!(matches!(displays.retry_due(true), RetryStep::Wait(_)));
        assert_eq!(displays.retry_due(true), RetryStep::GiveUp);
        // The scene no longer waits for them.
        assert_eq!(displays.scene_due(false), SceneStep::Apply);
        // Read again while still unidentified: no more attempts.
        let after = displays.read(RENAMED, false);
        assert!(after.gave_up);
        assert_eq!(after.commands, [Command::Kill(Timer::Retry)]);
        // A new change of the displays starts the attempts again.
        displays.changed();
        displays.settled();
        let after = displays.read(RENAMED, false);
        assert!(!after.gave_up);
        assert_eq!(after.commands, [Command::Set(Timer::Retry, RETRY_MS)]);
    }

    #[test]
    fn a_change_found_while_identifying_is_read() {
        let mut displays = watcher();
        displays.read(CONNECTED, false);
        assert_eq!(displays.retry_due(false), RetryStep::Read);
    }
}
