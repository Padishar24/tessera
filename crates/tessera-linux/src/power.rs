//! Lock, sign out, sleep, hibernate, restart, shut down (the power menu of
//! the task bar).
//!
//! - **Lock** starts a screen locker for river's `ext-session-lock`
//!   (swaylock, waylock or gtklock, the first one installed), told to fork
//!   once the screen is locked. Not `loginctl lock-session`: that only sends
//!   logind's `Lock` signal to the session, which locks nothing unless a
//!   program such as swayidle listens for it and starts a locker, and a
//!   plain river session has none. Without a locker the entry is not
//!   offered.
//! - **Sign out** ends Tessera cleanly (state saved, like "Exit" in the
//!   tray), and `~/.config/river/init` ends river, and with it the session,
//!   once Tessera quits with status 0 (see `packaging/linux/river-init`).
//!   Not `loginctl terminate-session`: that would kill the processes of the
//!   whole login session, and when river runs nested for development, the
//!   session is the desktop it runs in (COSMIC).
//! - **Sleep, hibernate, restart, shut down** go to logind over D-Bus
//!   (`org.freedesktop.login1.Manager.Suspend` etc., `interactive` true so
//!   that polkit may ask, if a polkit agent runs). They are offered as logind
//!   answers `CanSuspend`, `CanHibernate`, `CanReboot` and `CanPowerOff`
//!   (`yes`, or `challenge`: allowed after authentication). Before sleeping
//!   or hibernating the screen is locked, if a locker is installed: nothing
//!   else in a river session would lock it on waking.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::Context;

use crate::dbus::{self, Bus};
use crate::window::Surface;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Lock,
    SignOut,
    Sleep,
    Hibernate,
    Restart,
    ShutDown,
}

impl PowerAction {
    /// In the order of the menu.
    pub const ALL: [Self; 6] = [
        Self::Lock,
        Self::SignOut,
        Self::Sleep,
        Self::Hibernate,
        Self::Restart,
        Self::ShutDown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Lock => "Lock",
            Self::SignOut => "Sign out",
            Self::Sleep => "Sleep",
            Self::Hibernate => "Hibernate",
            Self::Restart => "Restart",
            Self::ShutDown => "Shut down",
        }
    }

    /// The action at `index` in [`PowerAction::ALL`].
    pub fn at(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    /// Index in [`PowerAction::ALL`].
    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|a| *a == self)
            .expect("every action is listed")
    }

    /// A separator goes before this action in the menu.
    pub fn starts_group(self) -> bool {
        matches!(self, Self::Sleep | Self::Restart)
    }
}

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";

/// How long logind's answers are trusted: the menu asks for each entry
/// whenever it opens.
const CAPABILITIES_FOR: Duration = Duration::from_secs(30);
/// How long a locker may take to lock the screen before sleeping.
const LOCK_TIMEOUT: Duration = Duration::from_secs(3);

/// A screen locker and how it is told to fork once the screen is locked
/// (so that waiting for it tells when sleeping is safe).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Locker {
    program: PathBuf,
    args: &'static [&'static str],
}

/// The lockers known to work with river (`ext-session-lock-v1`), in the
/// order they are looked for.
const LOCKERS: [(&str, &[&str]); 3] = [
    ("swaylock", &["-f"]),
    ("waylock", &["-fork-on-lock"]),
    ("gtklock", &["-d"]),
];

/// The first locker of [`LOCKERS`] that `find` finds.
fn find_locker(find: impl Fn(&str) -> Option<PathBuf>) -> Option<Locker> {
    LOCKERS
        .iter()
        .find_map(|(name, args)| find(name).map(|program| Locker { program, args }))
}

fn locker() -> Option<Locker> {
    find_locker(crate::apps::find_program)
}

/// What logind allows, by its answers to `Can…`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Capabilities {
    suspend: bool,
    hibernate: bool,
    reboot: bool,
    power_off: bool,
}

/// Whether a `Can…` answer of logind means the action can be offered:
/// `yes`, or `challenge` (allowed after authentication); not `no` or `na`.
fn offered(answer: &str) -> bool {
    matches!(answer, "yes" | "challenge")
}

