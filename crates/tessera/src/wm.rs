//! The window manager: managed windows, workspaces per monitor and
//! desktop, zones, actions. Runs exclusively on the main thread.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use tessera_core::action::{Action, Count, Cycle, Direction, Resize};
use tessera_core::arrival::{Arrival, Place};
use tessera_core::config::{
    BarPosition, LoadedConfig, Memory, MonitorConfig, Unplugged, WorkspaceMode,
};
use tessera_core::geometry::{Rect, scale_px};
use tessera_core::hint::{self, HintMatch};
use tessera_core::ipc::{MonitorState, ShowState, StateSnapshot, WindowState};
use tessera_core::keys::Modifiers;
use tessera_core::monitor_id::{
    MonitorKey, RegisteredMonitor, current_id, match_monitors, model_of, refers_to, serial_of,
};
use tessera_core::nav;
use tessera_core::parked::Parked;
use tessera_core::placement::{self, LiveWindow, PlacementStore, setup_key};
use tessera_core::privacy::{self, HideMode};
use tessera_core::rules::{MonitorMatch, RuleEffect, WindowProps};
use tessera_core::scene::{Scene as SavedScene, SceneMonitor, SceneWindow};
use tessera_core::scratchpad::expand_env;
use tessera_core::spaces::{self, Spaces};
use tessera_core::state::{
    RestoredStacks, SavedSpace, SavedStack, SavedState, SavedWindow, SavedWorkspace, StackPlace,
};
use tessera_core::tree::{Fit, MinSize, Node, Orientation, Placement, WindowId, ZoneMode};
use tessera_core::workspace::Zone;
use tessera_core::workspace::{
    DropSide, DropTarget, GROUP_LAYOUT, GroupTag, Workspace, ZoneContent,
};
use tessera_win::clock;
use tessera_win::events::{MouseButton, WindowEvent};
use tessera_win::health;
use tessera_win::hints::{Hint, HintOverlay, HintStyle};
use tessera_win::menu::Item as MenuItem;
use tessera_win::monitor::{self, Monitor};
use tessera_win::msgloop::Timers;
use tessera_win::overlay::{Scene, Style, ZoneOverlay};
use tessera_win::position;
use tessera_win::power::{self, PowerAction};
use tessera_win::preview::Preview;
use tessera_win::sensors::MediaCommand;
use tessera_win::tabbar::{TabBar, TabHit, Tabs};
use tessera_win::taskbar::{
    self, Bar, BarHit, DragMark, DropMark, Indicator, IndicatorKind, Segment, SpaceButton,
    SpaceState, Spot, Task, TaskBar, TaskState, ZoneButton,
};
use tessera_win::tooltip::Tooltip;
use tessera_win::vdesk::{self, DesktopManager, DesktopNotice};
use tessera_win::window::{self, Cloak, Window};

mod launcher;
mod modules;
mod summary;

/// Step size for `resize grow/shrink`.
const RESIZE_STEP: f32 = 0.05;

/// Timer: poll the mouse position while dragging.
const DRAG_TIMER: usize = 1;
const DRAG_INTERVAL_MS: u32 = 15;
/// Timer: hide the zone numbers again after a layout change.
const FLASH_TIMER: usize = 2;
const FLASH_MS: u32 = 700;
/// Timer: reset tiled windows that have moved themselves.
const DRIFT_TIMER: usize = 3;
const DRIFT_DELAY_MS: u32 = 200;
/// Maximum number of times a window is reset to the same target rect.
/// If an application moves itself again after every correction, there
/// would otherwise be an endless back and forth.
const MAX_DRIFT_CORRECTIONS: u8 = 3;
/// A window that stayed on its tile for this long has its corrections
/// forgotten: what moves it later (Windows after standby, a keyboard snap)
/// is something new. An application that moves itself after every
/// correction never stays that long.
const DRIFT_CALM: Duration = Duration::from_secs(5);
/// Timer: window hints disappear if nothing is typed for this long.
const HINT_TIMER: usize = 4;
const HINT_MS: u32 = 8_000;
/// Timer: the time shown in the task bars changes.
const CLOCK_TIMER: usize = 5;
/// After a desktop switch: time Windows gets to move the focus itself
/// before Tessera looks whether it stayed behind.
const DESKTOP_FOCUS_TIMER: usize = 6;
const DESKTOP_FOCUS_MS: u32 = 150;
/// Windows remembered for `focus-last`; older ones are dropped.
const FOCUS_HISTORY: usize = 64;
/// How long the pointer rests on an entry of a task bar before the picture
/// of its window appears.
const HOVER_TIMER: usize = 7;
const HOVER_MS: u32 = 450;
/// After the screen sharing ended, the private windows come back after this
/// delay: a program may end its indicator window and show it again, e.g.
/// when another screen is picked.
const PRIVACY_TIMER: usize = 8;
const PRIVACY_RESTORE_MS: u32 = 2500;
/// While the screen is shared: checks that the indicator windows are still
/// there, in case their end was missed.
const INDICATOR_TIMER: usize = 9;
const INDICATOR_CHECK_MS: u32 = 5000;
/// A window restored onto a monitor that has not been read waits for the
/// read (see [`Wm::on_minimize`]), but no longer than this.
const RESTORE_TIMER: usize = 10;
const RESTORE_FALLBACK_MS: u32 = 3000;
/// Timer: the indicators of the task bars (battery, processor, memory) are
/// read again.
const STATUS_TIMER: usize = 11;
const STATUS_MS: u32 = 2000;
/// Timer: the launcher slides out of the task bar.
const LAUNCHER_TIMER: usize = 12;
/// Timer: after workspaces were switched, windows that are not minimized
/// or restored as they should be are looked after (see
/// [`Wm::settle_spaces`]).
const SPACE_TIMER: usize = 13;
/// How long minimize and restore events of windows count as the result of
/// switching workspaces (see [`Tracked::space_change`]).
const SPACE_SETTLE: Duration = Duration::from_millis(1500);
const SPACE_SETTLE_MS: u32 = 1600;
/// How long after a monitor went away the window you worked in gets the
/// focus back (see [`Wm::settle_spaces`]), not at a later switch.
const WORKED_FOCUS: Duration = Duration::from_secs(5);
/// A monitor setup is remembered once it has lasted this long: when the
/// monitors of a dock come or go one after the other, the setups in between
/// last only a moment.
const SETUP_SETTLED: Duration = Duration::from_secs(10);

/// Entries of the menu of a task bar entry; desktops and monitors are
/// numbered from their base.
const MENU_CLOSE: u32 = 1;
const MENU_FLOAT: u32 = 2;
const MENU_DESKTOP: u32 = 100;
const MENU_MONITOR: u32 = 200;
/// Entries of the power menu: the index of the action in
/// [`PowerAction::ALL`] from this base.
const MENU_POWER: u32 = 300;
/// Entries of the menu of a workspace button; monitors numbered from their
/// base.
const MENU_SPACE_SHOW: u32 = 3;
const MENU_SPACE_RENAME: u32 = 4;
const MENU_SPACE_MONITOR: u32 = 400;
/// Entries "Move to workspace" of the menu of a task bar entry: the
/// workspace number from this base.
const MENU_WINDOW_SPACE: u32 = 1000;
/// Entries of the menu of a zone mode button, in the order of
/// [`ZONE_MODES`] from this base.
const MENU_ZONE_MODE: u32 = 10;
/// Entries of the menu of the media module.
const MENU_MEDIA_PLAY: u32 = 20;
const MENU_MEDIA_NEXT: u32 = 21;
const MENU_MEDIA_PREVIOUS: u32 = 22;
const MENU_MEDIA_PLAYER: u32 = 23;
/// Volume change per step of the mouse wheel over the volume, in percent.
const VOLUME_STEP: i32 = 2;
/// The zone modes as the menu of a zone mode button offers them.
const ZONE_MODES: [(ZoneMode, &str); 7] = [
    (ZoneMode::Auto, "Auto"),
    (ZoneMode::Stack, "Stack"),
    (ZoneMode::Columns, "Columns"),
    (ZoneMode::Rows, "Rows"),
    (ZoneMode::Master, "Master"),
    (ZoneMode::Centered, "Centered"),
    (ZoneMode::Dwindle, "Dwindle"),
];
/// A window that appears this long after its scratchpad's program was
/// started is shown right away.
const SCRATCHPAD_LAUNCH_WAIT: Duration = Duration::from_secs(30);
/// The program of a scratchpad is not started again within this time.
const SCRATCHPAD_START_DEBOUNCE: Duration = Duration::from_secs(10);
/// How long windows started by a scene are waited for.
const SCENE_LAUNCH_WAIT: Duration = Duration::from_secs(60);
/// At most this many programs are started per scene.
const SCENE_MAX_LAUNCHES: usize = 20;
const VK_BACK: u16 = 0x08;

/// Workspace = monitor ID × desktop GUID.
type WsKey = (String, String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Tiled,
    Floating,
    /// Belongs to a scratchpad: floats, minimized while hidden.
    Scratchpad,
}

/// Window hints being shown: the windows, their labels and what has been
/// typed so far.
struct HintSession {
    targets: Vec<Window>,
    labels: Vec<String>,
    hints: Vec<Hint>,
    typed: String,
}

/// State of a scratchpad from `config.toml`, by its position there.
#[derive(Default)]
struct ScratchSlot {
    name: String,
    window: Option<Window>,
    /// When its program was started because it had no window.
    launched: Option<Instant>,
    /// Monitor it is summoned to (the one in use when it was summoned).
    monitor: Option<String>,
}

/// A window started by a scene: lands in its zone when it appears.
struct PendingWindow {
    monitor: String,
    /// 0-based.
    zone: usize,
    /// File name of its program.
    exe: String,
    class: String,
    until: Instant,
}

impl PendingWindow {
    fn matches(&self, exe: &str, class: &str) -> bool {
        self.exe.eq_ignore_ascii_case(exe) && self.class == class
    }
}

/// State of a window before Tessera tiled it.
#[derive(Debug, Clone, Copy)]
struct Original {
    rect: Rect,
    maximized: bool,
}

/// Corrections of a tiled window that was off its tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Drift {
    /// Target rect it was last reset to.
    target: Rect,
    /// Corrections to `target` so far.
    corrections: u8,
    /// The window was on `target` after the last correction.
    reached: bool,
    /// Since when the window has been on `target` without straying.
    calm_since: Option<Instant>,
}

impl Drift {
    /// May a window with the history `drift` be reset (again) to `target`?
    /// Always for a new target. For the same target only if the last
    /// correction arrived (otherwise e.g. a minimum size keeps the window
    /// from fitting there) and the limit [`MAX_DRIFT_CORRECTIONS`] has not
    /// been reached yet.
    fn allows(drift: Option<Drift>, target: Rect) -> bool {
        match drift {
            Some(d) if d.target == target => d.reached && d.corrections < MAX_DRIFT_CORRECTIONS,
            _ => true,
        }
    }

    /// The window is off `target` (again). If it had stayed on it for
    /// [`DRIFT_CALM`] before, the earlier corrections no longer count. One
    /// that stays off it (no correction allowed) gets no new ones that way.
    fn strayed(drift: &mut Option<Drift>, target: Rect, now: Instant) {
        if let Some(d) = drift
            && d.target == target
        {
            if d.calm_since
                .is_some_and(|since| now.duration_since(since) >= DRIFT_CALM)
            {
                d.corrections = 0;
            }
            d.calm_since = None;
        }
    }

    /// History after another correction to `target`.
    fn corrected(drift: Option<Drift>, target: Rect) -> Drift {
        let corrections = match drift {
            Some(d) if d.target == target => d.corrections.saturating_add(1),
            _ => 1,
        };
        Drift {
            target,
            corrections,
            reached: false,
            calm_since: None,
        }
    }

    /// The window is on `target` (again).
    fn arrived(drift: &mut Option<Drift>, target: Rect, now: Instant) {
        if let Some(d) = drift
            && d.target == target
        {
            d.reached = true;
            d.calm_since.get_or_insert(now);
        }
    }
}

/// Batch phase of [`Wm::with_batched_apply`].
#[derive(Default)]
struct Batch {
    /// Workspaces that are arranged at the end.
    keys: Vec<WsKey>,
    /// Windows that were maximized when inserted. Their maximization is only
    /// lifted at the end, once their tile is settled – otherwise they would
    /// first be moved to an intermediate position.
    unmaximize: Vec<Window>,
}

struct Tracked {
    exe: String,
    class: String,
    title: String,
    rule: Option<RuleEffect>,
    mode: Mode,
    /// Minimized windows are not in the tree.
    minimized: bool,
    /// Last seen maximized state (to detect restoring).
    maximized: bool,
    original: Option<Original>,
    /// Corrections after foreign moves (see [`Drift`]); cleared on
    /// insertion.
    drift: Option<Drift>,
    /// Where the window was tiled before it was minimized.
    slot: Option<Slot>,
    /// The tile it was minimized from, on a monitor that was gone when it
    /// was restored elsewhere: it goes back there when that monitor is
    /// back, like the windows that were moved away from it.
    home: Option<Slot>,
    /// Smallest size its program allows, if it sets one: its tile is not
    /// made smaller than that (see [`Fit`]).
    min_size: Option<MinSize>,
    /// When Tessera last minimized or restored it because its workspace
    /// was hidden or shown: minimize events until [`SPACE_SETTLE`] later
    /// are taken for the result of that, not for the user's doing.
    space_change: Option<Instant>,
    /// Opened while Tessera runs and not tiled yet: goes where
    /// [`Arrival`] says (rule, scene, pointer, focus, main screen).
    fresh: bool,
    /// There when Tessera started: tiled for the first time (also later,
    /// e.g. restored from being minimized), it takes the place saved for
    /// its program.
    adopted: bool,
}

/// The workspace (or group, with its zone) you worked in, from a monitor
/// that went away, on its way to the remaining one.
struct Carried {
    number: u32,
    zone: Option<usize>,
    workspace: Workspace,
}

/// The workspace and zone a minimized window left; the zone remembers the
/// rest (see [`Workspace::take_out`]).
#[derive(Debug, Clone)]
struct Slot {
    key: WsKey,
    zone: usize,
    /// Number of the workspace: it may be hidden or elsewhere by the time
    /// the window returns.
    number: u32,
}

/// What [`Wm::refresh_monitors`] found. `windows_returned` counts the
/// windows of the current desktop only.
pub use tessera_core::display::MonitorsRefreshed;

/// Where a hidden private window was, so that it returns there.
#[derive(Debug, Clone)]
struct PrivatePlace {
    key: WsKey,
    zone: usize,
    stack: Option<SavedStack>,
}

/// The private windows are hidden.
struct PrivateSession {
    mode: HideMode,
    /// The settings it was started with; another mode or other windows end
    /// it.
    settings: (HideMode, Vec<privacy::WindowPattern>),
    /// GUID of the desktop the windows went to (desktop mode).
    desktop: Option<String>,
    /// The desktop that was current when it started.
    home: String,
    /// The hidden windows and the desktop each one was on.
    hidden: HashMap<Window, String>,
}

/// A tab bar and the windows of the stack it currently sits above.
struct BarSlot {
    bar: TabBar,
    windows: Vec<WindowId>,
}

/// The task bar of a monitor.
struct TaskSlot {
    /// Comes back in the click events of the bar.
    id: usize,
    monitor: String,
    bar: TaskBar,
}

/// Ongoing mouse move or resize operation.
struct Drag {
    window: Window,
    /// Rect at the start; if the size changes with edges kept in place, it is
    /// a resize.
    start: Rect,
    resizing: bool,
}

/// A window dragged by its entry in a task bar.
struct BarDrag {
    window: Window,
    /// What releasing the button would do right now.
    drop: Option<BarDrop>,
    /// The task bar that marks the target, and how.
    mark: Option<(usize, DropMark)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BarDrop {
    /// To the n-th desktop (0-based).
    Desktop(usize),
    /// Into the workspace with this number.
    Space(u32),
    /// Into a zone, like a window dropped there with the mouse.
    Zone(WsKey, DropTarget),
}

pub struct Wm {
    pub config: LoadedConfig,
    monitors: Vec<Monitor>,
    windows: HashMap<Window, Tracked>,
    workspaces: HashMap<WsKey, Workspace>,
    /// The workspaces that are not shown, with their windows minimized.
    spaces: Spaces,
    /// Workspaces of the last run that have not come back yet: the numbers
    /// and names of those that were shown, by monitor and desktop, until
    /// that place gets its workspace; the hidden ones until the windows
    /// that are there at the start went back into them. Their numbers are
    /// not given to other workspaces meanwhile.
    space_reserve: Vec<SavedSpace>,
    /// An empty workspace was shown here and no window has had the focus
    /// since: actions that need the monitor in use go there.
    empty_focus: Option<WsKey>,
    /// With `empty_focus`, in workspace mode "zone": the zone of the empty
    /// group that was shown.
    empty_zone: Option<usize>,
    /// The workspace mode in force; a change in the configuration
    /// dissolves the hidden workspaces of the other one.
    space_mode: WorkspaceMode,
    /// Gets the focus once the windows of a workspace that was just shown
    /// are restored (see [`Wm::focus_space`]).
    space_focus: Option<Window>,
    /// Windows of workspaces just shown whose restore has not been seen yet.
    space_restoring: HashSet<Window>,
    foreground: Option<Window>,
    desktops: Option<DesktopManager>,
    /// Desktops can be switched/created (the undocumented API works).
    desktop_control: bool,
    timers: Timers,
    overlay: Option<ZoneOverlay>,
    drag: Option<Drag>,
    /// Reused tab bars; only the first ones are shown.
    bars: Vec<BarSlot>,
    /// Window whose border is currently colored.
    border: Option<Window>,
    /// What windows may claim when they are tiled for the first time: the
    /// places remembered for the current setup that no open window holds
    /// (see [`PlacementStore::claimable`]), and those of windows closed
    /// since. Consumed when windows are inserted.
    saved: SavedState,
    /// The arrangements of every monitor setup seen (`placement.json`).
    store: PlacementStore,
    /// The connected monitors' identifiers, sorted, while all of them are
    /// identified.
    setup: Option<Vec<String>>,
    /// When `setup` became the current one.
    setup_since: Instant,
    /// The workspaces of each setup left in this run, as they were when it
    /// was left: the monitors that stay get their exact arrangement back
    /// when the setup returns, whatever passed through in between.
    setup_workspaces: HashMap<Vec<String>, Vec<(WsKey, Workspace)>>,
    /// The last setup whose monitors were all identified.
    last_setup: Option<Vec<String>>,
    /// Workspaces that got their arrangement back from `setup_workspaces`
    /// when the current setup was entered.
    restored_this_run: HashSet<WsKey>,
    /// Stacks of the last run that are forming again.
    restored_stacks: RestoredStacks<WsKey>,
    /// Workspaces of monitors that are not connected, by desktop; they
    /// return with the monitor.
    parked: Parked<String>,
    /// Model of every monitor seen in this run, by identifier: a monitor
    /// that is gone is recognized by it when it returns on another port.
    monitor_models: HashMap<String, String>,
    /// The monitors Windows has seen, with their serial numbers; read with
    /// the connected ones.
    registry: Vec<RegisteredMonitor>,
    /// Windows that show that the screen is shared, with their program and
    /// class for the log.
    indicators: HashMap<Window, String>,
    /// A screen is cast via Miracast.
    casting: bool,
    /// The screen counted as shared at the last look, see
    /// [`Wm::sharing_changed`].
    shared: bool,
    /// Screens cast via Miracast that Tessera leaves alone
    /// (`general.miracast_screens`).
    cast_monitors: Vec<Monitor>,
    /// Windows on those screens, left where they are; tiled again when
    /// they come back to another screen.
    cast_windows: HashSet<Window>,
    /// The private windows are hidden, see [`Wm::update_privacy`].
    privacy: Option<PrivateSession>,
    /// Hidden by hand (`toggle-privacy`).
    privacy_manual: bool,
    /// Shown by hand while the screen is shared: they stay until it ends.
    privacy_suppressed: bool,
    /// Places of hidden windows, used when they are tiled again on their
    /// own desktop.
    private_places: HashMap<Window, PrivatePlace>,
    private_stacks: RestoredStacks<WsKey>,
    /// GUID of the current desktop, tracked via the desktop events and
    /// queried again on every [`Wm::refresh_monitors`] (also after
    /// standby).
    desktop_cache: String,
    /// Desktop events are arriving (otherwise `desktop_cache` is not
    /// reliable). If the listener ends, the desktop is queried live again.
    desktop_notices: bool,
    /// Tiled windows that are off their tile and are measured again after
    /// [`DRIFT_DELAY_MS`].
    drifting: HashSet<Window>,
    /// The monitor setup is changing and has not been read yet (see
    /// [`Wm::displays_settling`]): windows off their tiles are left alone.
    settling: bool,
    /// The window that had the focus when the monitors began to change,
    /// before Windows moved and minimized windows: its workspace is shown
    /// on the remaining monitors if its own monitor went away.
    settle_focus: Option<Window>,
    /// That window, shown on the remaining monitor: it gets the focus back
    /// once Windows is done restoring and activating windows (see
    /// [`Wm::settle_spaces`]).
    worked_focus: Option<(Window, Instant)>,
    /// Windows minimized while the monitors were changing (Windows does
    /// that to the windows of a monitor that goes away), until the
    /// monitors are read.
    settle_minimized: HashSet<Window>,
    /// Parked workspaces that are only the outline of what a monitor that
    /// went away showed (see [`Wm::stow_workspace`]), by monitor and
    /// desktop.
    outlined: HashSet<WsKey>,
    /// During a batch phase: what gets arranged at the end (see
    /// [`Wm::with_batched_apply`]).
    batch: Option<Batch>,
    hints: Option<HintSession>,
    hint_overlay: HintOverlay,
    /// One entry per scratchpad in the configuration.
    scratch: Vec<ScratchSlot>,
    /// Windows that already existed at startup are being taken over.
    adopting: bool,
    /// Windows a scene started and that have not appeared yet.
    pending: Vec<PendingWindow>,
    /// One task bar per monitor while they are switched on.
    taskbars: Vec<TaskSlot>,
    next_taskbar: usize,
    /// Something the task bars show may have changed; they are redrawn by
    /// [`Wm::flush_taskbars`].
    taskbars_dirty: bool,
    /// The key mode that is active, shown on the task bars.
    key_mode: Option<String>,
    /// Its label was clicked: the daemon leaves the key mode.
    leave_key_mode: bool,
    /// The indicators the task bars show, see [`Wm::update_status`].
    status: Vec<(Indicator, BarPosition)>,
    /// Battery, processor and memory as last read by [`Wm::read_status`].
    health: Vec<(Indicator, BarPosition)>,
    /// The modules read on threads of their own: volume, network, media,
    /// commands.
    modules: modules::Modules,
    cpu_meter: health::CpuMeter,
    /// GUIDs of the virtual desktops in order, for the desktop selector;
    /// kept up to date like `desktop_cache`.
    desktop_ids: Vec<String>,
    /// Windows that asked for attention and have not had the focus since.
    attention: HashSet<Window>,
    /// The window that last had the focus on each desktop (by GUID).
    desktop_focus: HashMap<String, Window>,
    /// Managed windows in the order they had the focus, the most recent
    /// last (action `focus-last`).
    focus_history: Vec<Window>,
    bar_drag: Option<BarDrag>,
    /// What of a task bar the pointer is on: the bar and the entry of a
    /// window or an indicator.
    hover: Option<(usize, Hover)>,
    /// Shows the window of `hover` (or the one dragged by its entry);
    /// created when first needed.
    preview: Option<Preview>,
    /// Shows the reading of the indicator of `hover`.
    tooltip: Tooltip,
    launcher: launcher::Launcher,
}

/// What of a task bar the pointer rests on, see [`Wm::on_taskbar_hover`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hover {
    /// The entry of a window: a picture of it.
    Task(Window),
    /// An indicator: its reading in words.
    Indicator(IndicatorKind),
}

impl Wm {
    pub fn new(
        config: LoadedConfig,
        desktops: Option<DesktopManager>,
        desktop_control: bool,
        desktop_notices: bool,
        timers: Timers,
    ) -> Self {
        let overlay = ZoneOverlay::new()
            .inspect_err(|e| tracing::warn!("Zone overlay not available: {e:#}"))
            .ok();
        let space_mode = effective_space_mode(&config);
        let mut wm = Self {
            config,
            monitors: Vec::new(),
            windows: HashMap::new(),
            workspaces: HashMap::new(),
            spaces: Spaces::default(),
            space_reserve: Vec::new(),
            empty_focus: None,
            empty_zone: None,
            space_mode,
            space_focus: None,
            space_restoring: HashSet::new(),
            foreground: None,
            desktops,
            desktop_control,
            timers,
            overlay,
            drag: None,
            bars: Vec::new(),
            border: None,
            saved: SavedState::default(),
            store: PlacementStore::default(),
            setup: None,
            setup_since: Instant::now(),
            setup_workspaces: HashMap::new(),
            last_setup: None,
            restored_this_run: HashSet::new(),
            restored_stacks: RestoredStacks::default(),
            parked: Parked::default(),
            monitor_models: HashMap::new(),
            registry: Vec::new(),
            indicators: HashMap::new(),
            casting: false,
            shared: false,
            cast_monitors: Vec::new(),
            cast_windows: HashSet::new(),
            privacy: None,
            privacy_manual: false,
            privacy_suppressed: false,
            private_places: HashMap::new(),
            private_stacks: RestoredStacks::default(),
            desktop_cache: vdesk::current_desktop().unwrap_or_default(),
            desktop_notices,
            drifting: HashSet::new(),
            settling: false,
            settle_focus: None,
            worked_focus: None,
            settle_minimized: HashSet::new(),
            outlined: HashSet::new(),
            batch: None,
            hints: None,
            hint_overlay: HintOverlay::new(),
            scratch: Vec::new(),
            adopting: false,
            pending: Vec::new(),
            taskbars: Vec::new(),
            next_taskbar: 0,
            taskbars_dirty: false,
            key_mode: None,
            leave_key_mode: false,
            status: Vec::new(),
            health: Vec::new(),
            modules: modules::Modules::default(),
            cpu_meter: health::CpuMeter::default(),
            desktop_ids: Vec::new(),
            attention: HashSet::new(),
            desktop_focus: HashMap::new(),
            focus_history: Vec::new(),
            hover: None,
            preview: None,
            tooltip: Tooltip::new(),
            bar_drag: None,
            launcher: launcher::Launcher::default(),
        };
        wm.sync_scratchpads();
        wm.refresh_monitors();
        wm.foreground = position::foreground();
        wm.update_border(wm.foreground);
        wm
    }

    pub fn window_count(&self) -> usize {
        self.windows.len()
    }

    /// Takes over the windows that exist at startup (in z-order, topmost
    /// first). Scratchpad windows among them are hidden rather than shown.
    pub fn adopt_existing(&mut self, windows: Vec<Window>) {
        self.adopting = true;
        // Insert from back to front so that the topmost one comes last.
        // Arranging only happens once all of them are inserted.
        self.with_batched_apply(|wm| {
            for existing in windows.into_iter().rev() {
                wm.on_window_event(WindowEvent::Shown, existing);
            }
        });
        self.adopting = false;
        self.restore_hidden_spaces();
    }

    // ----- Events -------------------------------------------------------------

    pub fn on_window_event(&mut self, kind: WindowEvent, window: Window) {
        match kind {
            WindowEvent::Shown => self.check_indicator(window),
            // Not `Cloaked`: a desktop switch does not end the sharing.
            WindowEvent::Hidden | WindowEvent::Destroyed => self.drop_indicator(window),
            // Indicators matched by title: the title may come later, or go.
            WindowEvent::TitleChanged if self.indicators.contains_key(&window) => {
                if self.indicator_label(window).is_none() {
                    self.drop_indicator(window);
                }
            }
            WindowEvent::TitleChanged => self.check_indicator(window),
            _ => {}
        }
        let known = self.windows.contains_key(&window);
        self.handle_window_event(kind, window);
        // Moves are frequent and only matter to the task bars when a
        // floating window changes the monitor, see `on_location_changed`.
        if kind == WindowEvent::Foreground
            || (kind != WindowEvent::LocationChanged
                && (known || self.windows.contains_key(&window)))
        {
            self.taskbars_dirty = true;
        }
    }

    fn handle_window_event(&mut self, kind: WindowEvent, window: Window) {
        match kind {
            WindowEvent::Shown => self.manage(window),
            WindowEvent::Uncloaked => {
                self.manage(window);
                self.follow_desktop(window);
                self.refresh_bars();
            }
            WindowEvent::Foreground => {
                self.manage(window);
                self.on_foreground(window);
            }
            WindowEvent::MinimizeStart => self.on_minimize(window, true),
            WindowEvent::MinimizeEnd => {
                self.manage(window);
                self.on_minimize(window, false);
            }
            WindowEvent::Hidden | WindowEvent::Destroyed => self.release(window, kind),
            // Keep windows hidden by a desktop switch, release everything else.
            WindowEvent::Cloaked if !self.is_on_other_desktop(window) => self.release(window, kind),
            WindowEvent::Cloaked => self.refresh_bars(),
            WindowEvent::TitleChanged => {
                if let Some(tracked) = self.windows.get_mut(&window) {
                    tracked.title = window.title();
                    if self.bars.iter().any(|s| s.windows.contains(&window.id())) {
                        self.refresh_bars();
                    }
                    self.claim_on_title_change(window);
                    // E.g. a document with a private name was opened.
                    if self.privacy.is_some()
                        && !self.is_hidden_private(window)
                        && self
                            .windows
                            .get(&window)
                            .is_some_and(|t| self.config.privacy.is_private(props(t)))
                    {
                        let place = self.place_of(window);
                        self.hide_private(window, place);
                    }
                }
            }
            WindowEvent::MoveSizeStart => self.on_drag_start(window),
            WindowEvent::LocationChanged => self.on_location_changed(window),
            WindowEvent::MoveSizeEnd => self.on_drag_end(window),
        }
    }

    pub fn on_desktop_notice(&mut self, notice: DesktopNotice) {
        tracing::debug!(?notice, "Desktop event");
        if !matches!(notice, DesktopNotice::WindowMoved(_)) {
            self.desktop_cache = vdesk::current_desktop().unwrap_or_default();
            self.read_desktops();
        }
        self.taskbars_dirty = true;
        match notice {
            DesktopNotice::Switched => {
                self.empty_focus = None;
                self.update_border(position::foreground());
                self.refresh_bars();
                self.timers.set(DESKTOP_FOCUS_TIMER, DESKTOP_FOCUS_MS);
                self.hide_preview();
            }
            DesktopNotice::Created => {}
            DesktopNotice::Removed { removed, fallback } => {
                // Dissolve the workspaces of the removed desktop; the windows
                // are now on `fallback` and get inserted there again.
                let orphans: Vec<WsKey> = self
                    .workspaces
                    .keys()
                    .filter(|(_, desktop)| *desktop == removed)
                    .cloned()
                    .collect();
                self.parked.forget_desktop(&removed);
                self.store.forget_desktop(&removed);
                self.saved.workspaces.retain(|w| w.desktop != removed);
                // Hidden workspaces stay hidden, on the desktop that got
                // their windows.
                self.spaces.move_desktop(&removed, &fallback);
                self.space_reserve
                    .retain(|s| !(s.visible && s.workspace.desktop == removed));
                for saved in &mut self.space_reserve {
                    if saved.workspace.desktop == removed {
                        saved.workspace.desktop.clone_from(&fallback);
                    }
                }
                if let Some(session) = &self.privacy
                    && session.desktop.as_deref() == Some(removed.as_str())
                {
                    tracing::warn!(
                        "The desktop of the private windows was removed, they are visible again"
                    );
                    self.privacy = None;
                    self.privacy_suppressed = true;
                }
                self.with_batched_apply(|wm| {
                    for key in orphans {
                        let ws = wm.workspaces.remove(&key).expect("exists");
                        let target = (key.0.clone(), fallback.clone());
                        for id in ws.windows() {
                            wm.tile(Window::from_id(id), Some((target.clone(), None)));
                        }
                    }
                });
                self.refresh_bars();
            }
            DesktopNotice::WindowMoved(id) => {
                self.follow_desktop(Window::from_id(id));
                self.refresh_bars();
            }
            DesktopNotice::Stopped => {
                tracing::warn!("Desktop events no longer arrive, current desktop is queried live");
                self.desktop_notices = false;
                self.refresh_bars();
            }
        }
    }

