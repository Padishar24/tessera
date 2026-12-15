//! Commands triggered via shortcut, IPC or tray.
//!
//! Text form (config and IPC): `"<name> [argument]"`, e.g. `"focus left"`,
//! `"move-to-zone 3"`, `"toggle-float"`.

use std::collections::HashSet;
use std::fmt;
use std::str::FromStr;
use std::sync::{Mutex, PoisonError};

use thiserror::Error;

use crate::tree::ZoneMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cycle {
    Next,
    Prev,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Resize {
    Grow,
    Shrink,
}

/// Louder or quieter, brighter or darker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Level {
    Up,
    Down,
}

/// What a media key asks of the player that plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaKey {
    PlayPause,
    Next,
    Prev,
    Stop,
}

/// What a screenshot shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shot {
    /// Every monitor.
    Screen,
    /// An area picked with the mouse.
    Region,
    /// The focused window.
    Window,
}

/// One more or one fewer (of the main windows of a zone).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Count {
    More,
    Fewer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Focus(Direction),
    Move(Direction),
    Swap(Direction),
    /// Zone 1-based, as shown to the user.
    MoveToZone(u8),
    ToggleFloat,
    ToggleStack,
    CycleStack(Cycle),
    ToggleOrientation,
    /// The zone of the focused window in that mode.
    SetZoneMode(ZoneMode),
    /// The focused window swaps with the main window of its zone (`master`,
    /// `centered`); the main window with the next one.
    Promote,
    /// One window more or fewer in the main column (`master`).
    MasterCount(Count),
    Resize(Resize),
    ToggleMonocle,
    CycleLayout(Cycle),
    TogglePause,
    /// Workspace, by its number: shown on its monitor, or brought to the
    /// one in use from another desktop; created if it does not exist.
    ShowWorkspace(u8),
    /// Workspace, by its number, shown on the monitor in use, wherever it
    /// is now; created there if it does not exist.
    PullWorkspace(u8),
    /// The focused window into a workspace, by its number.
    MoveToWorkspace(u8),
    /// The workspace in use to the monitor in that direction.
    MoveWorkspace(Direction),
    /// Virtual desktop, 1-based.
    SwitchDesktop(u8),
    MoveToDesktop(u8),
    /// Label every visible window with letters; typing them jumps there.
    Hint,
    /// Focus the window that had the focus before; again goes back.
    FocusLast,
    /// Search the apps of the Start menu and the open windows: start an
    /// app, or switch to it or to a window.
    Launch,
    /// The windows in the order they were used, the one used before
    /// selected (`prev`: the one used longest ago); pressed again while the
    /// modifiers are held, the next one; letting go of them switches there.
    /// Alt+Tab on Linux.
    SwitchWindow(Cycle),
    /// Asks the focused window to close, like its close button.
    Close,
    /// Show or hide a scratchpad, 1-based position in `[[scratchpads]]`.
    ToggleScratchpad(u8),
    /// Hide the private windows (`[[privacy.windows]]`) or show them again.
    TogglePrivacy,
    /// The volume of the default playback device, a step up or down.
    Volume(Level),
    /// Mutes the sound, or turns it on again.
    Mute,
    /// Mutes the microphone (the default recording device), or turns it
    /// on again.
    MicMute,
    /// Play or pause, next, previous, stop: to the player that plays.
    Media(MediaKey),
    /// The brightness of the built-in screen, a step up or down.
    Brightness(Level),
    /// A picture of the screen, of an area or of the focused window.
    Screenshot(Shot),
    /// Locks the screen.
    Lock,
    /// The power menu of the task bar: lock, sign out, sleep, restart, …
    PowerMenu,
    /// The program that shows what runs (the Task Manager on Windows).
    TaskManager,
    OpenEditor,
    /// The window listing all shortcuts.
    OpenShortcuts,
    /// The window with the general settings.
    OpenSettings,
    /// New tab in the topmost File Explorer window, otherwise a new window.
    OpenExplorer,
    /// Run a command line, as the Run dialog would (`exec <command line>`).
    /// The text is kept as written; see [`intern`].
    Exec(&'static str),
    /// Switch to a key mode of `[key_modes]` (lowercase name; see
    /// [`intern`]): only its keys count then, until Escape or
    /// `key-mode default` leaves it.
    KeyMode(&'static str),
    ReloadConfig,
    Quit,
}

/// The command line `text` as a `&'static str`, so that [`Action`] stays
/// `Copy`: each distinct text is kept once for the life of the process, so
/// reloading the configuration does not add copies.
pub fn intern(text: &str) -> &'static str {
    static TEXTS: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut texts = TEXTS.lock().unwrap_or_else(PoisonError::into_inner);
    let texts = texts.get_or_insert_with(HashSet::new);
    if let Some(known) = texts.get(text) {
        return known;
    }
    let leaked: &'static str = Box::leak(text.to_owned().into_boxed_str());
    texts.insert(leaked);
    leaked
}