/// logind's answers, asked at most every [`CAPABILITIES_FOR`]. Without
/// logind nothing is offered.
fn capabilities() -> Capabilities {
    static CACHE: Mutex<Option<(Instant, Capabilities)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, caps)) = *cache
        && at.elapsed() < CAPABILITIES_FOR
    {
        return caps;
    }
    let caps = ask_logind().unwrap_or_else(|e| {
        tracing::warn!("logind not reachable, no sleep or shutdown in the power menu: {e}");
        Capabilities::default()
    });
    *cache = Some((Instant::now(), caps));
    caps
}

fn ask_logind() -> zbus::Result<Capabilities> {
    let conn = dbus::connect(Bus::System)?;
    let can = |method: &str| -> zbus::Result<bool> {
        let answer: String = conn
            .call_method(Some(LOGIND), LOGIND_PATH, Some(LOGIND_MANAGER), method, &())?
            .body()
            .deserialize()?;
        Ok(offered(&answer))
    };
    Ok(Capabilities {
        suspend: can("CanSuspend")?,
        hibernate: can("CanHibernate")?,
        reboot: can("CanReboot")?,
        power_off: can("CanPowerOff")?,
    })
}

/// Whether the action can be offered on this computer.
pub fn available(action: PowerAction) -> bool {
    match action {
        PowerAction::Lock => locker().is_some(),
        PowerAction::SignOut => true,
        PowerAction::Sleep => capabilities().suspend,
        PowerAction::Hibernate => capabilities().hibernate,
        PowerAction::Restart => capabilities().reboot,
        PowerAction::ShutDown => capabilities().power_off,
    }
}

/// One step of carrying out an action.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    /// Starts the locker; `wait`: until the screen is locked.
    Lock { locker: Locker, wait: bool },
    /// Ends Tessera, and with it the river session.
    Quit,
    /// Calls this method of logind's manager, interactively.
    Logind(&'static str),
}

/// The steps for `action`, given the locker installed.
fn plan(action: PowerAction, locker: Option<Locker>) -> anyhow::Result<Vec<Step>> {
    let lock_first = |method| {
        let mut steps: Vec<Step> = locker
            .clone()
            .map(|locker| Step::Lock { locker, wait: true })
            .into_iter()
            .collect();
        steps.push(Step::Logind(method));
        steps
    };
    Ok(match action {
        PowerAction::Lock => vec![Step::Lock {
            locker: locker.context("no screen locker installed (swaylock, waylock or gtklock)")?,
            wait: false,
        }],
        PowerAction::SignOut => vec![Step::Quit],
        PowerAction::Sleep => lock_first("Suspend"),
        PowerAction::Hibernate => lock_first("Hibernate"),
        PowerAction::Restart => vec![Step::Logind("Reboot")],
        PowerAction::ShutDown => vec![Step::Logind("PowerOff")],
    })
}

/// Carries the action out. Runs on the main thread, after the menu closed.
pub fn perform(action: PowerAction, _owner: Surface) -> anyhow::Result<()> {
    tracing::info!(?action, "Power action from the task bar");
    for step in plan(action, locker())? {
        match step {
            Step::Lock { locker, wait } => lock(&locker, wait)
                .with_context(|| format!("Locking with {} failed", locker.program.display()))?,
            Step::Quit => crate::msgloop::quit(0),
            Step::Logind(method) => {
                logind(method).with_context(|| format!("{} failed", action.label()))?
            }
        }
    }
    Ok(())
}

/// Locks the screen (Super+L): the first locker installed, as the power
/// menu's "Lock" does.
pub fn lock_screen() -> anyhow::Result<()> {
    let locker = locker().context("no screen locker installed (swaylock, waylock or gtklock)")?;
    lock(&locker, false)
        .with_context(|| format!("Locking with {} failed", locker.program.display()))
}