    /// Takes over what the last runs remembered (before the windows are
    /// inserted).
    pub fn restore_placement(&mut self, mut store: PlacementStore) {
        // Saved under a GDI name that stood in for a monitor: those names
        // go to whichever monitor Windows enumerates first, so they tell
        // nothing about which one it was.
        store.drop_entries(|monitor| monitor.starts_with(r"\\.\"));
        self.space_reserve = std::mem::take(&mut store.spaces);
        self.store = store;
        self.adopt_saved();
        self.enter_setup(true);
    }

    /// What the last runs saved for the connected monitors under other
    /// identifiers (their device paths from before monitors were identified
    /// by serial number) is taken over under the identifiers they have now.
    fn adopt_saved(&mut self) {
        let (store, saved, registry) = (&mut self.store, &mut self.saved, &self.registry);
        let reserve = &mut self.space_reserve;
        for m in self.monitors.iter().filter(|m| m.is_identified()) {
            let refers = |stored: &str| refers_to(stored, &m.id, registry);
            let mut renamed = store.adopt(&m.id, m.path.as_deref(), refers)
                + saved.adopt(&m.id, m.path.as_deref(), refers);
            for space in &mut *reserve {
                if space.workspace.monitor != m.id && refers(&space.workspace.monitor) {
                    space.workspace.monitor.clone_from(&m.id);
                    renamed += 1;
                }
            }
            if renamed > 0 {
                tracing::info!(
                    monitor = m.id,
                    workspaces = renamed,
                    "Saved state taken over"
                );
            }
        }
    }

    /// The identifier that a stored one (in `scenes.toml`, say) stands for
    /// today, see [`current_id`].
    pub fn current_monitor_id(&self, stored: &str) -> String {
        current_id(stored, &self.registry)
    }

    /// The monitors were read: if they make another setup now, windows
    /// claim the places remembered for that one from now on. `loaded`: the
    /// store was just loaded. Returns whether another setup was entered.
    fn enter_setup(&mut self, loaded: bool) -> bool {
        let key = (!self.monitors.is_empty() && !self.monitor_ids_provisional())
            .then(|| setup_key(self.monitors.iter().map(|m| m.id.as_str())));
        if key == self.setup && !loaded {
            return false;
        }
        // Back to the setup that was left only while the monitors were not
        // all identified: nothing changed, nothing to bring back.
        let entered = key.is_some() && key != self.setup && key != self.last_setup;
        if key.is_some() {
            self.last_setup.clone_from(&key);
        }
        // The setup that is left, as it is: the windows of the monitors
        // that are gone are still in their trees.
        if key != self.setup
            && let Some(old) = &self.setup
        {
            let workspaces = self
                .workspaces
                .iter()
                .filter(|((monitor, _), _)| old.contains(monitor))
                .map(|(key, ws)| (key.clone(), ws.clone()))
                .collect();
            self.setup_workspaces.insert(old.clone(), workspaces);
        }
        // Also once the store is loaded: the first read came before it.
        if key != self.setup || loaded {
            tracing::info!(
                monitors = key.as_ref().map_or(0, Vec::len),
                known = key.as_ref().is_some_and(|k| self.store.knows(k)),
                "Monitor setup"
            );
        }
        if key != self.setup {
            self.setup_since = Instant::now();
        }
        self.setup = key;
        let claimable = match &self.setup {
            Some(key) => {
                // Only windows that hold a place use up an entry: one that
                // was minimized when Tessera started has none yet and
                // claims its entry once it is restored.
                let places: Vec<(WsKey, &Tracked)> = self
                    .windows
                    .iter()
                    .filter(|(_, t)| t.mode == Mode::Tiled)
                    .filter_map(|(window, t)| {
                        let place = self
                            .workspace_of(*window)
                            .or_else(|| t.slot.as_ref().map(|slot| slot.key.clone()))?;
                        Some((place, t))
                    })
                    .collect();
                let live: Vec<LiveWindow<'_>> = places
                    .iter()
                    .map(|((monitor, desktop), t)| LiveWindow {
                        monitor,
                        desktop,
                        props: props(t),
                    })
                    .collect();
                self.store.claimable(key, &live)
            }
            // Not all monitors are identified yet: at the start, what was
            // remembered last; later on, what there is.
            None if loaded => SavedState {
                workspaces: self
                    .store
                    .setups
                    .first()
                    .into_iter()
                    .flat_map(|s| s.workspaces.iter().cloned())
                    .chain(self.store.fallback.iter().cloned())
                    .map(SavedWorkspace::without_trees)
                    .collect(),
            },
            None => return entered,
        };
        self.saved = claimable;
        entered
    }

    /// The setup was entered again: the monitors that were part of it when
    /// it was left in this run and are connected all along get their
    /// arrangement back (see [`Workspace::restore_arrangement`]). Not those
    /// that just came back (`fresh`): their own workspaces returned.
    fn restore_setup_workspaces(&mut self, fresh: &[String]) {
        let Some(key) = &self.setup else {
            return;
        };
        self.restored_this_run.clear();
        let Some(workspaces) = self.setup_workspaces.remove(key) else {
            return;
        };
        for (key, saved) in workspaces {
            if fresh.contains(&key.0) || self.area_for(&key.0).is_none() {
                continue;
            }
            // Another workspace is shown there now (in workspace mode
            // "zone": other groups in its zones).
            let same = |ws: &Workspace| {
                ws.number == saved.number
                    && ws.zones().len() == saved.zones().len()
                    && ws.zones().iter().zip(saved.zones()).all(|(a, b)| {
                        a.group.as_ref().map(|g| g.number) == b.group.as_ref().map(|g| g.number)
                    })
            };
            if self.workspaces.get(&key).is_none_or(|ws| !same(ws)) {
                continue;
            }
            // (With the minimum sizes of the windows as they are now.)
            let ws = self.workspace_mut(&key);
            if ws.restore_arrangement(&saved) {
                tracing::info!(monitor = key.0, "Arrangement of these monitors back");
                self.apply(&key);
                self.restored_this_run.insert(key);
            }
        }
    }

    /// The arrangement of the current setup is remembered, once the setup
    /// has lasted (see [`SETUP_SETTLED`]).
    fn learn_setup(&mut self) {
        let Some(key) = self.setup.clone() else {
            return;
        };
        if self.setup_since.elapsed() < SETUP_SETTLED {
            return;
        }
        let workspaces = placement::snapshot(self.arrangement(&key), &self.saved, |monitor| {
            key.iter().any(|k| k == monitor)
        });
        self.store.remember(&key, workspaces);
    }

    /// What is remembered, the current setup as it is now; for saving.
    /// While the monitors are changing, the setup stays as it was last
    /// remembered.
    pub fn placement(&mut self) -> &PlacementStore {
        if !self.settling {
            self.learn_setup();
        }
        self.store.spaces = self.saved_spaces();
        &self.store
    }

    /// Has an arrangement been remembered for the connected monitors?
    pub fn knows_setup(&self) -> bool {
        self.setup.as_ref().is_some_and(|key| self.store.knows(key))
    }

    /// Applies what was remembered for the connected monitors: layout and
    /// zone modes of each, and with `move_windows` the windows go back to
    /// their monitors and zones, on every desktop. Returns whether there
    /// was anything remembered.
    pub fn apply_learned(&mut self, move_windows: bool) -> bool {
        let Some(key) = self.setup.clone() else {
            return false;
        };
        let mut known = false;
        for desktop in self.store.desktops(&key) {
            // Not for desktops removed while Tessera was not running.
            if !self.desktop_ids.is_empty() && !self.desktop_ids.contains(&desktop) {
                continue;
            }
            let Some(scene) = self.store.as_scene(&key, &desktop) else {
                continue;
            };
            known = true;
            if let Some((moved, _)) = self.arrange(&scene, &desktop, move_windows, false) {
                tracing::info!(desktop, moved, "Arrangement of these monitors applied");
            }
            if move_windows {
                self.restore_saved_trees(&key, &desktop);
            }
        }
        known
    }

    /// After the windows were moved to their monitors and zones by what
    /// was remembered for setup `key`: splits and stacks come back as they
    /// were saved, also those of the other layouts used there. Not for
    /// workspaces that got their arrangement back from this run already
    /// (see [`Self::restore_setup_workspaces`]): that one knows the windows
    /// by handle rather than by program and title.
    fn restore_saved_trees(&mut self, key: &[String], desktop: &str) {
        let Some(setup) = self.store.setup(key) else {
            return;
        };
        let saved: Vec<SavedWorkspace> = setup
            .workspaces
            .iter()
            .filter(|w| w.desktop == desktop)
            .cloned()
            .collect();
        for saved in saved {
            let ws_key: WsKey = (saved.monitor.clone(), saved.desktop.clone());
            if self.restored_this_run.contains(&ws_key) {
                continue;
            }
            let Some(ws) = self.workspaces.get(&ws_key) else {
                continue;
            };
            let live: Vec<(WindowId, usize, WindowProps<'_>)> = ws
                .zones()
                .iter()
                .enumerate()
                .flat_map(|(zone, z)| z.tree.windows().into_iter().map(move |id| (id, zone)))
                .filter_map(|(id, zone)| {
                    let tracked = self.windows.get(&Window::from_id(id))?;
                    Some((id, zone, props(tracked)))
                })
                .collect();
            let ids = saved.match_windows(&live);
            // (With the minimum sizes of the windows as they are now.)
            let ws = self.workspace_mut(&ws_key);
            if ws.restore_saved(&saved, |index| ids.get(&index).copied()) {
                tracing::info!(monitor = ws_key.0, "Splits and stacks back");
                self.apply(&ws_key);
            }
        }
    }

    /// The workspaces of the monitors of `key` as they are; minimized
    /// windows at the places they left.
    fn arrangement(&self, key: &[String]) -> Vec<SavedWorkspace> {
        // Each with the positions of its windows in `windows`, for its trees.
        let mut workspaces: Vec<(SavedWorkspace, &Workspace, HashMap<WindowId, usize>)> = self
            .workspaces
            .iter()
            .filter(|((monitor, _), _)| key.contains(monitor))
            .map(|(key, ws)| {
                let mut saved = saved_workspace(key, ws);
                let mut index = HashMap::new();
                for (zone, z) in ws.zones().iter().enumerate() {
                    for id in z.tree.windows() {
                        if let Some(window) = self.saved_window(Window::from_id(id), ws, zone) {
                            index.insert(id, saved.windows.len());
                            saved.windows.push(window);
                        }
                    }
                }
                (saved, ws, index)
            })
            .collect();
        let mut minimized: Vec<(&Window, &Tracked, &Slot)> = self
            .windows
            .iter()
            .filter(|(_, t)| t.minimized && t.mode == Mode::Tiled)
            .filter_map(|(window, t)| Some((window, t, t.slot.as_ref()?)))
            .collect();
        minimized.sort_by_key(|(window, _, _)| window.id());
        for (window, tracked, slot) in minimized {
            // (Wherever its workspace is shown now.)
            let zone_mode = self.zone_mode();
            let holds = |ws: &Workspace| {
                if zone_mode {
                    ws.zone_of_group(slot.number).is_some()
                } else {
                    ws.number == slot.number
                }
            };
            if let Some((workspace, ws, index)) = workspaces.iter_mut().find(|(_, ws, _)| holds(ws))
            {
                let zone = ws.zone_of_group(slot.number).unwrap_or(slot.zone);
                // The arrangements of other layouts may hold it.
                index.insert(window.id(), workspace.windows.len());
                workspace.windows.push(SavedWindow {
                    exe: tracked.exe.clone(),
                    class: tracked.class.clone(),
                    title: tracked.title.clone(),
                    zone,
                    stack: None,
                    closed: false,
                    hwnd: None,
                });
            }
        }
        workspaces
            .into_iter()
            .map(|(mut saved, ws, index)| {
                (saved.trees, saved.other_layouts) = ws.saved_trees(|id| index.get(&id).copied());
                saved
            })
            .collect()
    }

    /// How `window`, in zone `zone` of `ws`, is remembered.
    fn saved_window(&self, window: Window, ws: &Workspace, zone: usize) -> Option<SavedWindow> {
        let tracked = self.windows.get(&window)?;
        let id = window.id();
        let tree = &ws.zones()[zone].tree;
        let stack = tree
            .stacks()
            .iter()
            .enumerate()
            .find_map(|(group, (windows, active))| {
                let index = windows.iter().position(|w| *w == id)?;
                Some(SavedStack {
                    group,
                    index,
                    active: index == *active,
                    overflow: tree.in_overflow(id),
                })
            });
        Some(SavedWindow {
            exe: tracked.exe.clone(),
            class: tracked.class.clone(),
            title: tracked.title.clone(),
            zone,
            stack,
            closed: false,
            hwnd: None,
        })
    }

    /// A tiled window is closed or hidden: a window of its program that is
    /// opened later can claim the place it leaves (see [`Wm::tile`]).
    fn remember_closed(&mut self, window: Window) {
        let Some(tracked) = self.windows.get(&window).filter(|t| t.mode == Mode::Tiled) else {
            return;
        };
        let place = match self.workspace_of(window) {
            Some(key) => {
                let ws = &self.workspaces[&key];
                ws.zone_of(window.id())
                    .and_then(|zone| self.saved_window(window, ws, zone))
                    .map(|saved| (key, saved))
            }
            None => tracked
                .slot
                .as_ref()
                .filter(|_| tracked.minimized)
                // Wherever its workspace is shown now; not if it is hidden.
                .and_then(|slot| Some((slot, self.shown_place(slot.number)?)))
                .map(|(slot, (key, zone))| {
                    let saved = SavedWindow {
                        exe: tracked.exe.clone(),
                        class: tracked.class.clone(),
                        title: tracked.title.clone(),
                        zone: zone.unwrap_or(slot.zone),
                        stack: None,
                        closed: false,
                        hwnd: None,
                    };
                    (key, saved)
                }),
        };
        let Some((key, saved)) = place else {
            return;
        };
        if !self.setup.as_ref().is_some_and(|s| s.contains(&key.0)) {
            return;
        }
        let entry = match self
            .saved
            .workspaces
            .iter()
            .position(|w| w.monitor == key.0 && w.desktop == key.1)
        {
            Some(i) => &mut self.saved.workspaces[i],
            None => {
                let Some(ws) = self.workspaces.get(&key) else {
                    return;
                };
                self.saved.workspaces.push(saved_workspace(&key, ws));
                self.saved.workspaces.last_mut().expect("just added")
            }
        };
        entry.windows.push(saved);
    }

    /// Window has moved or changed its state.
    ///
    /// Switch between maximized and normal: after restoring, the window
    /// belongs back on its (possibly changed in the meantime) tile.
    ///
    /// Otherwise checks whether a tiled window is off its tile, for instance
    /// because the application restores its saved size after starting. Only
    /// this window is reset, and only once no deviation has been reported
    /// for [`DRIFT_DELAY_MS`] and the deviation persists when measured again:
    /// that way the intermediate states of our own asynchronous positioning
    /// don't count as foreign moves. This also applies to keyboard snaps
    /// (Win+arrow) – a tiled window belongs on its tile; to place it freely,
    /// make it floating.
    ///
    /// [`Drift`] prevents endless loops: if the window is still not on its
    /// tile after the reset (e.g. because of a minimum size), it is not
    /// corrected again for this target, and an application that moves itself
    /// again after every correction is reset at most
    /// [`MAX_DRIFT_CORRECTIONS`] times.
    fn on_location_changed(&mut self, window: Window) {
        let Some(tracked) = self.windows.get_mut(&window) else {
            return;
        };
        // Moved by something other than a drag (which ends with its own
        // event), e.g. Win+Shift+arrow: it may be on another monitor now.
        if tracked.mode == Mode::Floating && self.drag.is_none() {
            self.taskbars_dirty = true;
        }
        let maximized = window.is_maximized();
        if tracked.maximized != maximized {
            tracked.maximized = maximized;
            match self.workspace_of(window) {
                Some(key) if !maximized => self.apply(&key),
                _ => self.refresh_bars(),
            }
            return;
        }
        let Some(target) = self.drift_target_of(window) else {
            return;
        };
        let tracked = self.windows.get_mut(&window).expect("managed");
        if window.rect() == target {
            Drift::arrived(&mut tracked.drift, target, Instant::now());
        } else if !self.settling {
            // (While the monitor setup is changing, the tiles are about to
            // change too; all windows are placed when the monitors are read.)
            Drift::strayed(&mut tracked.drift, target, Instant::now());
            if Drift::allows(tracked.drift, target) {
                // Debounce: every further deviation restarts the timer.
                self.drifting.insert(window);
                self.timers.set(DRIFT_TIMER, DRIFT_DELAY_MS);
            }
        }
    }

    /// Target rect of a tiled window, provided it should currently be there:
    /// not minimized or maximized, not being dragged with the mouse and in a
    /// workspace that is not paused.
    fn drift_target_of(&self, window: Window) -> Option<Rect> {
        let tracked = self.windows.get(&window)?;
        if tracked.mode != Mode::Tiled
            || tracked.minimized
            || window.is_minimized()
            || window.is_maximized()
            || self.drag.as_ref().is_some_and(|d| d.window == window)
        {
            return None;
        }
        let key = self.workspace_of(window)?;
        if self.workspaces[&key].paused {
            return None;
        }
        self.target_rect(&key, window.id())
    }

    /// After the debounce delay: reset windows that are still off their
    /// tile, as far as [`Drift::allows`] permits.
    fn correct_drift(&mut self) {
        self.timers.kill(DRIFT_TIMER);
        if self.settling {
            // Not onto tiles of a monitor setup that is changing.
            self.drifting.clear();
            return;
        }
        for window in std::mem::take(&mut self.drifting) {
            let Some(target) = self.drift_target_of(window) else {
                continue;
            };
            let tracked = self.windows.get_mut(&window).expect("managed");
            let rect = window.rect();
            if rect == target {
                Drift::arrived(&mut tracked.drift, target, Instant::now());
                continue;
            }
            if !Drift::allows(tracked.drift, target) {
                continue;
            }
            let drift = Drift::corrected(tracked.drift, target);
            tracked.drift = Some(drift);
            tracing::debug!(
                hwnd = window.id(),
                ?rect,
                ?target,
                corrections = drift.corrections,
                "Window is off its tile, resetting it"
            );
            if drift.corrections >= MAX_DRIFT_CORRECTIONS {
                tracing::info!(
                    hwnd = window.id(),
                    exe = tracked.exe,
                    "Window keeps moving itself, \
                     no longer resetting it for this tile"
                );
            }
            position::set_rect(window, target);
        }
    }

    /// Click on a tab: bring the window in the stack to the front and focus
    /// it. A click on its close button or with the middle button closes the
    /// window instead.
    pub fn on_tab_clicked(&mut self, bar: usize, x: i32, middle: bool) {
        let Some(slot) = self.bars.get(bar) else {
            return;
        };
        let (index, close) = match slot.bar.hit_at(x) {
            Some(TabHit::Tab(i)) => (i, middle),
            Some(TabHit::Close(i)) => (i, true),
            None => return,
        };
        let Some(&id) = slot.windows.get(index) else {
            return;
        };
        let window = Window::from_id(id);
        if close {
            tracing::debug!(hwnd = id, "Closing window from its tab");
            position::close(window);
            return;
        }
        self.activate(window);
    }

    /// Brings a window to the front of its stack and focuses it.
    fn activate(&mut self, window: Window) {
        let id = window.id();
        if let Some(key) = self.workspace_of(window) {
            self.workspaces
                .get_mut(&key)
                .expect("exists")
                .with_tree(id, |tree, _, _| tree.activate(id));
            self.apply(&key);
        }
        position::focus(window);
    }

    /// A window asks for attention (its button in the Windows taskbar
    /// flashes). The task bars mark it until it gets the focus; what tells
    /// that the flashing has stopped cannot be told from a title change.
    pub fn on_attention(&mut self, window: Window) {
        if !self.config.config.taskbar.attention {
            return;
        }
        let listed = self
            .windows
            .get(&window)
            .is_some_and(|t| t.mode != Mode::Scratchpad);
        if listed && position::foreground() != Some(window) && self.attention.insert(window) {
            tracing::debug!(hwnd = window.id(), "Window asks for attention");
            self.taskbars_dirty = true;
        }
    }

    /// Click on a task bar. A window: focus it (bringing it to the front of
    /// its stack, restoring it if minimized), middle button: close it. A
    /// desktop: switch to it; the button after the last desktop creates
    /// one.
    pub fn on_taskbar_clicked(&mut self, bar: usize, x: i32, button: MouseButton) {
        self.quiet_preview();
        let Some(slot) = self.taskbars.iter().find(|s| s.id == bar) else {
            return;
        };
        match (slot.bar.hit_at(x), button) {
            (Some(BarHit::Task(window)), MouseButton::Left) => self.activate(window),
            (Some(BarHit::Task(window)), MouseButton::Right) => self.taskbar_menu(bar, window),
            (Some(BarHit::Close(window)), MouseButton::Left | MouseButton::Middle)
            | (Some(BarHit::Task(window)), MouseButton::Middle) => {
                tracing::debug!(hwnd = window.id(), "Closing window from the task bar");
                position::close(window);
            }
            (Some(BarHit::Clock), MouseButton::Left) => {
                let command = self.config.config.taskbar.clock_command.trim();
                if !command.is_empty()
                    && let Err(e) = tessera_win::shell::open(command)
                {
                    tracing::warn!("taskbar.clock_command {command}: {e:#}");
                }
            }
            (Some(BarHit::Power), MouseButton::Left) => self.power_menu(bar),
            (Some(BarHit::ZoneMode(zone)), MouseButton::Left | MouseButton::Right) => {
                self.zone_mode_menu(bar, zone);
            }
            (Some(BarHit::Indicator(kind)), button) => self.indicator_clicked(bar, kind, button),
            (Some(BarHit::Space(number)), MouseButton::Left) => {
                let monitor = slot.monitor.clone();
                if let Err(e) = self.show_workspace(number, Some(&monitor)) {
                    tracing::warn!("{e}");
                }
            }
            (Some(BarHit::Space(number)), MouseButton::Right) => self.space_menu(bar, number),
            (Some(BarHit::Desktop(index)), MouseButton::Left) => {
                // `switch_to` creates missing desktops. The button after
                // the last desktop is there for that; a button that is out
                // of date must not create more than this one.
                let allowed = vdesk::desktop_ids().is_ok_and(|ids| index <= ids.len());
                if allowed && let Err(e) = vdesk::switch_to(index) {
                    tracing::warn!("{e}");
                }
            }
            _ => {}
        }
        self.taskbars_dirty = true;
    }

    /// Click on an indicator: battery, processor and memory open their
    /// settings or the Task Manager; the volume mutes (right button: the
    /// sound settings); the media plays or pauses (right button: a menu,
    /// middle button: the next one); a module runs its `click`.
    fn indicator_clicked(&mut self, bar: usize, kind: IndicatorKind, button: MouseButton) {
        let open = |target: &str| {
            if let Err(e) = tessera_win::shell::open(target) {
                tracing::warn!("{target}: {e:#}");
            }
        };
        match (kind, button) {
            (IndicatorKind::Battery, MouseButton::Left) => open("ms-settings:powersleep"),
            (IndicatorKind::Cpu | IndicatorKind::Memory, MouseButton::Left) => open("taskmgr.exe"),
            (IndicatorKind::Volume, MouseButton::Left) => self.modules.toggle_mute(),
            (IndicatorKind::Volume, MouseButton::Right) => open("ms-settings:sound"),
            (IndicatorKind::Network, MouseButton::Left) => open("ms-settings:network-status"),
            (IndicatorKind::Media, MouseButton::Left) => {
                self.modules.media(MediaCommand::PlayPause)
            }
            (IndicatorKind::Media, MouseButton::Middle) => self.modules.media(MediaCommand::Next),
            (IndicatorKind::Media, MouseButton::Right) => self.media_menu(bar),
            (IndicatorKind::KeyMode, MouseButton::Left) => self.leave_key_mode = true,
            (IndicatorKind::Custom(index), MouseButton::Left) => {
                let Some(module) = self.config.config.taskbar.modules.get(usize::from(index))
                else {
                    return;
                };
                let click = module.click.trim().to_owned();
                if !click.is_empty()
                    && let Err(e) = self.exec(&click)
                {
                    tracing::warn!("taskbar.modules click {click}: {e}");
                }
            }
            _ => {}
        }
    }

    /// The menu of the media module: play or pause, next, previous, and
    /// the player itself.
    fn media_menu(&mut self, bar: usize) {
        let Some(slot) = self.taskbars.iter().find(|s| s.id == bar) else {
            return;
        };
        let Some(media) = self.modules.media.clone() else {
            return;
        };
        let mut items = vec![
            MenuItem::entry(
                MENU_MEDIA_PLAY,
                if media.playing { "Pause" } else { "Play" },
            ),
            MenuItem::entry(MENU_MEDIA_NEXT, "Next"),
            MenuItem::entry(MENU_MEDIA_PREVIOUS, "Previous"),
        ];
        if !media.app.is_empty() {
            items.push(MenuItem::Separator);
            items.push(MenuItem::entry(MENU_MEDIA_PLAYER, "Open the player"));
        }
        let previous = position::foreground();
        let (x, y) = match (
            slot.bar.indicator_rect(IndicatorKind::Media),
            slot.bar.strip(),
        ) {
            (Some(module), Some(strip)) => (module.x, strip.bottom()),
            _ => position::cursor_pos(),
        };
        let chosen = slot.bar.menu(x, y, &items);
        // The task bar took the focus for its menu.
        if let Some(window) = previous.filter(|w| w.exists() && !w.is_minimized()) {
            position::focus(window);
        }
        match chosen {
            Some(MENU_MEDIA_PLAY) => self.modules.media(MediaCommand::PlayPause),
            Some(MENU_MEDIA_NEXT) => self.modules.media(MediaCommand::Next),
            Some(MENU_MEDIA_PREVIOUS) => self.modules.media(MediaCommand::Previous),
            Some(MENU_MEDIA_PLAYER) => {
                let target = format!("shell:AppsFolder\\{}", media.app);
                if let Err(e) = tessera_win::shell::open(&target) {
                    tracing::warn!("{target}: {e:#}");
                }
            }
            _ => {}
        }
    }

    /// The menu of a task bar entry: float or tile the window, move it to
    /// another desktop or monitor, close it.
    fn taskbar_menu(&mut self, bar: usize, window: Window) {
        let Some(tracked) = self.windows.get(&window) else {
            return;
        };
        // Minimized windows are not arranged while they are.
        let movable = self.bar_draggable(window);
        let minimized = tracked.minimized || window.is_minimized();
        let float = if tracked.mode == Mode::Tiled {
            "Float"
        } else {
            "Tile"
        };
        let mut items = vec![MenuItem::Entry {
            id: MENU_FLOAT,
            label: float.into(),
            checked: false,
            enabled: movable,
        }];

        let desktops = self.desktop_ids.len();
        if self.desktop_control && desktops > 0 {
            let on = match self.workspace_of(window) {
                Some((_, desktop)) => Some(desktop),
                None => self
                    .desktops
                    .as_ref()
                    .and_then(|d| d.window_desktop(window)),
            };
            let mut entries: Vec<MenuItem> = self
                .desktop_ids
                .iter()
                .enumerate()
                .map(|(i, id)| {
                    let here = on.as_ref() == Some(id);
                    MenuItem::Entry {
                        id: MENU_DESKTOP + i as u32,
                        label: format!("Desktop {}", i + 1),
                        checked: here,
                        enabled: !here,
                    }
                })
                .collect();
            entries.push(MenuItem::Separator);
            entries.push(MenuItem::entry(
                MENU_DESKTOP + desktops as u32,
                "New desktop",
            ));
            items.push(MenuItem::Submenu {
                label: "Move to desktop".into(),
                items: entries,
            });
        }

        // From left to right, as they stand.
        let mut monitors: Vec<&Monitor> = self.monitors.iter().collect();
        monitors.sort_by_key(|m| (m.rect.x, m.rect.y));
        let monitor_ids: Vec<String> = monitors.iter().map(|m| m.id.clone()).collect();
        if monitors.len() > 1 {
            let on = match self.workspace_of(window) {
                Some((monitor, _)) => Some(monitor),
                None => self.monitor_of(window, minimized).map(|m| m.id.clone()),
            };
            let entries = monitors
                .iter()
                .enumerate()
                .map(|(i, m)| {
                    let here = on.as_ref() == Some(&m.id);
                    MenuItem::Entry {
                        id: MENU_MONITOR + i as u32,
                        label: format!("{}: {}", i + 1, m.name),
                        checked: here,
                        enabled: movable && !here,
                    }
                })
                .collect();
            items.push(MenuItem::Submenu {
                label: "Move to monitor".into(),
                items: entries,
            });
        }
        if let Some(entries) = self.window_space_entries(window) {
            items.push(MenuItem::Submenu {
                label: "Move to workspace".into(),
                items: entries,
            });
        }
        items.push(MenuItem::Separator);
        items.push(MenuItem::entry(MENU_CLOSE, "Close"));

        let previous = position::foreground();
        let (x, y) = position::cursor_pos();
        let Some(slot) = self.taskbars.iter().find(|s| s.id == bar) else {
            return;
        };
        let chosen = slot.bar.menu(x, y, &items);

        // The menu ran its own message loop, and nothing was looked after
        // meanwhile: the window may be gone or no longer be what the menu
        // was built for.
        let known = self.windows.contains_key(&window) && window.exists();
        let mut refocus = previous;
        match chosen {
            Some(MENU_CLOSE) if known => {
                tracing::debug!(hwnd = window.id(), "Closing window from the task bar");
                position::close(window);
            }
            Some(MENU_FLOAT) if known && self.bar_draggable(window) => {
                if let Err(message) = self.toggle_float_of(window) {
                    tracing::info!("{message}");
                }
                refocus = Some(window);
            }
            Some(id) if known && (MENU_DESKTOP..MENU_MONITOR).contains(&id) => {
                let index = (id - MENU_DESKTOP) as usize;
                // An outdated menu must not create more than one desktop.
                let allowed = vdesk::desktop_ids().is_ok_and(|ids| index <= ids.len());
                if allowed {
                    if let Err(message) = self.send_to_desktop(window, index) {
                        tracing::warn!("{message}");
                    }
                    // Focusing it again would switch to its new desktop.
                    refocus = refocus.filter(|w| *w != window);
                }
            }
            Some(id) if known && id >= MENU_WINDOW_SPACE => {
                let number = id - MENU_WINDOW_SPACE;
                let focused = position::foreground() == Some(window) || previous == Some(window);
                if let Err(message) = self.send_to_space(window, number) {
                    tracing::warn!("{message}");
                }
                // Into a hidden workspace it is minimized.
                refocus = if window.is_minimized() {
                    refocus.filter(|w| *w != window)
                } else if focused {
                    Some(window)
                } else {
                    refocus
                };
            }
            Some(id) if known && id >= MENU_MONITOR && self.bar_draggable(window) => {
                if let Some(monitor) = monitor_ids.get((id - MENU_MONITOR) as usize) {
                    self.send_to_monitor(window, monitor);
                    refocus = Some(window);
                }
            }
            _ => {}
        }
        // The task bar took the focus for its menu.
        let target = refocus.filter(|w| {
            w.exists() && !w.is_minimized() && w.cloak() == Cloak::None && !self.is_off_desktop(*w)
        });
        match target {
            Some(window) => {
                position::focus(window);
            }
            None if position::foreground().is_some_and(is_own_window) => {
                position::focus_shell();
            }
            None => {}
        }
        self.taskbars_dirty = true;
    }

    /// The entries of the submenu "Move to workspace" of a task bar entry:
    /// the workspaces (in workspace mode "zone" the groups) by number, the
    /// one `window` is in checked, and one more for a new one. `None`
    /// without workspaces, for a scratchpad and on the desktop of the
    /// private windows.
    fn window_space_entries(&self, window: Window) -> Option<Vec<MenuItem>> {
        if !self.spaces_enabled() || self.require_not_scratchpad(window).is_err() {
            return None;
        }
        let desktop = self.current_desktop();
        let private = self
            .privacy
            .as_ref()
            .and_then(|s| s.desktop.as_deref())
            .is_some_and(|d| d == desktop);
        if private {
            return None;
        }
        let label = |number: u32, name: Option<&str>| match name {
            Some(name) => format!("{number}: {name}"),
            None => number.to_string(),
        };
        // (number, label, hidden) of those shown and those hidden; empty
        // ones without a name on other desktops are of no use here.
        let useful =
            |key: &WsKey, windows: usize, named: bool| key.1 == desktop || windows > 0 || named;
        let mut spaces: Vec<(u32, String, bool)> = Vec::new();
        if self.zone_mode() {
            for (key, zone, group) in self.shown_groups() {
                let windows = self.workspaces[key].zones()[zone].tree.windows().len();
                if useful(key, windows, group.name.is_some()) {
                    let text = label(group.number, group.name.as_deref());
                    spaces.push((group.number, text, false));
                }
            }
        } else {
            for (key, ws) in &self.workspaces {
                if ws.number > 0 && useful(key, ws.windows().len(), ws.name.is_some()) {
                    spaces.push((ws.number, ws.label(), false));
                }
            }
        }
        for hidden in self.spaces.iter() {
            let ws = &hidden.workspace;
            let text = label(ws.number, ws.name.as_deref());
            spaces.push((ws.number, text, true));
        }
        spaces.sort_by_key(|(number, ..)| *number);
        spaces.dedup_by_key(|(number, ..)| *number);

        // The one the window is in now.
        let current = match self.workspace_of(window) {
            Some(key) if self.zone_mode() => self.workspaces[&key]
                .zone_of(window.id())
                .and_then(|zone| self.workspaces[&key].group(zone))
                .map(|g| g.number),
            Some(key) => Some(self.workspaces[&key].number),
            None => self.spaces.number_of(window.id()).or_else(|| {
                self.windows
                    .get(&window)
                    .and_then(|t| t.slot.as_ref())
                    .map(|slot| slot.number)
            }),
        };
        let mut entries: Vec<MenuItem> = spaces
            .into_iter()
            .map(|(number, text, hidden)| {
                let here = current == Some(number);
                MenuItem::Entry {
                    id: MENU_WINDOW_SPACE + number,
                    label: if hidden {
                        format!("{text} (hidden)")
                    } else {
                        text
                    },
                    checked: here,
                    enabled: !here,
                }
            })
            .collect();
        let new = spaces::lowest_free(self.numbers_in_use());
        if !entries.is_empty() {
            entries.push(MenuItem::Separator);
        }
        entries.push(MenuItem::entry(
            MENU_WINDOW_SPACE + new,
            format!("New workspace ({new})"),
        ));
        Some(entries)
    }

    /// Moves a window to another monitor: a tiled one into the workspace
    /// there, a floating one to the middle of it.
    fn send_to_monitor(&mut self, window: Window, monitor: &str) {
        let Some(area) = self
            .monitors
            .iter()
            .find(|m| m.id == monitor)
            .map(|m| m.work_area)
        else {
            return;
        };
        match self.workspace_of(window) {
            Some((on, _)) if on == monitor => {}
            Some((_, desktop)) => {
                self.untile(window);
                self.tile(window, Some(((monitor.to_owned(), desktop), None)));
            }
            None => {
                let rect = window.normal_rect();
                let (width, height) = (rect.width.min(area.width), rect.height.min(area.height));
                position::set_rect(
                    window,
                    Rect::new(
                        area.x + (area.width - width) / 2,
                        area.y + (area.height - height) / 2,
                        width,
                        height,
                    ),
                );
            }
        }
    }

    /// The wheel was turned over a task bar: over the entries of a stack it
    /// goes through its windows, towards the user to the next one.
    pub fn on_taskbar_wheel(&mut self, bar: usize, x: i32, steps: i32) {
        self.quiet_preview();
        let hit = self
            .taskbars
            .iter()
            .find(|s| s.id == bar)
            .and_then(|s| s.bar.hit_at(x));
        let window = match hit {
            Some(BarHit::Task(window)) => window,
            // Up: louder.
            Some(BarHit::Indicator(IndicatorKind::Volume)) => {
                return self
                    .modules
                    .change_volume(steps.clamp(-10, 10) * VOLUME_STEP);
            }
            _ => return,
        };
        let Some(key) = self.workspace_of(window) else {
            return;
        };
        let id = window.id();
        let forward = steps < 0;
        let ws = self.workspaces.get_mut(&key).expect("exists");
        let mut front = None;
        for _ in 0..steps.unsigned_abs().min(8) {
            front = ws
                .with_tree(id, |tree, _, _| tree.cycle_stack(id, forward))
                .flatten();
        }
        if let Some(front) = front {
            self.apply(&key);
            position::focus(Window::from_id(front));
            self.taskbars_dirty = true;
        }
    }

    /// The pointer moved over a task bar (`x` relative to it) or left it.
    /// Resting on the entry of a window shows a live picture of it (with
    /// `taskbar.preview`), resting on an indicator its reading in words;
    /// once one is shown, the next one follows the pointer at once.
    pub fn on_taskbar_hover(&mut self, bar: usize, x: Option<i32>) {
        if self.bar_drag.is_some() {
            return;
        }
        let hit = x.and_then(|x| {
            self.taskbars
                .iter()
                .find(|s| s.id == bar)
                .and_then(|s| s.bar.hit_at(x))
        });
        let pictures = self.config.config.taskbar.preview;
        let target = match hit {
            Some(BarHit::Task(window) | BarHit::Close(window)) if pictures => {
                Some((bar, Hover::Task(window)))
            }
            Some(BarHit::Indicator(kind)) => Some((bar, Hover::Indicator(kind))),
            _ => None,
        };
        if target == self.hover {
            return;
        }
        let showing = self.preview.as_ref().is_some_and(|p| p.source().is_some())
            || self.tooltip.is_visible();
        match target {
            None => self.hide_preview(),
            Some(_) if showing => {
                self.hover = target;
                self.show_preview();
            }
            Some(_) => {
                self.hover = target;
                self.timers.set(HOVER_TIMER, HOVER_MS);
            }
        }
    }

    /// Shows the picture of the window whose entry the pointer rests on,
    /// or the reading of the indicator.
    fn show_preview(&mut self) {
        self.timers.kill(HOVER_TIMER);
        let Some((bar, hover)) = self.hover else {
            return;
        };
        let window = match hover {
            Hover::Task(window) => window,
            Hover::Indicator(kind) => return self.show_reading(bar, kind),
        };
        self.tooltip.hide();
        if self.is_hidden_private(window) {
            return self.hide_preview();
        }
        let place = self.taskbars.iter().find(|s| s.id == bar).and_then(|slot| {
            let monitor = self.monitors.iter().find(|m| m.id == slot.monitor)?;
            Some((slot.bar.task_rect(window)?, monitor.rect, monitor.dpi))
        });
        let Some((anchor, bounds, dpi)) = place else {
            return self.hide_preview();
        };
        if self.preview.is_none() {
            match Preview::new() {
                Ok(preview) => self.preview = Some(preview),
                Err(e) => tracing::warn!("Window preview is not available: {e:#}"),
            }
        }
        let background = self.config.config.appearance.zone_color;
        if let Some(preview) = &mut self.preview {
            preview.show(window, anchor, bounds, dpi, background);
        }
    }

    /// Shows the reading of indicator `kind` of bar `bar` below it.
    fn show_reading(&mut self, bar: usize, kind: IndicatorKind) {
        if let Some(preview) = &mut self.preview {
            preview.hide();
        }
        let text = self
            .status
            .iter()
            .find(|(indicator, _)| indicator.kind() == kind)
            .map(|(indicator, _)| indicator.describe());
        let place = self.taskbars.iter().find(|s| s.id == bar).and_then(|slot| {
            let monitor = self.monitors.iter().find(|m| m.id == slot.monitor)?;
            Some((slot.bar.indicator_rect(kind)?, monitor.rect, monitor.dpi))
        });
        let (Some(text), Some((anchor, bounds, dpi))) = (text, place) else {
            return self.tooltip.hide();
        };
        let background = self.config.config.appearance.zone_color;
        if let Err(e) = self.tooltip.show(&text, anchor, bounds, dpi, background) {
            tracing::warn!("Reading not shown: {e:#}");
        }
    }

    /// Takes the picture away until the pointer rests on an entry again.
    fn hide_preview(&mut self) {
        self.timers.kill(HOVER_TIMER);
        self.hover = None;
        if let Some(preview) = &mut self.preview {
            preview.hide();
        }
        self.tooltip.hide();
    }

    /// Takes the picture away while the pointer stays where it is, e.g.
    /// after a click: it only comes back for another entry.
    fn quiet_preview(&mut self) {
        self.timers.kill(HOVER_TIMER);
        if let Some(preview) = &mut self.preview {
            preview.hide();
        }
        self.tooltip.hide();
    }

    /// While a window is dragged by its entry: its picture below the
    /// pointer (with `taskbar.preview`), on the monitor the pointer is on.
    fn show_drag_preview(&mut self, window: Window, x: i32, y: i32) {
        if !self.config.config.taskbar.preview || self.is_hidden_private(window) {
            return;
        }
        let Some((bounds, dpi)) = self
            .monitors
            .iter()
            .find(|m| m.rect.contains_point(x, y))
            .map(|m| (m.rect, m.dpi))
        else {
            return self.quiet_preview();
        };
        if self.preview.is_none() {
            match Preview::new() {
                Ok(preview) => self.preview = Some(preview),
                Err(e) => tracing::warn!("Window preview is not available: {e:#}"),
            }
        }
        // Clear of the pointer, which is about as high as this.
        let anchor = Rect::new(x - 1, y - scale_px(4, dpi), 2, scale_px(28, dpi));
        let background = self.config.config.appearance.zone_color;
        if let Some(preview) = &mut self.preview {
            preview.show(window, anchor, bounds, dpi, background);
        }
    }

    /// A window is dragged by its entry in a task bar (`from`: where the
    /// drag began, relative to bar `bar`) and is now at `x`/`y` on the
    /// screen. Over a task bar, also that of another monitor, the target is
    /// marked and the zones show where the window would go; `dropped` puts
    /// it there:
    ///
    /// - on the entry of a stacked window: into that stack, before or after
    ///   it,
    /// - on the entry of another tiled window: left or right of it, or in
    ///   the middle into a stack with it,
    /// - on free room: into the zone below,
    /// - on a desktop button: to that desktop.
    pub fn on_taskbar_dragged(&mut self, bar: usize, from: i32, x: i32, y: i32, dropped: bool) {
        if self.bar_drag.is_none() {
            // Resolved once: the bars are redrawn while the drag goes on.
            let hit = self
                .taskbars
                .iter()
                .find(|s| s.id == bar)
                .and_then(|s| s.bar.hit_at(from));
            let window = match hit {
                Some(BarHit::Task(window)) if self.bar_draggable(window) => window,
                // Nothing to drag there: a click with an unsteady hand.
                _ if dropped => return self.on_taskbar_clicked(bar, from, MouseButton::Left),
                _ => return,
            };
            self.bar_drag = Some(BarDrag {
                window,
                drop: None,
                mark: None,
            });
            self.taskbars_dirty = true;
            self.quiet_preview();
        }
        let window = self.bar_drag.as_ref().expect("set above").window;
        let (drop, mark) = self.bar_drop_at(window, x, y).unzip();
        if dropped {
            self.on_taskbar_drag_canceled();
            match drop {
                Some(drop) => self.bar_drop(window, drop),
                // Back on its own entry: a click with an unsteady hand.
                None if self.bar_entry_at(x, y) == Some(window) => self.activate(window),
                None => {}
            }
            return;
        }
        self.show_drag_preview(window, x, y);
        let drag = self.bar_drag.as_mut().expect("set above");
        if drag.drop != drop || drag.mark != mark {
            drag.drop = drop.clone();
            drag.mark = mark;
            match drop {
                Some(BarDrop::Zone(key, target)) => self.show_zones(&key, Some((window, target))),
                _ => self.hide_zones(),
            }
            self.taskbars_dirty = true;
        }
    }

    /// The drag along the task bars is over; nothing is moved.
    pub fn on_taskbar_drag_canceled(&mut self) {
        if self.bar_drag.take().is_some() {
            self.hide_preview();
            self.hide_zones();
            self.taskbars_dirty = true;
        }
    }

    /// The window whose task bar entry is at a point on the screen.
    fn bar_entry_at(&self, x: i32, y: i32) -> Option<Window> {
        let slot = self
            .taskbars
            .iter()
            .find(|s| s.bar.strip().is_some_and(|r| r.contains_point(x, y)))?;
        match slot.bar.spot_at(x)? {
            Spot::Task { window, .. } => Some(window),
            _ => None,
        }
    }

    /// Windows that can be dragged by their entry: not minimized ones,
    /// which are not arranged while they are.
    fn bar_draggable(&self, window: Window) -> bool {
        self.windows.get(&window).is_some_and(|tracked| {
            tracked.mode != Mode::Scratchpad && !tracked.minimized && !window.is_minimized()
        })
    }

    /// What dropping `window` at a point on the screen would do, and how
    /// which task bar marks it. `None` away from the task bars and where
    /// nothing would change.
    fn bar_drop_at(
        &mut self,
        window: Window,
        x: i32,
        y: i32,
    ) -> Option<(BarDrop, (usize, DropMark))> {
        let slot = self
            .taskbars
            .iter()
            .find(|s| s.bar.strip().is_some_and(|r| r.contains_point(x, y)))?;
        let (bar, monitor) = (slot.id, slot.monitor.clone());
        let spot = slot.bar.spot_at(x)?;
        let key = (monitor, self.current_desktop());
        let tiled = |other: Window| {
            self.workspaces
                .get(&key)
                .is_some_and(|ws| ws.contains(other.id()))
        };
        match spot {
            Spot::Desktop(index) => {
                let current = self.desktop_ids.iter().position(|d| *d == key.1);
                // The button after the last desktop creates one, as a click
                // on it does; an outdated button must not create more.
                let possible = self.desktop_control
                    && Some(index) != current
                    && index <= self.desktop_ids.len();
                possible.then_some((BarDrop::Desktop(index), (bar, DropMark::Desktop(index))))
            }
            Spot::Space(number) => {
                let current = self
                    .workspace_of(window)
                    .map(|k| self.workspaces[&k].number);
                (current != Some(number))
                    .then_some((BarDrop::Space(number), (bar, DropMark::Space(number))))
            }
            Spot::Task { window: other, .. } if other == window => None,
            Spot::Task {
                window: other,
                permille,
            } if tiled(other) => {
                let ws = &self.workspaces[&key];
                // By the window, not by where its entry is: entries of a
                // zone without room sit above a neighbor.
                let zone = ws.zone_of(other.id())?;
                // In a stack zone also a window that is alone there.
                let stacked = ws.zones()[zone].mode == ZoneMode::Stack
                    || ws
                        .placements()
                        .iter()
                        .any(|p| p.id == other.id() && p.stacked);
                let (side, mark) = match permille {
                    p if stacked && p < 500 => (
                        DropSide::StackBeside { after: false },
                        DropMark::Before(other),
                    ),
                    _ if stacked => (
                        DropSide::StackBeside { after: true },
                        DropMark::After(other),
                    ),
                    p if p < 333 => (DropSide::Edge(Direction::Left), DropMark::Before(other)),
                    p if p >= 667 => (DropSide::Edge(Direction::Right), DropMark::After(other)),
                    _ => (DropSide::Stack, DropMark::Onto(other)),
                };
                let target = DropTarget {
                    zone,
                    beside: Some((other.id(), side)),
                };
                Some((BarDrop::Zone(key, target), (bar, mark)))
            }
            // Free room, or the entry of a window that is not tiled: into
            // the zone below; of zones on top of each other the upper one.
            Spot::Task { .. } | Spot::Free => {
                let ws = self.workspace_mut(&key);
                let (zone, rect) = ws
                    .zones()
                    .iter()
                    .enumerate()
                    .filter(|(_, z)| (z.rect.x..z.rect.right()).contains(&x))
                    .min_by_key(|(_, z)| z.rect.y)
                    .map(|(i, z)| (i, z.rect))?;
                if ws.zone_of(window.id()) == Some(zone) {
                    return None;
                }
                let mark = DropMark::Span {
                    left: rect.x,
                    right: rect.right(),
                };
                let target = DropTarget { zone, beside: None };
                Some((BarDrop::Zone(key, target), (bar, mark)))
            }
        }
    }

    fn bar_drop(&mut self, window: Window, drop: BarDrop) {
        if !self.bar_draggable(window) {
            return;
        }
        tracing::debug!(hwnd = window.id(), ?drop, "Dropped on a task bar");
        match drop {
            BarDrop::Desktop(index) => {
                if let Err(e) = self.send_to_desktop(window, index) {
                    tracing::warn!("{e}");
                }
            }
            BarDrop::Space(number) => {
                if let Err(e) = self.send_to_space(window, number) {
                    tracing::warn!("{e}");
                }
            }
            BarDrop::Zone(key, target) => {
                let before = window.normal_rect();
                self.drop_into(window, before, &key, target);
                // `apply` leaves maximized windows alone.
                if window.is_maximized() {
                    self.unmaximize_into_tile(window);
                }
                position::focus(window);
            }
        }
    }

    pub fn on_timer(&mut self, id: usize) {
        match id {
            DRAG_TIMER => self.drag_tick(),
            DRIFT_TIMER => self.correct_drift(),
            HINT_TIMER => self.end_hints(),
            LAUNCHER_TIMER => self.slide_launcher(),
            CLOCK_TIMER => {
                self.arm_clock();
                self.taskbars_dirty = true;
            }
            STATUS_TIMER => self.read_status(),
            HOVER_TIMER => self.show_preview(),
            INDICATOR_TIMER => {
                let gone: Vec<Window> = self
                    .indicators
                    .keys()
                    .copied()
                    .filter(|w| !w.exists() || !w.is_visible())
                    .collect();
                for window in gone {
                    self.drop_indicator(window);
                }
            }
            RESTORE_TIMER => {
                self.timers.kill(RESTORE_TIMER);
                // No monitor read came: placed as they are now. While the
                // monitors are changing, the read places them.
                if !self.settling {
                    self.with_batched_apply(|wm| {
                        let restored = wm.reconcile_minimized(false);
                        wm.place_restored(restored);
                    });
                }
            }
            PRIVACY_TIMER => {
                self.timers.kill(PRIVACY_TIMER);
                if !self.wants_privacy() {
                    self.end_privacy();
                }
            }
            DESKTOP_FOCUS_TIMER => {
                self.timers.kill(DESKTOP_FOCUS_TIMER);
                self.focus_on_desktop();
            }
            SPACE_TIMER => self.settle_spaces(),
            FLASH_TIMER => {
                self.timers.kill(FLASH_TIMER);
                if self.drag.is_none() {
                    self.hide_zones();
                }
            }
            _ => {}
        }
    }

    /// Re-read the monitors (connected, disconnected, taskbar moved, scaling
    /// changed) and rearrange everything. Returns whether a monitor was
    /// connected or disconnected (not at the first call).
    pub fn refresh_monitors(&mut self) -> MonitorsRefreshed {
        // Its monitor may be gone.
        self.end_launcher(false);
        // The setup as Tessera arranged it, before anything here moves:
        // windows that Windows moved off a monitor that is gone are still
        // in its trees, and those it minimized are at their slots.
        self.learn_setup();
        let was_settling = std::mem::take(&mut self.settling);
        let (mut monitors, cast, registry) = self.read_monitors();
        let first = self.monitors.is_empty();
        if registry.is_empty() && (first || !self.registry.is_empty()) {
            // Monitors are then known by their port only.
            tracing::warn!("Registered monitors not readable");
        } else if registry.len() != self.registry.len() {
            tracing::info!(count = registry.len(), "Registered monitors read");
        }
        self.registry = registry;
        let ids = |list: &[Monitor]| {
            let mut ids: Vec<String> = list.iter().map(|m| m.id.clone()).collect();
            ids.sort_unstable();
            ids
        };
        let ids_changed = !self.monitors.is_empty() && ids(&monitors) != ids(&self.monitors);
        // Monitors that were just connected, and whether one came or went
        // at all: the same monitors under new identifiers (the laptop panel
        // while the lid is closed) are no change of the setup.
        let (fresh, connections_changed) = if ids_changed {
            self.follow_monitor_ids(&monitors)
        } else {
            (Vec::new(), false)
        };
        self.dock_taskbars(&monitors);
        self.reserve_strips(&mut monitors);
        if monitors != self.monitors || cast != self.cast_monitors {
            for m in &monitors {
                tracing::info!(
                    id = m.id,
                    path = m.path.as_deref().filter(|p| *p != m.id).unwrap_or("-"),
                    name = m.name,
                    model = m.model.as_deref().unwrap_or("-"),
                    internal = m.internal,
                    rect = ?m.rect,
                    work_area = ?m.work_area,
                    dpi = m.dpi,
                    primary = m.primary,
                    cast = m.cast,
                    "Monitor"
                );
            }
            for m in &cast {
                tracing::info!(
                    id = m.id,
                    rect = ?m.rect,
                    "Miracast screen, left alone (general.miracast_screens)"
                );
            }
            self.monitors = monitors;
        }
        self.adopt_saved();
        // A screen that is left alone from now on keeps its windows where
        // they are, instead of moving them like those of a monitor that is
        // gone.
        let left_alone: Vec<WsKey> = self
            .workspaces
            .keys()
            .filter(|key| cast.iter().any(|m| m.id == key.0))
            .cloned()
            .collect();
        for key in left_alone {
            let ws = self.workspaces.remove(&key).expect("exists");
            self.cast_windows
                .extend(ws.windows().into_iter().map(Window::from_id));
        }
        self.cast_monitors = cast;
        // Opportunity to sync the cached desktop: a desktop switch whose
        // event got lost (standby, Explorer restart) would otherwise go
        // unnoticed until the next switch.
        self.desktop_cache = vdesk::current_desktop().unwrap_or_default();
        self.read_desktops();
        for m in &self.monitors {
            if let Some(model) = &m.model {
                self.monitor_models.insert(m.id.clone(), model.clone());
            }
        }
        let mut windows_returned = false;
        self.with_batched_apply(|wm| {
            let restored = wm.reconcile_minimized(was_settling);
            let entered = wm.enter_setup(false);
            windows_returned = wm.unpark(&fresh);
            wm.relayout_workspaces();
            if entered {
                wm.restore_setup_workspaces(&fresh);
            }
            wm.place_restored(restored);
            // Back from a screen that is left alone (or that is gone).
            let back: Vec<Window> = wm
                .cast_windows
                .iter()
                .copied()
                .filter(|w| !wm.on_cast_screen(*w))
                .collect();
            for window in back {
                wm.cast_windows.remove(&window);
                wm.tile_if_tiled(window);
            }
        });
        self.settle_minimized.clear();
        let casting = self
            .monitors
            .iter()
            .chain(&self.cast_monitors)
            .any(|m| m.cast);
        if casting != self.casting {
            tracing::info!(casting, "Miracast");
            self.casting = casting;
            self.sharing_changed();
        }
        MonitorsRefreshed {
            connections_changed,
            windows_returned,
        }
    }

    /// The monitor setup is changing; [`Wm::refresh_monitors`] follows once
    /// it has settled. Until then, windows that Windows moves around are
    /// not put back on tiles that are about to change.
    pub fn displays_settling(&mut self) {
        if !self.settling {
            self.settle_focus = self.focused();
        }
        self.settling = true;
    }

    /// The monitors Tessera arranges and the Miracast screens it leaves
    /// alone. All of them are arranged if all are cast ("second screen
    /// only"), or if `general.miracast_screens` says so.
    fn read_monitors(&self) -> (Vec<Monitor>, Vec<Monitor>, Vec<RegisteredMonitor>) {
        let registry = monitor::registered();
        let monitors = monitor::enumerate_with(&registry);
        if self.config.config.general.miracast_screens || monitors.iter().all(|m| m.cast_only) {
            return (monitors, Vec::new(), registry);
        }
        let (arranged, cast) = monitors.into_iter().partition(|m| !m.cast_only);
        (arranged, cast, registry)
    }

    /// Is the window on a Miracast screen that Tessera leaves alone?
    fn on_cast_screen(&self, window: Window) -> bool {
        if self.cast_monitors.is_empty() {
            return false;
        }
        let handle = monitor::handle_for_window(window);
        self.cast_monitors.iter().any(|m| m.handle == handle)
    }

    /// Tiles a window that should be tiled but is not, e.g. back from a
    /// Miracast screen.
    fn tile_if_tiled(&mut self, window: Window) {
        let tile = self
            .windows
            .get(&window)
            .is_some_and(|t| t.mode == Mode::Tiled && !t.minimized);
        if tile && self.workspace_of(window).is_none() && window.cloak() == Cloak::None {
            self.tile(window, None);
        }
    }

    /// Monitors that are still connected but have a new identifier (device
    /// path not known yet right after docking, or known again; another
    /// port) keep their workspaces: they are renamed instead of being
    /// treated as removed, which would pile their windows onto the primary
    /// monitor. Returns the identifiers of the monitors that were not there
    /// before, and whether a monitor was connected or disconnected at all.
    fn follow_monitor_ids(&mut self, monitors: &[Monitor]) -> (Vec<String>, bool) {
        let old: Vec<MonitorKey<'_>> = self.monitors.iter().map(Monitor::key).collect();
        let new: Vec<MonitorKey<'_>> = monitors.iter().map(Monitor::key).collect();
        let matched = pair_monitors(&self.monitors, monitors);
        let connections_changed = came_or_went(&matched, monitors.len());
        let fresh: Vec<String> = monitors
            .iter()
            .enumerate()
            .filter(|(j, n)| match matched.iter().position(|m| *m == Some(*j)) {
                None => true,
                // There before, but under a stand-in name and without a
                // model: only now it can be told which monitor it is.
                Some(i) => self.monitors[i].model.is_none() && n.model.is_some(),
            })
            .map(|(_, n)| n.id.clone())
            .collect();
        let renames: Vec<(String, String)> = matched
            .into_iter()
            .zip(&old)
            .filter_map(|(j, o)| Some((o.id.to_owned(), new[j?].id.to_owned())))
            .filter(|(from, to)| from != to)
            .collect();
        for (from, to) in renames {
            tracing::info!(from, to, "Monitor has a new identifier");
            let keys: Vec<WsKey> = self
                .workspaces
                .keys()
                .filter(|k| k.0 == from)
                .cloned()
                .collect();
            for key in keys {
                let target = (to.clone(), key.1.clone());
                if !self.workspaces.contains_key(&target) {
                    let ws = self.workspaces.remove(&key).expect("exists");
                    self.workspaces.insert(target, ws);
                }
            }
            for slot in &mut self.scratch {
                if slot.monitor.as_deref() == Some(from.as_str()) {
                    slot.monitor = Some(to.clone());
                }
            }
            if !self.taskbars.iter().any(|slot| slot.monitor == to) {
                for slot in &mut self.taskbars {
                    if slot.monitor == from {
                        slot.monitor.clone_from(&to);
                    }
                }
            }
            for pending in &mut self.pending {
                if pending.monitor == from {
                    pending.monitor.clone_from(&to);
                }
            }
            for tracked in self.windows.values_mut() {
                for slot in [&mut tracked.slot, &mut tracked.home].into_iter().flatten() {
                    if slot.key.0 == from {
                        slot.key.0.clone_from(&to);
                    }
                }
            }
            self.parked.monitor_renamed(&from, &to);
            self.spaces.rename_monitor(&from, &to);
            for saved in &mut self.space_reserve {
                if saved.workspace.monitor == from {
                    saved.workspace.monitor.clone_from(&to);
                }
            }
            // What is remembered under the identifier follows it, unless
            // one of the two is a GDI name that only stands in for it.
            let stand_in = |id: &str| id.starts_with(r"\\.\");
            if !stand_in(&from) && !stand_in(&to) {
                self.store.rename_monitor(&from, &to);
                for w in self
                    .saved
                    .workspaces
                    .iter_mut()
                    .filter(|w| w.monitor == from)
                {
                    w.monitor.clone_from(&to);
                }
                if let Some(setup) = &mut self.setup
                    && setup.contains(&from)
                {
                    *setup = setup_key(
                        setup
                            .iter()
                            .map(|m| if *m == from { to.as_str() } else { m.as_str() }),
                    );
                }
            }
        }
        (fresh, connections_changed)
    }

    /// After reloading the configuration: apply rules, gaps and layouts.
    /// Returns what reading the monitors found if they had to be read again
    /// (Miracast screens arranged or left alone now).
    pub fn config_changed(&mut self) -> Option<MonitorsRefreshed> {
        let mut refreshed = None;
        self.end_hints();
        self.end_launcher(false);
        if !self.spaces_enabled() && !self.spaces.is_empty() {
            self.dissolve_spaces();
        }
        let mode = effective_space_mode(&self.config);
        if mode != self.space_mode {
            self.change_space_mode(mode);
        }
        // The task bars show the desktop buttons or a label anew, and other
        // indicators or modules.
        self.taskbars_dirty = true;
        self.arm_status();
        // The pictures and the attention marks may have been switched off.
        self.hide_preview();
        if !self.config.config.taskbar.attention && !self.attention.is_empty() {
            self.attention.clear();
            self.taskbars_dirty = true;
        }
        // Other windows or another way of hiding them: shown and hidden
        // anew. Other programs or `auto`: decided anew.
        let settings = &self.config.config.privacy;
        if self
            .privacy
            .as_ref()
            .is_some_and(|s| s.settings != (settings.hide, settings.windows.clone()))
        {
            self.end_privacy();
        }
        // While the displays are changing, they are read once that is over.
        if !self.settling
            && self
                .monitors
                .iter()
                .chain(&self.cast_monitors)
                .any(|m| m.cast_only)
        {
            refreshed = Some(self.refresh_monitors());
        }
        self.scan_indicators();
        let ignored: Vec<Window> = self
            .windows
            .iter_mut()
            .filter_map(|(window, tracked)| {
                tracked.rule = self.config.rules.find(props(tracked));
                (tracked.mode != Mode::Scratchpad
                    && tracked.rule.as_ref().is_some_and(|r| r.ignore))
                .then_some(*window)
            })
            .collect();
        self.with_batched_apply(|wm| {
            for window in ignored {
                wm.release(window, WindowEvent::Hidden);
            }
            wm.sync_scratchpads();
            // The border's color or on/off state may have changed.
            if let Some(old) = wm.border.take() {
                position::set_border_color(old, None);
            }
            wm.update_border(wm.focused());
            // Task bars switched on or off, or their height changed. A strip
            // that was given back shows up in the work area once Windows
            // reports the change.
            let mut monitors = std::mem::take(&mut wm.monitors);
            wm.dock_taskbars(&monitors);
            wm.reserve_strips(&mut monitors);
            wm.monitors = monitors;
            wm.relayout_workspaces();
        });
        refreshed
    }

    /// Runs `f` as a batch phase: within it, `apply` only records the affected
    /// workspaces, and at the end each one is arranged exactly once. Without
    /// this, e.g. inserting n windows at startup would reposition all previous
    /// ones every time (n² moves, visible shuffling).
    /// Nested calls belong to the outer batch phase.
    pub fn with_batched_apply<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        if self.batch.is_some() {
            return f(self);
        }
        self.batch = Some(Batch::default());
        let result = f(self);
        let batch = self.batch.take().unwrap_or_default();
        for key in &batch.keys {
            self.apply(key);
        }
        for window in batch.unmaximize {
            self.unmaximize_into_tile(window);
        }
        result
    }

    /// On exit: reset tiled windows to their original state.
    pub fn shutdown(&mut self) {
        self.end_privacy();
        self.end_hints();
        self.end_launcher(false);
        self.hide_zones();
        for slot in &mut self.bars {
            slot.bar.hide();
        }
        // Gives their strips back to Windows.
        self.taskbars.clear();
        self.timers.kill(CLOCK_TIMER);
        self.timers.kill(STATUS_TIMER);
        if let Some(old) = self.border.take() {
            position::set_border_color(old, None);
        }
        if !self.config.config.general.restore_on_exit {
            return;
        }
        for (window, tracked) in &self.windows {
            if tracked.mode == Mode::Tiled
                && !tracked.minimized
                && let Some(original) = tracked.original
            {
                restore(*window, self.on_screen(original));
            }
        }
    }

    // ----- Management ---------------------------------------------------------

    /// Takes a window under management if it is suitable, and tiles it if
    /// applicable.
    fn manage(&mut self, window: Window) {
        if self.windows.contains_key(&window) {
            return;
        }
        if let Err(reason) = window.manageable() {
            tracing::trace!(hwnd = window.id(), "not managed: {reason}");
            return;
        }
        if window.cloak() == Cloak::OtherDesktop && !self.is_on_other_desktop(window) {
            tracing::trace!(hwnd = window.id(), "not managed: hidden by the shell");
            return;
        }
        let mut tracked = Tracked {
            exe: window.exe(),
            class: window.class(),
            title: window.title(),
            rule: None,
            mode: Mode::Tiled,
            minimized: window.is_minimized(),
            maximized: window.is_maximized(),
            original: None,
            drift: None,
            slot: None,
            home: None,
            space_change: None,
            fresh: !self.adopting,
            adopted: self.adopting,
            min_size: window
                .min_size()
                .map(|(width, height)| MinSize::new(width, height)),
        };
        tracked.rule = self.config.rules.find(props(&tracked));
        if let Some(index) = self.config.scratchpads.find(props(&tracked))
            && self.scratchpad_window(index).is_none()
        {
            tracked.mode = Mode::Scratchpad;
            self.windows.insert(window, tracked);
            let show = !self.adopting;
            self.claim_scratchpad(index, window, show);
            return;
        }
        if tracked.rule.as_ref().is_some_and(|r| r.ignore) {
            tracing::debug!(hwnd = window.id(), exe = tracked.exe, "ignored by rule");
            return;
        }
        let general = &self.config.config.general;
        // Tessera's own windows (the shortcuts window) float unless a rule
        // says otherwise.
        let floats = tracked.rule.as_ref().is_some_and(|r| r.float)
            || (general.float_fixed_size && !window.is_resizable())
            || !general.auto_tile
            || (tracked.rule.is_none() && is_own_window(window));
        if !window.can_be_moved() {
            tracing::info!(
                hwnd = window.id(),
                exe = tracked.exe,
                "Window runs with administrator rights and cannot be moved \
                 (start Tessera as administrator for that)"
            );
            tracked.mode = Mode::Floating;
        }
        if floats {
            tracked.mode = Mode::Floating;
        }
        // Tiled later by hand, it stays where it is.
        if tracked.mode == Mode::Floating {
            tracked.fresh = false;
        }
        // Titles can contain private data (mail subjects, document names), so they
        // only appear in the log at debug level.
        tracing::info!(
            hwnd = window.id(),
            exe = tracked.exe,
            class = tracked.class,
            mode = ?tracked.mode,
            "window managed"
        );
        tracing::debug!(hwnd = window.id(), title = tracked.title, "window title");
        let tile = tracked.mode == Mode::Tiled && !tracked.minimized;
        let private = self.privacy.is_some() && self.config.privacy.is_private(props(&tracked));
        self.windows.insert(window, tracked);
        if tile {
            self.tile(window, None);
        }
        // Opened while the private windows are hidden.
        if private {
            let place = self.place_of(window);
            self.hide_private(window, place);
        }
    }

    /// The connected monitor that a rule's `monitor` names (the first that
    /// fits), as `[[monitors]]` entries find theirs.
    fn monitor_matching(&self, wanted: &MonitorMatch) -> Option<String> {
        self.monitors
            .iter()
            .find(|m| {
                let model = m.model.as_deref().or_else(|| model_of(&m.id));
                wanted.fits(model, serial_of(&m.id), m.internal)
            })
            .map(|m| m.id.clone())
    }

    /// A window that just opened goes to the workspace its rule names, as
    /// `move-to-workspace` would send it: shown there if that workspace is
    /// shown, minimized with it if it is hidden.
    fn follow_rule_workspace(&mut self, window: Window) {
        let number = self
            .windows
            .get(&window)
            .and_then(|t| t.rule.as_ref())
            .and_then(|r| r.workspace);
        let Some(number) = number else {
            return;
        };
        if self.spaces_on().is_err() {
            return;
        }
        match self.send_to_space(window, number) {
            Ok(()) => tracing::info!(hwnd = window.id(), number, "Sent to workspace by rule"),
            Err(e) => tracing::info!(hwnd = window.id(), number, "Rule's workspace: {e}"),
        }
    }

    fn release(&mut self, window: Window, cause: WindowEvent) {
        if self.foreground == Some(window) {
            self.foreground = None;
        }
        if self.border == Some(window) {
            self.border = None;
            position::set_border_color(window, None);
        }
        self.drifting.remove(&window);
        self.attention.remove(&window);
        self.desktop_focus.retain(|_, w| *w != window);
        self.focus_history.retain(|w| *w != window);
        self.parked.forget_window(window.id());
        if let Some(session) = &mut self.privacy {
            session.hidden.remove(&window);
        }
        self.private_places.remove(&window);
        self.cast_windows.remove(&window);
        if matches!(self.hover, Some((_, Hover::Task(w))) if w == window) {
            self.hide_preview();
        }
        if self.bar_drag.as_ref().is_some_and(|d| d.window == window) {
            self.on_taskbar_drag_canceled();
        }
        for slot in &mut self.scratch {
            if slot.window == Some(window) {
                slot.window = None;
            }
        }
        if self.config.config.restore.memory == Memory::Disk {
            self.remember_closed(window);
        }
        let Some(tracked) = self.windows.remove(&window) else {
            return;
        };
        tracing::info!(
            hwnd = window.id(),
            exe = tracked.exe,
            ?cause,
            "Window released"
        );
        self.untile(window);
        let id = window.id();
        // Minimized: its zone no longer keeps its room, in the workspace it
        // left, wherever that is now.
        if let Some(slot) = tracked.slot {
            match self.shown_place(slot.number) {
                Some((key, _)) => {
                    self.workspaces.get_mut(&key).expect("shown").remove(id);
                    self.apply(&key);
                }
                None => {
                    if let Some(hidden) = self.spaces.get_mut(slot.number) {
                        hidden.workspace.remove(id);
                    }
                }
            }
        }
        self.spaces.remove_window(id);
        self.spaces.drop_disposable();
    }

    /// Inserts a window into its workspace (or into `target`).
    /// Puts a window into a tiling tree; `target`: into that workspace
    /// (next to that window), otherwise where it belongs. Tiled for the
    /// first time while Tessera runs (also one that opened minimized and is
    /// restored now), it then goes to the workspace its rule names.
    fn tile(&mut self, window: Window, target: Option<(WsKey, Option<WindowId>)>) {
        let first_time = target.is_none()
            && !self.adopting
            && self
                .windows
                .get(&window)
                .is_some_and(|t| t.original.is_none());
        self.tile_here(window, target);
        if first_time
            && self
                .windows
                .get(&window)
                .is_some_and(|t| t.mode == Mode::Tiled)
        {
            self.follow_rule_workspace(window);
        }
    }

    fn tile_here(&mut self, window: Window, target: Option<(WsKey, Option<WindowId>)>) {
        if target.is_none() && self.on_cast_screen(window) {
            self.cast_windows.insert(window);
            return;
        }
        let Some(tracked) = self.windows.get_mut(&window) else {
            return;
        };
        tracked.drift = None;
        // The place it left when it was minimized; only on its own way
        // back, not when it is sent somewhere.
        let targeted = target.is_some();
        let slot = tracked.slot.take().filter(|_| !targeted);
        let first_time = tracked.original.is_none();
        let fresh = std::mem::take(&mut tracked.fresh) && !targeted;
        if first_time {
            // Rect in the restored state: on `MinimizeEnd` the window is still
            // minimized and would otherwise be at -32000/-32000.
            tracked.original = Some(Original {
                rect: window.normal_rect(),
                maximized: window.is_maximized(),
            });
        }
        let rule_zone = tracked
            .rule
            .as_ref()
            .and_then(|r| r.zone)
            .map(|z| usize::from(z) - 1);
        let rule_monitor = tracked.rule.as_ref().and_then(|r| r.monitor.clone());
        // A window that just opened: rule, scene, pointer, focus, main
        // screen. Others (restored, returning, there at the start) go by
        // where they are.
        let arrived = if fresh {
            self.arrival(window, rule_zone, rule_monitor)
        } else {
            None
        };
        let (key, next_to) = match (target, &arrived) {
            (Some(target), _) => target,
            (None, Some((key, _))) => (key.clone(), None),
            (None, None) => (self.key_for_window(window), None),
        };
        let arrived_zone = arrived.and_then(|(_, zone)| zone);
        // Back from hiding on its own desktop: to its old place.
        let back = self
            .private_places
            .get(&window)
            .filter(|p| p.key.1 == key.1)
            .cloned();
        if back.is_some() {
            self.private_places.remove(&window);
        }
        let (key, next_to) = match &back {
            Some(p) if self.area_for(&p.key.0).is_some() => (p.key.clone(), None),
            _ => (key, next_to),
        };
        // Its workspace may have moved to another monitor since; if
        // another one is shown in its place now, it has no place to go back
        // to.
        let slot = match slot {
            Some(mut slot) => {
                let zone_mode = self.zone_mode();
                if let Some((shown, zone)) = self.shown_place(slot.number) {
                    slot.key = shown;
                    // A group may have moved to another zone.
                    if let Some(zone) = zone {
                        slot.zone = zone;
                    }
                    Some(slot)
                } else if (zone_mode && self.spaces.get(slot.number).is_some())
                    || (!zone_mode
                        && self
                            .workspaces
                            .get(&slot.key)
                            .is_some_and(|ws| ws.number != slot.number))
                {
                    // Its workspace is hidden: it gives up its place there.
                    if let Some(hidden) = self.spaces.get_mut(slot.number) {
                        hidden.workspace.remove(window.id());
                        self.spaces.drop_disposable();
                    }
                    None
                } else {
                    Some(slot)
                }
            }
            None => None,
        };
        let maximized = window.is_maximized();
        let id = window.id();
        // Restored from being minimized, on the same desktop: back to its
        // tile, also if Windows restored it on another monitor, as long as
        // that of the tile is connected. If its zone was rearranged in the
        // meantime, at least into that zone.
        let usable = |slot: &Slot| {
            back.is_none()
                && slot.key.1 == key.1
                && (slot.key == key || self.area_for(&slot.key.0).is_some())
        };
        // Its tile is on a monitor that is gone (Windows minimized it when
        // that went away): where it is for now, back there later.
        let home = slot
            .as_ref()
            .filter(|slot| {
                back.is_none() && slot.key.1 == key.1 && self.area_for(&slot.key.0).is_none()
            })
            .cloned();
        if let Some(slot) = slot.as_ref().filter(|slot| !usable(slot)) {
            tracing::info!(
                hwnd = id,
                tile = slot.key.0,
                returns = home.is_some(),
                "Restored away from its tile, placed where it is"
            );
        }
        let slot = slot.filter(usable);
        if let Some(home) = home
            && let Some(tracked) = self.windows.get_mut(&window)
        {
            tracked.home = Some(home);
        }
        let key = slot.as_ref().map_or(key, |slot| slot.key.clone());
        let slot_zone = slot.map(|slot| slot.zone);
        if let Some(zone) = slot_zone {
            self.workspace_mut(&key);
            let ws = self.workspaces.get_mut(&key).expect("just created");
            if ws.put_back(id, zone) {
                self.apply(&key);
                if maximized {
                    self.unmaximize_inserted(window);
                }
                return;
            }
            tracing::info!(
                hwnd = id,
                zone,
                "Its zone was rearranged meanwhile, joins it"
            );
        }
        // Without a rule: the place from the last run, if the window was there.
        let saved_monitor = self.saved_monitor(&key.0, &key.1);
        let given = back
            .as_ref()
            .map(|p| p.zone)
            .or(slot_zone)
            .or(rule_zone)
            .or(arrived_zone);
        let saved = match given {
            Some(_) => None,
            // Only for a window that was there at the start (also one
            // minimized then and restored now), where it stands. One that
            // returns (restored, moved by the user, from a monitor that is
            // gone) would use up the place saved for another window of its
            // program; one that opens later goes where you are working.
            None if first_time && !targeted && self.windows[&window].adopted => {
                let tracked = &self.windows[&window];
                self.saved
                    .take_window(&saved_monitor, &key.1, props(tracked))
            }
            None => None,
        };
        // Tiled for the first time without its place here (opened on another
        // monitor, placed by a rule or a scene): its entry elsewhere on this
        // desktop is not left for another window of its program.
        if first_time && !targeted && saved.is_none() {
            let tracked = &self.windows[&window];
            self.saved.forget_window(&key.1, props(tracked));
        }
        let zone = given.or(saved.as_ref().map(|s| s.zone));
        self.workspace_mut(&key);
        let ws = self.workspaces.get_mut(&key).expect("just created");
        // Back into the stack it was in, next to the members that returned
        // before it and are still in that zone.
        let restored = saved.is_some() || self.adopting || back.is_some();
        let back_stack = back
            .and_then(|b| b.stack.map(|stack| (b.zone, stack)))
            .filter(|(zone, _)| *zone < ws.zones().len());
        let place = match back_stack {
            // With the others that were hidden, the one in front as before.
            Some((zone, stack)) => {
                let there = |member| ws.zone_of(member) == Some(zone);
                self.private_stacks
                    .join(key.clone(), zone, stack, id, there)
            }
            None => saved
                .and_then(|s| s.stack.map(|stack| (s.zone, stack)))
                .filter(|(zone, _)| *zone < ws.zones().len())
                .and_then(|(zone, stack)| {
                    let there = |member| ws.zone_of(member) == Some(zone);
                    self.restored_stacks
                        .join(key.clone(), zone, stack, id, there)
                })
                // Later on, e.g. restored from the task bar, the window was
                // asked for: it stays in front of its stack.
                .map(|place| StackPlace {
                    front: place.front.filter(|_| self.adopting),
                    ..place
                }),
        };
        if restored {
            // Also what was opened while Tessera was not running: nobody
            // put it into the stack that happens to come before it.
            ws.insert_restored(id, zone, next_to, place);
        } else {
            ws.insert(id, zone, next_to);
        }
        self.apply(&key);
        if maximized {
            self.unmaximize_inserted(window);
        }
    }

    /// `apply` leaves maximized windows alone; on insertion, however, the
    /// maximization is lifted (in a batch phase only at its end).
    fn unmaximize_inserted(&mut self, window: Window) {
        match &mut self.batch {
            Some(batch) => {
                if !batch.unmaximize.contains(&window) {
                    batch.unmaximize.push(window);
                }
            }
            None => self.unmaximize_into_tile(window),
        }
    }

    /// Lifts the maximization of a tiled window and puts it on its
    /// tile.
    fn unmaximize_into_tile(&mut self, window: Window) {
        if let Some(key) = self.workspace_of(window)
            && let Some(rect) = self.target_rect(&key, window.id())
        {
            position::set_rect(window, rect);
        }
    }

    fn untile(&mut self, window: Window) {
        if let Some(key) = self.workspace_of(window) {
            self.workspaces
                .get_mut(&key)
                .expect("exists")
                .remove(window.id());
            self.apply(&key);
        } else if let Some(number) = self.spaces.remove_window(window.id()) {
            // Out of a hidden workspace (made floating, a scratchpad now).
            tracing::debug!(
                hwnd = window.id(),
                workspace = number,
                "Window left a hidden workspace"
            );
            self.spaces.drop_disposable();
            self.taskbars_dirty = true;
        }
    }

    /// Turns a floating window into a tiled one (without inserting it).
    /// `before` is the rect it returns to when it is untiled.
    fn mark_tiled(&mut self, window: Window, before: Rect) {
        if let Some(tracked) = self.windows.get_mut(&window) {
            tracked.mode = Mode::Tiled;
            tracked.original.get_or_insert(Original {
                rect: before,
                maximized: false,
            });
        }
    }

    fn on_minimize(&mut self, window: Window, minimized: bool) {
        let settling = self.settling;
        let unread = !minimized && (settling || !self.on_known_monitor(window));
        let Some(tracked) = self.windows.get(&window) else {
            return;
        };
        // Minimized or restored with its workspace (see `put_on`), or so
        // shortly after that it cannot be told apart: a window that is
        // restored now is placed; one that the user minimized or restored
        // is seen to once the workspaces have settled (`settle_spaces`).
        if tracked.mode == Mode::Tiled
            && tracked
                .space_change
                .is_some_and(|t| t.elapsed() < SPACE_SETTLE)
        {
            // Restored and in front, of a workspace that was just hidden:
            // the user switched to it (Alt+Tab), its workspace is shown.
            if !minimized
                && position::foreground() == Some(window)
                && self.in_hidden_space(window)
                && self.show_space_of(window)
            {
                return;
            }
            if !minimized && let Some(key) = self.workspace_of(window) {
                self.apply(&key);
                self.space_restoring.remove(&window);
                self.focus_when_restored();
            }
            return;
        }
        let Some(tracked) = self.windows.get_mut(&window) else {
            return;
        };
        if tracked.minimized == minimized {
            // Restored later than its workspace was shown: Windows put it
            // where it was before, maybe on another monitor.
            if !minimized
                && tracked.mode == Mode::Tiled
                && let Some(key) = self.workspace_of(window)
            {
                self.apply(&key);
            }
            return;
        }
        // Restored while the monitors are changing (Windows brings back
        // what it minimized when their monitor went away) or onto a monitor
        // that has not been read yet: its tile may be on such a monitor.
        // It is placed once the monitors are read (`reconcile_minimized`).
        if unread && tracked.mode == Mode::Tiled {
            tracing::info!(
                hwnd = window.id(),
                exe = tracked.exe,
                reason = if settling {
                    "monitors changing"
                } else {
                    "monitor not read yet"
                },
                "Restored, placed once the monitors are read"
            );
            // While they are changing a read follows for sure; otherwise
            // the window does not wait for one for long.
            if !settling {
                self.timers.set(RESTORE_TIMER, RESTORE_FALLBACK_MS);
            }
            return;
        }
        tracing::debug!(hwnd = window.id(), minimized, "Minimized or restored");
        tracked.minimized = minimized;
        if tracked.mode == Mode::Scratchpad {
            self.on_scratchpad_minimize(window, minimized);
            return;
        }
        if tracked.mode != Mode::Tiled {
            return;
        }
        if minimized {
            if settling {
                self.settle_minimized.insert(window);
            }
            // Out of the tree, but its zone remembers the place: the window
            // returns to it when it is restored (see `tile`).
            if let Some(key) = self.workspace_of(window) {
                let zone_mode = self.zone_mode();
                let ws = self.workspaces.get_mut(&key).expect("exists");
                let monitor_number = ws.number;
                let zone = ws.take_out(window.id());
                // In workspace mode "zone": the group of its zone.
                let number = match zone.and_then(|z| ws.group(z)) {
                    Some(group) if zone_mode => group.number,
                    _ => monitor_number,
                };
                self.apply(&key);
                if let Some(tracked) = self.windows.get_mut(&window) {
                    tracked.slot = zone.map(|zone| Slot { key, zone, number });
                }
            }
        } else if !self.show_space_of(window) {
            self.tile(window, None);
        }
    }

    fn on_foreground(&mut self, window: Window) {
        self.hide_scratchpads_on_focus_loss(window);
        self.foreground = Some(window);
        if self.windows.contains_key(&window) {
            self.empty_focus = None;
        }
        self.attention.remove(&window);
        self.update_border(Some(window));
        self.note_desktop_focus(window);
        self.note_focus_history(window);
        let Some(key) = self.workspace_of(window) else {
            self.refresh_bars();
            return;
        };
        let ws = self.workspaces.get_mut(&key).expect("exists");
        ws.last_focus = Some(window.id());
        // Bring a hidden stack window to the front (e.g. via the taskbar).
        if ws
            .with_tree(window.id(), |tree, _, _| tree.activate(window.id()))
            .unwrap_or(false)
        {
            self.apply(&key);
        } else {
            // Update the z-order of the tab bars.
            self.refresh_bars();
        }
    }

    /// Remembers in which order managed windows had the focus; scratchpads
    /// do not count.
    fn note_focus_history(&mut self, window: Window) {
        if !self
            .windows
            .get(&window)
            .is_some_and(|t| t.mode != Mode::Scratchpad)
        {
            return;
        }
        self.focus_history.retain(|w| *w != window);
        self.focus_history.push(window);
        if self.focus_history.len() > FOCUS_HISTORY {
            self.focus_history.remove(0);
        }
    }

    /// Action `focus-last`: the window that had the focus before the
    /// current one, on this desktop; pressed again, back. Restores it if
    /// it is minimized and brings it to the front of its stack.
    fn focus_last(&mut self) -> Result<(), String> {
        let current = self.focused();
        let previous = self
            .focus_history
            .iter()
            .rev()
            .copied()
            .filter(|w| Some(*w) != current)
            .find(|w| w.exists() && self.is_switchable(*w))
            .ok_or("no window had the focus before on this desktop")?;
        self.activate(previous);
        Ok(())
    }

    /// Can `focus-last` or the launcher switch to the window? A managed
    /// window of the current desktop, no scratchpad. While the private
    /// windows are hidden (screen sharing), none of them: not the hidden
    /// ones, and not private ones that are not hidden either, so that
    /// switching never puts one on the shared screen.
    fn is_switchable(&self, window: Window) -> bool {
        let Some(tracked) = self.windows.get(&window) else {
            return false;
        };
        let private = self.privacy.is_some()
            && (self.is_hidden_private(window) || self.config.privacy.is_private(props(tracked)));
        tracked.mode != Mode::Scratchpad && !private && !self.is_on_other_desktop(window)
    }

    /// Remembers a managed window as the one last focused on its desktop.
    /// Scratchpads do not count: they follow the user from desktop to
    /// desktop.
    fn note_desktop_focus(&mut self, window: Window) {
        if !self
            .windows
            .get(&window)
            .is_some_and(|t| t.mode != Mode::Scratchpad)
        {
            return;
        }
        let desktop = match self.workspace_of(window) {
            Some((_, desktop)) => desktop,
            None => self
                .desktops
                .as_ref()
                .and_then(|d| d.window_desktop(window))
                .unwrap_or_else(|| self.current_desktop()),
        };
        self.desktop_focus.insert(desktop, window);
    }

    /// Is the window on another desktop than the current one? `false` for
    /// windows that are on all desktops or belong to the shell.
    fn is_off_desktop(&self, window: Window) -> bool {
        match self
            .desktops
            .as_ref()
            .and_then(|d| d.is_on_current_desktop(window))
        {
            Some(here) => !here,
            None => window.cloak() == Cloak::OtherDesktop,
        }
    }

    /// After a desktop switch the focus can stay behind on a window of the
    /// desktop that was left, above all when the switch did not come from
    /// the keyboard shortcuts of Windows: typing would then go to a window
    /// nobody sees. In that case the window that last had the focus on the
    /// current desktop gets it, otherwise one of the monitor in use, and on
    /// an empty desktop the desktop itself.
    fn focus_on_desktop(&mut self) {
        // The desktop having the focus is like no window having it: that is
        // how an empty desktop is left again.
        let foreground = position::foreground().filter(|w| !position::is_shell(*w));
        if foreground.is_some_and(|w| !self.is_off_desktop(w)) {
            return;
        }
        let desktop = self.current_desktop();
        let usable = |wm: &Self, window: Window| {
            wm.windows
                .get(&window)
                .is_some_and(|t| t.mode != Mode::Scratchpad && !t.minimized)
                && !window.is_minimized()
                && window.cloak() == Cloak::None
                && !wm.is_off_desktop(window)
        };
        let remembered = self
            .desktop_focus
            .get(&desktop)
            .copied()
            .filter(|w| usable(self, *w));
        let of_workspace = |wm: &Self, monitor: &str| {
            let ws = wm.workspaces.get(&(monitor.to_owned(), desktop.clone()))?;
            ws.last_focus
                .or_else(|| ws.placements().iter().find(|p| p.visible).map(|p| p.id))
                .map(Window::from_id)
                .filter(|w| usable(wm, *w))
        };
        let in_use = self.monitor_at_cursor().map(|m| m.id.clone());
        let target = remembered
            .or_else(|| in_use.and_then(|m| of_workspace(self, &m)))
            .or_else(|| self.monitors.iter().find_map(|m| of_workspace(self, &m.id)))
            .or_else(|| {
                // Floating windows; the lowest handle for a stable choice.
                self.windows
                    .keys()
                    .copied()
                    .filter(|w| usable(self, *w))
                    .min_by_key(|w| w.id())
            });
        match target {
            Some(window) => {
                tracing::debug!(hwnd = window.id(), "Focus follows to the current desktop");
                position::focus(window);
            }
            // Only away from a window that is not here; no window having
            // the focus is fine on an empty desktop.
            None if foreground.is_some() => {
                position::focus_shell();
            }
            None => {}
        }
    }

    /// Colors the border of the focused managed window and resets that of
    /// the previous one.
    fn update_border(&mut self, focused: Option<Window>) {
        let appearance = &self.config.config.appearance;
        let color = appearance
            .active_border
            .then_some(appearance.active_border_color);
        let target = focused
            .filter(|w| self.windows.contains_key(w))
            .filter(|_| color.is_some());
        if self.border == target {
            return;
        }
        if let Some(old) = self.border.take() {
            position::set_border_color(old, None);
        }
        if let (Some(window), Some(color)) = (target, color) {
            position::set_border_color(window, Some(color));
            self.border = Some(window);
        }
    }

    /// Window was moved to another desktop: it goes into the workspace of
    /// its monitor there. Only the desktop counts: where a tiled window is
    /// on the screen may lag behind its workspace (a workspace that is
    /// being moved to another monitor), its tile tells the monitor.
    fn follow_desktop(&mut self, window: Window) {
        let Some(current) = self.workspace_of(window) else {
            // Of a hidden workspace: it leaves it, and is tiled where it is
            // once it is restored.
            if self.spaces.contains(window.id()) {
                let desktop = self.key_for_window(window).1;
                let number = self.spaces.number_of(window.id());
                let location = number
                    .and_then(|n| self.spaces.get(n))
                    .map(|h| h.location.clone());
                // (Private windows are on a desktop of their own for now.)
                if location.is_some_and(|l| l.1 != desktop) && !self.is_hidden_private(window) {
                    self.spaces.remove_window(window.id());
                    self.spaces.drop_disposable();
                    tracing::info!(
                        hwnd = window.id(),
                        "Window of a hidden workspace moved to another desktop"
                    );
                }
            }
            return;
        };
        let desktop = self.key_for_window(window).1;
        if desktop != current.1 {
            let wanted = (current.0.clone(), desktop);
            self.untile(window);
            self.tile(window, Some((wanted, None)));
        }
    }

    // ----- Dragging with the mouse ----------------------------------------------

    fn on_drag_start(&mut self, window: Window) {
        // Scratchpads are moved freely and never dropped into a zone.
        if self
            .windows
            .get(&window)
            .is_none_or(|t| t.mode == Mode::Scratchpad)
        {
            return;
        }
        self.drag = Some(Drag {
            window,
            start: window.rect(),
            resizing: false,
        });
        self.timers.set(DRAG_TIMER, DRAG_INTERVAL_MS);
    }

    /// While dragging: show the zones as long as the key is held.
    fn drag_tick(&mut self) {
        let Some(drag) = &mut self.drag else {
            self.timers.kill(DRAG_TIMER);
            return;
        };
        let window = drag.window;
        if !drag.resizing {
            let now = window.rect();
            drag.resizing = now.is_resized_from(&drag.start);
            if drag.resizing {
                tracing::debug!(start = ?drag.start, ?now, "Drag is a resize");
            }
        }
        let target = if drag.resizing {
            None
        } else {
            self.drop_target_at_cursor(window)
        };
        match target {
            Some((key, target)) => self.show_zones(&key, Some((window, target))),
            None => self.hide_zones(),
        }
    }

    fn on_drag_end(&mut self, window: Window) {
        self.timers.kill(DRAG_TIMER);
        self.hide_zones();
        let Some(drag) = self.drag.take().filter(|d| d.window == window) else {
            return;
        };
        if drag.resizing {
            // Resize by mouse: carry the moved edges over into the ratios in the tree.
            if let Some(key) = self.workspace_of(window) {
                if let Some(before) = self.target_rect(&key, window.id()) {
                    let after = window.rect();
                    self.workspaces.get_mut(&key).expect("exists").resize_edges(
                        window.id(),
                        before,
                        after,
                    );
                }
                self.apply(&key);
            }
            return;
        }
        if let Some((key, target)) = self.drop_target_at_cursor(window) {
            self.drop_into(window, drag.start, &key, target);
        } else {
            self.drop_without_zones(window);
        }
    }

    /// Target under the mouse pointer if the zone key is held.
    fn drop_target_at_cursor(&mut self, window: Window) -> Option<(WsKey, DropTarget)> {
        if !position::drag_modifier_held(self.config.config.drag.modifier) {
            return None;
        }
        let (x, y) = position::cursor_pos();
        let monitor = self.monitors.iter().find(|m| m.rect.contains_point(x, y))?;
        let key = (monitor.id.clone(), self.key_for_window(window).1);
        let target = self.workspace_mut(&key).drop_target(x, y, window.id())?;
        Some((key, target))
    }

    /// Released with the zone key held: insert into a zone or next to/onto a
    /// window. Floating windows get tiled in the process.
    fn drop_into(&mut self, window: Window, before: Rect, key: &WsKey, target: DropTarget) {
        self.cast_windows.remove(&window);
        self.mark_tiled(window, before);
        if let Some(old) = self.workspace_of(window)
            && old != *key
        {
            self.untile(window);
        }
        self.workspace_mut(key).insert_at(window.id(), target);
        self.apply(key);
    }

    /// Released without the zone key: tiled windows swap with the window
    /// under the pointer, change monitors or snap back.
    fn drop_without_zones(&mut self, window: Window) {
        let (x, y) = position::cursor_pos();
        // Onto a Miracast screen that is left alone: it stays there.
        if self
            .cast_monitors
            .iter()
            .any(|m| m.rect.contains_point(x, y))
        {
            self.untile(window);
            self.cast_windows.insert(window);
            return;
        }
        let Some(key) = self.workspace_of(window) else {
            // Back from there.
            if self.cast_windows.remove(&window) {
                self.tile_if_tiled(window);
            }
            return;
        };
        let target_key = self
            .monitors
            .iter()
            .find(|m| m.rect.contains_point(x, y))
            .map(|m| (m.id.clone(), key.1.clone()))
            .unwrap_or_else(|| key.clone());
        let under_cursor = self.workspaces.get(&target_key).and_then(|ws| {
            ws.placements()
                .into_iter()
                .find(|p| p.visible && p.id != window.id() && p.rect.contains_point(x, y))
                .map(|p| p.id)
        });

        if target_key != key {
            self.untile(window);
            self.tile(window, Some((target_key, under_cursor)));
        } else {
            if let Some(other) = under_cursor {
                self.workspace_mut(&key).swap(window.id(), other);
            }
            self.apply(&key);
        }
    }

    // ----- Overlay ------------------------------------------------------------

    /// Shows the zones of a workspace; with `drop` also the target zone and
    /// a preview for the dragged window.
    fn show_zones(&mut self, key: &WsKey, drop: Option<(Window, DropTarget)>) {
        let (Some(ws), Some(monitor)) = (
            self.workspaces.get(key),
            self.monitors.iter().find(|m| m.id == key.0),
        ) else {
            return;
        };
        let appearance = &self.config.config.appearance;
        let scene = Scene {
            monitor: monitor.rect,
            dpi: monitor.dpi,
            zones: ws.zones().iter().map(|z| z.rect).collect(),
            highlight: drop.map(|(_, t)| t.zone),
            preview: drop.and_then(|(window, t)| ws.preview(window.id(), t)),
            style: Style {
                zone: appearance.zone_color,
                highlight: appearance.zone_highlight_color,
                opacity: appearance.zone_opacity,
            },
        };
        if let Some(overlay) = &mut self.overlay
            && let Err(e) = overlay.show(scene)
        {
            tracing::warn!("Overlay could not be drawn: {e:#}");
        }
    }

    fn hide_zones(&mut self) {
        if let Some(overlay) = &mut self.overlay {
            overlay.hide();
        }
    }

    // ----- Actions ------------------------------------------------------------

    pub fn run_action(&mut self, action: Action) -> Result<(), String> {
        tracing::debug!("Action: {action}");
        self.taskbars_dirty = true;
        match action {
            Action::Focus(dir) => self.focus_dir(dir),
            Action::Move(dir) => self.move_dir(dir),
            Action::Swap(dir) => {
                let (window, key) = self.focused_tiled()?;
                if self.workspace_mut(&key).swap_dir(window.id(), dir) {
                    self.apply(&key);
                }
                Ok(())
            }
            Action::MoveToZone(zone) => self.move_to_zone(usize::from(zone) - 1),
            Action::CycleLayout(cycle) => self.cycle_layout(cycle),
            Action::ToggleFloat => self.toggle_float(),
            // Stack and orientation apply to the whole zone and are remembered.
            Action::ToggleStack => self.change_zone_mode(|mode, _| match mode {
                ZoneMode::Stack => ZoneMode::Auto,
                _ => ZoneMode::Stack,
            }),
            Action::CycleStack(cycle) => {
                self.with_focused_tree(|tree, id, _, _| tree.cycle_stack(id, cycle == Cycle::Next))
            }
            Action::ToggleOrientation => self.change_zone_mode(|mode, zone| match mode {
                ZoneMode::Columns => ZoneMode::Rows,
                ZoneMode::Rows => ZoneMode::Columns,
                // From the others: rotate the visible split, otherwise take
                // the direction that matches the zone's shape.
                ZoneMode::Auto
                | ZoneMode::Stack
                | ZoneMode::Master
                | ZoneMode::Centered
                | ZoneMode::Dwindle => match zone.tree.root() {
                    Some(Node::Split {
                        orientation: Orientation::Horizontal,
                        ..
                    }) => ZoneMode::Rows,
                    Some(Node::Split {
                        orientation: Orientation::Vertical,
                        ..
                    }) => ZoneMode::Columns,
                    _ if Orientation::for_rect(zone.rect) == Orientation::Horizontal => {
                        ZoneMode::Columns
                    }
                    _ => ZoneMode::Rows,
                },
            }),
            Action::SetZoneMode(mode) => self.change_zone_mode(|_, _| mode),
            Action::Promote => {
                let (window, key) = self.focused_tiled()?;
                if self.workspace_mut(&key).promote(window.id()) {
                    self.apply(&key);
                }
                Ok(())
            }
            Action::MasterCount(count) => {
                let (window, key) = self.focused_tiled()?;
                let more = count == Count::More;
                if self.workspace_mut(&key).change_masters(window.id(), more) {
                    self.apply(&key);
                }
                Ok(())
            }
            Action::Resize(resize) => {
                let delta = match resize {
                    Resize::Grow => RESIZE_STEP,
                    Resize::Shrink => -RESIZE_STEP,
                };
                let (window, key) = self.focused_tiled()?;
                self.workspace_mut(&key).resize(window.id(), delta);
                self.apply(&key);
                Ok(())
            }
            Action::ToggleMonocle => self.with_focused_tree(|tree, id, _, _| {
                tree.toggle_monocle(id);
                None
            }),
            Action::TogglePause => self.toggle_pause(),
            Action::ShowWorkspace(n) => self.show_workspace(u32::from(n), None),
            Action::PullWorkspace(n) => self.pull_workspace(u32::from(n)),
            Action::MoveToWorkspace(n) => self.move_to_workspace(u32::from(n)),
            Action::MoveWorkspace(dir) => self.move_workspace_dir(dir),
            Action::SwitchDesktop(n) => {
                self.require_desktop_control()?;
                vdesk::switch_to(usize::from(n) - 1)
            }
            Action::MoveToDesktop(n) => self.move_to_desktop(usize::from(n) - 1),
            Action::Hint => self.start_hints(),
            Action::FocusLast => self.focus_last(),
            Action::Launch => self.toggle_launcher(),
            Action::ToggleScratchpad(n) => self.toggle_scratchpad(usize::from(n) - 1),
            Action::TogglePrivacy => self.toggle_privacy(),
            Action::Exec(line) => self.exec(line),
            Action::OpenEditor
            | Action::OpenShortcuts
            | Action::OpenSettings
            | Action::OpenExplorer
            | Action::KeyMode(_)
            | Action::ReloadConfig
            | Action::Quit => {
                unreachable!("handled by the daemon")
            }
        }
    }

    fn focus_dir(&mut self, dir: Direction) -> Result<(), String> {
        let hidden: HashSet<WindowId> = self
            .workspaces
            .values()
            .flat_map(|ws| ws.placements())
            .filter(|p| !p.visible)
            .map(|p| p.id)
            .collect();
        let from = match self.focused() {
            Some(window) => window.rect(),
            None => {
                let (x, y) = position::cursor_pos();
                Rect::new(x, y, 1, 1)
            }
        };
        let current = self.focused();
        let candidates: Vec<(Window, Rect)> = self
            .windows
            .iter()
            .filter(|(w, t)| {
                Some(**w) != current
                    && !t.minimized
                    && !hidden.contains(&w.id())
                    && !self.is_on_other_desktop(**w)
            })
            .map(|(w, _)| (*w, w.rect()))
            .collect();
        let target = nav::neighbor(from, dir, candidates)
            .ok_or_else(|| format!("no window in direction {dir}"))?;
        if position::focus(target) {
            Ok(())
        } else {
            Err("Windows refused the focus change".into())
        }
    }

    /// Swap with the neighbor within the zone, otherwise move to the
    /// neighboring zone; at the edge, switch to the neighboring monitor.
    fn move_dir(&mut self, dir: Direction) -> Result<(), String> {
        let (window, key) = self.focused_tiled()?;
        if self.workspace_mut(&key).move_dir(window.id(), dir) {
            self.apply(&key);
            return Ok(());
        }
        let current = self
            .monitors
            .iter()
            .find(|m| m.id == key.0)
            .ok_or("monitor not found")?;
        let target = nav::neighbor(
            current.rect,
            dir,
            self.monitors.iter().map(|m| (m.id.as_str(), m.rect)),
        )
        .ok_or_else(|| format!("no room in direction {dir}"))?;
        let target_key = (target.to_owned(), key.1.clone());
        self.untile(window);
        self.tile(window, Some((target_key, None)));
        Ok(())
    }

    /// Focused window into zone `zone` (0-based); floating ones get tiled.
    fn move_to_zone(&mut self, zone: usize) -> Result<(), String> {
        let window = self
            .focused()
            .ok_or("no managed window in the foreground")?;
        self.require_not_scratchpad(window)?;
        let key = self
            .workspace_of(window)
            .unwrap_or_else(|| self.key_for_window(window));
        let ws = self.workspace_mut(&key);
        let count = ws.zones().len();
        if zone >= count {
            return Err(format!("layout `{}` only has {count} zone(s)", ws.layout));
        }
        self.mark_tiled(window, window.rect());
        if self.workspace_mut(&key).move_to_zone(window.id(), zone) {
            self.apply(&key);
        }
        Ok(())
    }

    /// Next/previous layout for the current monitor.
    fn cycle_layout(&mut self, cycle: Cycle) -> Result<(), String> {
        let key = self.current_key()?;
        let current = self.workspace_mut(&key).layout.clone();
        let next = self.config.layouts.cycle(&current, cycle).name.clone();
        self.set_layout(&key, &next);
        tracing::info!(monitor = key.0, layout = next, "Layout switched");
        self.show_zones(&key, None);
        self.timers.set(FLASH_TIMER, FLASH_MS);
        Ok(())
    }

    fn require_desktop_control(&self) -> Result<(), String> {
        if self.desktop_control {
            Ok(())
        } else {
            Err("virtual desktops cannot be controlled on this Windows build".into())
        }
    }

    /// Move the focused window to desktop `index` (0-based). It keeps its
    /// monitor and tiling mode; the focus goes to a window that stays on the
    /// current desktop.
    fn move_to_desktop(&mut self, index: usize) -> Result<(), String> {
        self.require_desktop_control()?;
        let window = self
            .focused()
            .ok_or("no managed window in the foreground")?;
        self.send_to_desktop(window, index)
    }

    /// Moves a window to desktop `index` (0-based), see
    /// [`Self::move_to_desktop`]. The focus only moves on if the window had
    /// it.
    fn send_to_desktop(&mut self, window: Window, index: usize) -> Result<(), String> {
        self.require_desktop_control()?;
        let focused = self.focused() == Some(window);
        let old_key = self
            .workspace_of(window)
            .unwrap_or_else(|| self.key_for_window(window));
        let desktop = vdesk::move_window(window, index)?;
        if desktop == old_key.1 {
            return Ok(());
        }
        if self.workspace_of(window).is_some() {
            self.untile(window);
            self.tile(window, Some(((old_key.0.clone(), desktop), None)));
        }
        let next = self.workspaces.get(&old_key).and_then(|ws| {
            ws.last_focus
                .filter(|id| *id != window.id())
                .or_else(|| ws.placements().iter().find(|p| p.visible).map(|p| p.id))
        });
        if focused && let Some(next) = next {
            position::focus(Window::from_id(next));
        }
        Ok(())
    }

    fn toggle_float(&mut self) -> Result<(), String> {
        let window = self
            .focused()
            .ok_or("no managed window in the foreground")?;
        self.toggle_float_of(window)
    }

    /// Makes a tiled window float and a floating one tiled.
    fn toggle_float_of(&mut self, window: Window) -> Result<(), String> {
        self.require_not_scratchpad(window)?;
        let tracked = self
            .windows
            .get_mut(&window)
            .ok_or("the window is not managed")?;
        match tracked.mode {
            Mode::Tiled => {
                tracked.mode = Mode::Floating;
                let original = tracked.original.take();
                self.untile(window);
                if let Some(original) = original {
                    restore(window, self.on_screen(original));
                }
            }
            Mode::Floating => {
                tracked.mode = Mode::Tiled;
                tracked.original = None;
                self.tile(window, None);
            }
            Mode::Scratchpad => unreachable!("checked above"),
        }
        Ok(())
    }

    fn require_not_scratchpad(&self, window: Window) -> Result<(), String> {
        match self.windows.get(&window) {
            Some(t) if t.mode == Mode::Scratchpad => {
                Err("the window is a scratchpad and always floats".into())
            }
            _ => Ok(()),
        }
    }

    // ----- Window hints ---------------------------------------------------------

    /// The hints capture the keyboard (see [`Wm::on_hint_key`]).
    pub fn hints_active(&self) -> bool {
        self.hints.is_some()
    }

    /// Labels every visible window on the current desktop with letters.
    fn start_hints(&mut self) -> Result<(), String> {
        self.end_hints();
        let hidden: HashSet<WindowId> = self
            .workspaces
            .values()
            .flat_map(|ws| ws.placements())
            .filter(|p| !p.visible)
            .map(|p| p.id)
            .collect();
        let mut candidates: Vec<(Window, Rect, &Monitor)> = self
            .windows
            .iter()
            .filter(|(w, t)| {
                !t.minimized
                    && !w.is_minimized()
                    && w.is_visible()
                    && !hidden.contains(&w.id())
                    && !self.is_on_other_desktop(**w)
            })
            .filter_map(|(w, _)| {
                let rect = w.rect();
                let (cx, cy) = rect.center();
                let monitor = self
                    .monitors
                    .iter()
                    .find(|m| m.rect.contains_point(cx, cy))?;
                Some((*w, rect, monitor))
            })
            .collect();
        if candidates.is_empty() {
            return Err("no window to jump to".into());
        }
        // Reading order: monitors from left to right, then top to bottom.
        candidates
            .sort_by_key(|(_, rect, monitor)| (monitor.rect.x, monitor.rect.y, rect.y, rect.x));
        let labels = hint::labels(candidates.len());
        candidates.truncate(labels.len());
        let hints = candidates
            .iter()
            .zip(&labels)
            .map(|((window, rect, monitor), label)| {
                let tracked = &self.windows[window];
                Hint {
                    label: label.clone(),
                    title: if tracked.title.is_empty() {
                        tracked.exe.clone()
                    } else {
                        tracked.title.clone()
                    },
                    window: *rect,
                    dpi: monitor.dpi,
                }
            })
            .collect();
        let targets = candidates.iter().map(|(w, _, _)| *w).collect();
        self.hints = Some(HintSession {
            targets,
            labels,
            hints,
            typed: String::new(),
        });
        self.draw_hints();
        Ok(())
    }

    fn draw_hints(&mut self) {
        let Some(session) = &self.hints else {
            return;
        };
        let appearance = &self.config.config.appearance;
        let style = HintStyle {
            background: appearance.zone_color,
            highlight: appearance.zone_highlight_color,
        };
        if let Err(e) = self
            .hint_overlay
            .show(&session.hints, &session.typed, style)
        {
            tracing::warn!("Window hints could not be drawn: {e:#}");
        }
        // Every key press restarts the countdown.
        self.timers.set(HINT_TIMER, HINT_MS);
    }

    pub fn end_hints(&mut self) {
        if self.hints.take().is_some() {
            self.hint_overlay.hide();
            self.timers.kill(HINT_TIMER);
        }
    }

    /// Key pressed while the hints capture the keyboard. Letters select a
    /// window: alone they focus it, with Shift it swaps places with the
    /// focused window, with Ctrl it joins the focused window's stack.
    /// Backspace takes back a letter; any other key cancels.
    pub fn on_hint_key(&mut self, vk: u16, mods: Modifiers) {
        let Some(session) = &mut self.hints else {
            return;
        };
        match vk {
            0x41..=0x5A => session.typed.push((vk as u8 as char).to_ascii_lowercase()),
            VK_BACK => {
                session.typed.pop();
                self.draw_hints();
                return;
            }
            _ => {
                self.end_hints();
                return;
            }
        }
        match hint::resolve(&session.labels, &session.typed) {
            HintMatch::Exact(index) => {
                let target = session.targets[index];
                self.end_hints();
                if let Err(message) = self.jump(target, mods) {
                    tracing::info!("hint: {message}");
                }
            }
            HintMatch::Prefix => self.draw_hints(),
            HintMatch::None => self.end_hints(),
        }
    }

    fn jump(&mut self, target: Window, mods: Modifiers) -> Result<(), String> {
        if !self.windows.contains_key(&target) {
            return Err("the window no longer exists".into());
        }
        if mods.contains(Modifiers::CTRL) {
            self.pull_into_stack(target)
        } else if mods.contains(Modifiers::SHIFT) {
            self.swap_with(target)
        } else if position::focus(target) {
            Ok(())
        } else {
            Err("Windows refused the focus change".into())
        }
    }

    /// The focused window and `target` swap places, also across zones and
    /// monitors. Both must be tiled.
    fn swap_with(&mut self, target: Window) -> Result<(), String> {
        let (window, key) = self.focused_tiled()?;
        if window == target {
            return Ok(());
        }
        let target_key = self
            .workspace_of(target)
            .ok_or("the selected window is not tiled")?;
        let (a, b) = (window.id(), target.id());
        if key == target_key {
            self.workspace_mut(&key).swap(a, b);
        } else {
            self.workspace_mut(&key).replace(a, b);
            self.workspace_mut(&target_key).replace(b, a);
            self.apply(&target_key);
        }
        self.apply(&key);
        Ok(())
    }

    /// `target` joins the stack of the focused window (which must be tiled)
    /// and comes to the front; floating windows get tiled in the process.
    fn pull_into_stack(&mut self, target: Window) -> Result<(), String> {
        let (window, key) = self.focused_tiled()?;
        if window == target {
            return Ok(());
        }
        self.require_not_scratchpad(target)?;
        let zone = self.workspaces[&key]
            .zone_of(window.id())
            .ok_or("window is not in any zone")?;
        if let Some(old) = self.workspace_of(target)
            && old != key
        {
            self.untile(target);
        }
        self.mark_tiled(target, target.rect());
        self.workspace_mut(&key).insert_at(
            target.id(),
            DropTarget {
                zone,
                beside: Some((window.id(), DropSide::Stack)),
            },
        );
        self.apply(&key);
        position::focus(target);
        Ok(())
    }

    // ----- Scratchpads ------------------------------------------------------------

    /// Matches the scratchpad slots to the (possibly reloaded)
    /// configuration by name. Windows of removed scratchpads become normal
    /// floating windows; scratchpads without a window take over a matching
    /// managed window (hidden).
    fn sync_scratchpads(&mut self) {
        let mut old = std::mem::take(&mut self.scratch);
        self.scratch = self
            .config
            .scratchpads
            .iter()
            .map(|pad| {
                let index = old.iter().position(|s| s.name == pad.name());
                index.map_or_else(
                    || ScratchSlot {
                        name: pad.name().to_owned(),
                        ..Default::default()
                    },
                    |i| old.swap_remove(i),
                )
            })
            .collect();
        for slot in old {
            if let Some(window) = slot.window
                && let Some(tracked) = self.windows.get_mut(&window)
            {
                tracked.mode = Mode::Floating;
                tracing::info!(hwnd = window.id(), name = slot.name, "Scratchpad removed");
            }
        }
        for index in 0..self.scratch.len() {
            if self.scratchpad_window(index).is_some() {
                continue;
            }
            let pad = self.config.scratchpads.get(index).expect("same length");
            let found = self
                .windows
                .iter()
                .find(|(_, t)| t.mode != Mode::Scratchpad && pad.matches(props(t)))
                .map(|(w, _)| *w);
            if let Some(window) = found {
                self.untile(window);
                let tracked = self.windows.get_mut(&window).expect("managed");
                tracked.mode = Mode::Scratchpad;
                self.claim_scratchpad(index, window, false);
            }
        }
    }

    /// A managed window whose title now matches a scratchpad without a
    /// window becomes that scratchpad and is shown. Some programs set the
    /// title only after the window appears (Notepad shows the file name
    /// once it has opened the file).
    fn claim_on_title_change(&mut self, window: Window) {
        let Some(tracked) = self.windows.get(&window) else {
            return;
        };
        if tracked.mode == Mode::Scratchpad {
            return;
        }
        let Some(index) = self.config.scratchpads.find(props(tracked)) else {
            return;
        };
        if self.scratchpad_window(index).is_some() {
            return;
        }
        self.untile(window);
        let tracked = self.windows.get_mut(&window).expect("managed");
        tracked.mode = Mode::Scratchpad;
        self.claim_scratchpad(index, window, true);
    }

    /// The live window of scratchpad `index`.
    fn scratchpad_window(&self, index: usize) -> Option<Window> {
        self.scratch
            .get(index)?
            .window
            .filter(|w| self.windows.contains_key(w) && w.exists())
    }

    fn scratchpad_of(&self, window: Window) -> Option<usize> {
        self.scratch.iter().position(|s| s.window == Some(window))
    }

    /// `window` (already in `Mode::Scratchpad`) becomes the window of
    /// scratchpad `index`. It is shown if it was started for that or `show`
    /// is set (a program the user just started), otherwise hidden.
    fn claim_scratchpad(&mut self, index: usize, window: Window, show: bool) {
        let slot = &mut self.scratch[index];
        let launched = slot
            .launched
            .take()
            .is_some_and(|t| t.elapsed() < SCRATCHPAD_LAUNCH_WAIT);
        slot.window = Some(window);
        tracing::info!(
            hwnd = window.id(),
            name = slot.name,
            "Window is a scratchpad"
        );
        if window.is_minimized() {
            return;
        }
        if show || launched {
            self.summon(index);
        } else {
            position::minimize(window);
        }
    }

    /// Hides the scratchpad if it is in front, otherwise brings it to the
    /// current monitor; without a window its program is started.
    fn toggle_scratchpad(&mut self, index: usize) -> Result<(), String> {
        let pad = self
            .config
            .scratchpads
            .get(index)
            .ok_or_else(|| format!("there is no scratchpad {}", index + 1))?
            .config
            .clone();
        match self.scratchpad_window(index) {
            Some(window) if !window.is_minimized() && position::foreground() == Some(window) => {
                position::minimize(window);
                Ok(())
            }
            Some(_) => {
                self.summon(index);
                Ok(())
            }
            None => {
                let command = pad.command.as_deref().ok_or_else(|| {
                    format!(
                        "scratchpad `{}`: no window matches and no command is set",
                        pad.name
                    )
                })?;
                if self.scratch[index]
                    .launched
                    .is_some_and(|t| t.elapsed() < SCRATCHPAD_START_DEBOUNCE)
                {
                    return Err(format!(
                        "scratchpad `{}`: its program is still starting",
                        pad.name
                    ));
                }
                let expand = |text: &str| expand_env(text, |name| std::env::var(name).ok());
                let args: Vec<String> = pad.args.iter().map(|a| expand(a)).collect();
                spawn(&expand(command), &args)?;
                let monitor = self.summon_monitor();
                let slot = &mut self.scratch[index];
                slot.launched = Some(Instant::now());
                slot.monitor = monitor;
                tracing::info!(name = pad.name, command, "Scratchpad program started");
                Ok(())
            }
        }
    }

    /// Brings the scratchpad to the current desktop and monitor and focuses
    /// it. A minimized one is placed once it is restored
    /// ([`Wm::on_scratchpad_minimize`]).
    fn summon(&mut self, index: usize) {
        let Some(window) = self.scratchpad_window(index) else {
            return;
        };
        self.scratch[index].monitor = self.summon_monitor();
        if self.desktop_control && self.is_on_other_desktop(window) {
            let current = self.current_desktop();
            if let Some(i) = vdesk::desktop_ids()
                .ok()
                .and_then(|ids| ids.iter().position(|id| *id == current))
                && let Err(e) = vdesk::move_window(window, i)
            {
                tracing::warn!("Scratchpad could not be moved to this desktop: {e}");
            }
        }
        if !window.is_minimized() {
            self.place_scratchpad(index);
        }
        position::focus(window);
    }

    fn place_scratchpad(&self, index: usize) {
        let (Some(window), Some(pad)) = (
            self.scratchpad_window(index),
            self.config.scratchpads.get(index),
        ) else {
            return;
        };
        let monitor = self.scratch[index]
            .monitor
            .as_ref()
            .and_then(|id| self.monitors.iter().find(|m| m.id == *id))
            .or_else(|| self.monitor_at_cursor());
        if let Some(monitor) = monitor {
            position::set_rect(window, pad.rect(monitor.work_area));
        }
    }

    /// Monitor of the focused window (unless it is a scratchpad itself),
    /// otherwise the one under the mouse pointer.
    fn summon_monitor(&self) -> Option<String> {
        let handle = self
            .focused()
            .filter(|w| self.windows[w].mode != Mode::Scratchpad)
            .map(monitor::handle_for_window);
        handle
            .and_then(|h| self.monitors.iter().find(|m| m.handle == h))
            .or_else(|| self.monitor_at_cursor())
            .map(|m| m.id.clone())
    }

    fn monitor_at_cursor(&self) -> Option<&Monitor> {
        let (x, y) = position::cursor_pos();
        self.monitors
            .iter()
            .find(|m| m.rect.contains_point(x, y))
            .or(self.monitors.first())
    }

    /// A scratchpad was restored (by [`Wm::summon`] or from the taskbar):
    /// put it in its place. When it is minimized, it next appears on the
    /// monitor in use then.
    fn on_scratchpad_minimize(&mut self, window: Window, minimized: bool) {
        let Some(index) = self.scratchpad_of(window) else {
            return;
        };
        if minimized {
            self.scratch[index].monitor = None;
        } else {
            if self.scratch[index].monitor.is_none() {
                self.scratch[index].monitor = self.monitor_at_cursor().map(|m| m.id.clone());
            }
            self.place_scratchpad(index);
        }
    }

    /// Hides scratchpads with `hide_on_focus_loss` when another window
    /// (that is not one of their dialogs) comes to the front.
    fn hide_scratchpads_on_focus_loss(&self, foreground: Window) {
        for (index, pad) in self.config.scratchpads.iter().enumerate() {
            if !pad.config.hide_on_focus_loss {
                continue;
            }
            if let Some(window) = self.scratchpad_window(index)
                && window != foreground
                && foreground.owner() != Some(window)
                && !window.is_minimized()
            {
                position::minimize(window);
            }
        }
    }

    // ----- Scenes -------------------------------------------------------------------

    /// The connected monitors, for matching against scenes.
    pub fn monitor_keys(&self) -> Vec<MonitorKey<'_>> {
        self.monitors.iter().map(Monitor::key).collect()
    }

    /// Do the monitors still look as they did at the last
    /// [`Wm::refresh_monitors`]?
    pub fn monitors_unchanged(&self) -> bool {
        let (mut monitors, cast, _) = self.read_monitors();
        self.reserve_strips(&mut monitors);
        monitors == self.monitors && cast == self.cast_monitors
    }

    /// Are some monitors not identified yet, with only a GDI name standing
    /// in for them (see [`Monitor::is_identified`])?
    pub fn monitor_ids_provisional(&self) -> bool {
        self.monitors.iter().any(|m| !m.is_identified())
    }

    /// Display names of the connected monitors, e.g. for naming a scene.
    pub fn monitor_names(&self) -> Vec<&str> {
        self.monitors.iter().map(|m| m.name.as_str()).collect()
    }

    /// Display name of a monitor, if it is connected.
    pub fn monitor_name(&self, id: &str) -> Option<&str> {
        self.monitors
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.name.as_str())
    }

    /// The arrangement of all monitors on the current desktop as a scene.
    pub fn capture_scene(&self, name: &str, auto: bool, launch: bool) -> SavedScene {
        let desktop = self.current_desktop();
        let monitors = self
            .monitors
            .iter()
            .map(|m| {
                let ws = self.workspaces.get(&(m.id.clone(), desktop.clone()));
                SceneMonitor {
                    id: m.id.clone(),
                    name: m.name.clone(),
                    layout: ws.map_or_else(
                        || self.config.config.general.default_layout.clone(),
                        |ws| ws.layout.clone(),
                    ),
                    zones: ws
                        .map_or_else(Vec::new, |ws| ws.zones().iter().map(|z| z.mode).collect()),
                    modes: Vec::new(),
                    windows: ws.map_or_else(Vec::new, |ws| {
                        ws.windows()
                            .into_iter()
                            .filter_map(|id| {
                                let window = Window::from_id(id);
                                let tracked = self.windows.get(&window)?;
                                Some(SceneWindow {
                                    exe: tracked.exe.clone(),
                                    class: tracked.class.clone(),
                                    zone: ws.zone_of(id)? + 1,
                                    // Only starting programs needs the path.
                                    path: if launch {
                                        window.exe_path().unwrap_or_default()
                                    } else {
                                        String::new()
                                    },
                                })
                            })
                            .collect()
                    }),
                }
            })
            .collect();
        SavedScene {
            name: name.to_owned(),
            auto,
            launch,
            monitors,
        }
    }

    /// Applies a scene on the current desktop: layouts and zone modes of its
    /// connected monitors, then tiled windows move to the zones the scene
    /// has for their program. With `launch`, programs without a window are
    /// started and land in their zone when their window appears. Returns a
    /// short summary.
    pub fn apply_scene(&mut self, scene: &SavedScene) -> Result<String, String> {
        // Monitors that changed port or dock since the scene was saved.
        let scene = &scene.resolved(&self.monitor_keys());
        let desktop = self.current_desktop();
        self.end_hints();
        let Some((moved, launched)) = self.arrange(scene, &desktop, true, scene.launch) else {
            return Err(format!(
                "none of the monitors of scene `{}` is connected",
                scene.name
            ));
        };
        tracing::info!(scene = scene.name, moved, launched, "Scene applied");
        Ok(format!(
            "scene `{}`: {moved} window(s) moved, {launched} program(s) started",
            scene.name
        ))
    }

    /// Sets the layout and zone modes of `scene` on each of its monitors
    /// that is connected, on `desktop`. With `move_windows`, tiled windows
    /// on that desktop move to the zones the scene has for their program;
    /// with `launch`, programs without a window are started. Returns how
    /// many windows moved and how many programs were started, `None` if
    /// none of the scene's monitors is connected.
    fn arrange(
        &mut self,
        scene: &SavedScene,
        desktop: &str,
        move_windows: bool,
        launch: bool,
    ) -> Option<(usize, usize)> {
        let present: Vec<usize> = (0..scene.monitors.len())
            .filter(|&i| self.monitors.iter().any(|m| m.id == scene.monitors[i].id))
            .collect();
        if present.is_empty() {
            return None;
        }
        let mut live: Vec<Window> = self
            .windows
            .iter()
            .filter(|(w, t)| {
                move_windows
                    && t.mode == Mode::Tiled
                    && !t.minimized
                    && self.workspace_of(**w).is_some_and(|k| k.1 == desktop)
            })
            .map(|(w, _)| *w)
            .collect();
        // Stable order for several windows of the same program.
        live.sort_by_key(|w| {
            let r = w.rect();
            (r.x, r.y, w.id())
        });
        let assignments = {
            let live_props: Vec<WindowProps<'_>> =
                live.iter().map(|w| props(&self.windows[w])).collect();
            scene.assign(&live_props)
        };

        let (mut moved, mut launched) = (0, 0);
        self.with_batched_apply(|wm| {
            for &i in &present {
                let monitor = &scene.monitors[i];
                let key = (monitor.id.clone(), desktop.to_owned());
                wm.set_layout(&key, &monitor.layout);
                wm.workspace_mut(&key).restore_modes(&monitor.zones);
                wm.apply(&key);
            }
            for a in assignments.iter().filter(|a| present.contains(&a.monitor)) {
                let monitor = &scene.monitors[a.monitor];
                let zone = monitor.windows[a.entry].zone.saturating_sub(1);
                let window = live[a.window];
                let id = window.id();
                let key = (monitor.id.clone(), desktop.to_owned());
                match wm.workspace_of(window) {
                    Some(current) if current == key => {
                        if wm.workspaces[&key].zone_of(id) != Some(zone)
                            && wm.workspace_mut(&key).move_to_zone(id, zone)
                        {
                            moved += 1;
                        }
                    }
                    Some(_) => {
                        wm.untile(window);
                        wm.workspace_mut(&key).insert(id, Some(zone), None);
                        moved += 1;
                    }
                    None => continue,
                }
                wm.apply(&key);
            }
            if launch {
                launched = wm.launch_missing(scene, &present, &assignments);
            }
        });
        Some((moved, launched))
    }

    /// Starts the programs of scene entries that got no window; their
    /// windows are expected for [`SCENE_LAUNCH_WAIT`].
    fn launch_missing(
        &mut self,
        scene: &SavedScene,
        present: &[usize],
        assignments: &[tessera_core::scene::Assignment],
    ) -> usize {
        let until = Instant::now() + SCENE_LAUNCH_WAIT;
        let mut launched = 0;
        for &m in present {
            let monitor = &scene.monitors[m];
            for (e, entry) in monitor.windows.iter().enumerate() {
                let assigned = assignments.iter().any(|a| a.monitor == m && a.entry == e);
                if assigned || !can_launch(&entry.path) {
                    continue;
                }
                if launched == SCENE_MAX_LAUNCHES {
                    tracing::warn!(scene = scene.name, "Too many programs to start, stopping");
                    return launched;
                }
                if let Err(e) = spawn(&entry.path, &[]) {
                    tracing::warn!("{e}");
                    continue;
                }
                launched += 1;
                self.pending.push(PendingWindow {
                    monitor: monitor.id.clone(),
                    zone: entry.zone.saturating_sub(1),
                    exe: entry.exe.clone(),
                    class: entry.class.clone(),
                    until,
                });
            }
        }
        launched
    }

    /// Monitor and zone a scene started this window for, if any (same
    /// program and window class). The entry is consumed.
    fn take_pending(&mut self, window: Window) -> Option<Place> {
        let now = Instant::now();
        self.pending.retain(|p| p.until > now);
        let tracked = self.windows.get(&window)?;
        let index = self
            .pending
            .iter()
            .position(|p| p.matches(&tracked.exe, &tracked.class))?;
        let pending = self.pending.remove(index);
        self.monitors
            .iter()
            .any(|m| m.id == pending.monitor)
            .then(|| Place::new(pending.monitor, Some(pending.zone)))
    }

    /// Where a window that just opened goes ([`Arrival`]): its workspace
    /// and zone. The desktop is the one it opened on.
    fn arrival(
        &mut self,
        window: Window,
        rule_zone: Option<usize>,
        rule_monitor: Option<MonitorMatch>,
    ) -> Option<(WsKey, Option<usize>)> {
        let desktop = self.key_for_window(window).1;
        let rule_monitor = rule_monitor.and_then(|wanted| self.monitor_matching(&wanted));
        let scene = if rule_zone.is_none() && rule_monitor.is_none() {
            self.take_pending(window)
        } else {
            None
        };
        let arrival = Arrival {
            rule_monitor,
            rule_zone,
            scene,
            pointer: self.pointer_place(&desktop),
            focus: self.focus_place(window, &desktop),
            primary: self
                .monitors
                .iter()
                .find(|m| m.primary)
                .or(self.monitors.first())
                .map(|m| m.id.clone()),
        };
        let (place, by) = arrival.place()?;
        tracing::info!(
            hwnd = window.id(),
            monitor = place.monitor,
            zone = place.zone.map(|z| z + 1),
            ?by,
            "New window placed"
        );
        Some(((place.monitor, desktop), place.zone))
    }

    /// The zone under the mouse pointer, with `new_windows_at_pointer`
    /// and on the current desktop; the pointer over no zone (a gap, a
    /// bar) counts as off.
    fn pointer_place(&mut self, desktop: &str) -> Option<Place> {
        if !self.config.config.general.new_windows_at_pointer || desktop != self.current_desktop() {
            return None;
        }
        let (x, y) = position::cursor_pos();
        let monitor = self.monitors.iter().find(|m| m.rect.contains_point(x, y))?;
        let key = (monitor.id.clone(), desktop.to_owned());
        // A monitor nothing was tiled on yet gets its workspace now, to
        // know its zones.
        let zone = self.workspace_mut(&key).zone_at(x, y)?;
        Some(Place::new(key.0, Some(zone)))
    }

    /// The zone that has the focus on `desktop`, leaving out `window`
    /// (which just opened and may have it already): that of the empty
    /// workspace shown since a window last had it, otherwise that of the
    /// window that has it or had it last. A floating window only gives its
    /// monitor.
    fn focus_place(&self, window: Window, desktop: &str) -> Option<Place> {
        if let Some(key) = &self.empty_focus
            && key.1 == desktop
            && self.area_for(&key.0).is_some()
        {
            let zone = self.empty_zone.filter(|_| self.zone_mode());
            return Some(Place::new(key.0.clone(), zone));
        }
        // The focused one first: right after the start, no window has got
        // the focus yet.
        self.focused()
            .into_iter()
            .chain(self.focus_history.iter().rev().copied())
            .filter(|w| *w != window && !self.spaces.contains(w.id()))
            .filter(|w| w.exists() && !w.is_minimized())
            .find_map(|w| {
                if let Some(key) = self.workspace_of(w) {
                    let zone = self.workspaces[&key].zone_of(w.id());
                    return (key.1 == desktop).then(|| Place::new(key.0, zone));
                }
                let floating = self.windows.get(&w)?.mode == Mode::Floating;
                let key = self.key_for_window(w);
                (floating && key.1 == desktop).then(|| Place::new(key.0, None))
            })
    }

    fn toggle_pause(&mut self) -> Result<(), String> {
        let key = self.current_key()?;
        let ws = self.workspace_mut(&key);
        ws.paused = !ws.paused;
        tracing::info!(monitor = key.0, paused = ws.paused, "Tiling paused/resumed");
        self.apply(&key);
        Ok(())
    }

    /// Sets the mode of the focused window's zone to `f(old, zone)` and
    /// rearranges it; the focused window stays visible.
    fn change_zone_mode(
        &mut self,
        f: impl FnOnce(ZoneMode, &Zone) -> ZoneMode,
    ) -> Result<(), String> {
        let (window, key) = self.focused_tiled()?;
        let ws = self.workspace_mut(&key);
        let index = ws.zone_of(window.id()).ok_or("window is not in any zone")?;
        let zone = &ws.zones()[index];
        let mode = f(zone.mode, zone);
        ws.set_zone_mode(index, mode, Some(window.id()));
        tracing::info!(
            monitor = key.0,
            zone = index + 1,
            ?mode,
            "Zone mode changed"
        );
        self.apply(&key);
        // The zone mode buttons show it.
        self.taskbars_dirty = true;
        Ok(())
    }

    /// Runs `f` on the tree of the focused window. If `f` returns a window,
    /// that window gets the focus afterwards.
    fn with_focused_tree(
        &mut self,
        f: impl FnOnce(&mut tessera_core::tree::Tree, WindowId, Rect, i32) -> Option<WindowId>,
    ) -> Result<(), String> {
        let (window, key) = self.focused_tiled()?;
        let id = window.id();
        let focus = self
            .workspace_mut(&key)
            .with_tree(id, |tree, area, gap| f(tree, id, area, gap))
            .flatten();
        self.apply(&key);
        if let Some(next) = focus {
            position::focus(Window::from_id(next));
        }
        Ok(())
    }

    // ----- Numbered workspaces ------------------------------------------------------

    /// Whether numbered workspaces are on (`general.workspaces`).
    fn spaces_enabled(&self) -> bool {
        self.config.config.general.workspaces
    }

    /// For the workspace actions: an error while workspaces are off.
    fn spaces_on(&self) -> Result<(), String> {
        if self.spaces_enabled() {
            Ok(())
        } else {
            Err("workspaces are off (general.workspaces in config.toml)".into())
        }
    }

    /// Workspaces switched off (or their mode changed): the hidden ones are
    /// given up and their windows restored, to be tiled where they are like
    /// any restored window. The numbers of the last run are forgotten.
    fn dissolve_spaces(&mut self) {
        self.space_reserve.retain(|s| s.visible);
        let numbers: Vec<u32> = self.spaces.numbers().collect();
        for number in numbers {
            let Some(hidden) = self.spaces.take(number) else {
                continue;
            };
            let windows = hidden.workspace.windows();
            tracing::info!(
                workspace = number,
                windows = windows.len(),
                "Hidden workspace given up, restoring its windows"
            );
            for id in windows {
                let window = Window::from_id(id);
                if self.windows.contains_key(&window) && window.is_minimized() {
                    position::show_quietly(window);
                }
            }
        }
        self.space_focus = None;
        self.space_restoring.clear();
        self.taskbars_dirty = true;
    }

    /// Where the workspace with this number is shown, if it is.
    fn shown_at(&self, number: u32) -> Option<WsKey> {
        self.workspaces
            .iter()
            .find(|(_, ws)| ws.number == number)
            .map(|(key, _)| key.clone())
    }

    /// The numbers that are taken: by the workspaces shown, hidden and
    /// parked, and by those of the last run that have not come back yet
    /// (except those of the other workspace mode, which are given up).
    fn numbers_in_use(&self) -> HashSet<u32> {
        let zone_mode = self.zone_mode();
        self.workspaces
            .values()
            .map(|ws| ws.number)
            .chain(self.shown_groups().map(|(_, _, group)| group.number))
            .chain(self.parked_groups())
            .chain(self.spaces.numbers())
            .chain(self.parked_numbers())
            .chain(
                self.space_reserve
                    .iter()
                    .filter(|s| s.zone.is_some() == zone_mode)
                    .map(|s| s.number),
            )
            .collect()
    }

    /// Is the number taken by a workspace that is shown, hidden or parked?
    fn number_taken(&self, number: u32) -> bool {
        self.workspaces.values().any(|ws| ws.number == number)
            || self
                .shown_groups()
                .any(|(_, _, group)| group.number == number)
            || self.parked_groups().any(|n| n == number)
            || self.spaces.get(number).is_some()
            || self.parked_numbers().any(|n| n == number)
    }

    /// Number and name of the workspace that is made for `key`: those of
    /// the workspace that was shown there in the last run, otherwise the
    /// lowest free number.
    fn number_for(&mut self, key: &WsKey) -> (u32, Option<String>) {
        let found = self.space_reserve.iter().position(|s| {
            s.visible
                && s.zone.is_none()
                && s.workspace.monitor == key.0
                && s.workspace.desktop == key.1
        });
        if let Some(index) = found {
            let saved = self.space_reserve.remove(index);
            if !self.number_taken(saved.number) {
                return (saved.number, saved.name);
            }
        }
        (spaces::lowest_free(self.numbers_in_use()), None)
    }

    /// A new, empty workspace for monitor `monitor`, with the monitor's
    /// default layout.
    fn new_space(&mut self, number: u32, monitor: &str) -> Workspace {
        self.space_reserve.retain(|s| s.number != number);
        let defaults = self.monitor_defaults(monitor);
        let layout = defaults
            .map(|d| d.layout.clone())
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| self.config.config.general.default_layout.clone());
        let modes = defaults.map(|d| d.zones.clone()).unwrap_or_default();
        let mut workspace = match self.layout_zones(monitor, &layout) {
            Some((name, zones, gap)) => Workspace::new(name, &zones, gap),
            None => Workspace::single(Rect::new(0, 0, 1920, 1080), 0),
        };
        workspace.number = number;
        workspace.set_fit(self.fit_for(monitor));
        workspace.restore_modes(&modes);
        tracing::info!(monitor, workspace = number, "Workspace created");
        workspace
    }