/// The key mode `key-mode default` goes back to: the shortcuts of
/// `[keybindings]`.
pub const DEFAULT_KEY_MODE: &str = "default";

/// Topic an action is listed under in the shortcuts window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Group {
    FocusAndMove,
    Zones,
    StacksAndLayout,
    Workspaces,
    Desktops,
    Scratchpads,
    System,
    Commands,
    Tessera,
}

impl Group {
    pub const ALL: [Group; 9] = [
        Group::FocusAndMove,
        Group::Zones,
        Group::StacksAndLayout,
        Group::Workspaces,
        Group::Desktops,
        Group::Scratchpads,
        Group::System,
        Group::Commands,
        Group::Tessera,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Group::FocusAndMove => "Focus and move",
            Group::Zones => "Zones",
            Group::StacksAndLayout => "Stacks and layout",
            Group::Workspaces => "Workspaces",
            Group::Desktops => "Virtual desktops",
            Group::Scratchpads => "Scratchpads",
            Group::System => "Sound, screen and system",
            Group::Commands => "Commands",
            Group::Tessera => "Tessera",
        }
    }
}

/// Zones and desktops listed in the shortcuts window even without a binding.
pub const CATALOG_NUMBERS: u8 = 9;

impl Action {
    pub fn group(self) -> Group {
        match self {
            Action::Focus(_)
            | Action::Move(_)
            | Action::Swap(_)
            | Action::Hint
            | Action::FocusLast
            | Action::Launch
            | Action::SwitchWindow(_)
            | Action::Close => Group::FocusAndMove,
            Action::MoveToZone(_) | Action::ToggleFloat | Action::TogglePause => Group::Zones,
            Action::ToggleStack
            | Action::CycleStack(_)
            | Action::ToggleOrientation
            | Action::SetZoneMode(_)
            | Action::Promote
            | Action::MasterCount(_)
            | Action::Resize(_)
            | Action::ToggleMonocle
            | Action::CycleLayout(_) => Group::StacksAndLayout,
            Action::ShowWorkspace(_)
            | Action::PullWorkspace(_)
            | Action::MoveToWorkspace(_)
            | Action::MoveWorkspace(_) => Group::Workspaces,
            Action::SwitchDesktop(_) | Action::MoveToDesktop(_) => Group::Desktops,
            Action::ToggleScratchpad(_) | Action::TogglePrivacy => Group::Scratchpads,
            Action::Volume(_)
            | Action::Mute
            | Action::MicMute
            | Action::Media(_)
            | Action::Brightness(_)
            | Action::Screenshot(_)
            | Action::Lock
            | Action::PowerMenu
            | Action::TaskManager => Group::System,
            Action::Exec(_) | Action::KeyMode(_) => Group::Commands,
            Action::OpenEditor
            | Action::OpenShortcuts
            | Action::OpenSettings
            | Action::OpenExplorer
            | Action::ReloadConfig
            | Action::Quit => Group::Tessera,
        }
    }