/// Starts the locker. With `wait`, returns once it forked (the screen is
/// locked), at most after [`LOCK_TIMEOUT`]; otherwise at once. Its exit is
/// collected on a thread of its own either way.
fn lock(locker: &Locker, wait: bool) -> anyhow::Result<()> {
    let mut child = Command::new(&locker.program)
        .args(locker.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()?;
    if wait {
        let start = Instant::now();
        while start.elapsed() < LOCK_TIMEOUT {
            if let Some(status) = child.try_wait()? {
                anyhow::ensure!(status.success(), "the locker ended with {status}");
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        tracing::warn!("The locker did not report the screen locked in time");
    }
    reap(child);
    Ok(())
}

/// Waits for `child` on another thread, so it does not stay a zombie.
fn reap(mut child: Child) {
    let spawned = std::thread::Builder::new()
        .name("locker".into())
        .spawn(move || match child.wait() {
            Ok(status) if !status.success() => tracing::warn!("The locker ended with {status}"),
            Ok(_) => {}
            Err(e) => tracing::warn!("The locker: {e}"),
        });
    if let Err(e) = spawned {
        tracing::debug!("Locker not watched: {e}");
    }
}

/// Calls `method` of logind's manager with `interactive` true.
fn logind(method: &str) -> zbus::Result<()> {
    let conn = dbus::connect(Bus::System)?;
    conn.call_method(
        Some(LOGIND),
        LOGIND_PATH,
        Some(LOGIND_MANAGER),
        method,
        &(true,),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_map_to_actions() {
        for (i, action) in PowerAction::ALL.iter().enumerate() {
            assert_eq!(PowerAction::at(i), Some(*action));
            assert_eq!(action.index(), i);
        }
        assert_eq!(PowerAction::at(PowerAction::ALL.len()), None);
        assert_eq!(PowerAction::ShutDown.label(), "Shut down");
    }

    #[test]
    fn logind_answers() {
        assert!(offered("yes"));
        assert!(offered("challenge"));
        assert!(!offered("no"));
        assert!(!offered("na"));
        assert!(!offered(""));
    }

    #[test]
    fn lockers_in_their_order() {
        let installed = |names: &'static [&'static str]| {
            move |name: &str| {
                names
                    .contains(&name)
                    .then(|| PathBuf::from("/usr/bin").join(name))
            }
        };
        assert_eq!(
            find_locker(installed(&["gtklock", "swaylock"])),
            Some(Locker {
                program: "/usr/bin/swaylock".into(),
                args: &["-f"],
            })
        );
        assert_eq!(
            find_locker(installed(&["waylock"])).map(|l| l.args),
            Some(&["-fork-on-lock"][..])
        );
        assert_eq!(find_locker(installed(&[])), None);
    }

    fn swaylock() -> Locker {
        Locker {
            program: "/usr/bin/swaylock".into(),
            args: &["-f"],
        }
    }

    #[test]
    fn plans() {
        let locked = |wait| Step::Lock {
            locker: swaylock(),
            wait,
        };
        let plan_of = |action, locker| plan(action, locker).unwrap();
        assert_eq!(
            plan_of(PowerAction::Lock, Some(swaylock())),
            [locked(false)]
        );
        assert!(plan(PowerAction::Lock, None).is_err());
        assert_eq!(plan_of(PowerAction::SignOut, None), [Step::Quit]);
        assert_eq!(
            plan_of(PowerAction::Sleep, Some(swaylock())),
            [locked(true), Step::Logind("Suspend")]
        );
        assert_eq!(plan_of(PowerAction::Sleep, None), [Step::Logind("Suspend")]);
        assert_eq!(
            plan_of(PowerAction::Hibernate, Some(swaylock())),
            [locked(true), Step::Logind("Hibernate")]
        );
        assert_eq!(
            plan_of(PowerAction::Restart, Some(swaylock())),
            [Step::Logind("Reboot")]
        );
        assert_eq!(
            plan_of(PowerAction::ShutDown, None),
            [Step::Logind("PowerOff")]
        );
    }

    /// A locker that forks: waited for, its failure reported.
    #[test]
    fn locking_waits_for_the_locker() {
        let ok = Locker {
            program: "true".into(),
            args: &[],
        };
        assert!(lock(&ok, true).is_ok());
        let failing = Locker {
            program: "false".into(),
            args: &[],
        };
        assert!(lock(&failing, true).is_err());
        assert!(lock(&failing, false).is_ok());
    }

    /// Asks this computer's logind (read-only) and prints what is offered.
    #[test]
    #[ignore = "prints what this computer offers"]
    fn print_availability() {
        println!("locker: {:?}", locker());
        println!("logind: {:?}", ask_logind());
        for action in PowerAction::ALL {
            println!("{}: {}", action.label(), available(action));
        }
    }
}