    /// Shows `incoming` at `key` in place of the workspace there, which is
    /// hidden (or dropped if it is of no use, see [`spaces::disposable`]).
    /// The windows of the one are restored and those of the other
    /// minimized, without activating anything; with `focus` the window of
    /// `incoming` that had the focus last gets it.
    fn put_on(&mut self, key: &WsKey, mut incoming: Workspace, focus: bool) {
        // Its zones on this monitor, as it is now.
        let layout = incoming.layout.clone();
        if let Some((name, zones, gap)) = self.layout_zones(&key.0, &layout) {
            incoming.switch_layout(name, &zones, gap);
        }
        incoming.set_fit(self.fit_for(&key.0));
        let number = incoming.number;
        self.keep_private_out(&mut incoming, key, None);
        let showing = incoming.windows();
        let outgoing = self.workspaces.insert(key.clone(), incoming);
        let now = Instant::now();
        // First the windows that come, then those that go: hiding the one
        // in the foreground first would make Windows activate another one.
        self.reveal_windows(&showing, now);
        // Windows that are still minimized are placed once they are
        // restored (see `on_minimize`).
        self.apply(key);
        if let Some(outgoing) = outgoing {
            self.hide_space(key, None, outgoing, now);
        }
        self.timers.set(SPACE_TIMER, SPACE_SETTLE_MS);
        tracing::info!(
            monitor = key.0,
            workspace = number,
            windows = showing.len(),
            "Workspace shown"
        );
        if focus {
            self.focus_space(key);
        }
        self.taskbars_dirty = true;
    }