    /// What the action does, for people, e.g. `Move to zone 3`.
    pub fn label(self) -> String {
        match self {
            Action::Focus(d) => format!("Focus {d}"),
            Action::Move(d) => format!("Move {d}"),
            Action::Swap(d) => format!("Swap {d}"),
            Action::MoveToZone(n) => format!("Move to zone {n}"),
            Action::ToggleFloat => "Float or tile the window".into(),
            Action::ToggleStack => "Stack or unstack the zone".into(),
            Action::CycleStack(Cycle::Next) => "Next window in the stack".into(),
            Action::CycleStack(Cycle::Prev) => "Previous window in the stack".into(),
            Action::ToggleOrientation => "Switch split orientation".into(),
            Action::SetZoneMode(mode) => format!("Zone mode {}", mode.name()),
            Action::Promote => "Swap with the main window".into(),
            Action::MasterCount(Count::More) => "One more main window".into(),
            Action::MasterCount(Count::Fewer) => "One main window fewer".into(),
            Action::Resize(Resize::Grow) => "Grow the window".into(),
            Action::Resize(Resize::Shrink) => "Shrink the window".into(),
            Action::ToggleMonocle => "Monocle (one window fills the monitor)".into(),
            Action::CycleLayout(Cycle::Next) => "Next layout".into(),
            Action::CycleLayout(Cycle::Prev) => "Previous layout".into(),
            Action::TogglePause => "Pause tiling on this monitor".into(),
            Action::ShowWorkspace(n) => format!("Show workspace {n}"),
            Action::PullWorkspace(n) => format!("Pull workspace {n} to this monitor"),
            Action::MoveToWorkspace(n) => format!("Move window to workspace {n}"),
            Action::MoveWorkspace(d) => {
                let side = match d {
                    Direction::Left => "on the left",
                    Direction::Right => "on the right",
                    Direction::Up => "above",
                    Direction::Down => "below",
                };
                format!("Move the workspace to the monitor {side}")
            }
            Action::SwitchDesktop(n) => format!("Switch to desktop {n}"),
            Action::MoveToDesktop(n) => format!("Move window to desktop {n}"),
            Action::Hint => "Window hints (letters on every window)".into(),
            Action::FocusLast => "Focus the window used before (back and forth)".into(),
            Action::Launch => "App launcher (start an app or switch to a window)".into(),
            Action::SwitchWindow(Cycle::Next) => {
                "Switch windows (hold the modifiers, let go to switch)".into()
            }
            Action::SwitchWindow(Cycle::Prev) => "Switch windows, the other way round".into(),
            Action::Close => "Close the window".into(),
            Action::ToggleScratchpad(n) => format!("Scratchpad {n}"),
            Action::TogglePrivacy => "Hide or show the private windows".into(),
            Action::Volume(Level::Up) => "Volume up".into(),
            Action::Volume(Level::Down) => "Volume down".into(),
            Action::Mute => "Mute or unmute the sound".into(),
            Action::MicMute => "Mute or unmute the microphone".into(),
            Action::Media(MediaKey::PlayPause) => "Play or pause".into(),
            Action::Media(MediaKey::Next) => "Next track".into(),
            Action::Media(MediaKey::Prev) => "Previous track".into(),
            Action::Media(MediaKey::Stop) => "Stop playing".into(),
            Action::Brightness(Level::Up) => "Screen brighter".into(),
            Action::Brightness(Level::Down) => "Screen darker".into(),
            Action::Screenshot(Shot::Screen) => "Screenshot of the screen".into(),
            Action::Screenshot(Shot::Region) => "Screenshot of an area".into(),
            Action::Screenshot(Shot::Window) => "Screenshot of the window".into(),
            Action::Lock => "Lock the screen".into(),
            Action::PowerMenu => "Power menu (lock, sign out, restart, shut down)".into(),
            Action::TaskManager => "Open the task manager".into(),
            Action::OpenEditor => "Open the zone editor".into(),
            Action::OpenShortcuts => "Open the keyboard shortcuts".into(),
            Action::OpenSettings => "Open the settings".into(),
            Action::OpenExplorer if cfg!(windows) => "Open File Explorer".into(),
            Action::OpenExplorer => "Open the file manager".into(),
            Action::Exec(line) => format!("Run {line}"),
            Action::KeyMode(DEFAULT_KEY_MODE) => "Leave the key mode".into(),
            Action::KeyMode(name) => format!("Key mode {name}"),
            Action::ReloadConfig => "Reload the configuration".into(),
            Action::Quit => "Exit Tessera".into(),
        }
    }