    /// Private windows of a workspace that is about to be shown stay
    /// hidden while they are: out of the tree, they return to their places
    /// when the private windows come back. `zone`: the zone it is shown in,
    /// for a group of windows (workspace mode "zone").
    fn keep_private_out(&mut self, incoming: &mut Workspace, key: &WsKey, zone: Option<usize>) {
        if self.privacy.is_none() {
            return;
        }
        let number = incoming.number;
        let private: Vec<WindowId> = incoming
            .windows()
            .into_iter()
            .filter(|id| {
                self.windows
                    .get(&Window::from_id(*id))
                    .is_some_and(|t| self.config.privacy.is_private(props(t)))
            })
            .collect();
        for id in private {
            let window = Window::from_id(id);
            let taken = incoming.take_out(id);
            if let Some(tracked) = self.windows.get_mut(&window) {
                tracked.minimized = true;
                tracked.slot = taken.map(|own| Slot {
                    key: key.clone(),
                    zone: zone.unwrap_or(own),
                    number,
                });
            }
            if !self.is_hidden_private(window) {
                if self
                    .privacy
                    .as_ref()
                    .is_some_and(|s| s.mode == HideMode::Minimize)
                {
                    if let Some(session) = &mut self.privacy {
                        session.hidden.insert(window, key.1.clone());
                    }
                } else {
                    self.hide_private(window, None);
                }
            }
        }
    }

    /// Restores the windows of a workspace that is shown now, without
    /// activating them; they are placed once they are restored.
    fn reveal_windows(&mut self, showing: &[WindowId], now: Instant) {
        for &id in showing {
            let window = Window::from_id(id);
            if let Some(tracked) = self.windows.get_mut(&window) {
                tracked.minimized = false;
                tracked.space_change = Some(now);
                tracked.drift = None;
            }
            if window.is_minimized() {
                position::show_quietly(window);
                self.space_restoring.insert(window);
            }
        }
    }

    /// Hides a workspace that was shown at `key` (in `zone`, for a group of
    /// windows): its windows are minimized, and it is kept with the hidden
    /// ones unless it is of no use any more.
    fn hide_space(&mut self, key: &WsKey, zone: Option<usize>, outgoing: Workspace, now: Instant) {
        for id in outgoing.windows() {
            let window = Window::from_id(id);
            if let Some(tracked) = self.windows.get_mut(&window) {
                tracked.minimized = true;
                tracked.space_change = Some(now);
            }
            self.drifting.remove(&window);
            self.space_restoring.remove(&window);
            if !window.is_minimized() {
                // The caller gives the focus elsewhere.
                position::minimize_inactive(window);
            }
        }
        if spaces::disposable(&outgoing) {
            tracing::info!(workspace = outgoing.number, "Empty workspace dropped");
        } else {
            tracing::debug!(workspace = outgoing.number, zone, "Workspace hidden");
            self.spaces.hide_in(key.clone(), zone, outgoing);
        }
    }

    /// Gives the focus to the window of the workspace shown at `key` that
    /// had it last (or one that is visible there); to the desktop if it has
    /// none, and actions that need the monitor in use go there then.
    fn focus_space(&mut self, key: &WsKey) {
        let target = self.workspaces.get(key).and_then(|ws| {
            ws.last_focus
                .filter(|id| ws.contains(*id))
                .or_else(|| ws.placements().iter().find(|p| p.visible).map(|p| p.id))
        });
        tracing::debug!(target, "Focus to the workspace shown");
        match target.map(Window::from_id) {
            Some(window) => {
                self.empty_focus = None;
                self.focus_after_restore(window);
            }
            None => {
                self.space_focus = None;
                position::focus_shell();
                self.empty_focus = Some(key.clone());
            }
        }
    }

    /// Focuses a window of a workspace that was just shown once all its
    /// windows are restored: they are restored asynchronously, and one
    /// that is restored after the focus was given may take it.
    fn focus_after_restore(&mut self, window: Window) {
        self.space_focus = Some(window);
        self.focus_when_restored();
    }

    /// The pending focus (see [`Wm::focus_after_restore`]), once nothing
    /// is being restored any more.
    fn focus_when_restored(&mut self) {
        if !self.space_restoring.is_empty() {
            return;
        }
        if let Some(window) = self.space_focus.take()
            && self.workspace_of(window).is_some()
        {
            position::focus(window);
        }
    }

    /// Action `workspace N`, and a click on the button of workspace N in
    /// the task bar of monitor `on`: shows it where it is (the focus goes
    /// there), brings it over from another desktop or from a monitor that
    /// is gone, or makes it on the monitor in use.
    fn show_workspace(&mut self, number: u32, on: Option<&str>) -> Result<(), String> {
        self.spaces_on()?;
        if self.zone_mode() {
            let here = match on {
                Some(monitor) => {
                    let key = (monitor.to_owned(), self.current_desktop());
                    self.workspace_mut(&key);
                    let zone = self.pointer_zone(&key).unwrap_or(0);
                    Some((key, zone))
                }
                None => None,
            };
            return self.show_group(number, here);
        }
        let here = match on {
            Some(monitor) => (monitor.to_owned(), self.current_desktop()),
            None => self.current_key()?,
        };
        if let Some(key) = self.shown_at(number) {
            if key.1 == here.1 && self.area_for(&key.0).is_some() {
                self.focus_space(&key);
                return Ok(());
            }
            return self.bring_space(number, &here);
        }
        if let Some(hidden) = self.spaces.get(number) {
            let location = hidden.location.clone();
            if location.1 == here.1 && self.area_for(&location.0).is_some() {
                let hidden = self.spaces.take(number).expect("found above");
                self.put_on(&location, hidden.workspace, true);
                return Ok(());
            }
            return self.bring_space(number, &here);
        }
        if self.parked_numbers().any(|n| n == number) {
            return Err(format!(
                "workspace {number} is on a monitor that is not connected"
            ));
        }
        let workspace = self.new_space(number, &here.0);
        self.put_on(&here, workspace, true);
        Ok(())
    }

    /// Action `pull-workspace N`: shows it on the monitor in use, wherever
    /// it is now; the monitor it leaves gets back the workspace hidden
    /// there last. Made there if it does not exist.
    fn pull_workspace(&mut self, number: u32) -> Result<(), String> {
        self.spaces_on()?;
        if self.zone_mode() {
            if self.shown_place(number).is_none() && self.spaces.get(number).is_none() {
                return self.show_group(number, None);
            }
            let (key, zone) = self.current_space()?;
            return self.bring_group(number, &key, zone);
        }
        if self.shown_at(number).is_none() && self.spaces.get(number).is_none() {
            // Not there yet, or waiting for a monitor that is gone.
            return self.show_workspace(number, None);
        }
        let here = self.current_key()?;
        self.bring_space(number, &here)
    }

    /// Brings workspace `number` to `target` and shows it there: from
    /// another monitor or desktop, or from a monitor that is gone. Where it
    /// was shown before, the workspace hidden there last comes back.
    fn bring_space(&mut self, number: u32, target: &WsKey) -> Result<(), String> {
        self.bring_space_with(number, target, true)
    }

    /// [`bring_space`](Self::bring_space); with `focus` the focus goes
    /// there.
    fn bring_space_with(&mut self, number: u32, target: &WsKey, focus: bool) -> Result<(), String> {
        let shown = self.shown_at(number);
        let from = match &shown {
            Some(key) if key == target => {
                if focus {
                    self.focus_space(target);
                }
                return Ok(());
            }
            Some(key) => key.clone(),
            None => self
                .spaces
                .get(number)
                .map(|h| h.location.clone())
                .ok_or_else(|| format!("workspace {number} does not exist"))?,
        };
        if self.area_for(&target.0).is_none() {
            return Err("that monitor is not connected".into());
        }
        let desktop = if from.1 == target.1 {
            None
        } else {
            self.require_desktop_control()?;
            let index = self
                .desktop_ids
                .iter()
                .position(|d| *d == target.1)
                .ok_or("the desktop is not known")?;
            Some(index)
        };
        let mut workspace = match &shown {
            Some(key) => self.workspaces.remove(key).expect("shown there"),
            None => self.spaces.take(number).expect("hidden").workspace,
        };
        // To the other desktop first: the windows are then where the
        // workspace is by the time Windows reports their moves (see
        // `follow_desktop`). Those that cannot go stay where they are.
        let mut stayed = Vec::new();
        if let Some(index) = desktop {
            for id in workspace.windows() {
                let window = Window::from_id(id);
                if let Err(e) = vdesk::move_window(window, index) {
                    tracing::warn!(hwnd = id, "Window stays on its desktop: {e}");
                    workspace.remove(id);
                    stayed.push(window);
                }
            }
        }
        tracing::info!(
            workspace = number,
            from = from.0,
            to = target.0,
            desktop = desktop.is_some(),
            "Workspace moved"
        );
        self.put_on(target, workspace, focus);
        if shown.is_some()
            && let Some(next) = self.spaces.latest_at(&from)
        {
            let hidden = self.spaces.take(next).expect("hidden there");
            self.put_on(&from, hidden.workspace, false);
        }
        for window in stayed {
            if let Some(tracked) = self.windows.get_mut(&window) {
                tracked.minimized = window.is_minimized();
            }
            if !window.is_minimized() {
                self.tile(window, None);
            }
        }
        Ok(())
    }

    /// Action `move-to-workspace N`.
    fn move_to_workspace(&mut self, number: u32) -> Result<(), String> {
        self.spaces_on()?;
        let window = self
            .focused()
            .ok_or("no managed window in the foreground")?;
        self.send_to_space(window, number)
    }

    /// Moves a window into workspace `number` (a floating one is tiled
    /// there): into its zones if it is shown, minimized with it if it is
    /// hidden. A workspace that does not exist is made, hidden, on the
    /// window's monitor. The focus moves on if the window had it.
    fn send_to_space(&mut self, window: Window, number: u32) -> Result<(), String> {
        if self.zone_mode() {
            return self.send_to_group(window, number);
        }
        self.require_not_scratchpad(window)?;
        let from = self.workspace_of(window);
        if from
            .as_ref()
            .is_some_and(|key| self.workspaces[key].number == number)
        {
            return Ok(());
        }
        let here = from.clone().unwrap_or_else(|| self.key_for_window(window));
        let shown = self.shown_at(number);
        let hidden = self.spaces.get(number).map(|h| h.location.clone());
        if shown.is_none() && hidden.is_none() && self.parked_numbers().any(|n| n == number) {
            return Err(format!(
                "workspace {number} is on a monitor that is not connected"
            ));
        }
        let location = shown.clone().or(hidden).unwrap_or_else(|| here.clone());
        if location.1 != here.1 {
            self.require_desktop_control()?;
            let index = self
                .desktop_ids
                .iter()
                .position(|d| *d == location.1)
                .ok_or("the desktop of that workspace is not known")?;
            vdesk::move_window(window, index)?;
        }
        let focused = self.focused() == Some(window);
        self.cast_windows.remove(&window);
        self.mark_tiled(window, window.rect());
        self.untile(window);
        match shown {
            Some(key) => self.tile(window, Some((key, None))),
            None => {
                if self.spaces.get(number).is_none() {
                    let workspace = self.new_space(number, &location.0);
                    self.spaces.hide(location.clone(), workspace);
                }
                let fit = self.fit_for(&location.0);
                let hidden = self.spaces.get_mut(number).expect("hidden there");
                hidden.workspace.set_fit(fit);
                hidden.workspace.insert(window.id(), None, None);
                if let Some(tracked) = self.windows.get_mut(&window) {
                    tracked.minimized = true;
                    tracked.slot = None;
                    tracked.space_change = Some(Instant::now());
                }
                self.drifting.remove(&window);
                position::minimize_inactive(window);
                self.timers.set(SPACE_TIMER, SPACE_SETTLE_MS);
            }
        }
        tracing::info!(
            hwnd = window.id(),
            workspace = number,
            "Window moved to workspace"
        );
        if focused {
            match from {
                Some(key) => self.focus_space(&key),
                // A floating window that is minimized now.
                None if self.spaces.contains(window.id()) => {
                    position::focus_shell();
                }
                None => {}
            }
        }
        self.taskbars_dirty = true;
        Ok(())
    }

    /// Action `move-workspace`: the workspace in use to the monitor in that
    /// direction, where it is shown.
    fn move_workspace_dir(&mut self, dir: Direction) -> Result<(), String> {
        self.spaces_on()?;
        if self.zone_mode() {
            return self.move_group_dir(dir);
        }
        let key = self.current_key()?;
        let number = self.workspace_mut(&key).number;
        let current = self
            .monitors
            .iter()
            .find(|m| m.id == key.0)
            .ok_or("monitor not found")?;
        let target = nav::neighbor(
            current.rect,
            dir,
            self.monitors.iter().map(|m| (m.id.as_str(), m.rect)),
        )
        .ok_or_else(|| format!("no monitor in direction {dir}"))?
        .to_owned();
        self.bring_space(number, &(target, key.1))
    }

    /// Moves workspace `number` to monitor `monitor` on the current desktop,
    /// where it is shown (from the launcher or a task bar menu).
    fn move_space_to_monitor(&mut self, number: u32, monitor: &str) -> Result<(), String> {
        self.spaces_on()?;
        let target = (monitor.to_owned(), self.current_desktop());
        self.bring_space(number, &target)
    }

    /// Gives workspace `number` a name; an empty one takes it away.
    fn rename_space(&mut self, number: u32, name: &str) -> Result<(), String> {
        self.spaces_on()?;
        let name = spaces::clean_name(name);
        let field = match self.shown_place(number) {
            Some((key, zone)) => {
                let ws = self.workspaces.get_mut(&key).expect("shown there");
                match zone {
                    Some(zone) => &mut ws.group_mut(zone).expect("shown there").name,
                    None => &mut ws.name,
                }
            }
            None => {
                &mut self
                    .spaces
                    .get_mut(number)
                    .ok_or_else(|| format!("workspace {number} does not exist"))?
                    .workspace
                    .name
            }
        };
        field.clone_from(&name);
        tracing::info!(
            workspace = number,
            named = name.is_some(),
            "Workspace renamed"
        );
        if name.is_none() {
            self.spaces.drop_disposable();
        }
        self.taskbars_dirty = true;
        Ok(())
    }

    // ----- Workspaces as groups of windows in zones -------------------------------

    /// Workspace mode "zone": a workspace is a group of windows in one zone
    /// of a monitor, and every zone shows one.
    fn zone_mode(&self) -> bool {
        self.space_mode == WorkspaceMode::Zone
    }

    /// Where workspace `number` is shown: the monitor and desktop, and in
    /// workspace mode "zone" the zone.
    fn shown_place(&self, number: u32) -> Option<(WsKey, Option<usize>)> {
        if self.zone_mode() {
            self.workspaces.iter().find_map(|(key, ws)| {
                let zone = ws.zone_of_group(number)?;
                Some((key.clone(), Some(zone)))
            })
        } else {
            self.shown_at(number).map(|key| (key, None))
        }
    }

    /// The groups of windows shown in the zones of the monitors.
    fn shown_groups(&self) -> impl Iterator<Item = (&WsKey, usize, &GroupTag)> {
        self.workspaces.iter().flat_map(|(key, ws)| {
            ws.zones()
                .iter()
                .enumerate()
                .filter_map(move |(zone, z)| Some((key, zone, z.group.as_ref()?)))
        })
    }