    /// Every action that can be bound: those with a number for zones,
    /// workspaces and desktops 1 to [`CATALOG_NUMBERS`], scratchpads 1 to
    /// `scratchpads`.
    /// In the order of the shortcuts window.
    pub fn catalog(scratchpads: u8) -> Vec<Action> {
        use Direction::*;
        let directions = [Left, Down, Up, Right];
        let numbers = 1..=CATALOG_NUMBERS;
        let mut all = Vec::new();
        all.extend(directions.map(Action::Focus));
        all.extend(directions.map(Action::Move));
        all.extend(directions.map(Action::Swap));
        all.push(Action::Hint);
        all.push(Action::FocusLast);
        all.push(Action::Launch);
        all.extend([
            Action::SwitchWindow(Cycle::Next),
            Action::SwitchWindow(Cycle::Prev),
            Action::Close,
        ]);
        all.extend(numbers.clone().map(Action::MoveToZone));
        all.extend([Action::ToggleFloat, Action::TogglePause]);
        all.extend([
            Action::ToggleStack,
            Action::CycleStack(Cycle::Next),
            Action::CycleStack(Cycle::Prev),
            Action::ToggleOrientation,
        ]);
        all.extend(ZoneMode::ALL.map(Action::SetZoneMode));
        all.extend([
            Action::Promote,
            Action::MasterCount(Count::More),
            Action::MasterCount(Count::Fewer),
            Action::Resize(Resize::Grow),
            Action::Resize(Resize::Shrink),
            Action::ToggleMonocle,
            Action::CycleLayout(Cycle::Next),
            Action::CycleLayout(Cycle::Prev),
        ]);
        all.extend(numbers.clone().map(Action::ShowWorkspace));
        all.extend(numbers.clone().map(Action::PullWorkspace));
        all.extend(numbers.clone().map(Action::MoveToWorkspace));
        all.extend(directions.map(Action::MoveWorkspace));
        all.extend(numbers.clone().map(Action::SwitchDesktop));
        all.extend(numbers.map(Action::MoveToDesktop));
        all.extend((1..=scratchpads).map(Action::ToggleScratchpad));
        all.push(Action::TogglePrivacy);
        all.extend([
            Action::Volume(Level::Up),
            Action::Volume(Level::Down),
            Action::Mute,
            Action::MicMute,
            Action::Media(MediaKey::PlayPause),
            Action::Media(MediaKey::Next),
            Action::Media(MediaKey::Prev),
            Action::Media(MediaKey::Stop),
            Action::Brightness(Level::Up),
            Action::Brightness(Level::Down),
            Action::Screenshot(Shot::Screen),
            Action::Screenshot(Shot::Region),
            Action::Screenshot(Shot::Window),
            Action::Lock,
            Action::PowerMenu,
            Action::TaskManager,
        ]);
        all.extend([
            Action::OpenEditor,
            Action::OpenShortcuts,
            Action::OpenSettings,
            Action::OpenExplorer,
            Action::ReloadConfig,
            Action::Quit,
        ]);
        all
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ActionParseError {
    #[error("empty action")]
    Empty,
    #[error("unknown action `{0}`")]
    Unknown(String),
    #[error("action `{action}` expects {expected}")]
    BadArgument {
        action: String,
        expected: &'static str,
    },
}

impl FromStr for Action {
    type Err = ActionParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // `exec` keeps the rest of the line as written: case, quotes and
        // backslashes matter to the program it starts.
        let trimmed = s.trim();
        let (first, rest) = trimmed
            .split_once(char::is_whitespace)
            .unwrap_or((trimmed, ""));
        if first.eq_ignore_ascii_case("exec") {
            let line = rest.trim();
            if line.is_empty() {
                return Err(ActionParseError::BadArgument {
                    action: "exec".into(),
                    expected: "a command line",
                });
            }
            return Ok(Action::Exec(intern(line)));
        }
        let mut parts = s.split_whitespace();
        let name = parts
            .next()
            .ok_or(ActionParseError::Empty)?
            .to_ascii_lowercase();
        let arg = parts.next().map(str::to_ascii_lowercase);
        let extra = parts.next();

        let bad = |expected| ActionParseError::BadArgument {
            action: name.clone(),
            expected,
        };
        let none = |action: Action| match (&arg, extra) {
            (None, None) => Ok(action),
            _ => Err(bad("no argument")),
        };
        let one = |expected| match (&arg, extra) {
            (Some(a), None) => Ok(a.as_str()),
            _ => Err(bad(expected)),
        };
        let direction = || {
            const EXPECTED: &str = "a direction (left|right|up|down)";
            match one(EXPECTED)? {
                "left" => Ok(Direction::Left),
                "right" => Ok(Direction::Right),
                "up" => Ok(Direction::Up),
                "down" => Ok(Direction::Down),
                _ => Err(bad(EXPECTED)),
            }
        };
        let cycle = || {
            const EXPECTED: &str = "next or prev";
            match one(EXPECTED)? {
                "next" => Ok(Cycle::Next),
                "prev" | "previous" => Ok(Cycle::Prev),
                _ => Err(bad(EXPECTED)),
            }
        };
        let level = || {
            const EXPECTED: &str = "up or down";
            match one(EXPECTED)? {
                "up" => Ok(Level::Up),
                "down" => Ok(Level::Down),
                _ => Err(bad(EXPECTED)),
            }
        };
        let number = || {
            const EXPECTED: &str = "a number from 1 to 99";
            match one(EXPECTED)?.parse::<u8>() {
                Ok(n @ 1..=99) => Ok(n),
                _ => Err(bad(EXPECTED)),
            }
        };

        match name.as_str() {
            "focus" => Ok(Action::Focus(direction()?)),
            "move" => Ok(Action::Move(direction()?)),
            "swap" => Ok(Action::Swap(direction()?)),
            "move-to-zone" => Ok(Action::MoveToZone(number()?)),
            "toggle-float" => none(Action::ToggleFloat),
            "toggle-stack" => none(Action::ToggleStack),
            "cycle-stack" => Ok(Action::CycleStack(cycle()?)),
            "toggle-orientation" => none(Action::ToggleOrientation),
            "zone-mode" => {
                const EXPECTED: &str =
                    "a zone mode (auto|stack|columns|rows|master|centered|dwindle)";
                one(EXPECTED)?
                    .parse()
                    .map(Action::SetZoneMode)
                    .map_err(|_| bad(EXPECTED))
            }
            "promote" => none(Action::Promote),
            "master-count" => {
                const EXPECTED: &str = "more or fewer";
                match one(EXPECTED)? {
                    "more" | "+" => Ok(Action::MasterCount(Count::More)),
                    "fewer" | "less" | "-" => Ok(Action::MasterCount(Count::Fewer)),
                    _ => Err(bad(EXPECTED)),
                }
            }
            "resize" => {
                const EXPECTED: &str = "grow or shrink";
                match one(EXPECTED)? {
                    "grow" => Ok(Action::Resize(Resize::Grow)),
                    "shrink" => Ok(Action::Resize(Resize::Shrink)),
                    _ => Err(bad(EXPECTED)),
                }
            }
            "toggle-monocle" => none(Action::ToggleMonocle),
            "cycle-layout" => Ok(Action::CycleLayout(cycle()?)),
            "toggle-pause" => none(Action::TogglePause),
            "workspace" => Ok(Action::ShowWorkspace(number()?)),
            "pull-workspace" => Ok(Action::PullWorkspace(number()?)),
            "move-to-workspace" => Ok(Action::MoveToWorkspace(number()?)),
            "move-workspace" => Ok(Action::MoveWorkspace(direction()?)),
            "switch-desktop" => Ok(Action::SwitchDesktop(number()?)),
            "move-to-desktop" => Ok(Action::MoveToDesktop(number()?)),
            "hint" => none(Action::Hint),
            "focus-last" => none(Action::FocusLast),
            "launch" => none(Action::Launch),
            "switch-window" => Ok(Action::SwitchWindow(cycle()?)),
            "close" => none(Action::Close),
            "volume" => Ok(Action::Volume(level()?)),
            "mute" => none(Action::Mute),
            "mic-mute" => none(Action::MicMute),
            "media" => {
                const EXPECTED: &str = "play-pause, next, prev or stop";
                match one(EXPECTED)? {
                    "play-pause" | "play" | "pause" => Ok(Action::Media(MediaKey::PlayPause)),
                    "next" => Ok(Action::Media(MediaKey::Next)),
                    "prev" | "previous" => Ok(Action::Media(MediaKey::Prev)),
                    "stop" => Ok(Action::Media(MediaKey::Stop)),
                    _ => Err(bad(EXPECTED)),
                }
            }
            "brightness" => Ok(Action::Brightness(level()?)),
            "screenshot" => {
                const EXPECTED: &str = "screen, region or window";
                match one(EXPECTED)? {
                    "screen" => Ok(Action::Screenshot(Shot::Screen)),
                    "region" | "area" => Ok(Action::Screenshot(Shot::Region)),
                    "window" => Ok(Action::Screenshot(Shot::Window)),
                    _ => Err(bad(EXPECTED)),
                }
            }
            "lock" => none(Action::Lock),
            "power-menu" => none(Action::PowerMenu),
            "task-manager" => none(Action::TaskManager),
            "toggle-scratchpad" => Ok(Action::ToggleScratchpad(number()?)),
            "toggle-privacy" => none(Action::TogglePrivacy),
            "open-editor" => none(Action::OpenEditor),
            "open-shortcuts" => none(Action::OpenShortcuts),
            "open-settings" => none(Action::OpenSettings),
            "open-explorer" => none(Action::OpenExplorer),
            "key-mode" => {
                const EXPECTED: &str = "the name of a key mode (letters a-z, digits, - and _)";
                let name = one(EXPECTED)?;
                if name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                {
                    Ok(Action::KeyMode(intern(name)))
                } else {
                    Err(bad(EXPECTED))
                }
            }
            "reload-config" => none(Action::ReloadConfig),
            "quit" => none(Action::Quit),
            _ => Err(ActionParseError::Unknown(name)),
        }
    }
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Direction::Left => "left",
            Direction::Right => "right",
            Direction::Up => "up",
            Direction::Down => "down",
        })
    }
}