    /// The numbers of the groups in the zones of monitors that are gone,
    /// which wait there with their windows. Not those of an outline (see
    /// [`Wm::stow_workspace`]): they are hidden ones, or gone.
    fn parked_groups(&self) -> impl Iterator<Item = u32> + '_ {
        self.parked_with_windows().flat_map(|ws| {
            ws.zones()
                .iter()
                .filter_map(|z| z.group.as_ref().map(|g| g.number))
        })
    }

    /// The numbers of the workspaces of monitors that are gone, which wait
    /// there with their windows (see [`Wm::parked_groups`]).
    fn parked_numbers(&self) -> impl Iterator<Item = u32> + '_ {
        self.parked_with_windows().map(|ws| ws.number)
    }

    fn parked_with_windows(&self) -> impl Iterator<Item = &Workspace> + '_ {
        self.parked
            .workspaces()
            .filter(|(monitor, desktop, _)| {
                !self
                    .outlined
                    .contains(&((*monitor).to_owned(), (*desktop).clone()))
            })
            .map(|(_, _, ws)| ws)
    }

    /// Number and name for the group in zone `zone` at `key`: those of the
    /// group that was there in the last run, otherwise the lowest free
    /// number.
    fn number_for_zone(&mut self, key: &WsKey, zone: usize) -> (u32, Option<String>) {
        let found = self.space_reserve.iter().position(|s| {
            s.visible
                && s.zone == Some(zone)
                && s.workspace.monitor == key.0
                && s.workspace.desktop == key.1
        });
        if let Some(index) = found {
            let saved = self.space_reserve.remove(index);
            if !self.number_taken(saved.number) {
                return (saved.number, saved.name);
            }
        }
        (spaces::lowest_free(self.numbers_in_use()), None)
    }

    /// Workspace mode "zone": every zone at `key` that holds windows (or
    /// has windows minimized from it) shows a group with a number. Called
    /// before the windows there are arranged, so that it holds whichever
    /// way a window came into a zone.
    fn ensure_space_groups(&mut self, key: &WsKey) {
        if !self.spaces_enabled() || !self.zone_mode() {
            return;
        }
        let Some(ws) = self.workspaces.get_mut(key) else {
            return;
        };
        // Numbered below, with the reserve of the last run in mind.
        if !ws.ensure_groups(|| 0) {
            return;
        }
        let new: Vec<usize> = (0..ws.zones().len())
            .filter(|&zone| ws.group(zone).is_some_and(|g| g.number == 0))
            .collect();
        for zone in new {
            let (number, name) = self.number_for_zone(key, zone);
            if let Some(group) = self
                .workspaces
                .get_mut(key)
                .and_then(|ws| ws.group_mut(zone))
            {
                group.number = number;
                group.name = name;
            }
            tracing::info!(
                monitor = key.0,
                zone,
                workspace = number,
                "Workspace created in a zone"
            );
        }
        self.taskbars_dirty = true;
    }

    /// The zone at `key` under the mouse pointer, or else (the pointer is
    /// on the task bar) the one below it.
    fn pointer_zone(&self, key: &WsKey) -> Option<usize> {
        let (x, y) = position::cursor_pos();
        let ws = self.workspaces.get(key)?;
        ws.zone_at(x, y).or_else(|| {
            ws.zones()
                .iter()
                .position(|z| (z.rect.x..z.rect.right()).contains(&x))
        })
    }

    /// The zone at `key` that `window` is in, or else the one its middle
    /// is over.
    fn window_zone(&self, key: &WsKey, window: Window) -> Option<usize> {
        let ws = self.workspaces.get(key)?;
        ws.zone_of(window.id()).or_else(|| {
            let rect = window.rect();
            ws.zone_at(rect.x + rect.width / 2, rect.y + rect.height / 2)
        })
    }

    /// The zone in use: that of the focused window, otherwise the one an
    /// empty group was just shown in, otherwise the one under the mouse
    /// pointer.
    fn current_space(&mut self) -> Result<(WsKey, usize), String> {
        let key = self.current_key()?;
        self.workspace_mut(&key);
        let focused = self
            .focused()
            .and_then(|w| self.workspaces.get(&key)?.zone_of(w.id()));
        let empty = self
            .empty_zone
            .filter(|_| self.empty_focus.as_ref() == Some(&key));
        let zone = focused
            .or(empty)
            .or_else(|| self.pointer_zone(&key))
            .unwrap_or(0);
        Ok((key, zone))
    }

    /// Gives the focus to the window of the group in zone `zone` at `key`
    /// that had it last (or one that is visible there); to the desktop if
    /// the group has none, and actions that need the zone in use go there
    /// then.
    fn focus_group(&mut self, key: &WsKey, zone: usize) {
        let target = self.workspaces.get(key).and_then(|ws| {
            let tree = &ws.zones().get(zone)?.tree;
            ws.group(zone)
                .and_then(|g| g.last_focus)
                .or(ws.last_focus)
                .filter(|id| tree.contains(*id))
                .or_else(|| {
                    ws.placements()
                        .iter()
                        .find(|p| p.visible && tree.contains(p.id))
                        .map(|p| p.id)
                })
        });
        tracing::debug!(target, zone, "Focus to the group shown");
        match target.map(Window::from_id) {
            Some(window) => {
                self.empty_focus = None;
                self.focus_after_restore(window);
            }
            None => {
                self.space_focus = None;
                position::focus_shell();
                self.empty_focus = Some(key.clone());
                self.empty_zone = Some(zone);
            }
        }
    }

    /// A new, empty group with this number for zone `zone` at `key`, as a
    /// hidden one is kept (see [`Workspace::from_zone`]).
    fn new_group(&mut self, number: u32, key: &WsKey, zone: usize) -> Workspace {
        self.space_reserve.retain(|s| s.number != number);
        let fit = self.fit_for(&key.0);
        let ws = self.workspace_mut(key);
        let zone = zone.min(ws.zones().len().saturating_sub(1));
        let (rect, mode, gap) = ws
            .zones()
            .get(zone)
            .map_or((Rect::new(0, 0, 1920, 1080), ZoneMode::Auto, 0), |z| {
                (z.rect, z.mode, ws.gap())
            });
        let mut content = ZoneContent::empty(mode);
        content.group = Some(GroupTag::new(number));
        tracing::info!(
            monitor = key.0,
            zone,
            workspace = number,
            "Workspace created in a zone"
        );
        Workspace::from_zone(content, rect, gap, fit)
    }

    /// Shows the group `incoming` (kept as a hidden one is) in zone `zone`
    /// at `key`, in place of the group there, which is hidden (or dropped
    /// if it is of no use). With `focus` the window of `incoming` that had
    /// the focus last gets it.
    fn put_group(&mut self, key: &WsKey, zone: usize, mut incoming: Workspace, focus: bool) {
        // The group that leaves has its number.
        self.workspace_mut(key);
        self.ensure_space_groups(key);
        let zones = self.workspaces[key].zones().len();
        // Its zone may be gone (another layout): the last one then.
        let zone = zone.min(zones.saturating_sub(1));
        let number = incoming.number;
        self.keep_private_out(&mut incoming, key, Some(zone));
        let showing = incoming.windows();
        let fit = self.fit_for(&key.0);
        let ws = self.workspaces.get_mut(key).expect("made above");
        ws.set_fit(fit);
        let outgoing = ws.put_zone(zone, incoming.into_zone());
        let now = Instant::now();
        // First the windows that come, then those that go (see `put_on`).
        self.reveal_windows(&showing, now);
        self.apply(key);
        self.hide_group(key, zone, outgoing, now);
        self.timers.set(SPACE_TIMER, SPACE_SETTLE_MS);
        tracing::info!(
            monitor = key.0,
            zone,
            workspace = number,
            windows = showing.len(),
            "Workspace shown in a zone"
        );
        if focus {
            self.focus_group(key, zone);
        }
        self.taskbars_dirty = true;
    }

    /// Hides the group `outgoing` that was shown in zone `zone` at `key`
    /// (see [`Wm::hide_space`]). Nothing to hide for a zone that held
    /// nothing.
    fn hide_group(&mut self, key: &WsKey, zone: usize, mut outgoing: ZoneContent, now: Instant) {
        if outgoing.group.is_none() {
            if outgoing.is_unused() {
                return;
            }
            let (number, name) = self.number_for_zone(key, zone);
            outgoing.group = Some(GroupTag {
                name,
                ..GroupTag::new(number)
            });
        }
        let fit = self.fit_for(&key.0);
        let (rect, gap) = self
            .workspaces
            .get(key)
            .and_then(|ws| {
                let last = ws.zones().len().checked_sub(1)?;
                Some((ws.zones()[zone.min(last)].rect, ws.gap()))
            })
            .unwrap_or((Rect::new(0, 0, 1920, 1080), 0));
        let hidden = Workspace::from_zone(outgoing, rect, gap, fit);
        self.hide_space(key, Some(zone), hidden, now);
    }

    /// Action `workspace N` in workspace mode "zone": shows group N in its
    /// zone (the focus goes there), brings it over from another desktop or
    /// from a monitor that is gone, or makes it in the zone in use (`here`,
    /// if given).
    fn show_group(&mut self, number: u32, here: Option<(WsKey, usize)>) -> Result<(), String> {
        let here = match here {
            Some(here) => here,
            None => self.current_space()?,
        };
        if let Some((key, Some(zone))) = self.shown_place(number) {
            if key.1 == here.0.1 && self.area_for(&key.0).is_some() {
                self.focus_group(&key, zone);
                return Ok(());
            }
            return self.bring_group(number, &here.0, here.1);
        }
        if let Some(hidden) = self.spaces.get(number) {
            let location = hidden.location.clone();
            if let Some(zone) = hidden.zone
                && location.1 == here.0.1
                && self.area_for(&location.0).is_some()
            {
                let hidden = self.spaces.take(number).expect("found above");
                self.put_group(&location, zone, hidden.workspace, true);
                return Ok(());
            }
            return self.bring_group(number, &here.0, here.1);
        }
        if self.parked_groups().any(|n| n == number) {
            return Err(format!(
                "workspace {number} is on a monitor that is not connected"
            ));
        }
        let group = self.new_group(number, &here.0, here.1);
        self.put_group(&here.0, here.1, group, true);
        Ok(())
    }

    /// Brings group `number` into zone `zone` at `target` and shows it
    /// there: from another zone, monitor or desktop, or from a monitor that
    /// is gone. The group shown there is hidden; the zone it leaves gets
    /// back the group hidden there last.
    fn bring_group(&mut self, number: u32, target: &WsKey, zone: usize) -> Result<(), String> {
        self.bring_group_with(number, target, zone, true)
    }

    /// [`bring_group`](Self::bring_group); with `focus` the focus goes
    /// there.
    fn bring_group_with(
        &mut self,
        number: u32,
        target: &WsKey,
        zone: usize,
        focus: bool,
    ) -> Result<(), String> {
        let shown = self
            .shown_place(number)
            .and_then(|(key, z)| Some((key, z?)));
        let from = match &shown {
            Some((key, z)) if key == target && *z == zone => {
                if focus {
                    self.focus_group(target, zone);
                }
                return Ok(());
            }
            Some((key, _)) => key.clone(),
            None => self
                .spaces
                .get(number)
                .map(|h| h.location.clone())
                .ok_or_else(|| format!("workspace {number} does not exist"))?,
        };
        if self.area_for(&target.0).is_none() {
            return Err("that monitor is not connected".into());
        }
        let desktop = if from.1 == target.1 {
            None
        } else {
            self.require_desktop_control()?;
            let index = self
                .desktop_ids
                .iter()
                .position(|d| *d == target.1)
                .ok_or("the desktop is not known")?;
            Some(index)
        };
        let mut group = match &shown {
            Some((key, z)) => {
                let fit = self.fit_for(&key.0);
                let ws = self.workspaces.get_mut(key).expect("shown there");
                let rect = ws.zones()[*z].rect;
                let gap = ws.gap();
                let content = ws.take_zone(*z);
                Workspace::from_zone(content, rect, gap, fit)
            }
            None => self.spaces.take(number).expect("hidden").workspace,
        };
        // To the other desktop first (see `bring_space`).
        let mut stayed = Vec::new();
        if let Some(index) = desktop {
            for id in group.windows() {
                let window = Window::from_id(id);
                if let Err(e) = vdesk::move_window(window, index) {
                    tracing::warn!(hwnd = id, "Window stays on its desktop: {e}");
                    group.remove(id);
                    stayed.push(window);
                }
            }
        }
        tracing::info!(
            workspace = number,
            from = from.0,
            to = target.0,
            zone,
            desktop = desktop.is_some(),
            "Workspace moved to a zone"
        );
        self.put_group(target, zone, group, focus);
        if let Some((key, z)) = shown {
            match self.spaces.latest_in(&key, Some(z)) {
                Some(next) => {
                    let hidden = self.spaces.take(next).expect("hidden there");
                    self.put_group(&key, z, hidden.workspace, false);
                }
                None => self.apply(&key),
            }
        }
        for window in stayed {
            if let Some(tracked) = self.windows.get_mut(&window) {
                tracked.minimized = window.is_minimized();
            }
            if !window.is_minimized() {
                self.tile(window, None);
            }
        }
        self.taskbars_dirty = true;
        Ok(())
    }

    /// Action `move-workspace` in workspace mode "zone": the group in use
    /// to the zone in that direction, also on another monitor.
    fn move_group_dir(&mut self, dir: Direction) -> Result<(), String> {
        let (key, zone) = self.current_space()?;
        let number = self
            .workspaces
            .get(&key)
            .and_then(|ws| ws.group(zone))
            .map(|g| g.number)
            .ok_or("no workspace in this zone")?;
        let from = self.workspaces[&key].zones()[zone].rect;
        let monitors: Vec<WsKey> = self
            .monitors
            .iter()
            .map(|m| (m.id.clone(), key.1.clone()))
            .collect();
        let mut zones: Vec<((WsKey, usize), Rect)> = Vec::new();
        for other in monitors {
            let ws = self.workspace_mut(&other);
            for (index, z) in ws.zones().iter().enumerate() {
                if other != key || index != zone {
                    zones.push(((other.clone(), index), z.rect));
                }
            }
        }
        let found = nav::neighbor(
            from,
            dir,
            zones.iter().enumerate().map(|(i, (_, rect))| (i, *rect)),
        )
        .ok_or_else(|| format!("no zone in direction {dir}"))?;
        let (target, target_zone) = zones.swap_remove(found).0;
        self.bring_group(number, &target, target_zone)
    }

    /// Group `number` to zone `zone` of monitor `monitor` on the current
    /// desktop, where it is shown (from the launcher or a task bar menu).
    fn move_group_to_zone(
        &mut self,
        number: u32,
        monitor: &str,
        zone: usize,
    ) -> Result<(), String> {
        self.spaces_on()?;
        let target = (monitor.to_owned(), self.current_desktop());
        self.bring_group(number, &target, zone)
    }

    /// Workspace mode "zone": moves a window into group `number` (a
    /// floating one is tiled there): into its zone if it is shown,
    /// minimized with it if it is hidden. A group that does not exist is
    /// made, hidden, for the window's zone. The focus moves on if the
    /// window had it.
    fn send_to_group(&mut self, window: Window, number: u32) -> Result<(), String> {
        self.require_not_scratchpad(window)?;
        let from = self.workspace_of(window);
        let from_zone = from
            .as_ref()
            .and_then(|key| self.workspaces[key].zone_of(window.id()));
        if let (Some(key), Some(zone)) = (&from, from_zone)
            && self.workspaces[key]
                .group(zone)
                .is_some_and(|g| g.number == number)
        {
            return Ok(());
        }
        let here = from.clone().unwrap_or_else(|| self.key_for_window(window));
        let here_zone = from_zone
            .or_else(|| self.window_zone(&here, window))
            .unwrap_or(0);
        let shown = self
            .shown_place(number)
            .and_then(|(key, zone)| Some((key, zone?)));
        let hidden = self.spaces.get(number).map(|h| h.location.clone());
        if shown.is_none() && hidden.is_none() && self.parked_groups().any(|n| n == number) {
            return Err(format!(
                "workspace {number} is on a monitor that is not connected"
            ));
        }
        let location = shown
            .as_ref()
            .map(|(key, _)| key.clone())
            .or(hidden)
            .unwrap_or_else(|| here.clone());
        if location.1 != here.1 {
            self.require_desktop_control()?;
            let index = self
                .desktop_ids
                .iter()
                .position(|d| *d == location.1)
                .ok_or("the desktop of that workspace is not known")?;
            vdesk::move_window(window, index)?;
        }
        let focused = self.focused() == Some(window);
        let maximized = window.is_maximized();
        self.cast_windows.remove(&window);
        self.mark_tiled(window, window.rect());
        self.untile(window);
        if let Some(tracked) = self.windows.get_mut(&window) {
            tracked.slot = None;
            tracked.drift = None;
        }
        match shown {
            Some((key, zone)) => {
                self.workspace_mut(&key)
                    .insert(window.id(), Some(zone), None);
                self.apply(&key);
                if maximized {
                    self.unmaximize_inserted(window);
                }
            }
            None => {
                if self.spaces.get(number).is_none() {
                    let group = self.new_group(number, &location, here_zone);
                    self.spaces
                        .hide_in(location.clone(), Some(here_zone), group);
                }
                let fit = self.fit_for(&location.0);
                let hidden = self.spaces.get_mut(number).expect("hidden there");
                hidden.workspace.set_fit(fit);
                hidden.workspace.insert(window.id(), None, None);
                if let Some(tracked) = self.windows.get_mut(&window) {
                    tracked.minimized = true;
                    tracked.space_change = Some(Instant::now());
                }
                self.drifting.remove(&window);
                position::minimize_inactive(window);
                self.timers.set(SPACE_TIMER, SPACE_SETTLE_MS);
            }
        }
        tracing::info!(
            hwnd = window.id(),
            workspace = number,
            "Window moved to workspace"
        );
        if focused {
            match (from, from_zone) {
                (Some(key), Some(zone)) => self.focus_group(&key, zone),
                // A floating window that is minimized now.
                _ if self.spaces.contains(window.id()) => {
                    position::focus_shell();
                }
                _ => {}
            }
        }
        self.taskbars_dirty = true;
        Ok(())
    }

    /// The workspace mode in force changed (see [`effective_space_mode`]):
    /// the hidden workspaces of the other mode are given up and their
    /// windows restored (as when workspaces are switched off), and the
    /// numbering starts afresh.
    fn change_space_mode(&mut self, mode: WorkspaceMode) {
        tracing::info!(?mode, "Workspace mode changed");
        self.dissolve_spaces();
        self.space_reserve.clear();
        self.space_mode = mode;
        self.empty_focus = None;
        let keys: Vec<WsKey> = self.workspaces.keys().cloned().collect();
        for key in keys {
            let zone_mode = self.zone_mode();
            let ws = self.workspaces.get_mut(&key).expect("listed");
            ws.clear_groups();
            ws.number = 0;
            ws.name = None;
            if !zone_mode {
                let (number, name) = self.number_for(&key);
                let ws = self.workspaces.get_mut(&key).expect("listed");
                (ws.number, ws.name) = (number, name);
            }
            self.apply(&key);
        }
        // Minimized windows return to whatever is shown at their places
        // now; their old numbers belong to the other mode.
        let zone_mode = self.zone_mode();
        let numbers: Vec<(Window, u32)> = self
            .windows
            .iter()
            .filter_map(|(window, tracked)| {
                let slot = tracked.slot.as_ref()?;
                let ws = self.workspaces.get(&slot.key);
                let number = match ws {
                    Some(ws) if zone_mode => ws.group(slot.zone).map_or(0, |g| g.number),
                    Some(ws) => ws.number,
                    None => 0,
                };
                Some((*window, number))
            })
            .collect();
        for (window, number) in numbers {
            if let Some(slot) = self.windows.get_mut(&window).and_then(|t| t.slot.as_mut()) {
                slot.number = number;
            }
        }
        self.taskbars_dirty = true;
    }

    /// The user restored a window of a hidden workspace (from the taskbar
    /// of Windows, with Alt+Tab), or one that was minimized from a
    /// workspace that is hidden now: that workspace is shown, where it was
    /// if that is on the current desktop, otherwise where the window is.
    /// `false` if the window belongs to no hidden workspace.
    fn show_space_of(&mut self, window: Window) -> bool {
        let in_tree = self.spaces.number_of(window.id());
        let number = in_tree.or_else(|| {
            let slot = self.windows.get(&window)?.slot.as_ref()?;
            self.spaces.get(slot.number).map(|_| slot.number)
        });
        let Some(number) = number else {
            return false;
        };
        let hidden = self.spaces.get(number).expect("hidden");
        let location = hidden.location.clone();
        let group_zone = hidden.zone;
        tracing::info!(
            hwnd = window.id(),
            workspace = number,
            "A window of a hidden workspace was restored, showing it"
        );
        if let Some(zone) = group_zone {
            let here = location.1 == self.current_desktop() && self.area_for(&location.0).is_some();
            let shown = if here {
                let hidden = self.spaces.take(number).expect("hidden");
                self.put_group(&location, zone, hidden.workspace, false);
                Ok(())
            } else {
                let target = self.key_for_window(window);
                let at = self.window_zone(&target, window).unwrap_or(zone);
                self.bring_group(number, &target, at)
            };
            if let Err(e) = shown {
                tracing::warn!("{e}");
                return false;
            }
        } else if location.1 == self.current_desktop() && self.area_for(&location.0).is_some() {
            let hidden = self.spaces.take(number).expect("hidden");
            self.put_on(&location, hidden.workspace, false);
        } else {
            let target = self.key_for_window(window);
            if let Err(e) = self.bring_space(number, &target) {
                tracing::warn!("{e}");
                return false;
            }
        }
        if in_tree.is_none() {
            // Back to its place in the workspace it was minimized from.
            self.tile(window, None);
        }
        self.empty_focus = None;
        self.focus_after_restore(window);
        true
    }

    /// After workspaces were switched (see [`SPACE_SETTLE`]): windows that
    /// are minimized or restored other than their workspaces are. A window
    /// of a hidden workspace that is not minimized (it refused, or the user
    /// restored it at once) leaves it and is tiled where it is; one of a
    /// workspace that is shown and still minimized is taken out of it, as
    /// if the user had minimized it.
    fn settle_spaces(&mut self) {
        self.timers.kill(SPACE_TIMER);
        // Restores that were not seen: the focus is given anyway.
        self.space_restoring.clear();
        self.focus_when_restored();
        if self.settling {
            // Reading the monitors looks after them.
            return;
        }
        self.with_batched_apply(|wm| {
            let restored = wm.reconcile_minimized(false);
            wm.place_restored(restored);
        });
        if let Some((window, since)) = self.worked_focus.take()
            && since.elapsed() < WORKED_FOCUS
            && self.workspace_of(window).is_some()
            && !window.is_minimized()
        {
            tracing::info!(hwnd = window.id(), "Focus back to the window you worked in");
            self.activate(window);
        }
    }

    /// Windows of a monitor's workspaces that are hidden are not part of
    /// what is shown or arranged: `true` for a window in a hidden workspace
    /// and for one minimized from a workspace that is hidden now.
    fn in_hidden_space(&self, window: Window) -> bool {
        self.spaces.contains(window.id())
            || self
                .windows
                .get(&window)
                .and_then(|t| t.slot.as_ref())
                .is_some_and(|slot| self.spaces.get(slot.number).is_some())
    }

    /// The workspace buttons of the task bar of `monitor` on `desktop`:
    /// the workspace shown there and those hidden there, the `primary`
    /// monitor also those of monitors that are not connected. None on the
    /// desktop of the private windows.
    fn space_buttons(&self, monitor: &str, desktop: &str, primary: bool) -> Vec<SpaceButton> {
        if !self.spaces_enabled() {
            return Vec::new();
        }
        let private = self
            .privacy
            .as_ref()
            .and_then(|s| s.desktop.as_deref())
            .is_some_and(|d| d == desktop);
        if private {
            return Vec::new();
        }
        if self.zone_mode() {
            return self.group_buttons(monitor, desktop, primary);
        }
        let shown = self
            .workspaces
            .get(&(monitor.to_owned(), desktop.to_owned()));
        let hidden: Vec<&Workspace> = self
            .spaces
            .iter()
            .filter(|h| {
                h.location.1 == desktop
                    && (h.location.0 == monitor
                        || (primary && self.area_for(&h.location.0).is_none()))
            })
            .map(|h| &h.workspace)
            .collect();
        let mut buttons: Vec<SpaceButton> = shown
            .map(|ws| (ws, SpaceState::Shown))
            .into_iter()
            .chain(hidden.into_iter().map(|ws| (ws, SpaceState::Hidden)))
            .map(|(ws, state)| SpaceButton {
                number: ws.number,
                label: ws.label(),
                state,
                anchor: None,
            })
            .collect();
        buttons.sort_by_key(|b| b.number);
        buttons
    }

    /// The buttons of the groups of windows of `monitor` on `desktop`
    /// (workspace mode "zone"), each at its zone: the group shown there and
    /// those hidden there; the `primary` monitor also those of monitors
    /// that are not connected, after the desktop label.
    fn group_buttons(&self, monitor: &str, desktop: &str, primary: bool) -> Vec<SpaceButton> {
        let key = (monitor.to_owned(), desktop.to_owned());
        let ws = self.workspaces.get(&key);
        let spans = ws.map_or_else(Vec::new, |ws| {
            taskbar::merge_spans(ws.zones().iter().map(|z| (z.rect.x, z.rect.right())))
        });
        let anchor = |zone: usize| {
            let x = ws?.zones().get(zone)?.rect.x;
            spans
                .iter()
                .find(|(left, right)| (*left..*right).contains(&x))
                .map(|(left, _)| *left)
        };
        let last = ws.map_or(0, |ws| ws.zones().len().saturating_sub(1));
        let label = |number: u32, name: Option<&str>| match name {
            Some(name) => format!("{number}: {name}"),
            None => number.to_string(),
        };
        // (zone, button); zone `usize::MAX` for those of other monitors.
        let mut buttons: Vec<(usize, SpaceButton)> = Vec::new();
        if let Some(ws) = ws {
            for (zone, z) in ws.zones().iter().enumerate() {
                if let Some(group) = &z.group {
                    buttons.push((
                        zone,
                        SpaceButton {
                            number: group.number,
                            label: label(group.number, group.name.as_deref()),
                            state: SpaceState::Shown,
                            anchor: anchor(zone),
                        },
                    ));
                }
            }
        }
        for hidden in self.spaces.iter().filter(|h| h.location.1 == desktop) {
            let here = hidden.location.0 == monitor;
            if !here && !(primary && self.area_for(&hidden.location.0).is_none()) {
                continue;
            }
            let zone = if here {
                hidden.zone.unwrap_or(0).min(last)
            } else {
                usize::MAX
            };
            let ws = &hidden.workspace;
            buttons.push((
                zone,
                SpaceButton {
                    number: ws.number,
                    label: label(ws.number, ws.name.as_deref()),
                    state: SpaceState::Hidden,
                    anchor: if here { anchor(zone) } else { None },
                },
            ));
        }
        buttons.sort_by_key(|(zone, b)| (*zone, b.number));
        buttons.into_iter().map(|(_, b)| b).collect()
    }

    /// The menu of a workspace button: show it, rename it, move it to
    /// another monitor.
    fn space_menu(&mut self, bar: usize, number: u32) {
        let Some(slot) = self.taskbars.iter().find(|s| s.id == bar) else {
            return;
        };
        let here = slot.monitor.clone();
        if self.zone_mode() {
            self.group_menu(bar, number, &here);
            return;
        }
        let mut monitors: Vec<&Monitor> = self.monitors.iter().collect();
        monitors.sort_by_key(|m| (m.rect.x, m.rect.y));
        let monitor_ids: Vec<String> = monitors.iter().map(|m| m.id.clone()).collect();
        let location = self
            .shown_at(number)
            .or_else(|| self.spaces.get(number).map(|h| h.location.clone()));
        let mut items = vec![
            MenuItem::entry(MENU_SPACE_SHOW, "Show"),
            MenuItem::entry(MENU_SPACE_RENAME, "Rename\u{2026}"),
        ];
        if monitors.len() > 1 {
            let entries = monitors
                .iter()
                .enumerate()
                .map(|(i, m)| {
                    let current = location.as_ref().is_some_and(|l| l.0 == m.id);
                    MenuItem::Entry {
                        id: MENU_SPACE_MONITOR + i as u32,
                        label: format!("{}: {}", i + 1, m.name),
                        checked: current,
                        enabled: !current,
                    }
                })
                .collect();
            items.push(MenuItem::Submenu {
                label: "Move to monitor".into(),
                items: entries,
            });
        }
        let (x, y) = position::cursor_pos();
        let Some(choice) = self
            .taskbars
            .iter()
            .find(|s| s.id == bar)
            .and_then(|slot| slot.bar.menu(x, y, &items))
        else {
            return;
        };
        let result = match choice {
            MENU_SPACE_SHOW => self.show_workspace(number, Some(&here)),
            MENU_SPACE_RENAME => self.open_rename(number, &here),
            id if id >= MENU_SPACE_MONITOR => {
                match monitor_ids.get((id - MENU_SPACE_MONITOR) as usize) {
                    Some(monitor) => self.move_space_to_monitor(number, monitor),
                    None => Ok(()),
                }
            }
            _ => Ok(()),
        };
        if let Err(e) = result {
            tracing::warn!("{e}");
        }
        self.taskbars_dirty = true;
    }

    /// The menu of a group's button (workspace mode "zone"): show it,
    /// rename it, move it to a zone of a monitor.
    fn group_menu(&mut self, bar: usize, number: u32, here: &str) {
        let desktop = self.current_desktop();
        let mut monitors: Vec<(String, String)> = self
            .monitors
            .iter()
            .map(|m| (m.id.clone(), m.name.clone()))
            .collect();
        monitors.sort_by_key(|(id, _)| {
            self.monitors
                .iter()
                .find(|m| m.id == *id)
                .map_or((0, 0), |m| (m.rect.x, m.rect.y))
        });
        let shown = self.shown_place(number);
        // (monitor, zone) of each entry of the submenu.
        let mut targets: Vec<(String, usize)> = Vec::new();
        let mut entries = Vec::new();
        for (i, (id, name)) in monitors.iter().enumerate() {
            let key = (id.clone(), desktop.clone());
            let zones = self.workspace_mut(&key).zones().len();
            for zone in 0..zones {
                let current = shown
                    .as_ref()
                    .is_some_and(|(k, z)| *k == key && *z == Some(zone));
                entries.push(MenuItem::Entry {
                    id: MENU_SPACE_MONITOR + targets.len() as u32,
                    label: format!("{}: {name}, zone {}", i + 1, zone + 1),
                    checked: current,
                    enabled: !current,
                });
                targets.push((id.clone(), zone));
            }
        }
        let items = vec![
            MenuItem::entry(MENU_SPACE_SHOW, "Show"),
            MenuItem::entry(MENU_SPACE_RENAME, "Rename\u{2026}"),
            MenuItem::Submenu {
                label: "Move to zone".into(),
                items: entries,
            },
        ];
        let (x, y) = position::cursor_pos();
        let Some(choice) = self
            .taskbars
            .iter()
            .find(|s| s.id == bar)
            .and_then(|slot| slot.bar.menu(x, y, &items))
        else {
            return;
        };
        let result = match choice {
            MENU_SPACE_SHOW => self.show_workspace(number, Some(here)),
            MENU_SPACE_RENAME => self.open_rename(number, here),
            id if id >= MENU_SPACE_MONITOR => match targets.get((id - MENU_SPACE_MONITOR) as usize)
            {
                Some((monitor, zone)) => self.move_group_to_zone(number, monitor, *zone),
                None => Ok(()),
            },
            _ => Ok(()),
        };
        if let Err(e) = result {
            tracing::warn!("{e}");
        }
        self.taskbars_dirty = true;
    }

    /// A minimized window whose place is in a workspace that is hidden now
    /// goes back into that workspace (see [`Wm::end_privacy`]). `false` if
    /// its workspace is not hidden.
    fn return_to_hidden_space(&mut self, window: Window) -> bool {
        let Some(tracked) = self.windows.get_mut(&window) else {
            return false;
        };
        let Some(slot) = tracked.slot.as_ref() else {
            return false;
        };
        let Some(hidden) = self.spaces.get_mut(slot.number) else {
            return false;
        };
        hidden.workspace.insert(window.id(), Some(slot.zone), None);
        tracked.slot = None;
        tracked.minimized = true;
        true
    }

    /// The workspaces as they are remembered across restarts: number, name
    /// and place of each, the hidden ones with their windows and
    /// arrangements, and those of the last run that have not come back.
    fn saved_spaces(&self) -> Vec<SavedSpace> {
        // Those shown: the monitors' workspaces, or the groups in their
        // zones (workspace mode "zone").
        let shown = |key: &WsKey, ws: &Workspace| -> Vec<SavedSpace> {
            if !self.zone_mode() {
                return vec![SavedSpace {
                    number: ws.number,
                    name: ws.name.clone(),
                    visible: true,
                    zone: None,
                    workspace: saved_workspace(key, ws),
                }];
            }
            ws.zones()
                .iter()
                .enumerate()
                .filter_map(|(zone, z)| {
                    let group = z.group.as_ref()?;
                    Some(SavedSpace {
                        number: group.number,
                        name: group.name.clone(),
                        visible: true,
                        zone: Some(zone),
                        workspace: saved_workspace(key, ws),
                    })
                })
                .collect()
        };
        let mut saved: Vec<SavedSpace> = self
            .workspaces
            .iter()
            .flat_map(|(key, ws)| shown(key, ws))
            .collect();
        for (monitor, desktop, ws) in self.parked.workspaces() {
            let key = (monitor.to_owned(), desktop.clone());
            saved.extend(shown(&key, ws));
        }
        for hidden in self.spaces.iter() {
            let ws = &hidden.workspace;
            let mut workspace = saved_workspace(&hidden.location, ws);
            let mut index = HashMap::new();
            for (zone, z) in ws.zones().iter().enumerate() {
                for id in z.tree.windows() {
                    if let Some(mut window) = self.saved_window(Window::from_id(id), ws, zone) {
                        window.hwnd = Some(id);
                        index.insert(id, workspace.windows.len());
                        workspace.windows.push(window);
                    }
                }
            }
            // Minimized from it before it was hidden: their places wait.
            let mut minimized: Vec<(&Window, &Tracked, &Slot)> = self
                .windows
                .iter()
                .filter_map(|(window, t)| Some((window, t, t.slot.as_ref()?)))
                .filter(|(_, t, slot)| t.mode == Mode::Tiled && slot.number == ws.number)
                .collect();
            minimized.sort_by_key(|(window, _, _)| window.id());
            for (window, tracked, slot) in minimized {
                index.insert(window.id(), workspace.windows.len());
                workspace.windows.push(SavedWindow {
                    exe: tracked.exe.clone(),
                    class: tracked.class.clone(),
                    title: tracked.title.clone(),
                    // A group has a single zone.
                    zone: if hidden.zone.is_some() { 0 } else { slot.zone },
                    stack: None,
                    closed: false,
                    hwnd: Some(window.id()),
                });
            }
            (workspace.trees, workspace.other_layouts) =
                ws.saved_trees(|id| index.get(&id).copied());
            saved.push(SavedSpace {
                number: ws.number,
                name: ws.name.clone(),
                visible: false,
                zone: hidden.zone,
                workspace,
            });
        }
        let taken: HashSet<u32> = saved.iter().map(|s| s.number).collect();
        saved.extend(
            self.space_reserve
                .iter()
                .filter(|s| !taken.contains(&s.number))
                .cloned(),
        );
        saved.sort_by_key(|s| s.number);
        saved
    }

    /// At the start, once the windows that are there were taken over: the
    /// hidden workspaces of the last run come back with the windows of
    /// theirs that are still minimized, recognized by handle (after a
    /// restart of Tessera) or by program and title (after one of Windows).
    /// Windows that the user restored meanwhile were tiled where they are.
    fn restore_hidden_spaces(&mut self) {
        let hidden: Vec<SavedSpace> = self
            .space_reserve
            .iter()
            .filter(|s| !s.visible)
            .cloned()
            .collect();
        self.space_reserve.retain(|s| s.visible);
        // Those shown in the other workspace mode do not come back.
        let zone_mode = self.zone_mode();
        self.space_reserve.retain(|s| s.zone.is_some() == zone_mode);
        // Those of desktops that are gone do not come back.
        if !self.desktop_ids.is_empty() {
            let desktops = &self.desktop_ids;
            self.space_reserve
                .retain(|s| desktops.contains(&s.workspace.desktop));
        }
        for saved in hidden {
            if self.number_taken(saved.number) {
                continue;
            }
            let location = (
                saved.workspace.monitor.clone(),
                saved.workspace.desktop.clone(),
            );
            // Only desktops that still exist.
            if !self.desktop_ids.is_empty() && !self.desktop_ids.contains(&location.1) {
                continue;
            }
            // Hidden in the other workspace mode: its windows are restored,
            // as when the mode changes while Tessera runs.
            if saved.zone.is_some() != zone_mode {
                let ids = self.match_hidden_windows(&saved.workspace);
                tracing::info!(
                    workspace = saved.number,
                    windows = ids.len(),
                    "Hidden in the other workspace mode, restoring its windows"
                );
                for id in ids.into_values() {
                    position::show_quietly(Window::from_id(id));
                }
                continue;
            }
            let mut workspace = match saved.zone {
                // A group of windows: one zone, as large as the monitor's
                // area until it is shown in a zone.
                Some(_) => {
                    let (area, gap) = self
                        .area_for(&location.0)
                        .unwrap_or((Rect::new(0, 0, 1920, 1080), 0));
                    let mut ws = Workspace::new(GROUP_LAYOUT, &[area], gap);
                    ws.set_fit(self.fit_for(&location.0));
                    ws
                }
                None => match self.layout_zones(&location.0, &saved.workspace.layout) {
                    Some((name, zones, gap)) => Workspace::new(name, &zones, gap),
                    None => Workspace::new(
                        saved.workspace.layout.clone(),
                        &vec![Rect::new(0, 0, 1920, 1080); saved.workspace.zones.len().max(1)],
                        0,
                    ),
                },
            };
            workspace.number = saved.number;
            workspace.name.clone_from(&saved.name);
            workspace.restore_modes(&saved.workspace.zones);
            let ids = self.match_hidden_windows(&saved.workspace);
            let mut by_index: Vec<(usize, WindowId)> =
                ids.iter().map(|(i, id)| (*i, *id)).collect();
            by_index.sort_unstable();
            for &(index, id) in &by_index {
                let zone = saved.workspace.windows[index].zone;
                workspace.insert(id, Some(zone), None);
                if let Some(tracked) = self.windows.get_mut(&Window::from_id(id)) {
                    tracked.minimized = true;
                    tracked.slot = None;
                    tracked.original.get_or_insert(Original {
                        rect: Window::from_id(id).normal_rect(),
                        maximized: false,
                    });
                }
            }
            workspace.restore_saved(&saved.workspace, |index| ids.get(&index).copied());
            if spaces::disposable(&workspace) {
                continue;
            }
            tracing::info!(
                workspace = saved.number,
                windows = ids.len(),
                "Hidden workspace back"
            );
            self.spaces.hide_in(location, saved.zone, workspace);
        }
        self.taskbars_dirty = true;
        if !self.spaces_enabled() {
            self.dissolve_spaces();
        }
    }

    /// The minimized, tiled windows that are in no workspace and belong to
    /// the hidden workspace `saved`, by position in its windows: by handle
    /// first, then by program, class and title.
    fn match_hidden_windows(&self, saved: &SavedWorkspace) -> HashMap<usize, WindowId> {
        let free = |window: &Window, tracked: &Tracked| {
            tracked.mode == Mode::Tiled
                && window.is_minimized()
                && self.workspace_of(*window).is_none()
                && !self.spaces.contains(window.id())
        };
        let mut matched: HashMap<usize, WindowId> = HashMap::new();
        for (index, entry) in saved.windows.iter().enumerate() {
            let Some(id) = entry.hwnd else {
                continue;
            };
            let window = Window::from_id(id);
            let same = self.windows.get(&window).is_some_and(|t| {
                free(&window, t) && t.exe.eq_ignore_ascii_case(&entry.exe) && t.class == entry.class
            });
            if same && !matched.values().any(|m| *m == id) {
                matched.insert(index, id);
            }
        }
        // The others by what they are, among those not matched yet.
        let mut rest = saved.clone();
        for index in matched.keys() {
            rest.windows[*index].closed = true;
        }
        let live: Vec<(WindowId, usize, WindowProps<'_>)> = self
            .windows
            .iter()
            // Not those that have their place in a workspace that is shown.
            .filter(|(window, t)| {
                free(window, t) && t.slot.is_none() && !matched.values().any(|m| *m == window.id())
            })
            .map(|(window, t)| (window.id(), usize::MAX, props(t)))
            .collect();
        matched.extend(rest.match_windows(&live));
        matched
    }

    // ----- Workspaces and positions --------------------------------------------

    /// Rearranges all windows of a workspace (in a batch phase only at its
    /// end).
    fn apply(&mut self, key: &WsKey) {
        self.ensure_space_groups(key);
        if let Some(batch) = &mut self.batch {
            if !batch.keys.contains(key) {
                batch.keys.push(key.clone());
            }
            return;
        }
        let Some(ws) = self.workspaces.get(key) else {
            return;
        };
        if ws.paused {
            return;
        }
        let placements = ws.placements();
        for p in &placements {
            let window = Window::from_id(p.id);
            // Windows the user maximized stay maximized until the user restores
            // them – then they land in their place in the tree. Those still
            // minimized (their workspace is being shown) once they are
            // restored.
            if window.is_maximized() || window.is_minimized() {
                continue;
            }
            let rect = self.room(key, p);
            if window.rect() != rect {
                position::set_rect(window, rect);
            }
        }
        // Put hidden stack/monocle windows behind the visible one.
        for hidden in placements.iter().filter(|p| !p.visible) {
            if let Some(top) = placements
                .iter()
                .find(|p| p.visible && p.rect == hidden.rect)
            {
                position::place_below(Window::from_id(hidden.id), Window::from_id(top.id));
            }
        }
        self.refresh_bars();
    }

    /// Target rect of a window (for stacks below the tab bar).
    fn target_rect(&self, key: &WsKey, id: WindowId) -> Option<Rect> {
        let placement = self
            .workspaces
            .get(key)?
            .placements()
            .into_iter()
            .find(|p| p.id == id)?;
        Some(self.room(key, &placement))
    }

    /// Where the window at `p` goes: below the tab bar if its stack has one.
    fn room(&self, key: &WsKey, p: &Placement) -> Rect {
        let alone = || {
            self.workspaces
                .get(key)
                .is_some_and(|ws| ws.zones().iter().any(|z| z.rect == p.rect))
        };
        if !p.stacked || (self.config.config.taskbar.enabled && alone()) {
            return p.rect;
        }
        with_stack_offset(p, self.stack_offset(&key.0))
    }

    /// Space above the windows of a stack for its tab bar, DPI-scaled:
    /// (height of the bar, gap to the windows).
    fn stack_offset(&self, monitor_id: &str) -> (i32, i32) {
        let dpi = self
            .monitors
            .iter()
            .find(|m| m.id == monitor_id)
            .map_or(96, |m| m.dpi);
        (
            scale_px(self.config.config.appearance.stack_bar_height, dpi),
            scale_px(4, dpi),
        )
    }

    /// Shows a tab bar above every stack on the current desktop. With task
    /// bars only above stacks that share their zone with other tiles: the
    /// task bar lists the windows of a stack that fills its zone.
    fn refresh_bars(&mut self) {
        self.taskbars_dirty = true;
        let current = self.current_desktop();
        let appearance = &self.config.config.appearance;
        let tab_bars = !self.config.config.taskbar.enabled;
        let mut wanted: Vec<(Tabs, Window, Vec<WindowId>)> = Vec::new();

        for ((monitor_id, desktop), ws) in &self.workspaces {
            if *desktop != current || ws.paused {
                continue;
            }
            let Some(monitor) = self.monitors.iter().find(|m| m.id == *monitor_id) else {
                continue;
            };
            let (bar_height, _) = self.stack_offset(monitor_id);
            let placements = ws.placements();
            // Stack windows follow each other directly in the layout.
            for group in placements.chunk_by(|a, b| a.stacked && b.stacked && a.rect == b.rect) {
                let Some(first) = group.first().filter(|p| p.stacked) else {
                    continue;
                };
                let alone = ws.zones().iter().any(|z| z.rect == first.rect);
                if alone && !tab_bars {
                    continue;
                }
                let active = group.iter().position(|p| p.visible).unwrap_or(0);
                let top = Window::from_id(group[active].id);
                if top.is_maximized() {
                    continue;
                }
                let ids: Vec<WindowId> = group.iter().map(|p| p.id).collect();
                let titles = ids
                    .iter()
                    .map(|id| {
                        self.windows
                            .get(&Window::from_id(*id))
                            .map_or_else(String::new, |t| t.title.clone())
                    })
                    .collect();
                let tabs = Tabs {
                    rect: Rect::new(first.rect.x, first.rect.y, first.rect.width, bar_height),
                    dpi: monitor.dpi,
                    titles,
                    windows: ids.iter().map(|id| Window::from_id(*id)).collect(),
                    active,
                    background: appearance.zone_color,
                    highlight: appearance.zone_highlight_color,
                    close_buttons: appearance.stack_close_button,
                };
                wanted.push((tabs, top, ids));
            }
        }

        let count = wanted.len();
        for (i, (tabs, top, ids)) in wanted.into_iter().enumerate() {
            if i == self.bars.len() {
                match TabBar::new(i) {
                    Ok(bar) => self.bars.push(BarSlot {
                        bar,
                        windows: Vec::new(),
                    }),
                    Err(e) => {
                        tracing::warn!("Tab bar could not be created: {e:#}");
                        break;
                    }
                }
            }
            let slot = &mut self.bars[i];
            slot.windows = ids;
            if let Err(e) = slot.bar.show(tabs, top) {
                tracing::warn!("Tab bar could not be drawn: {e:#}");
            }
        }
        for slot in self.bars.iter_mut().skip(count) {
            slot.bar.hide();
            slot.windows.clear();
        }
    }

    // ----- Task bars ---------------------------------------------------------------

    /// Gives every monitor in `monitors` its task bar and reserves its strip
    /// at the top, or removes the bars while they are switched off.
    fn dock_taskbars(&mut self, monitors: &[Monitor]) {
        let (enabled, height) = {
            let config = &self.config.config.taskbar;
            (config.enabled, config.height)
        };
        if !enabled {
            // Dropping a bar gives its strip back to Windows.
            self.taskbars.clear();
            self.timers.kill(CLOCK_TIMER);
            self.arm_status();
            return;
        }
        self.taskbars
            .retain(|slot| monitors.iter().any(|m| m.id == slot.monitor));
        for m in monitors {
            let index = match self.taskbars.iter().position(|s| s.monitor == m.id) {
                Some(index) => index,
                None => match TaskBar::new(self.next_taskbar) {
                    Ok(bar) => {
                        self.taskbars.push(TaskSlot {
                            id: self.next_taskbar,
                            monitor: m.id.clone(),
                            bar,
                        });
                        self.next_taskbar += 1;
                        self.taskbars.len() - 1
                    }
                    Err(e) => {
                        tracing::warn!("Task bar could not be created: {e:#}");
                        continue;
                    }
                },
            };
            let bar = &mut self.taskbars[index].bar;
            let before = bar.strip();
            let strip = bar.dock(m.rect, scale_px(height, m.dpi));
            if before != Some(strip) {
                tracing::debug!(monitor = m.id, ?strip, "Task bar docked");
            }
        }
        self.arm_clock();
        self.arm_status();
        self.taskbars_dirty = true;
    }

    /// Takes the strips of the task bars off the work areas of freshly read
    /// monitors. Windows does that too, but only reports it a moment after
    /// a bar was docked; until then everything would be arranged for the
    /// old work area first.
    fn reserve_strips(&self, monitors: &mut [Monitor]) {
        for m in monitors {
            let strip = self
                .taskbars
                .iter()
                .find(|slot| slot.monitor == m.id)
                .and_then(|slot| slot.bar.strip());
            if let Some(strip) = strip {
                let work = m.work_area;
                let top = work.y.max(strip.bottom()).min(work.bottom());
                m.work_area = Rect::from_ltrb(work.x, top, work.right(), work.bottom());
            }
        }
    }

    /// The shell wants the task bars placed again; after a restart of
    /// Explorer they also have to register again. Returns whether there are
    /// any, i.e. whether the monitors need to be refreshed (which places
    /// them).
    pub fn taskbars_displaced(&mut self, restarted: bool) -> bool {
        if restarted {
            for slot in &mut self.taskbars {
                slot.bar.forget_registration();
            }
        }
        !self.taskbars.is_empty()
    }

    /// Reads the list of virtual desktops for the desktop selector.
    fn read_desktops(&mut self) {
        self.desktop_ids = if self.desktop_control {
            vdesk::desktop_ids().unwrap_or_default()
        } else {
            Vec::new()
        };
    }

    /// Starts the timer for the next change of the displayed time.
    fn arm_clock(&self) {
        let config = &self.config.config.taskbar;
        if self.taskbars.is_empty()
            || (config.time_format.is_empty() && config.date_format.is_empty())
        {
            self.timers.kill(CLOCK_TIMER);
        } else {
            let seconds = config.time_format.contains('s');
            self.timers
                .set(CLOCK_TIMER, clock::ms_until_change(seconds));
        }
    }

    /// Reads the indicators right away and then every [`STATUS_MS`] while
    /// a task bar shows any; otherwise stops.
    fn arm_status(&mut self) {
        let on = !self.taskbars.is_empty();
        if self.modules.configure(&self.config.config.taskbar, on) {
            self.update_status();
        }
        let config = &self.config.config.taskbar;
        let shown = [config.battery, config.cpu, config.memory]
            .iter()
            .any(|at| *at != BarPosition::Off);
        if self.taskbars.is_empty() || !shown {
            self.timers.kill(STATUS_TIMER);
            self.health.clear();
            self.cpu_meter.reset();
            self.update_status();
            return;
        }
        self.read_status();
        self.timers.set(STATUS_TIMER, STATUS_MS);
    }

    /// The key mode that is active (`None`: the usual shortcuts), for the
    /// task bars.
    pub fn set_key_mode(&mut self, name: Option<&str>) {
        self.key_mode = name.map(str::to_owned);
        self.leave_key_mode = false;
        self.update_status();
    }

    /// The key mode's label was clicked since the last look.
    pub fn take_leave_key_mode(&mut self) -> bool {
        std::mem::take(&mut self.leave_key_mode)
    }

    /// Takes the readings of the modules that came from their threads.
    pub fn poll_modules(&mut self) {
        if self.modules.poll() {
            self.update_status();
        }
    }

    /// The indicators in the order they are shown at each end: media,
    /// the modules of the configuration, network, volume, battery,
    /// processor, memory.
    fn update_status(&mut self) {
        let config = &self.config.config.taskbar;
        let modules = &self.modules;
        let mut status = Vec::new();
        if let Some(media) = &modules.media
            && config.media != BarPosition::Off
        {
            let media = Indicator::Media {
                media: media.clone(),
                max_width: config.media_width,
            };
            status.push((media, config.media));
        }
        for (i, text) in modules.custom.iter().enumerate() {
            let (Some(text), Some(module), Ok(index)) =
                (text, config.modules.get(i), u8::try_from(i))
            else {
                continue;
            };
            let custom = Indicator::Custom {
                index,
                text: text.clone(),
                max_width: module.width,
            };
            status.push((custom, module.position));
        }
        if let Some(network) = modules.network
            && config.network != BarPosition::Off
        {
            status.push((Indicator::Network(network), config.network));
        }
        if let Some(volume) = modules.volume
            && config.volume != BarPosition::Off
        {
            status.push((Indicator::Volume(volume), config.volume));
        }
        status.extend(self.health.iter().cloned());
        status.retain(|(_, at)| *at != BarPosition::Off);
        // The key mode first, at the left end: where the eye starts.
        if let Some(name) = &self.key_mode {
            status.insert(0, (Indicator::KeyMode(name.clone()), BarPosition::Left));
        }
        if status != self.status {
            self.status = status;
            self.taskbars_dirty = true;
            // A reading shown in words follows.
            if let Some((bar, Hover::Indicator(kind))) = self.hover
                && self.tooltip.is_visible()
            {
                self.show_reading(bar, kind);
            }
        }
    }

    /// Reads battery, processor load and memory, as far as they are shown,
    /// each with its place. The processor load is known from the second
    /// reading on.
    fn read_status(&mut self) {
        let config = &self.config.config.taskbar;
        let off = BarPosition::Off;
        let mut status = Vec::new();
        if config.battery != off
            && let Some(battery) = health::battery()
        {
            status.push((Indicator::Battery(battery), config.battery));
        }
        if config.cpu != off {
            if let Some(load) = self.cpu_meter.sample() {
                status.push((Indicator::Cpu(load), config.cpu));
            }
        } else {
            self.cpu_meter.reset();
        }
        if config.memory != off
            && let Some(used) = health::memory()
        {
            status.push((Indicator::Memory(used), config.memory));
        }
        self.health = status;
        self.update_status();
    }

    /// The menu of the mode button of zone `zone` on task bar `bar`: the
    /// zone modes, the current one checked; the chosen one rearranges the
    /// zone.
    fn zone_mode_menu(&mut self, bar: usize, zone: usize) {
        let Some(slot) = self.taskbars.iter().find(|s| s.id == bar) else {
            return;
        };
        let key = (slot.monitor.clone(), self.current_desktop());
        let Some(current) = self
            .workspaces
            .get(&key)
            .and_then(|ws| ws.zones().get(zone))
            .map(|z| z.mode)
        else {
            return;
        };
        let items: Vec<MenuItem> = ZONE_MODES
            .iter()
            .enumerate()
            .map(|(i, (mode, label))| MenuItem::Entry {
                id: MENU_ZONE_MODE + i as u32,
                label: (*label).into(),
                checked: *mode == current,
                enabled: true,
            })
            .collect();
        let (x, y) = slot
            .bar
            .zone_button_rect(zone)
            .map_or_else(position::cursor_pos, |r| (r.x, r.bottom()));
        let previous = position::foreground();
        let chosen = slot.bar.menu(x, y, &items);
        let mode = chosen
            .and_then(|id| id.checked_sub(MENU_ZONE_MODE))
            .and_then(|i| ZONE_MODES.get(i as usize))
            .map(|(mode, _)| *mode);
        if let Some(mode) = mode
            && mode != current
            && let Some(ws) = self.workspaces.get_mut(&key)
            && zone < ws.zones().len()
        {
            // The window that had the focus stays in front, if it is there.
            let keep = previous
                .map(|w| w.id())
                .filter(|id| ws.zone_of(*id) == Some(zone))
                .or_else(|| ws.zones()[zone].tree.windows().first().copied());
            ws.set_zone_mode(zone, mode, keep);
            tracing::info!(monitor = key.0, zone = zone + 1, ?mode, "Zone mode changed");
            self.apply(&key);
        }
        // The task bar took the focus for its menu.
        match previous.filter(|w| w.exists() && !w.is_minimized() && !is_own_window(*w)) {
            Some(window) => {
                position::focus(window);
            }
            None if position::foreground().is_some_and(is_own_window) => {
                position::focus_shell();
            }
            None => {}
        }
        self.taskbars_dirty = true;
    }

    /// The power menu of the power button of a task bar: lock, sign out,
    /// sleep, hibernate, restart, shut down. Only carried out once chosen
    /// from the menu.
    fn power_menu(&mut self, bar: usize) {
        let Some(slot) = self.taskbars.iter().find(|s| s.id == bar) else {
            return;
        };
        let mut items = Vec::new();
        for action in PowerAction::ALL
            .into_iter()
            .filter(|a| power::available(*a))
        {
            if action.starts_group() && !items.is_empty() {
                items.push(MenuItem::Separator);
            }
            items.push(MenuItem::entry(
                MENU_POWER + action.index() as u32,
                action.label(),
            ));
        }
        let previous = position::foreground();
        // Below the button, else at the pointer.
        let (x, y) = match (slot.bar.power_rect(), slot.bar.strip()) {
            (Some(button), Some(strip)) => (button.x, strip.bottom()),
            _ => position::cursor_pos(),
        };
        let chosen = slot.bar.menu(x, y, &items);
        let hwnd = slot.bar.hwnd();
        let action = chosen
            .and_then(|id| id.checked_sub(MENU_POWER))
            .and_then(|i| PowerAction::at(i as usize));
        // The task bar took the focus for its menu.
        let previous = previous.filter(|w| {
            w.exists() && !w.is_minimized() && w.cloak() == Cloak::None && !self.is_off_desktop(*w)
        });
        match previous {
            Some(window) => {
                position::focus(window);
            }
            None if position::foreground().is_some_and(is_own_window) => {
                position::focus_shell();
            }
            None => {}
        }
        if let Some(action) = action
            && let Err(e) = power::perform(action, hwnd)
        {
            tracing::warn!("{e:#}");
        }
    }

    /// Redraws the task bars if something they show may have changed.
    /// Called once after every round of events instead of at each place
    /// that changes something.
    pub fn flush_taskbars(&mut self) {
        if !std::mem::take(&mut self.taskbars_dirty) || self.taskbars.is_empty() {
            return;
        }
        if !self.desktop_notices {
            // Without desktop events the list is not kept up to date.
            self.read_desktops();
        }
        let desktop = self.current_desktop();
        let focused = position::foreground().filter(|w| self.windows.contains_key(w));
        let config = &self.config.config;
        let clock = [
            clock::date(&config.taskbar.date_format),
            clock::time(&config.taskbar.time_format),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("  ");
        let untiled = self.untiled_tasks(focused);
        let current_desktop = self.desktop_ids.iter().position(|id| *id == desktop);
        let private_desktop = self
            .privacy
            .as_ref()
            .and_then(|s| s.desktop.as_ref())
            .and_then(|id| self.desktop_ids.iter().position(|d| d == id));
        let (mut desktops, spare_desktop) = taskbar::desktop_order(
            self.desktop_ids.len(),
            private_desktop,
            current_desktop,
            self.last_desktop_in_use(private_desktop),
        );
        // With workspaces the desktop is only named; they are switched
        // with Windows' own keys.
        let desktop_label = if self.spaces_enabled() && !desktops.is_empty() {
            desktops.clear();
            current_desktop.map(|i| {
                if private_desktop == Some(i) {
                    taskbar::PRIVATE_SYMBOL.to_owned()
                } else {
                    format!("D{}", i + 1)
                }
            })
        } else {
            None
        };
        // On the current desktop the window itself is marked.
        let mut attention_desktops: Vec<usize> = self
            .attention
            .iter()
            .filter_map(|window| {
                let id = match self.workspace_of(*window) {
                    Some((_, desktop)) => desktop,
                    None => self.desktops.as_ref()?.window_desktop(*window)?,
                };
                self.desktop_ids.iter().position(|d| *d == id)
            })
            .filter(|i| Some(*i) != current_desktop)
            .collect();
        attention_desktops.sort_unstable();
        attention_desktops.dedup();
        // The monitor that gets the indicators with `indicators_primary_only`:
        // the first one if the primary one is not arranged (a Miracast
        // screen that is left alone).
        let primary = self
            .monitors
            .iter()
            .find(|m| m.primary)
            .or_else(|| self.monitors.first());

        let bars: Vec<(usize, Bar)> = self
            .taskbars
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| {
                let monitor = self.monitors.iter().find(|m| m.id == slot.monitor)?;
                let ws = self.workspaces.get(&(monitor.id.clone(), desktop.clone()));
                let rect = slot.bar.strip()?;
                // One segment above each zone; windows outside all zones
                // (floating, minimized) go to the nearest one.
                let mut spans = ws.map_or_else(Vec::new, |ws| {
                    taskbar::merge_spans(ws.zones().iter().map(|z| (z.rect.x, z.rect.right())))
                });
                if spans.is_empty() {
                    spans.push((rect.x, rect.right()));
                }
                let mut segments: Vec<Segment> = spans
                    .into_iter()
                    .map(|(left, right)| Segment {
                        left,
                        right,
                        tasks: Vec::new(),
                    })
                    .collect();
                let tiled = ws.map_or_else(Vec::new, |ws| self.tiled_tasks(ws, focused));
                let untiled = untiled
                    .iter()
                    .filter(|(on, ..)| *on == monitor.id)
                    .map(|(_, x, task)| (*x, task.clone()));
                for (x, task) in tiled.into_iter().chain(untiled) {
                    if let Some(i) = taskbar::nearest_segment(&segments, x) {
                        segments[i].tasks.push(task);
                    }
                }
                // Optionally a mode button at the end of each zone's part.
                let zone_buttons = match ws {
                    Some(ws) if config.taskbar.zone_mode_buttons => ws
                        .zones()
                        .iter()
                        .enumerate()
                        .filter_map(|(zone, z)| {
                            let right = segments
                                .iter()
                                .find(|s| (s.left..s.right).contains(&z.rect.x))?
                                .right;
                            Some(ZoneButton {
                                zone,
                                mode: z.mode,
                                right,
                            })
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                // Optionally only the primary monitor shows the indicators
                // and the power button.
                let extras = !config.taskbar.indicators_primary_only
                    || primary.is_some_and(|p| p.id == monitor.id);
                let bar = Bar {
                    rect,
                    dpi: monitor.dpi,
                    desktops: desktops.clone(),
                    current_desktop,
                    attention_desktops: attention_desktops.clone(),
                    private_desktop,
                    spare_desktop,
                    desktop_label: desktop_label.clone(),
                    spaces: self.space_buttons(
                        &monitor.id,
                        &desktop,
                        primary.is_some_and(|p| p.id == monitor.id),
                    ),
                    segments,
                    zone_buttons,
                    clock: clock.clone(),
                    // The key mode concerns every keyboard shortcut: on
                    // every bar.
                    status: if extras {
                        self.status.clone()
                    } else {
                        self.status
                            .iter()
                            .filter(|(i, _)| matches!(i, Indicator::KeyMode(_)))
                            .cloned()
                            .collect()
                    },
                    power_button: if extras {
                        config.taskbar.power_button
                    } else {
                        BarPosition::Off
                    },
                    percentages: config.taskbar.percentages,
                    background: config.appearance.zone_color,
                    highlight: config.appearance.zone_highlight_color,
                    attention: config.taskbar.attention_color,
                    close_buttons: config.taskbar.close_buttons,
                    drag: self.bar_drag.as_ref().map(|drag| DragMark {
                        window: drag.window,
                        target: drag
                            .mark
                            .filter(|(bar, _)| *bar == slot.id)
                            .map(|(_, mark)| mark),
                    }),
                };
                Some((i, bar))
            })
            .collect();
        for (i, bar) in bars {
            if let Err(e) = self.taskbars[i].bar.show(bar) {
                tracing::warn!("Task bar could not be drawn: {e:#}");
            }
        }
    }

    /// Index of the last desktop that holds windows: tiled ones (also on
    /// other desktops, the workspaces know them), floating and minimized
    /// ones. Scratchpads do not count, they are not listed either, and
    /// neither does the desktop `skip` (the private one).
    fn last_desktop_in_use(&self, skip: Option<usize>) -> Option<usize> {
        let index = |id: &str| {
            self.desktop_ids
                .iter()
                .position(|d| d == id)
                .filter(|i| Some(*i) != skip)
        };
        let tiled = self
            .workspaces
            .iter()
            .filter(|(_, ws)| !ws.is_empty())
            .filter_map(|((_, desktop), _)| index(desktop));
        let untiled = self
            .windows
            .iter()
            .filter(|(window, tracked)| {
                tracked.mode != Mode::Scratchpad && self.workspace_of(**window).is_none()
            })
            .filter_map(|(window, _)| self.desktops.as_ref()?.window_desktop(*window))
            .filter_map(|id| index(&id));
        tiled.chain(untiled).max()
    }

    /// The tiled windows of a workspace in the order of its zones, each with
    /// the horizontal center of its place.
    fn tiled_tasks(&self, ws: &Workspace, focused: Option<Window>) -> Vec<(i32, Task)> {
        ws.placements()
            .into_iter()
            .filter_map(|p| {
                let window = Window::from_id(p.id);
                let tracked = self.windows.get(&window)?;
                let task = Task {
                    window,
                    title: tracked.title.clone(),
                    state: if focused == Some(window) {
                        TaskState::Focused
                    } else if p.visible {
                        TaskState::Visible
                    } else {
                        TaskState::Hidden
                    },
                    stacked: p.stacked,
                    attention: self.attention.contains(&window),
                };
                Some((p.rect.center().0, task))
            })
            .collect()
    }

    /// Floating and minimized windows on the current desktop with the
    /// monitor they are on and their horizontal center, in a fixed order
    /// (the windows are kept in a hash map).
    fn untiled_tasks(&self, focused: Option<Window>) -> Vec<(String, i32, Task)> {
        let mut tasks: Vec<(String, i32, Task)> = self
            .windows
            .iter()
            .filter(|(window, tracked)| {
                tracked.mode != Mode::Scratchpad
                    && self.workspace_of(**window).is_none()
                    // Windows on other desktops are hidden by the shell.
                    && window.cloak() == Cloak::None
                    // Their titles would be on the shared screen.
                    && !self.is_hidden_private(**window)
                    // They belong to another workspace.
                    && !self.in_hidden_space(**window)
            })
            .filter_map(|(&window, tracked)| {
                let minimized = tracked.minimized || window.is_minimized();
                let task = Task {
                    window,
                    title: tracked.title.clone(),
                    state: if minimized {
                        TaskState::Minimized
                    } else if focused == Some(window) {
                        TaskState::Focused
                    } else {
                        TaskState::Visible
                    },
                    stacked: false,
                    attention: self.attention.contains(&window),
                };
                // A minimized window sits far off the screen; what counts
                // for it is where it will be restored.
                let rect = if minimized {
                    window.normal_rect()
                } else {
                    window.rect()
                };
                let monitor = self.monitor_of(window, minimized)?;
                Some((monitor.id.clone(), rect.center().0, task))
            })
            .collect();
        tasks.sort_by_key(|(_, _, task)| task.window.id());
        tasks
    }

    /// Monitor a window is on. A minimized window sits far off the screen;
    /// what counts for it is where it will be restored.
    fn monitor_of(&self, window: Window, minimized: bool) -> Option<&Monitor> {
        let by_position = || {
            let handle = monitor::handle_for_window(window);
            self.monitors.iter().find(|m| m.handle == handle)
        };
        let restored = minimized.then(|| window.normal_rect().center());
        restored
            .and_then(|(x, y)| self.monitors.iter().find(|m| m.rect.contains_point(x, y)))
            .or_else(by_position)
            .or(self.monitors.first())
    }

    /// Monitor and layout the zone editor should open with.
    pub fn editor_target(&mut self) -> Option<(String, String)> {
        let key = self.current_key().ok()?;
        let layout = self.workspace_mut(&key).layout.clone();
        Some((key.0, layout))
    }

    /// Sets a layout on a monitor (current desktop), e.g. from the editor.
    pub fn set_layout_on(&mut self, monitor: &str, layout: &str) -> Result<(), String> {
        // Scripts may still name a monitor by its device path, the
        // identifier of earlier versions.
        let Some(id) = self
            .monitors
            .iter()
            .find(|m| {
                refers_to(monitor, &m.id, &self.registry)
                    || m.path
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case(monitor))
            })
            .map(|m| m.id.clone())
        else {
            return Err(format!("monitor `{monitor}` does not exist"));
        };
        if self.config.layouts.get(layout).is_none() {
            return Err(format!("layout `{layout}` does not exist"));
        }
        let monitor = id.as_str();
        let key = (id.clone(), self.current_desktop());
        self.set_layout(&key, layout);
        tracing::info!(monitor, layout, "Layout set");
        self.show_zones(&key, None);
        self.timers.set(FLASH_TIMER, FLASH_MS);
        Ok(())
    }

    /// Switches the layout of a workspace and redistributes the windows.
    fn set_layout(&mut self, key: &WsKey, layout: &str) {
        let Some((name, zones, gap)) = self.layout_zones(&key.0, layout) else {
            return;
        };
        if self.spaces_enabled() && self.zone_mode() {
            // The groups stay in their zones; those of zones that are gone
            // are hidden.
            self.ensure_space_groups(key);
            let gone = self.workspace_mut(key).regroup_zones(name, &zones, gap);
            let now = Instant::now();
            for (zone, content) in gone {
                self.hide_group(key, zone, content, now);
                self.timers.set(SPACE_TIMER, SPACE_SETTLE_MS);
            }
            self.apply(key);
            return;
        }
        self.workspace_mut(key).switch_layout(name, &zones, gap);
        self.apply(key);
    }

    /// Recompute the rects of all workspaces; the windows of vanished
    /// monitors are moved to the primary monitor, and their workspaces are
    /// kept for the monitor's return (see [`Wm::unpark`]). With workspaces
    /// on, what a vanished monitor showed is hidden instead, as whole
    /// workspaces (see [`Wm::stow_workspace`]).
    fn relayout_workspaces(&mut self) {
        let focus = self
            .settle_focus
            .take()
            .or_else(|| self.focus_history.last().copied());
        let current = self.current_desktop();
        // Not while the monitors are only known by a stand-in (standby
        // shows one for a few seconds): their windows wait in the old way.
        let stow = self.spaces_enabled()
            && self.config.config.general.unplugged == Unplugged::Workspaces
            && !self.monitor_ids_provisional();
        self.with_batched_apply(|wm| {
            let keys: Vec<WsKey> = wm.workspaces.keys().cloned().collect();
            let mut carried = None;
            for key in keys {
                if wm.area_for(&key.0).is_some() {
                    let layout = wm.workspaces[&key].layout.clone();
                    wm.set_layout(&key, &layout);
                    continue;
                }
                if stow {
                    let focused = wm.stow_workspace(&key, focus.filter(|_| key.1 == current));
                    carried = carried.or(focused);
                    continue;
                }
                wm.outlined.remove(&key);
                let orphan = wm.workspaces.remove(&key).expect("exists");
                let windows = orphan.windows();
                tracing::info!(monitor = key.0, "Monitor removed, moving its windows");
                let model = wm.monitor_models.get(&key.0).cloned();
                let now = Instant::now();
                wm.parked
                    .park(&key.0, model.as_deref(), key.1.clone(), orphan, now);
                let Some(primary) = wm.monitors.first() else {
                    continue;
                };
                let target = (primary.id.clone(), key.1.clone());
                for id in windows {
                    wm.parked.displaced(id, &target.0, target.1.clone(), now);
                    wm.tile(Window::from_id(id), Some((target.clone(), None)));
                }
            }
            if let Some(carried) = carried {
                wm.show_worked_in(carried, &current, focus);
            }
        });
    }

    /// With workspaces on, the monitor of `key` is gone: the workspace it
    /// showed (in workspace mode "zone": the group of each zone) is hidden
    /// with its windows, like any other, and its outline is kept so that
    /// it is shown there again when the monitor is back (see
    /// [`Wm::show_returning`]). The one that holds `focus` is not hidden
    /// but returned, to be shown on the remaining monitor.
    fn stow_workspace(&mut self, key: &WsKey, focus: Option<Window>) -> Option<Carried> {
        self.ensure_space_groups(key);
        let mut orphan = self.workspaces.remove(key).expect("exists");
        let zone_mode = self.zone_mode();
        let focused = focus.and_then(|window| match orphan.zone_of(window.id()) {
            Some(zone) if zone_mode => orphan.group(zone).map(|g| g.number),
            Some(_) => Some(orphan.number),
            // Minimized by Windows when the monitor went away.
            None => self
                .windows
                .get(&window)?
                .slot
                .as_ref()
                .filter(|slot| slot.key == *key)
                .map(|slot| slot.number),
        });
        let mut outline = orphan.outline();
        let now = Instant::now();
        let mut hidden = Vec::new();
        let mut carried = None;
        let mut kept = false;
        if zone_mode {
            let fit = self.fit_for(&key.0);
            let gap = orphan.gap();
            for zone in 0..orphan.zones().len() {
                let rect = orphan.zones()[zone].rect;
                let mode = orphan.zones()[zone].mode;
                let content = orphan.take_zone(zone);
                let Some(number) = content.group.as_ref().map(|g| g.number) else {
                    continue;
                };
                let group = Workspace::from_zone(content, rect, gap, fit.clone());
                if focused == Some(number) {
                    carried = Some(Carried {
                        number,
                        zone: Some(zone),
                        workspace: group,
                    });
                    kept = true;
                    continue;
                }
                self.hide_space(key, Some(zone), group, now);
                if self.spaces.get(number).is_some() {
                    hidden.push(number);
                    kept = true;
                } else {
                    // Dropped, being of no use: nothing to bring back.
                    outline.put_zone(zone, ZoneContent::empty(mode));
                }
            }
        } else {
            let number = orphan.number;
            if focused == Some(number) {
                carried = Some(Carried {
                    number,
                    zone: None,
                    workspace: orphan,
                });
                kept = true;
            } else {
                self.hide_space(key, None, orphan, now);
                if self.spaces.get(number).is_some() {
                    hidden.push(number);
                    kept = true;
                }
            }
        }
        tracing::info!(
            monitor = key.0,
            hidden = ?hidden,
            carried = carried.as_ref().map(|c| c.number),
            focus = focus.map(Window::id),
            "Monitor removed, its workspaces move along"
        );
        if kept {
            let model = self.monitor_models.get(&key.0).cloned();
            self.parked
                .park(&key.0, model.as_deref(), key.1.clone(), outline, now);
            self.outlined.insert(key.clone());
        }
        self.timers.set(SPACE_TIMER, SPACE_SETTLE_MS);
        self.taskbars_dirty = true;
        carried
    }

    /// The workspace (or group) you worked in was on a monitor that went
    /// away: it is shown on the primary monitor instead of the one there,
    /// and its windows that Windows minimized come back.
    fn show_worked_in(&mut self, carried: Carried, desktop: &str, focus: Option<Window>) {
        let Some(primary) = self
            .monitors
            .iter()
            .find(|m| m.primary)
            .or(self.monitors.first())
        else {
            return;
        };
        let target = (primary.id.clone(), desktop.to_owned());
        let number = carried.number;
        match carried.zone {
            Some(zone) => self.put_group(&target, zone, carried.workspace, true),
            None => self.put_on(&target, carried.workspace, true),
        }
        // Back to their tiles once restored (see `on_minimize`).
        let minimized: Vec<Window> = self
            .settle_minimized
            .iter()
            .copied()
            .filter(|w| {
                self.windows
                    .get(w)
                    .and_then(|t| t.slot.as_ref())
                    .is_some_and(|slot| slot.number == number)
            })
            .collect();
        for window in &minimized {
            position::show_quietly(*window);
        }
        // Windows activates windows of its own while it moves and restores
        // them: the one you worked in gets the focus, now and once that is
        // over.
        if let Some(window) = focus.filter(|w| self.workspace_of(*w).is_some()) {
            self.activate(window);
        }
        self.worked_focus = focus.map(|w| (w, Instant::now()));
        tracing::info!(
            workspace = number,
            monitor = target.0,
            restored = minimized.len(),
            "The workspace you worked in, shown on the remaining monitor"
        );
    }

    /// Is `window` in a hidden workspace (or minimized from one) whose
    /// monitor is gone? It waits there for that monitor.
    fn waits_for_monitor(&self, window: Window) -> bool {
        let number = self.spaces.number_of(window.id()).or_else(|| {
            let slot = self.windows.get(&window)?.slot.as_ref()?;
            self.spaces.get(slot.number).map(|_| slot.number)
        });
        number
            .and_then(|n| self.spaces.get(n))
            .is_some_and(|h| self.area_for(&h.location.0).is_none())
    }

    /// A monitor that was gone is back as `key`, with workspaces on: what
    /// it showed when it went away (`outline`, see [`Wm::stow_workspace`])
    /// is shown there again, wherever it is now; workspaces that are gone
    /// meanwhile are left out. The focus stays where it is. `true` if any
    /// came back.
    fn show_returning(&mut self, key: &WsKey, outline: &Workspace) -> bool {
        let mut back = Vec::new();
        if self.zone_mode() {
            if self.workspaces.get(key).is_none_or(Workspace::is_empty) {
                let mut ws = outline.clone();
                ws.clear_groups();
                if let Some((name, zones, gap)) = self.layout_zones(&key.0, &outline.layout) {
                    ws.switch_layout(name, &zones, gap);
                }
                ws.set_fit(self.fit_for(&key.0));
                self.workspaces.insert(key.clone(), ws);
            }
            for (zone, z) in outline.zones().iter().enumerate() {
                let Some(number) = z.group.as_ref().map(|g| g.number) else {
                    continue;
                };
                if self.shown_place(number).is_none() && self.spaces.get(number).is_none() {
                    continue;
                }
                match self.bring_group_with(number, key, zone, false) {
                    Ok(()) => back.push(number),
                    Err(e) => tracing::warn!(workspace = number, "Not back: {e}"),
                }
            }
            self.apply(key);
        } else {
            let number = outline.number;
            if self.shown_at(number).is_some() || self.spaces.get(number).is_some() {
                match self.bring_space_with(number, key, false) {
                    Ok(()) => back.push(number),
                    Err(e) => tracing::warn!(workspace = number, "Not back: {e}"),
                }
            }
        }
        tracing::info!(
            monitor = key.0,
            workspaces = ?back,
            "Monitor is back, showing its workspaces again"
        );
        !back.is_empty()
    }

    // ----- Private windows ------------------------------------------------------

    /// Looks for indicator windows among all windows: at the start and
    /// after the configuration changed.
    pub fn scan_indicators(&mut self) {
        self.indicators.clear();
        for window in window::enumerate() {
            if let Some(label) = self.indicator_label(window) {
                self.indicators.insert(window, label);
            }
        }
        self.sharing_changed();
    }

    /// The program and class of `window` if it shows that the screen is
    /// shared. Titles stay out of the log.
    fn indicator_label(&self, window: Window) -> Option<String> {
        let privacy = &self.config.privacy;
        if !window.is_visible() || !window.is_top_level() {
            return None;
        }
        let class = window.class();
        if !privacy.may_indicate(&class) {
            return None;
        }
        let exe = window.exe();
        let title = window.title();
        privacy
            .is_indicator(WindowProps {
                exe: &exe,
                class: &class,
                title: &title,
            })
            .then(|| format!("{exe} {class}"))
    }

    fn check_indicator(&mut self, window: Window) {
        if self.indicators.contains_key(&window) {
            return;
        }
        if let Some(label) = self.indicator_label(window) {
            self.indicators.insert(window, label);
            self.sharing_changed();
        }
    }

    fn drop_indicator(&mut self, window: Window) {
        if self.indicators.remove(&window).is_some() {
            self.sharing_changed();
        }
    }

    /// Is the screen shared: an indicator window is shown, or the screen
    /// is cast via Miracast (if that counts)?
    fn is_shared(&self) -> bool {
        !self.indicators.is_empty() || (self.casting && self.config.privacy.miracast)
    }

    /// An indicator window, the casting or the configuration changed.
    fn sharing_changed(&mut self) {
        let shared = self.is_shared();
        if shared && !self.shared {
            let mut by: Vec<&str> = self.indicators.values().map(String::as_str).collect();
            if self.casting && self.config.privacy.miracast {
                by.push("Miracast");
            }
            by.sort_unstable();
            by.dedup();
            tracing::info!(?by, "Screen sharing started");
        } else if !shared && self.shared {
            tracing::info!("Screen sharing ended");
            self.privacy_suppressed = false;
        }
        self.shared = shared;
        // Only windows can disappear unnoticed.
        if self.indicators.is_empty() {
            self.timers.kill(INDICATOR_TIMER);
        } else {
            self.timers.set(INDICATOR_TIMER, INDICATOR_CHECK_MS);
        }
        self.update_privacy(false);
    }

    fn wants_privacy(&self) -> bool {
        self.config.privacy.has_windows()
            && (self.privacy_manual
                || (self.config.privacy.auto && self.is_shared() && !self.privacy_suppressed))
    }

    /// Hides or shows the private windows as asked for. Hiding happens at
    /// once; when the sharing ends they come back after
    /// [`PRIVACY_RESTORE_MS`], unless `now`.
    fn update_privacy(&mut self, now: bool) {
        match (self.wants_privacy(), self.privacy.is_some()) {
            (true, false) => {
                self.timers.kill(PRIVACY_TIMER);
                self.start_privacy();
            }
            (true, true) => self.timers.kill(PRIVACY_TIMER),
            (false, true) if now => self.end_privacy(),
            (false, true) => self.timers.set(PRIVACY_TIMER, PRIVACY_RESTORE_MS),
            (false, false) => {}
        }
    }

    /// Hides the private windows, or shows them again (also while the
    /// screen is shared: then they stay until it ends).
    fn toggle_privacy(&mut self) -> Result<(), String> {
        if self.privacy.is_some() {
            self.privacy_manual = false;
            self.privacy_suppressed = self.is_shared();
        } else if self.config.privacy.has_windows() {
            self.privacy_manual = true;
            self.privacy_suppressed = false;
        } else {
            return Err("no private windows are configured ([[privacy.windows]])".into());
        }
        self.update_privacy(true);
        Ok(())
    }

    fn is_hidden_private(&self, window: Window) -> bool {
        self.privacy
            .as_ref()
            .is_some_and(|s| s.hidden.contains_key(&window))
    }

    fn start_privacy(&mut self) {
        let settings = &self.config.config.privacy;
        let mut mode = settings.hide;
        if mode == HideMode::Desktop && !self.desktop_control {
            mode = HideMode::Minimize;
        }
        self.private_places.clear();
        self.private_stacks = RestoredStacks::default();
        self.privacy = Some(PrivateSession {
            mode,
            settings: (settings.hide, settings.windows.clone()),
            desktop: None,
            home: self.current_desktop(),
            hidden: HashMap::new(),
        });
        self.hide_preview();
        // All places first: hiding one window changes the stack it was in.
        let windows: Vec<(Window, Option<PrivatePlace>)> = self
            .windows
            .iter()
            .filter(|(_, tracked)| self.config.privacy.is_private(props(tracked)))
            .map(|(window, _)| (*window, self.place_of(*window)))
            .collect();
        // The other windows of their stacks stay: the hidden ones come back
        // to them.
        let private: HashSet<_> = windows.iter().map(|(window, _)| window.id()).collect();
        let mut stacks = HashSet::new();
        for place in windows.iter().filter_map(|(_, place)| place.as_ref()) {
            let Some(stack) = place.stack else {
                continue;
            };
            if !stacks.insert((place.key.clone(), place.zone, stack.group)) {
                continue;
            }
            let tree = &self.workspaces[&place.key].zones()[place.zone].tree;
            let Some((members, active)) = tree
                .stacks()
                .get(stack.group)
                .map(|(members, active)| (members.to_vec(), *active))
            else {
                continue;
            };
            let overflow = members.first().is_some_and(|id| tree.in_overflow(*id));
            for (index, id) in members.into_iter().enumerate() {
                if !private.contains(&id) {
                    let member = SavedStack {
                        group: stack.group,
                        index,
                        active: index == active,
                        overflow,
                    };
                    self.private_stacks
                        .join(place.key.clone(), place.zone, member, id, |_| true);
                }
            }
        }
        let hidden = self.with_batched_apply(|wm| {
            windows
                .into_iter()
                .filter(|(window, place)| wm.hide_private(*window, place.clone()))
                .count()
        });
        tracing::info!(windows = hidden, ?mode, "Private windows hidden");
        self.taskbars_dirty = true;
    }

    /// Zone and stack of a tiled window.
    fn place_of(&self, window: Window) -> Option<PrivatePlace> {
        let key = self.workspace_of(window)?;
        let ws = &self.workspaces[&key];
        let id = window.id();
        let zone = ws.zone_of(id)?;
        let tree = &ws.zones()[zone].tree;
        let stack = tree
            .stacks()
            .iter()
            .enumerate()
            .find_map(|(group, (windows, active))| {
                let index = windows.iter().position(|w| *w == id)?;
                Some(SavedStack {
                    group,
                    index,
                    active: index == *active,
                    overflow: tree.in_overflow(id),
                })
            });
        Some(PrivatePlace { key, zone, stack })
    }

    /// Hides one private window; `false` if it is not hidden (e.g. a
    /// scratchpad, minimized already, or running as administrator).
    fn hide_private(&mut self, window: Window, place: Option<PrivatePlace>) -> bool {
        let Some(session) = &self.privacy else {
            return false;
        };
        let mode = session.mode;
        if session.hidden.contains_key(&window) {
            return false;
        }
        let Some(tracked) = self.windows.get(&window) else {
            return false;
        };
        if tracked.mode == Mode::Scratchpad || !window.can_be_moved() {
            return false;
        }
        let minimized = tracked.minimized || window.is_minimized();
        let desktop = self
            .workspace_of(window)
            .map(|key| key.1)
            .or_else(|| {
                self.desktops
                    .as_ref()
                    .and_then(|d| d.window_desktop(window))
            })
            .unwrap_or_else(|| self.current_desktop());
        match mode {
            // Minimized windows stay as they are.
            HideMode::Minimize if minimized => return false,
            HideMode::Minimize => position::minimize_quietly(window),
            HideMode::Desktop => {
                let Some(index) = self.private_desktop_index() else {
                    return false;
                };
                if let Err(e) = self.send_to_desktop(window, index) {
                    tracing::warn!(hwnd = window.id(), "Private window not hidden: {e}");
                    return false;
                }
            }
        }
        if let Some(place) = place {
            self.private_places.insert(window, place);
        }
        if let Some(session) = &mut self.privacy {
            session.hidden.insert(window, desktop);
        }
        true
    }

    /// Index of the desktop for the private windows; created when the
    /// first one goes there.
    fn private_desktop_index(&mut self) -> Option<usize> {
        let wanted = self.privacy.as_ref()?.desktop.clone();
        if let Some(id) = wanted
            && let Ok(ids) = vdesk::desktop_ids()
            && let Some(index) = ids.iter().position(|d| *d == id)
        {
            return Some(index);
        }
        let name = format!("{} Private (Tessera)", taskbar::PRIVATE_SYMBOL);
        let id = vdesk::create_named(&name)
            .inspect_err(|e| tracing::warn!("No desktop for the private windows: {e}"))
            .ok()?;
        let index = vdesk::desktop_ids().ok()?.iter().position(|d| *d == id)?;
        self.privacy.as_mut()?.desktop = Some(id);
        self.read_desktops();
        Some(index)
    }

    /// Brings the hidden windows back, to their desktops and places, and
    /// removes the desktop they were on. Windows that were brought back by
    /// hand in the meantime stay where they are now.
    pub fn end_privacy(&mut self) {
        self.timers.kill(PRIVACY_TIMER);
        let Some(session) = self.privacy.take() else {
            return;
        };
        let shown = self.with_batched_apply(|wm| {
            let mut shown = 0;
            for (&window, desktop) in &session.hidden {
                if !wm.windows.contains_key(&window) {
                    wm.private_places.remove(&window);
                    continue;
                }
                // Its workspace is hidden now: it goes back into it,
                // minimized with it.
                if wm.return_to_hidden_space(window) {
                    wm.private_places.remove(&window);
                    if session.mode == HideMode::Minimize {
                        continue;
                    }
                }
                match session.mode {
                    // Tiled again on `MinimizeEnd`, at its place.
                    HideMode::Minimize if window.is_minimized() => {
                        position::show_quietly(window);
                        shown += 1;
                    }
                    HideMode::Minimize => {
                        wm.private_places.remove(&window);
                    }
                    HideMode::Desktop => {
                        let there = wm.desktops.as_ref().and_then(|d| d.window_desktop(window));
                        if there.is_none() || there != session.desktop {
                            wm.private_places.remove(&window);
                            continue;
                        }
                        let ids = vdesk::desktop_ids().unwrap_or_default();
                        let index = ids
                            .iter()
                            .position(|d| d == desktop)
                            .or_else(|| ids.iter().position(|d| *d == session.home))
                            .unwrap_or(0);
                        match wm.send_to_desktop(window, index) {
                            Ok(()) => shown += 1,
                            Err(e) => tracing::warn!(hwnd = window.id(), "{e}"),
                        }
                    }
                }
            }
            shown
        });
        if let Some(id) = &session.desktop
            && let Ok(ids) = vdesk::desktop_ids()
            && let Some(index) = ids.iter().position(|d| d == id)
        {
            let fallback = ids
                .iter()
                .position(|d| *d == session.home)
                .filter(|f| *f != index)
                .unwrap_or(usize::from(index == 0));
            if let Err(e) = vdesk::remove(index, fallback) {
                tracing::warn!("The desktop of the private windows stays: {e}");
            }
            self.read_desktops();
        }
        tracing::info!(windows = shown, "Private windows back");
        self.taskbars_dirty = true;
    }

    /// Brings back the workspaces of monitors that are connected again, on
    /// every desktop: the windows that are still tiled there return from
    /// wherever they went in the meantime, into their zones, splits and
    /// stacks. `fresh` are the monitors that were just connected. The
    /// caller arranges the workspaces afterwards. `true` if windows of the
    /// current desktop returned.
    fn unpark(&mut self, fresh: &[String]) -> bool {
        if self.parked.is_empty() {
            return false;
        }
        let returning = {
            let live = self.monitor_keys();
            let fresh: Vec<MonitorKey<'_>> = live
                .iter()
                .filter(|key| fresh.iter().any(|id| id == key.id))
                .copied()
                .collect();
            self.parked.returning(&live, &fresh)
        };
        if returning.is_empty() {
            return false;
        }
        let current = self.current_desktop();
        let mut returned = false;
        let mut parked = std::mem::take(&mut self.parked);
        for (from, to) in returning {
            // Windows minimized before the monitor went away (Windows does
            // that when it disconnects) wait for it to come back, also those
            // restored elsewhere in the meantime.
            for tracked in self.windows.values_mut() {
                for slot in [&mut tracked.slot, &mut tracked.home].into_iter().flatten() {
                    if slot.key.0 == from {
                        slot.key.0.clone_from(&to);
                    }
                }
            }
            if self.spaces_enabled() {
                self.spaces.rename_monitor(&from, &to);
            }
            let workspaces = parked.take(&from, |desktop, id| {
                self.returns_to(&to, desktop, id) || self.returns_later(desktop, id)
            });
            for (desktop, mut workspace) in workspaces {
                let key = (to.clone(), desktop);
                // Only its outline was kept (see `stow_workspace`).
                if self.outlined.remove(&(from.clone(), key.1.clone())) {
                    let here = key.1 == current;
                    returned |= self.show_returning(&key, &workspace) && here;
                    continue;
                }
                let later = self.keep_places(&key, &mut workspace);
                let here = key.1 == current;
                let windows = self.unpark_workspace(key, workspace);
                returned |= here && (windows || later);
            }
            returned |= self.bring_home(&to, &current);
            // Those return when they are restored: their own places are known.
            returned |= self.windows.values().any(|t| {
                t.mode == Mode::Tiled
                    && t.slot
                        .as_ref()
                        .is_some_and(|s| s.key.0 == to && s.key.1 == current)
            });
        }
        self.parked = parked;
        returned
    }

    /// Does a window of a parked workspace of `desktop` go back to
    /// `monitor`? Not if it was closed, minimized (see
    /// [`Wm::returns_later`]) or made floating, moved to another desktop, or
    /// if it is on that monitor already.
    fn returns_to(&self, monitor: &str, desktop: &str, id: WindowId) -> bool {
        let window = Window::from_id(id);
        self.windows
            .get(&window)
            .is_some_and(|t| t.mode == Mode::Tiled && !t.minimized)
            && self
                .workspace_of(window)
                .is_none_or(|key| key.1 == desktop && key.0 != monitor)
    }

    /// Is a window of a parked workspace of `desktop` minimized now, so
    /// that it keeps its place there for when it is restored? Windows
    /// minimizes the windows of a monitor that goes away, sometimes only
    /// after they were moved to another one.
    fn returns_later(&self, desktop: &str, id: WindowId) -> bool {
        // In a hidden workspace now: it went there.
        if self.spaces.contains(id) {
            return false;
        }
        self.windows.get(&Window::from_id(id)).is_some_and(|t| {
            t.mode == Mode::Tiled
                && t.minimized
                && t.slot.as_ref().is_none_or(|s| s.key.1 == desktop)
        })
    }

    /// Windows restored elsewhere while the monitor of their tile was gone
    /// (see `Tracked::home`) go back to that tile, now that the monitor is
    /// back as `monitor`; minimized ones when they are restored. `true` if
    /// windows of the desktop `current` are among them.
    fn bring_home(&mut self, monitor: &str, current: &str) -> bool {
        let homing: Vec<(Window, Slot)> = self
            .windows
            .iter()
            .filter_map(|(window, t)| {
                t.home
                    .clone()
                    .filter(|home| home.key.0 == monitor)
                    .map(|home| (*window, home))
            })
            .collect();
        let mut here = false;
        for (window, home) in homing {
            let Some(tracked) = self.windows.get_mut(&window) else {
                continue;
            };
            tracked.home = None;
            if tracked.mode != Mode::Tiled {
                continue;
            }
            if tracked.minimized {
                here |= home.key.1 == current;
                tracked.slot = Some(home);
                continue;
            }
            // Moved to another desktop in the meantime: it stays there.
            if self
                .workspace_of(window)
                .is_some_and(|key| key.1 != home.key.1)
            {
                continue;
            }
            self.untile(window);
            let id = window.id();
            self.workspace_mut(&home.key);
            let ws = self.workspaces.get_mut(&home.key).expect("just created");
            if !ws.put_back(id, home.zone) {
                ws.insert(id, Some(home.zone), None);
            }
            if window.is_maximized()
                && let Some(batch) = &mut self.batch
                && !batch.unmaximize.contains(&window)
            {
                batch.unmaximize.push(window);
            }
            self.apply(&home.key);
            here |= home.key.1 == current;
            tracing::info!(
                hwnd = id,
                monitor,
                zone = home.zone,
                "Back to the tile it was minimized from"
            );
        }
        here
    }

    /// Takes the minimized windows out of a workspace that comes back as
    /// `key`, so that they get their places in it back when they are
    /// restored. `true` if there were any.
    fn keep_places(&mut self, key: &WsKey, workspace: &mut Workspace) -> bool {
        let minimized: Vec<WindowId> = workspace
            .windows()
            .into_iter()
            .filter(|id| {
                self.windows
                    .get(&Window::from_id(*id))
                    .is_some_and(|t| t.minimized)
            })
            .collect();
        let zone_mode = self.zone_mode();
        for &id in &minimized {
            let zone = workspace.take_out(id);
            // In workspace mode "zone": the group of its zone.
            let number = |zone: usize| match workspace.group(zone) {
                Some(group) if zone_mode => group.number,
                _ => workspace.number,
            };
            let slot = zone.map(|zone| Slot {
                key: key.clone(),
                zone,
                number: number(zone),
            });
            if let Some(tracked) = self.windows.get_mut(&Window::from_id(id)) {
                tracked.slot = slot;
            }
        }
        if !minimized.is_empty() {
            tracing::info!(
                monitor = key.0,
                windows = minimized.len(),
                "Minimized windows keep their places on the returning monitor"
            );
        }
        !minimized.is_empty()
    }

    /// Minimized and restored windows as they are now, not as the events
    /// said: restores wait while the monitors are changing (see
    /// [`Wm::on_minimize`]), and events may still be on their way. Those
    /// that are minimized now are taken out of their workspaces; the
    /// restored ones are returned, to be placed once the workspaces of
    /// returning monitors are back.
    fn reconcile_minimized(&mut self, changing: bool) -> Vec<Window> {
        let changed: Vec<(Window, bool)> = self
            .windows
            .iter()
            .filter(|(_, t)| t.mode == Mode::Tiled)
            .filter_map(|(window, t)| {
                let now = window.is_minimized();
                (now != t.minimized).then_some((*window, now))
            })
            .collect();
        let mut restored = Vec::new();
        for (window, minimized) in changed {
            if minimized {
                // Minimized while the monitors were changing, the event is
                // still on its way.
                if changing {
                    self.settle_minimized.insert(window);
                }
                self.on_minimize(window, true);
            } else if let Some(tracked) = self.windows.get_mut(&window) {
                tracked.minimized = false;
                restored.push(window);
            }
        }
        if !restored.is_empty() {
            tracing::info!(
                windows = restored.len(),
                "Restored while the monitors were changing, placed now"
            );
        }
        restored
    }

    /// Places windows that were restored while the monitors were changing
    /// (see [`Wm::reconcile_minimized`]): back to the tiles they were
    /// minimized from, also on monitors that just came back. Those that
    /// came back with the workspace of a returning monitor are there
    /// already.
    fn place_restored(&mut self, restored: Vec<Window>) {
        if restored.is_empty() {
            return;
        }
        for window in restored {
            let Some(tracked) = self.windows.get(&window) else {
                continue;
            };
            let exe = tracked.exe.clone();
            let slot = tracked.slot.clone();
            // Restored by the user while its workspace was being hidden
            // (with Alt+Tab, say): its workspace is shown, as when it is
            // restored later.
            if position::foreground() == Some(window) && self.show_space_of(window) {
                continue;
            }
            // Of a hidden workspace whose monitor is gone (Windows restores
            // windows when a monitor flickers back): it waits there.
            if self.waits_for_monitor(window) {
                if let Some(tracked) = self.windows.get_mut(&window) {
                    tracked.minimized = true;
                    tracked.space_change = Some(Instant::now());
                }
                position::minimize_inactive(window);
                tracing::info!(
                    hwnd = window.id(),
                    exe,
                    "Restored, but its workspace waits for its monitor: minimized again"
                );
                continue;
            }
            // Of a hidden workspace, but not minimized (it refused, or was
            // restored while that could not be told apart): it leaves it.
            if let Some(number) = self.spaces.remove_window(window.id()) {
                tracing::info!(
                    hwnd = window.id(),
                    exe,
                    workspace = number,
                    "Window of a hidden workspace is not minimized, tiled where it is"
                );
                self.spaces.drop_disposable();
            }
            if self.workspace_of(window).is_some() {
                if let Some(tracked) = self.windows.get_mut(&window) {
                    tracked.slot = None;
                }
                tracing::info!(hwnd = window.id(), exe, "Restored, back with its monitor");
                continue;
            }
            self.tile(window, None);
            let placed = self.workspace_of(window);
            let zone = placed
                .as_ref()
                .and_then(|key| self.workspaces.get(key))
                .and_then(|ws| ws.zone_of(window.id()));
            tracing::info!(
                hwnd = window.id(),
                exe,
                slot = ?slot.map(|s| (s.key.0, s.zone)),
                placed = ?placed.map(|key| key.0),
                zone,
                "Restored window placed"
            );
        }
        // Windows restored them in some order; the one in the foreground is
        // in front of its stack.
        if let Some(window) = self.focused()
            && let Some(key) = self.workspace_of(window)
        {
            let ws = self.workspaces.get_mut(&key).expect("exists");
            if ws
                .with_tree(window.id(), |tree, _, _| tree.activate(window.id()))
                .unwrap_or(false)
            {
                self.apply(&key);
            }
        }
    }

    /// Puts a parked workspace back as `key` and takes its windows out of
    /// the workspaces they were moved to. `false` if it had no windows.
    fn unpark_workspace(&mut self, key: WsKey, workspace: Workspace) -> bool {
        let ids = workspace.windows();
        let any = !ids.is_empty();
        if !ids.is_empty() {
            tracing::info!(
                monitor = key.0,
                windows = ids.len(),
                "Monitor is back, returning its windows"
            );
        }
        for &id in &ids {
            let window = Window::from_id(id);
            self.untile(window);
            if let Some(tracked) = self.windows.get_mut(&window) {
                tracked.drift = None;
            }
            // Like a window that is inserted: `apply` leaves maximized ones
            // where they are, which is on another monitor here.
            if window.is_maximized()
                && let Some(batch) = &mut self.batch
                && !batch.unmaximize.contains(&window)
            {
                batch.unmaximize.push(window);
            }
        }
        if self.workspaces.get(&key).is_none_or(Workspace::is_empty) {
            self.workspaces.insert(key.clone(), workspace);
        } else {
            // Something is there already: the windows join it in their zones.
            let target = self.workspaces.get_mut(&key).expect("checked above");
            for id in ids {
                target.insert(id, workspace.zone_of(id), None);
            }
        }
        self.apply(&key);
        any
    }

    /// Zones of the layout `layout` (or of the default layout if it no
    /// longer exists) on the monitor: (actual name, zones, gap).
    fn layout_zones(&self, monitor_id: &str, layout: &str) -> Option<(String, Vec<Rect>, i32)> {
        let (area, gap) = self.area_for(monitor_id)?;
        let layouts = &self.config.layouts;
        let layout = layouts
            .get(layout)
            .or_else(|| layouts.get(&self.config.config.general.default_layout))
            .or_else(|| layouts.iter().next())?;
        Some((layout.name.clone(), layout.zones(area, gap), gap))
    }

    /// Usable rect (work area minus outer gap) and inner gap of a monitor,
    /// DPI-scaled.
    fn area_for(&self, monitor_id: &str) -> Option<(Rect, i32)> {
        let m = self.monitors.iter().find(|m| m.id == monitor_id)?;
        Some(self.config.config.gaps.usable_area(m.work_area, m.dpi))
    }

    fn workspace_mut(&mut self, key: &WsKey) -> &mut Workspace {
        if !self.workspaces.contains_key(key) {
            // Layout, pause and zone modes from the last run, otherwise the
            // monitor's defaults, otherwise the default layout.
            let saved = self
                .saved
                .workspace(&self.saved_monitor(&key.0, &key.1), &key.1);
            let defaults = self.monitor_defaults(&key.0);
            let (layout, modes) = match (saved, defaults) {
                (Some(s), _) => (s.layout.clone(), s.zones.clone()),
                (None, Some(d)) if !d.layout.is_empty() => (d.layout.clone(), d.zones.clone()),
                (None, d) => (
                    self.config.config.general.default_layout.clone(),
                    d.map(|d| d.zones.clone()).unwrap_or_default(),
                ),
            };
            let paused = saved.is_some_and(|s| s.paused);
            let mut workspace = match self.layout_zones(&key.0, &layout) {
                Some((name, zones, gap)) => Workspace::new(name, &zones, gap),
                None => Workspace::single(Rect::new(0, 0, 1920, 1080), 0),
            };
            workspace.paused = paused;
            workspace.restore_modes(&modes);
            // In workspace mode "zone" the zones' groups have the numbers
            // (see `ensure_space_groups`).
            if !self.zone_mode() {
                (workspace.number, workspace.name) = self.number_for(key);
            }
            tracing::debug!(
                monitor = key.0,
                workspace = workspace.number,
                "Workspace created"
            );
            self.workspaces.insert(key.clone(), workspace);
        }
        // Up to date before anything changes there: the windows that may
        // join, the monitor's DPI and the configuration.
        let fit = self.fit_for(&key.0);
        let workspace = self.workspaces.get_mut(key).expect("just created");
        workspace.set_fit(fit);
        workspace
    }

    /// How small tiles may get on the monitor `monitor_id`: the smallest
    /// tile of the configuration, scaled for its DPI, and the minimum sizes
    /// of the windows.
    fn fit_for(&self, monitor_id: &str) -> Fit {
        let general = &self.config.config.general;
        let (bar, spacing) = self.stack_offset(monitor_id);
        let dpi = self
            .monitors
            .iter()
            .find(|m| m.id == monitor_id)
            .map_or(96, |m| m.dpi);
        Fit {
            tile: MinSize::new(
                scale_px(general.min_tile_width, dpi),
                scale_px(general.min_tile_height, dpi),
            ),
            windows: self
                .windows
                .iter()
                .filter_map(|(window, tracked)| Some((window.id(), tracked.min_size?)))
                .collect(),
            stack_bar: bar + spacing,
            stack_bar_alone: !self.config.config.taskbar.enabled,
        }
    }

    /// The first `[[monitors]]` entry that fits the connected monitor `id`.
    fn monitor_defaults(&self, id: &str) -> Option<&MonitorConfig> {
        let monitor = self.monitors.iter().find(|m| m.id == id)?;
        let model = monitor.model.as_deref().or_else(|| model_of(id));
        self.config
            .config
            .monitors
            .iter()
            .find(|entry| entry.fits(model, serial_of(id), monitor.internal))
    }

    /// Identifier under which the last run saved this monitor's state on
    /// `desktop`: its own, or that of the same model on another port or
    /// dock if it has none (or only a GDI name) and the model is
    /// unambiguous.
    fn saved_monitor(&self, monitor_id: &str, desktop: &str) -> String {
        let saved = &self.saved.workspaces;
        let exact = saved
            .iter()
            .any(|w| w.monitor == monitor_id && w.desktop == desktop);
        if exact && model_of(monitor_id).is_some() {
            return monitor_id.to_owned();
        }
        let fallback = || {
            let monitor = self.monitors.iter().find(|m| m.id == monitor_id)?;
            let model = monitor.model.as_deref()?;
            let same = |other: Option<&str>| other.is_some_and(|o| o.eq_ignore_ascii_case(model));
            let unique = self
                .monitors
                .iter()
                .filter(|m| same(m.model.as_deref()))
                .count()
                == 1;
            unique.then_some(())?;
            saved
                .iter()
                .find(|w| w.desktop == desktop && same(model_of(&w.monitor)))
                .map(|w| w.monitor.clone())
        };
        fallback().unwrap_or_else(|| monitor_id.to_owned())
    }

    fn workspace_of(&self, window: Window) -> Option<WsKey> {
        self.workspaces
            .iter()
            .find(|(_, ws)| ws.contains(window.id()))
            .map(|(key, _)| key.clone())
    }

    /// Workspace a window belongs to based on its position.
    /// Is the window on a monitor that has been read? Windows puts windows
    /// on a monitor that was just connected before Tessera hears of it.
    fn on_known_monitor(&self, window: Window) -> bool {
        let handle = monitor::handle_for_window(window);
        self.monitors
            .iter()
            .chain(&self.cast_monitors)
            .any(|m| m.handle == handle)
    }

    fn key_for_window(&self, window: Window) -> WsKey {
        let handle = monitor::handle_for_window(window);
        let monitor = self
            .monitors
            .iter()
            .find(|m| m.handle == handle)
            .or(self.monitors.first())
            .map(|m| m.id.clone())
            .unwrap_or_default();
        let desktop = self
            .desktops
            .as_ref()
            .and_then(|d| d.window_desktop(window))
            .unwrap_or_else(|| self.current_desktop());
        (monitor, desktop)
    }

    /// GUID of the current desktop. Querying it via `winvd` is a COM call;
    /// as long as desktop events arrive, the cache they keep up to date is
    /// therefore enough. Without them a desktop switch is not reported, so
    /// it is queried live every time.
    fn current_desktop(&self) -> String {
        if self.desktop_notices {
            self.desktop_cache.clone()
        } else {
            vdesk::current_desktop().unwrap_or_default()
        }
    }

    /// Workspace of the focused window, otherwise of the monitor under the
    /// mouse pointer on the current desktop.
    fn current_key(&self) -> Result<WsKey, String> {
        // An empty workspace was shown, and the desktop has the focus.
        if let Some(key) = &self.empty_focus
            && !position::foreground().is_some_and(|w| self.windows.contains_key(&w))
            && key.1 == self.current_desktop()
            && self.area_for(&key.0).is_some()
        {
            return Ok(key.clone());
        }
        if let Some(window) = self.focused() {
            return Ok(self
                .workspace_of(window)
                .unwrap_or_else(|| self.key_for_window(window)));
        }
        let (x, y) = position::cursor_pos();
        let monitor = self
            .monitors
            .iter()
            .find(|m| m.rect.contains_point(x, y))
            .or(self.monitors.first())
            .ok_or("no monitor")?;
        Ok((monitor.id.clone(), self.current_desktop()))
    }

    /// The managed window in the foreground.
    fn focused(&self) -> Option<Window> {
        let managed = |w: &Window| self.windows.contains_key(w) && !self.spaces.contains(w.id());
        position::foreground()
            .filter(managed)
            .or(self.foreground.filter(managed))
    }

    fn focused_tiled(&self) -> Result<(Window, WsKey), String> {
        let window = self
            .focused()
            .ok_or("no managed window in the foreground")?;
        let key = self
            .workspace_of(window)
            .ok_or("the foreground window is not tiled")?;
        Ok((window, key))
    }

    /// Hidden by the shell because it is on another virtual desktop (and is
    /// not, say, a suspended UWP app). Without the desktop API, any hiding by
    /// the shell counts as another desktop.
    fn is_on_other_desktop(&self, window: Window) -> bool {
        window.cloak() == Cloak::OtherDesktop
            && self
                .desktops
                .as_ref()
                .and_then(|d| d.is_on_current_desktop(window))
                != Some(true)
    }

    /// If the old position is no longer on a monitor (disconnected), the
    /// window is centered on the primary monitor. Obviously invalid rects
    /// (empty, or that of a minimized window at -32000/-32000) are not usable
    /// as a size either; the window then gets two thirds of the work
    /// area.
    fn on_screen(&self, original: Original) -> Original {
        let r = original.rect;
        let invalid = r.is_empty() || r.x <= -32000 || r.y <= -32000;
        let visible = !invalid
            && self
                .monitors
                .iter()
                .any(|m| m.work_area.intersection(&r).area() > 0);
        match self.monitors.first() {
            Some(primary) if !visible => {
                let w = primary.work_area;
                let (width, height) = if invalid {
                    (w.width * 2 / 3, w.height * 2 / 3)
                } else {
                    (r.width.min(w.width), r.height.min(w.height))
                };
                Original {
                    rect: Rect::new(
                        w.x + (w.width - width) / 2,
                        w.y + (w.height - height) / 2,
                        width,
                        height,
                    ),
                    ..original
                }
            }
            _ => original,
        }
    }

    // ----- Query --------------------------------------------------------------

    pub fn snapshot(&self) -> StateSnapshot {
        // The same state that tab bars and actions work from.
        let current_desktop = Some(self.current_desktop()).filter(|d| !d.is_empty());

        let monitors = self
            .monitors
            .iter()
            .map(|m| {
                let ws = self
                    .workspaces
                    .get(&(m.id.clone(), current_desktop.clone().unwrap_or_default()));
                MonitorState {
                    id: m.id.clone(),
                    name: m.name.clone(),
                    device: m.device.clone(),
                    rect: m.rect,
                    work_area: m.work_area,
                    dpi: m.dpi,
                    primary: m.primary,
                    internal: m.internal,
                    paused: ws.is_some_and(|ws| ws.paused),
                    layout: ws.map_or_else(
                        || self.config.config.general.default_layout.clone(),
                        |ws| ws.layout.clone(),
                    ),
                    zones: ws
                        .map_or_else(Vec::new, |ws| ws.zones().iter().map(|z| z.rect).collect()),
                    zone_modes: ws
                        .map_or_else(Vec::new, |ws| ws.zones().iter().map(|z| z.mode).collect()),
                }
            })
            .collect();

        let mut windows: Vec<WindowState> = self
            .windows
            .iter()
            .filter(|(window, _)| window.exists())
            .map(|(&window, tracked)| {
                let handle = monitor::handle_for_window(window);
                let workspace = self.workspace_of(window);
                WindowState {
                    hwnd: window.id(),
                    exe: tracked.exe.clone(),
                    class: tracked.class.clone(),
                    title: tracked.title.clone(),
                    rect: window.rect(),
                    show: if window.is_minimized() {
                        ShowState::Minimized
                    } else if window.is_maximized() {
                        ShowState::Maximized
                    } else {
                        ShowState::Normal
                    },
                    resizable: window.is_resizable(),
                    tiled: workspace.is_some(),
                    zone: workspace
                        .and_then(|key| self.workspaces[&key].zone_of(window.id()))
                        .map(|z| z as u8 + 1),
                    monitor: self
                        .monitors
                        .iter()
                        .find(|m| m.handle == handle)
                        .map(|m| m.id.clone()),
                    desktop: self
                        .desktops
                        .as_ref()
                        .and_then(|d| d.window_desktop(window)),
                    on_other_desktop: self.is_on_other_desktop(window),
                    rule_float: tracked.rule.as_ref().is_some_and(|r| r.float),
                    rule_zone: tracked.rule.as_ref().and_then(|r| r.zone),
                    rule_workspace: tracked.rule.as_ref().and_then(|r| r.workspace),
                    scratchpad: self
                        .scratchpad_of(window)
                        .map(|i| self.scratch[i].name.clone()),
                }
            })
            .collect();
        windows.sort_by(|a, b| {
            (&a.monitor, a.rect.x, a.rect.y, a.hwnd).cmp(&(&b.monitor, b.rect.x, b.rect.y, b.hwnd))
        });

        StateSnapshot {
            monitors,
            windows,
            foreground: self.focused().map(Window::id),
            current_desktop,
            desktops: if self.desktop_control {
                vdesk::desktop_ids().unwrap_or_default()
            } else {
                Vec::new()
            },
        }
    }
}

fn props(tracked: &Tracked) -> WindowProps<'_> {
    WindowProps {
        exe: &tracked.exe,
        class: &tracked.class,
        title: &tracked.title,
    }
}

/// How a workspace is remembered, without its windows and arrangements.
/// The workspace mode in force: that of the configuration while
/// workspaces are on; without them a monitor's workspace is all there is.
fn effective_space_mode(config: &LoadedConfig) -> WorkspaceMode {
    let general = &config.config.general;
    if general.workspaces {
        general.workspace_mode
    } else {
        WorkspaceMode::Monitor
    }
}

fn saved_workspace((monitor, desktop): &WsKey, ws: &Workspace) -> SavedWorkspace {
    SavedWorkspace {
        monitor: monitor.clone(),
        desktop: desktop.clone(),
        layout: ws.layout.clone(),
        paused: ws.paused,
        zones: ws.zones().iter().map(|z| z.mode).collect(),
        ..SavedWorkspace::default()
    }
}

/// Starts a program detached from Tessera.
fn spawn(program: &str, args: &[String]) -> Result<(), String> {
    std::process::Command::new(program)
        .args(args)
        .spawn()
        .map(drop)
        .map_err(|e| format!("could not start `{program}`: {e}"))
}

/// Does the window belong to a process of Tessera's own executable, e.g.
/// the shortcuts window (`tessera shortcuts`)?
fn is_own_window(window: Window) -> bool {
    static OWN_EXE: OnceLock<Option<String>> = OnceLock::new();
    let own = OWN_EXE.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
    });
    match (own, window.exe_path()) {
        (Some(own), Some(path)) => own.eq_ignore_ascii_case(&path),
        _ => false,
    }
}

/// Can a scene start the program at `path` directly? Store apps can only be
/// started through the shell, and some windows belong to a host process.
fn can_launch(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    !lower.is_empty()
        && !lower.contains("\\windowsapps\\")
        && !lower.ends_with("\\applicationframehost.exe")
        && !lower.ends_with("\\explorer.exe")
}

/// Stack windows move down below their tab bar.
fn with_stack_offset(placement: &Placement, (bar, spacing): (i32, i32)) -> Rect {
    let r = placement.rect;
    if placement.stacked {
        Rect::new(r.x, r.y + bar + spacing, r.width, r.height - bar - spacing)
    } else {
        r
    }
}

fn restore(window: Window, original: Original) {
    position::set_rect(window, original.rect);
    if original.maximized {
        position::maximize(window);
    }
}

/// Which monitor of `new` is each one of `old`? By identifier, otherwise by
/// an unambiguous model (see [`match_monitors`]). Without a usable model
/// (EDID not readable yet), a monitor whose device path appears or
/// disappears is still recognized by its GDI name - unless both models are
/// known and differ: then another monitor has taken over the name.
fn pair_monitors(old: &[Monitor], new: &[Monitor]) -> Vec<Option<usize>> {
    let old_keys: Vec<MonitorKey<'_>> = old.iter().map(Monitor::key).collect();
    let new_keys: Vec<MonitorKey<'_>> = new.iter().map(Monitor::key).collect();
    let mut matched = match_monitors(&old_keys, &new_keys);
    for (i, o) in old.iter().enumerate() {
        if matched[i].is_some() {
            continue;
        }
        let free = |j: usize| !matched.contains(&Some(j));
        matched[i] = new.iter().enumerate().position(|(j, n)| {
            free(j)
                && n.device == o.device
                && (!o.is_identified() || !n.is_identified())
                && !matches!((&o.model, &n.model), (Some(a), Some(b)) if a != b)
        });
    }
    matched
}