impl fmt::Display for Cycle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Cycle::Next => "next",
            Cycle::Prev => "prev",
        })
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Level::Up => "up",
            Level::Down => "down",
        })
    }
}

impl fmt::Display for MediaKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            MediaKey::PlayPause => "play-pause",
            MediaKey::Next => "next",
            MediaKey::Prev => "prev",
            MediaKey::Stop => "stop",
        })
    }
}

impl fmt::Display for Shot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Shot::Screen => "screen",
            Shot::Region => "region",
            Shot::Window => "window",
        })
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Action::Focus(d) => write!(f, "focus {d}"),
            Action::Move(d) => write!(f, "move {d}"),
            Action::Swap(d) => write!(f, "swap {d}"),
            Action::MoveToZone(n) => write!(f, "move-to-zone {n}"),
            Action::ToggleFloat => f.write_str("toggle-float"),
            Action::ToggleStack => f.write_str("toggle-stack"),
            Action::CycleStack(c) => write!(f, "cycle-stack {c}"),
            Action::ToggleOrientation => f.write_str("toggle-orientation"),
            Action::SetZoneMode(mode) => write!(f, "zone-mode {}", mode.name()),
            Action::Promote => f.write_str("promote"),
            Action::MasterCount(Count::More) => f.write_str("master-count more"),
            Action::MasterCount(Count::Fewer) => f.write_str("master-count fewer"),
            Action::Resize(Resize::Grow) => f.write_str("resize grow"),
            Action::Resize(Resize::Shrink) => f.write_str("resize shrink"),
            Action::ToggleMonocle => f.write_str("toggle-monocle"),
            Action::CycleLayout(c) => write!(f, "cycle-layout {c}"),
            Action::TogglePause => f.write_str("toggle-pause"),
            Action::ShowWorkspace(n) => write!(f, "workspace {n}"),
            Action::PullWorkspace(n) => write!(f, "pull-workspace {n}"),
            Action::MoveToWorkspace(n) => write!(f, "move-to-workspace {n}"),
            Action::MoveWorkspace(d) => write!(f, "move-workspace {d}"),
            Action::SwitchDesktop(n) => write!(f, "switch-desktop {n}"),
            Action::MoveToDesktop(n) => write!(f, "move-to-desktop {n}"),
            Action::Hint => f.write_str("hint"),
            Action::FocusLast => f.write_str("focus-last"),
            Action::Launch => f.write_str("launch"),
            Action::SwitchWindow(c) => write!(f, "switch-window {c}"),
            Action::Close => f.write_str("close"),
            Action::Volume(level) => write!(f, "volume {level}"),
            Action::Mute => f.write_str("mute"),
            Action::MicMute => f.write_str("mic-mute"),
            Action::Media(key) => write!(f, "media {key}"),
            Action::Brightness(level) => write!(f, "brightness {level}"),
            Action::Screenshot(shot) => write!(f, "screenshot {shot}"),
            Action::Lock => f.write_str("lock"),
            Action::PowerMenu => f.write_str("power-menu"),
            Action::TaskManager => f.write_str("task-manager"),
            Action::ToggleScratchpad(n) => write!(f, "toggle-scratchpad {n}"),
            Action::TogglePrivacy => f.write_str("toggle-privacy"),
            Action::OpenEditor => f.write_str("open-editor"),
            Action::OpenShortcuts => f.write_str("open-shortcuts"),
            Action::OpenSettings => f.write_str("open-settings"),
            Action::OpenExplorer => f.write_str("open-explorer"),
            Action::Exec(line) => write!(f, "exec {line}"),
            Action::KeyMode(name) => write!(f, "key-mode {name}"),
            Action::ReloadConfig => f.write_str("reload-config"),
            Action::Quit => f.write_str("quit"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_roundtrips() {
        for text in [
            "focus left",
            "move down",
            "swap up",
            "move-to-zone 3",
            "toggle-float",
            "cycle-stack prev",
            "zone-mode centered",
            "promote",
            "master-count more",
            "master-count fewer",
            "resize grow",
            "cycle-layout next",
            "switch-desktop 2",
            "move-to-desktop 9",
            "workspace 3",
            "pull-workspace 4",
            "move-to-workspace 12",
            "move-workspace right",
            "hint",
            "focus-last",
            "launch",
            "switch-window next",
            "switch-window prev",
            "close",
            "volume up",
            "volume down",
            "mute",
            "mic-mute",
            "media play-pause",
            "media next",
            "media prev",
            "media stop",
            "brightness up",
            "brightness down",
            "screenshot screen",
            "screenshot region",
            "screenshot window",
            "lock",
            "power-menu",
            "task-manager",
            "toggle-scratchpad 2",
            "toggle-privacy",
            "open-shortcuts",
            "open-settings",
            "open-explorer",
            "quit",
        ] {
            let action: Action = text.parse().unwrap();
            assert_eq!(action.to_string(), text);
        }
    }

    #[test]
    fn catalog_lists_every_action_once_and_in_group_order() {
        let all = Action::catalog(2);
        let unique: std::collections::HashSet<_> = all.iter().collect();
        assert_eq!(unique.len(), all.len());
        assert!(all.contains(&Action::ToggleScratchpad(2)));
        assert!(!all.contains(&Action::ToggleScratchpad(3)));
        assert!(all.contains(&Action::MoveToDesktop(9)));
        assert!(all.contains(&Action::ShowWorkspace(9)));
        assert!(all.contains(&Action::PullWorkspace(9)));
        assert!(all.contains(&Action::MoveWorkspace(Direction::Up)));
        assert!(all.windows(2).all(|w| w[0].group() <= w[1].group()));
        for action in all {
            assert_eq!(action.to_string().parse::<Action>(), Ok(action));
        }
    }

    #[test]
    fn exec_keeps_the_command_line_as_written() {
        let line = r#"  EXEC   "C:\Program Files\App\App.exe" -Open  "My File.txt"  "#;
        let action: Action = line.parse().unwrap();
        assert_eq!(
            action,
            Action::Exec(r#""C:\Program Files\App\App.exe" -Open  "My File.txt""#)
        );
        let text = action.to_string();
        assert_eq!(
            text,
            r#"exec "C:\Program Files\App\App.exe" -Open  "My File.txt""#
        );
        assert_eq!(text.parse::<Action>(), Ok(action));
        assert_eq!(action.group(), Group::Commands);
        assert!(matches!(
            "exec".parse::<Action>(),
            Err(ActionParseError::BadArgument { .. })
        ));
        assert!("exec   ".parse::<Action>().is_err());
        // Not a prefix match.
        assert!("executor x".parse::<Action>().is_err());
    }

    #[test]
    fn key_mode_names_a_mode_in_lowercase() {
        let action = "key-mode Resize".parse::<Action>().unwrap();
        assert_eq!(action, Action::KeyMode("resize"));
        assert_eq!(action.to_string(), "key-mode resize");
        assert_eq!(action.group(), Group::Commands);
        assert_eq!(
            "key-mode default".parse::<Action>().unwrap().label(),
            "Leave the key mode"
        );
        assert!("key-mode".parse::<Action>().is_err());
        assert!("key-mode a b".parse::<Action>().is_err());
        assert!("key-mode re$ize".parse::<Action>().is_err());
        assert!("key-mode größe".parse::<Action>().is_err());
    }

    #[test]
    fn interned_texts_are_kept_once() {
        let a = intern("wt.exe -d .");
        let b = intern(&String::from("wt.exe -d ."));
        assert!(std::ptr::eq(a, b));
    }

    #[test]
    fn is_case_and_whitespace_insensitive() {
        assert_eq!(
            "  Focus   LEFT ".parse::<Action>(),
            Ok(Action::Focus(Direction::Left))
        );
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!("".parse::<Action>(), Err(ActionParseError::Empty));
        assert!(matches!(
            "fly away".parse::<Action>(),
            Err(ActionParseError::Unknown(_))
        ));
        assert!("focus".parse::<Action>().is_err());
        assert!("focus sideways".parse::<Action>().is_err());
        assert!("toggle-float now".parse::<Action>().is_err());
        assert!("move-to-zone 0".parse::<Action>().is_err());
        assert!("move-to-zone 3 4".parse::<Action>().is_err());
        assert!("volume".parse::<Action>().is_err());
        assert!("volume loud".parse::<Action>().is_err());
        assert!("media rewind".parse::<Action>().is_err());
        assert!("screenshot".parse::<Action>().is_err());
        assert!("close now".parse::<Action>().is_err());
    }

    #[test]
    fn accepts_other_names_for_arguments() {
        assert_eq!(
            "media pause".parse::<Action>(),
            Ok(Action::Media(MediaKey::PlayPause))
        );
        assert_eq!(
            "switch-window previous".parse::<Action>(),
            Ok(Action::SwitchWindow(Cycle::Prev))
        );
        assert_eq!(
            "screenshot area".parse::<Action>(),
            Ok(Action::Screenshot(Shot::Region))
        );
    }
}