/// Was a monitor connected or disconnected? `matched` pairs the former
/// monitors with the `new_count` current ones (see [`pair_monitors`]).
fn came_or_went(matched: &[Option<usize>], new_count: usize) -> bool {
    matched.iter().any(Option::is_none) || matched.iter().flatten().count() < new_count
}

#[cfg(test)]
mod tests {
    use super::*;

    const TILE: Rect = Rect::new(0, 0, 800, 600);
    const OTHER: Rect = Rect::new(800, 0, 800, 600);

    /// Sequence of an application that moves itself again after every
    /// correction: it used to be reset endlessly every 200 ms.
    #[test]
    fn drift_corrections_are_limited_per_target() {
        let mut now = Instant::now();
        let mut drift = None;
        for _ in 0..MAX_DRIFT_CORRECTIONS {
            Drift::strayed(&mut drift, TILE, now);
            assert!(Drift::allows(drift, TILE));
            drift = Some(Drift::corrected(drift, TILE));
            now += Duration::from_millis(50);
            Drift::arrived(&mut drift, TILE, now);
            now += Duration::from_millis(300);
        }
        Drift::strayed(&mut drift, TILE, now);
        assert!(!Drift::allows(drift, TILE));
        // It stays where it moved itself, then moves on: still no
        // correction, however long that goes on.
        now += DRIFT_CALM * 2;
        Drift::strayed(&mut drift, TILE, now);
        assert!(!Drift::allows(drift, TILE));
        for _ in 0..100 {
            now += Duration::from_secs(1);
            Drift::strayed(&mut drift, TILE, now);
            assert!(!Drift::allows(drift, TILE));
        }
        // A new target (e.g. after a layout change) starts a new count.
        assert!(Drift::allows(drift, OTHER));
        assert_eq!(Drift::corrected(drift, OTHER).corrections, 1);
    }

    /// Windows moves tiled windows around after standby, again and again
    /// over a day: each time is something new.
    #[test]
    fn drift_corrections_are_forgotten_once_the_window_stayed_put() {
        let mut now = Instant::now();
        let mut drift = None;
        for _ in 0..MAX_DRIFT_CORRECTIONS {
            Drift::strayed(&mut drift, TILE, now);
            drift = Some(Drift::corrected(drift, TILE));
            Drift::arrived(&mut drift, TILE, now);
        }
        assert!(!Drift::allows(drift, TILE));
        // Still on its tile a while later; later reports of that do not
        // restart the calm.
        Drift::arrived(&mut drift, TILE, now + DRIFT_CALM / 2);
        now += DRIFT_CALM;
        Drift::strayed(&mut drift, TILE, now);
        assert!(Drift::allows(drift, TILE));
        assert_eq!(Drift::corrected(drift, TILE).corrections, 1);
        // Not if it never arrived: its tile is out of reach.
        let mut drift = Some(Drift::corrected(None, TILE));
        Drift::strayed(&mut drift, TILE, now + DRIFT_CALM * 10);
        assert!(!Drift::allows(drift, TILE));
    }

    #[test]
    fn drift_not_repeated_when_target_unreachable() {
        let now = Instant::now();
        // Minimum size or similar: the window does not arrive after the correction.
        let drift = Some(Drift::corrected(None, TILE));
        assert!(!Drift::allows(drift, TILE));
        // Arrival at a different target does not count.
        let mut drift = drift;
        Drift::arrived(&mut drift, OTHER, now);
        assert!(!Drift::allows(drift, TILE));
        Drift::arrived(&mut drift, TILE, now);
        assert!(Drift::allows(drift, TILE));
    }

    const PANEL_PATH: &str =
        r"\\?\DISPLAY#BOE0B44#4&3157e5c&2&UID8388688#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const WIDE_PATH: &str =
        r"\\?\DISPLAY#DELD12C#4&3157e5c&2&UID8263#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";

    fn monitor(id: &str, device: &str, model: Option<&str>) -> Monitor {
        Monitor {
            handle: Default::default(),
            id: id.into(),
            path: Some(id).filter(|id| *id != device).map(Into::into),
            name: id.into(),
            model: model.map(Into::into),
            device: device.into(),
            rect: TILE,
            work_area: TILE,
            dpi: 96,
            primary: false,
            internal: false,
            cast: false,
            cast_only: false,
        }
    }

    /// What the log shows on closing the lid of the laptop: the panel loses
    /// its device path for a while and gets it back. Both are no change of
    /// the monitor setup.
    #[test]
    fn a_new_identifier_is_no_new_monitor() {
        let path = monitor(PANEL_PATH, r"\\.\DISPLAY1", Some("BOE0B44"));
        let stand_in = monitor(r"\\.\DISPLAY1", r"\\.\DISPLAY1", Some("BOE0B44"));
        // The EDID could not be read either.
        let unknown = monitor(r"\\.\DISPLAY1", r"\\.\DISPLAY1", None);
        for (old, new) in [
            (&path, &stand_in),
            (&stand_in, &path),
            (&path, &unknown),
            (&unknown, &path),
        ] {
            let old = std::slice::from_ref(old);
            let new = std::slice::from_ref(new);
            let matched = pair_monitors(old, new);
            assert_eq!(matched, vec![Some(0)]);
            assert!(!came_or_went(&matched, new.len()));
        }
    }

    #[test]
    fn docking_and_undocking_change_the_setup() {
        let panel = monitor(PANEL_PATH, r"\\.\DISPLAY1", Some("BOE0B44"));
        let wide = monitor(r"\\.\DISPLAY2", r"\\.\DISPLAY2", Some("DELD12C"));
        let docked = [panel.clone(), wide];
        let undocked = [panel];
        let matched = pair_monitors(&undocked, &docked);
        assert!(came_or_went(&matched, docked.len()));
        let matched = pair_monitors(&docked, &undocked);
        assert!(came_or_went(&matched, undocked.len()));
    }

    /// Another monitor took over the GDI name of one that is gone.
    #[test]
    fn a_gdi_name_does_not_pair_monitors_of_different_models() {
        let narrow = monitor(r"\\.\DISPLAY2", r"\\.\DISPLAY2", Some("DELA07B"));
        let wide = monitor(WIDE_PATH, r"\\.\DISPLAY2", Some("DELD12C"));
        let matched = pair_monitors(std::slice::from_ref(&narrow), std::slice::from_ref(&wide));
        assert_eq!(matched, vec![None]);
        assert!(came_or_went(&matched, 1));
        // The same model under its device path is the same monitor.
        let same = monitor(r"\\.\DISPLAY2", r"\\.\DISPLAY2", Some("DELD12C"));
        let matched = pair_monitors(std::slice::from_ref(&same), std::slice::from_ref(&wide));
        assert_eq!(matched, vec![Some(0)]);
    }

    /// Right after docking, the serial number is guessed from the model;
    /// once the device path is known it turns out to be another unit of
    /// that model. The monitor gets the right identifier, and the setup is
    /// the same.
    #[test]
    fn a_serial_number_guessed_wrong_is_a_new_identifier() {
        let guessed = monitor("DISPLAY#DELD12C#A", r"\\.\DISPLAY2", Some("DELD12C"));
        let mut known = monitor("DISPLAY#DELD12C#B", r"\\.\DISPLAY2", Some("DELD12C"));
        known.path = Some(WIDE_PATH.into());
        let panel = monitor(PANEL_PATH, r"\\.\DISPLAY1", Some("BOE0B44"));
        let before = [guessed, panel.clone()];
        let after = [known, panel];
        let matched = pair_monitors(&before, &after);
        assert_eq!(matched, vec![Some(0), Some(1)]);
        assert!(!came_or_went(&matched, after.len()));
    }
}
