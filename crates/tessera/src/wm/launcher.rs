//! The app launcher (action `launch`): a search field over the apps of the
//! Start menu and the open windows of the current desktop. Enter switches
//! to an app that is running and starts it otherwise; its new window lands
//! in the zone the launcher was opened from. A window found by its title
//! gets the focus. `>` runs a command line, `#` lists the workspaces to show
//! them or move them to another monitor; named workspaces are also found
//! by their names. The same field names a workspace (see
//! [`Wm::open_rename`]).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use platform::apps::{self, App};
use platform::icon::{self, Icon};
use platform::launcher::{LauncherInput, LauncherKey, LauncherWindow, Row, View};
use platform::msgloop::Waker;
use platform::shell;
use platform::window::{self, Window};
use tessera_core::launcher::{self as search, History, Hit, OpenWindow};
use tessera_core::scratchpad::expand_env;

use super::{LAUNCHER_TIMER, Mode, PendingWindow, Wm, WsKey, position};
use crate::paths;
use tessera_core::geometry::Rect;

/// The apps are read again when the launcher opens and they are older
/// than this: new apps show up without a restart.
const REREAD_AFTER: Duration = Duration::from_secs(120);
/// Icons are read at this size and scaled down to the row.
const ICON_SIZE: u32 = 48;
/// How long the window of a started app is waited for to put it in the
/// zone the launcher was opened from.
const LAUNCH_WAIT: Duration = Duration::from_secs(20);
/// How long the launcher takes to slide out of the task bar, and how
/// often it is drawn meanwhile.
const SLIDE: Duration = Duration::from_millis(150);
const SLIDE_FRAME_MS: u32 = 10;
/// Command lines remembered while Tessera runs (never written to disk).
const MAX_COMMANDS: usize = 20;
const PLACEHOLDER: &str = "Search apps and windows  \u{b7}  > runs a command  \u{b7}  # workspaces";
/// Text typed before a search of the workspaces.
const SPACE_PREFIX: char = '#';

/// What the thread reading the apps hands over, and whether it is done.
type Delivery = (anyhow::Result<Vec<App>>, bool);

/// The apps, the history and the open launcher, if it is.
#[derive(Default)]
pub(super) struct Launcher {
    apps: Vec<App>,
    /// The same apps as the search sees them.
    entries: Vec<search::App>,
    icons: HashMap<String, Icon>,
    read_at: Option<Instant>,
    reading: bool,
    deliveries: Option<(Sender<Delivery>, Receiver<Delivery>)>,
    waker: Option<Waker>,
    history: History,
    history_path: Option<PathBuf>,
    /// Command lines run in this session, most recent first.
    commands: Vec<String>,
    window: LauncherWindow,
    session: Option<Session>,
}

/// The launcher is open.
struct Session {
    query: String,
    results: Vec<Entry>,
    selected: usize,
    /// Where new windows go: the monitor it was opened on and the zone of
    /// the window that had the focus (or under the mouse pointer).
    monitor: String,
    zone: Option<usize>,
    /// What it is centered over: the zone, or the work area.
    anchor: Rect,
    opened: Instant,
    /// Had the focus before; gets it back on Escape.
    previous: Option<Window>,
    /// The running apps (by index into `apps`) and their topmost window.
    running: HashMap<usize, Window>,
    /// The windows that can be switched to, topmost first, with their app
    /// (index into `apps`), and the same as the search sees them.
    windows: Vec<(Window, Option<usize>)>,
    window_entries: Vec<OpenWindow>,
    /// Icons of windows whose app has none, read when they are shown.
    window_icons: HashMap<Window, Option<Icon>>,
    /// Starting the selected command failed.
    error: Option<String>,
    /// The field names the workspace with this number; the query is the
    /// name.
    rename: Option<u32>,
}

/// A workspace as the launcher lists it.
struct SpaceInfo {
    number: u32,
    label: String,
    /// Where it is: monitor identifier, the virtual desktop (1-based,
    /// `None` for the current one), and whether it is shown there.
    monitor: String,
    /// The zone (0-based) of a group of windows (workspace mode "zone").
    zone: Option<usize>,
    other_desktop: Option<usize>,
    shown: bool,
    windows: usize,
    named: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    App(usize),
    /// An open window, by index into the session's windows.
    Window(usize),
    /// A command line; `recent` if it was run before.
    Command {
        line: String,
        recent: bool,
    },
    /// Show the workspace with this number.
    Space(u32),
    /// Move the workspace with this number to a monitor (and, for a group
    /// of windows, to a zone of it) and show it there.
    MoveSpace {
        number: u32,
        monitor: String,
        zone: Option<usize>,
    },
    /// Give the workspace with this number the typed name.
    Rename(u32),
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Wm {
    /// Loads the history and starts reading the apps, so that the first
    /// search finds them.
    pub fn init_launcher(&mut self, waker: Waker, history_path: PathBuf) {
        let launcher = &mut self.launcher;
        launcher.history = match std::fs::read_to_string(&history_path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!("{} unreadable: {e}", history_path.display());
                History::default()
            }),
            Err(_) => History::default(),
        };
        launcher.history_path = Some(history_path);
        launcher.waker = Some(waker);
        // The modules of task bars made before need the waker to start.
        self.modules.init(waker);
        self.arm_status();
        self.read_apps();
    }

    fn read_apps(&mut self) {
        let launcher = &mut self.launcher;
        let Some(waker) = launcher.waker else {
            return;
        };
        if launcher.reading {
            return;
        }
        launcher.reading = true;
        let (tx, _) = launcher.deliveries.get_or_insert_with(mpsc::channel);
        let tx = tx.clone();
        let known: HashSet<String> = launcher.icons.keys().cloned().collect();
        apps::read_in_background(ICON_SIZE, known, move |result, done| {
            let _ = tx.send((result, done));
            waker.wake();
        });
    }

    /// Takes over apps the reading thread has delivered.
    pub fn poll_launcher(&mut self) {
        let Some((_, rx)) = &self.launcher.deliveries else {
            return;
        };
        let results: Vec<_> = rx.try_iter().collect();
        let mut changed = false;
        for (result, done) in results {
            match result {
                Ok(apps) => {
                    self.take_apps(apps);
                    changed = true;
                }
                Err(e) => tracing::warn!("The apps of the Start menu could not be read: {e:#}"),
            }
            if done {
                self.launcher.reading = false;
            }
        }
        if changed && self.launcher.session.is_some() {
            self.update_launcher_results();
            self.draw_launcher();
        }
    }

    fn take_apps(&mut self, mut apps: Vec<App>) {
        let launcher = &mut self.launcher;
        for app in &mut apps {
            if let Some(icon) = app.icon.take() {
                launcher.icons.insert(app.id.clone(), icon);
            }
        }
        let ids: HashSet<&str> = apps.iter().map(|a| a.id.as_str()).collect();
        launcher.icons.retain(|id, _| ids.contains(id.as_str()));
        launcher.entries = apps
            .iter()
            .map(|a| search::App {
                id: a.id.clone(),
                name: a.name.clone(),
                program: a.program(),
            })
            .collect();
        tracing::debug!(apps = apps.len(), icons = launcher.icons.len(), "Apps read");
        launcher.apps = apps;
        launcher.read_at = Some(Instant::now());
        // Indexes into the old list are stale: the open launcher finds the
        // running apps again.
        if launcher.session.is_some() {
            self.find_open_windows();
        }
    }

    /// Opens the launcher on the monitor in use; closes it if it is open.
    pub(super) fn toggle_launcher(&mut self) -> Result<(), String> {
        if self.launcher.session.is_some() {
            self.end_launcher(true);
            return Ok(());
        }
        self.end_hints();
        let key = self.current_key()?;
        let zone = self.working_zone(&key);
        let stale = self
            .launcher
            .read_at
            .is_none_or(|at| at.elapsed() >= REREAD_AFTER);
        if stale {
            self.read_apps();
        }
        let anchor = zone
            .and_then(|z| Some(self.workspaces.get(&key)?.zones().get(z)?.rect))
            .or_else(|| {
                let monitor = self.monitors.iter().find(|m| m.id == key.0)?;
                Some(monitor.work_area)
            })
            .unwrap_or_default();
        self.launcher.session = Some(Session {
            query: String::new(),
            results: Vec::new(),
            selected: 0,
            monitor: key.0,
            zone,
            anchor,
            opened: Instant::now(),
            previous: position::foreground(),
            running: HashMap::new(),
            windows: Vec::new(),
            window_entries: Vec::new(),
            window_icons: HashMap::new(),
            error: None,
            rename: None,
        });
        self.find_open_windows();
        self.update_launcher_results();
        self.draw_launcher();
        if !self.launcher.window.focus() {
            tracing::info!("The launcher did not get the keyboard focus");
        }
        // Sliding starts now: creating the window the first time, or
        // finding the running apps, can take longer than the slide itself.
        if let Some(session) = &mut self.launcher.session {
            session.opened = Instant::now();
        }
        Ok(())
    }

    /// Opens the launcher's field to name workspace `number`, over the
    /// monitor `monitor` (from the menu of its task bar button).
    pub(super) fn open_rename(&mut self, number: u32, monitor: &str) -> Result<(), String> {
        self.end_launcher(false);
        self.end_hints();
        let name = match self.shown_place(number) {
            Some((key, zone)) => {
                let ws = &self.workspaces[&key];
                match zone {
                    Some(zone) => ws.group(zone).and_then(|g| g.name.clone()),
                    None => ws.name.clone(),
                }
            }
            None => self
                .spaces
                .get(number)
                .ok_or_else(|| format!("workspace {number} does not exist"))?
                .workspace
                .name
                .clone(),
        }
        .unwrap_or_default();
        let anchor = self
            .monitors
            .iter()
            .find(|m| m.id == monitor)
            .or(self.monitors.first())
            .map(|m| m.work_area)
            .unwrap_or_default();
        self.launcher.session = Some(Session {
            query: name,
            results: vec![Entry::Rename(number)],
            selected: 0,
            monitor: monitor.to_owned(),
            zone: None,
            anchor,
            opened: Instant::now(),
            // Not the task bar, which has the focus after its menu.
            previous: self.focused(),
            running: HashMap::new(),
            windows: Vec::new(),
            window_entries: Vec::new(),
            window_icons: HashMap::new(),
            error: None,
            rename: Some(number),
        });
        self.draw_launcher();
        if !self.launcher.window.focus() {
            tracing::info!("The launcher did not get the keyboard focus");
        }
        if let Some(session) = &mut self.launcher.session {
            session.opened = Instant::now();
        }
        Ok(())
    }

    /// The workspaces that can be shown: those shown and those hidden, by
    /// number.
    fn space_infos(&self) -> Vec<SpaceInfo> {
        let current = self.current_desktop();
        let other_desktop = |desktop: &str| {
            (desktop != current)
                .then(|| self.desktop_ids.iter().position(|d| d == desktop))
                .flatten()
                .map(|i| i + 1)
        };
        let info =
            |(monitor, desktop): &(String, String), ws: &super::Workspace, shown| SpaceInfo {
                number: ws.number,
                label: ws.label(),
                monitor: monitor.clone(),
                zone: None,
                other_desktop: other_desktop(desktop),
                shown,
                windows: ws.windows().len(),
                named: ws.name.is_some(),
            };
        // Workspace mode "zone": the groups shown in the zones.
        let groups = self
            .shown_groups()
            .map(|((monitor, desktop), zone, group)| {
                let windows = self.workspaces[&(monitor.clone(), desktop.clone())].zones()[zone]
                    .tree
                    .windows()
                    .len();
                SpaceInfo {
                    number: group.number,
                    label: match &group.name {
                        Some(name) => format!("{}: {name}", group.number),
                        None => group.number.to_string(),
                    },
                    monitor: monitor.clone(),
                    zone: Some(zone),
                    other_desktop: other_desktop(desktop),
                    shown: true,
                    windows,
                    named: group.name.is_some(),
                }
            });
        let monitors = self
            .workspaces
            .iter()
            .filter(|_| !self.zone_mode())
            .map(|(key, ws)| info(key, ws, true));
        let mut infos: Vec<SpaceInfo> = monitors
            .chain(groups)
            .chain(self.spaces.iter().map(|h| SpaceInfo {
                zone: h.zone,
                ..info(&h.location, &h.workspace, false)
            }))
            // Empty ones of other desktops are of no use here.
            .filter(|i| i.other_desktop.is_none() || i.windows > 0 || i.named)
            .collect();
        infos.sort_by_key(|i| i.number);
        infos
    }

    /// Workspaces whose number or name contains the text (all of them for
    /// none). With `named_only` only those with a name, for the plain
    /// search.
    fn find_spaces(&self, text: &str, named_only: bool) -> Vec<SpaceInfo> {
        if !self.config.config.general.workspaces {
            return Vec::new();
        }
        let text = text.trim().to_lowercase();
        self.space_infos()
            .into_iter()
            .filter(|i| !named_only || i.named)
            .filter(|i| {
                text.is_empty()
                    || i.label.to_lowercase().contains(&text)
                    || text.trim_start_matches(SPACE_PREFIX) == i.number.to_string()
            })
            .collect()
    }

    /// Closes the launcher; with `refocus` the window that had the focus
    /// before gets it back.
    pub fn end_launcher(&mut self, refocus: bool) {
        let Some(session) = self.launcher.session.take() else {
            return;
        };
        let had_focus = self.launcher.window.has_focus();
        self.launcher.window.hide();
        self.timers.kill(LAUNCHER_TIMER);
        if refocus
            && had_focus
            && let Some(previous) = session.previous.filter(|w| w.exists())
        {
            position::focus(previous);
        }
    }

    /// Finds the windows of the current desktop for the open launcher, and
    /// with them the running apps.
    fn find_open_windows(&mut self) {
        let (windows, titles): (Vec<_>, Vec<_>) = self
            .open_windows()
            .into_iter()
            .map(|entry| (entry, entry.0.title()))
            .filter(|(_, title)| !title.trim().is_empty())
            .unzip();
        let launcher = &self.launcher;
        let mut running = HashMap::new();
        let mut counts: HashMap<usize, usize> = HashMap::new();
        for (window, app) in &windows {
            if let Some(app) = app {
                running.entry(*app).or_insert(*window);
                *counts.entry(*app).or_default() += 1;
            }
        }
        let window_entries = windows
            .iter()
            .zip(titles)
            .map(|((window, app), title)| OpenWindow {
                title,
                app: match app {
                    Some(app) => Some(launcher.apps[*app].name.clone()),
                    None => self.windows.get(window).map(|t| program_name(&t.exe)),
                },
                only_of: app.filter(|app| counts.get(app) == Some(&1)),
            })
            .collect();
        if let Some(session) = &mut self.launcher.session {
            session.running = running;
            session.windows = windows;
            session.window_entries = window_entries;
        }
    }

    /// The windows of the current desktop that the launcher lists, topmost
    /// first, and the app each belongs to (index into the apps): its
    /// AppUserModelID names the app, or else its program is the program of
    /// exactly one app (`cmd.exe` belongs to many prompts, `mmc.exe` to no
    /// app). Scratchpads and hidden private windows are left out, and while
    /// the private windows are hidden, also private ones that are not.
    fn open_windows(&self) -> Vec<(Window, Option<usize>)> {
        let launcher = &self.launcher;
        let by_id: HashMap<&str, usize> = launcher
            .apps
            .iter()
            .enumerate()
            .map(|(i, a)| (a.id.as_str(), i))
            .collect();
        let mut programs: HashMap<String, Option<usize>> = HashMap::new();
        for (i, app) in launcher.apps.iter().enumerate() {
            if let Some(target) = &app.target {
                programs
                    .entry(target.to_lowercase())
                    .and_modify(|e| *e = None)
                    .or_insert(Some(i));
            }
        }
        let mut found = Vec::new();
        // Topmost first: the first window of an app is its topmost one.
        for window in window::enumerate() {
            if !self.is_switchable(window) {
                continue;
            }
            let app_id = apps::window_app_id(window);
            let app = match app_id.as_deref().map(|id| by_id.get(id)) {
                Some(Some(&i)) => Some(i),
                // The window belongs to another app (a web app of a
                // browser, say), not to the one of its program.
                Some(None) if app_id.as_deref().is_some_and(|id| id.contains('!')) => None,
                _ => window
                    .exe_path()
                    .and_then(|path| programs.get(&path.to_lowercase()).copied().flatten()),
            };
            found.push((window, app));
        }
        found
    }

    fn update_launcher_results(&mut self) {
        let Some(session) = &self.launcher.session else {
            return;
        };
        let query = session.query.clone();
        let rename = session.rename;
        let space_query = query.trim_start().strip_prefix(SPACE_PREFIX);
        let spaces = match (rename, space_query) {
            (Some(_), _) => Vec::new(),
            (None, Some(text)) => self.find_spaces(text, false),
            (None, None) if query.trim().is_empty() => Vec::new(),
            (None, None) => self.find_spaces(&query, true),
        };
        let mut monitors: Vec<(i32, i32, String)> = self
            .monitors
            .iter()
            .map(|m| (m.rect.x, m.rect.y, m.id.clone()))
            .collect();
        monitors.sort();
        // The places a workspace can move to: monitors, or in workspace
        // mode "zone" the zones of each.
        let current = self.current_desktop();
        let places: Vec<(String, Option<usize>)> = monitors
            .iter()
            .flat_map(|(_, _, m)| {
                let zones = if self.zone_mode() {
                    let count = self
                        .workspaces
                        .get(&(m.clone(), current.clone()))
                        .map_or(1, |ws| ws.zones().len());
                    (0..count).map(Some).collect()
                } else {
                    vec![None]
                };
                zones.into_iter().map(move |zone| (m.clone(), zone))
            })
            .collect();
        let launcher = &mut self.launcher;
        let Some(session) = &mut launcher.session else {
            return;
        };
        if let Some(number) = rename {
            session.results = vec![Entry::Rename(number)];
            session.selected = 0;
            session.error = None;
            return;
        }
        if space_query.is_some() {
            // Each workspace, and after them the moves to other monitors.
            let shows = spaces.iter().map(|i| Entry::Space(i.number));
            let moves = spaces.iter().flat_map(|i| {
                places
                    .iter()
                    .filter(|(m, zone)| {
                        !(i.shown
                            && i.other_desktop.is_none()
                            && *m == i.monitor
                            && *zone == i.zone)
                    })
                    .map(|(m, zone)| Entry::MoveSpace {
                        number: i.number,
                        monitor: m.clone(),
                        zone: *zone,
                    })
            });
            session.results = shows.chain(moves).take(search::MAX_RESULTS).collect();
            session.selected = 0;
            session.error = None;
            return;
        }
        session.results = match search::command_line(&session.query) {
            Some(line) => {
                let lower = line.to_lowercase();
                let typed = (!line.is_empty()).then(|| Entry::Command {
                    line: line.to_owned(),
                    recent: false,
                });
                let recent = launcher
                    .commands
                    .iter()
                    .filter(|c| c.to_lowercase().contains(&lower) && c.as_str() != line)
                    .map(|c| Entry::Command {
                        line: c.clone(),
                        recent: true,
                    });
                typed
                    .into_iter()
                    .chain(recent)
                    .take(search::MAX_RESULTS)
                    .collect()
            }
            None => search::rank_with_windows(
                &session.query,
                &launcher.entries,
                &session.window_entries,
                &launcher.history,
                now_secs(),
            )
            .into_iter()
            .map(|hit| match hit {
                Hit::App(i) => Entry::App(i),
                Hit::Window(i) => Entry::Window(i),
            })
            // Named workspaces that match come after them.
            .take(search::MAX_RESULTS.saturating_sub(spaces.len().min(3)))
            .chain(spaces.iter().take(3).map(|i| Entry::Space(i.number)))
            .collect(),
        };
        session.selected = 0;
        session.error = None;
    }

    fn draw_launcher(&mut self) {
        let infos: HashMap<u32, SpaceInfo> = self
            .space_infos()
            .into_iter()
            .map(|i| (i.number, i))
            .collect();
        let monitor_label = |id: &str| {
            self.monitors.iter().find(|m| m.id == id).map_or_else(
                || "a monitor that is not connected".to_owned(),
                |m| m.name.clone(),
            )
        };
        let place_label = |id: &str, zone: Option<usize>| match zone {
            Some(zone) => format!("{}, zone {}", monitor_label(id), zone + 1),
            None => monitor_label(id),
        };
        // Title and detail of the rows about workspaces.
        let space_texts: Vec<Option<(String, String)>> = self
            .launcher
            .session
            .as_ref()
            .map(|session| {
                session
                    .results
                    .iter()
                    .map(|entry| match entry {
                        Entry::Space(number) => {
                            let info = infos.get(number)?;
                            let at = place_label(&info.monitor, info.zone);
                            let place = match (info.other_desktop, info.shown) {
                                (Some(desktop), _) => format!("On desktop {desktop}, {at}"),
                                (None, true) => format!("Shown on {at}"),
                                (None, false) => format!("Hidden on {at}"),
                            };
                            Some((
                                format!("Workspace {}", info.label),
                                format!(
                                    "{place} \u{b7} {} window{}",
                                    info.windows,
                                    if info.windows == 1 { "" } else { "s" }
                                ),
                            ))
                        }
                        Entry::MoveSpace {
                            number,
                            monitor,
                            zone,
                        } => {
                            let info = infos.get(number)?;
                            Some((
                                format!(
                                    "Move workspace {} to {}",
                                    info.label,
                                    place_label(monitor, *zone)
                                ),
                                "Shown there".into(),
                            ))
                        }
                        Entry::Rename(number) => {
                            let name = session.query.trim();
                            Some((
                                if name.is_empty() {
                                    format!("Workspace {number} without a name")
                                } else {
                                    format!("Name workspace {number} \u{201c}{name}\u{201d}")
                                },
                                "Enter names it \u{b7} Esc leaves it as it is".into(),
                            ))
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let rename = self.launcher.session.as_ref().and_then(|s| s.rename);
        let placeholder = match rename {
            Some(number) => format!("Name of workspace {number}"),
            None => PLACEHOLDER.to_owned(),
        };
        let launcher = &mut self.launcher;
        let Some(session) = &mut launcher.session else {
            return;
        };
        let Some(monitor) = self
            .monitors
            .iter()
            .find(|m| m.id == session.monitor)
            .or(self.monitors.first())
        else {
            return;
        };
        // Windows whose app has no icon show their own.
        for entry in &session.results {
            if let Entry::Window(i) = entry {
                let (window, app) = session.windows[*i];
                let has_app_icon =
                    app.is_some_and(|app| launcher.icons.contains_key(&launcher.apps[app].id));
                if !has_app_icon {
                    session
                        .window_icons
                        .entry(window)
                        .or_insert_with(|| icon::load(window, ICON_SIZE, monitor.dpi));
                }
            }
        }
        let session = &*session;
        let details: Vec<String> = session
            .results
            .iter()
            .enumerate()
            .map(|(i, entry)| match entry {
                Entry::App(index) if session.running.contains_key(index) => {
                    "Running \u{b7} Enter switches to it, Shift+Enter starts another".into()
                }
                Entry::App(_) => String::new(),
                Entry::Window(index) => {
                    let (window, _) = session.windows[*index];
                    let mut detail = "Open window".to_owned();
                    if let Some(app) = &session.window_entries[*index].app {
                        detail.push_str(&format!(" \u{b7} {app}"));
                    }
                    if window.is_minimized() {
                        detail.push_str(" \u{b7} minimized");
                    }
                    detail
                }
                Entry::Command { .. } if i == session.selected && session.error.is_some() => {
                    session.error.clone().unwrap_or_default()
                }
                Entry::Command { recent: true, .. } => "Run again".into(),
                Entry::Command { recent: false, .. } => "Run".into(),
                _ if i == session.selected && session.error.is_some() => {
                    session.error.clone().unwrap_or_default()
                }
                Entry::Space(_) | Entry::MoveSpace { .. } | Entry::Rename(_) => space_texts
                    .get(i)
                    .and_then(|t| Some(t.as_ref()?.1.clone()))
                    .unwrap_or_default(),
            })
            .collect();
        let rows: Vec<Row> = session
            .results
            .iter()
            .zip(&details)
            .enumerate()
            .map(|(i, (entry, detail))| match entry {
                Entry::App(index) => {
                    let app = &launcher.apps[*index];
                    Row {
                        title: &app.name,
                        detail,
                        icon: launcher.icons.get(&app.id),
                    }
                }
                Entry::Window(index) => {
                    let (window, app) = session.windows[*index];
                    Row {
                        title: &session.window_entries[*index].title,
                        detail,
                        icon: app
                            .and_then(|app| launcher.icons.get(&launcher.apps[app].id))
                            .or_else(|| session.window_icons.get(&window)?.as_ref()),
                    }
                }
                Entry::Command { line, .. } => Row {
                    title: line,
                    detail,
                    icon: None,
                },
                Entry::Space(_) | Entry::MoveSpace { .. } | Entry::Rename(_) => Row {
                    title: space_texts
                        .get(i)
                        .and_then(|t| Some(t.as_ref()?.0.as_str()))
                        .unwrap_or_default(),
                    detail,
                    icon: None,
                },
            })
            .collect();
        let empty = if session.query.trim().is_empty() {
            ""
        } else if session.query.trim_start().starts_with(SPACE_PREFIX) {
            if self.config.config.general.workspaces {
                "No workspace found"
            } else {
                "Workspaces are off (general.workspaces)"
            }
        } else if search::command_line(&session.query).is_some() {
            "Type a command line, e.g. > notepad"
        } else if launcher.apps.is_empty() && launcher.reading {
            "Reading the apps\u{2026}"
        } else {
            "Nothing found"
        };
        let appearance = &self.config.config.appearance;
        let t = (session.opened.elapsed().as_secs_f32() / SLIDE.as_secs_f32()).min(1.0);
        // Ease out: fast at first, settling at the end.
        let progress = 1.0 - (1.0 - t).powi(3);
        let view = View {
            work_area: monitor.work_area,
            anchor: session.anchor,
            progress,
            dpi: monitor.dpi,
            query: &session.query,
            placeholder: &placeholder,
            rows: &rows,
            empty,
            selected: session.selected,
            numbered: true,
            background: appearance.zone_color,
            highlight: appearance.zone_highlight_color,
        };
        if let Err(e) = launcher.window.show(&view) {
            tracing::warn!("The launcher could not be drawn: {e:#}");
        }
        if t < 1.0 {
            self.timers.set(LAUNCHER_TIMER, SLIDE_FRAME_MS);
        } else {
            self.timers.kill(LAUNCHER_TIMER);
        }
    }

    /// Next frame of sliding out.
    pub(super) fn slide_launcher(&mut self) {
        if self.launcher.session.is_some() {
            self.draw_launcher();
        } else {
            self.timers.kill(LAUNCHER_TIMER);
        }
    }

    /// Typed into the launcher, or it lost the focus.
    pub fn on_launcher_input(&mut self, input: LauncherInput) {
        let Some(session) = &mut self.launcher.session else {
            return;
        };
        match input {
            LauncherInput::Deactivated => {
                self.end_launcher(false);
                return;
            }
            LauncherInput::Char(c) => session.query.push(c),
            LauncherInput::Key(LauncherKey::Backspace) => {
                session.query.pop();
            }
            LauncherInput::Key(LauncherKey::BackspaceWord) => {
                let kept = session.query.trim_end().len();
                session.query.truncate(kept);
                let start = session
                    .query
                    .rfind(char::is_whitespace)
                    .map_or(0, |i| i + 1);
                session.query.truncate(start);
            }
            LauncherInput::Key(LauncherKey::Paste) => {
                if let Some(text) = platform::launcher::clipboard_text() {
                    session.query.push_str(&text);
                }
            }
            LauncherInput::Key(LauncherKey::Escape) => {
                self.end_launcher(true);
                return;
            }
            LauncherInput::Key(LauncherKey::Up) => {
                let count = session.results.len().max(1);
                session.selected = (session.selected + count - 1) % count;
                self.draw_launcher();
                return;
            }
            LauncherInput::Key(LauncherKey::Down) => {
                session.selected = (session.selected + 1) % session.results.len().max(1);
                self.draw_launcher();
                return;
            }
            LauncherInput::Key(LauncherKey::Enter { new }) => {
                let selected = session.selected;
                self.choose(selected, new);
                return;
            }
            LauncherInput::Pick(index) => {
                self.choose(index, false);
                return;
            }
        }
        self.update_launcher_results();
        self.draw_launcher();
    }

    /// The `index`-th result was chosen; `new`: start another instance
    /// even if the app is running.
    fn choose(&mut self, index: usize, new: bool) {
        let Some(session) = &self.launcher.session else {
            return;
        };
        let Some(entry) = session.results.get(index).cloned() else {
            return;
        };
        match entry {
            Entry::App(app) => self.choose_app(app, new),
            Entry::Window(index) => {
                let window = session.windows[index].0;
                self.end_launcher(false);
                if window.exists() {
                    self.activate(window);
                }
            }
            Entry::Command { line, .. } => {
                let result = self.run_command(&line);
                self.launcher_failed(index, result);
            }
            Entry::Space(number) => {
                let monitor = session.monitor.clone();
                self.end_launcher(false);
                if let Err(e) = self.show_workspace(number, Some(&monitor)) {
                    tracing::warn!("{e}");
                }
            }
            Entry::MoveSpace {
                number,
                monitor,
                zone,
            } => {
                self.end_launcher(false);
                let moved = match zone {
                    Some(zone) => self.move_group_to_zone(number, &monitor, zone),
                    None => self.move_space_to_monitor(number, &monitor),
                };
                if let Err(e) = moved {
                    tracing::warn!("{e}");
                }
            }
            Entry::Rename(number) => {
                let name = session.query.clone();
                match self.rename_space(number, &name) {
                    Ok(()) => self.end_launcher(true),
                    Err(e) => self.launcher_failed(index, Err(e)),
                }
            }
        }
    }

    /// What the `index`-th result was to do failed: the launcher stays open
    /// and says why.
    fn launcher_failed(&mut self, index: usize, result: Result<(), String>) {
        let Err(message) = result else {
            return;
        };
        tracing::info!("launcher: {message}");
        if let Some(session) = &mut self.launcher.session {
            session.selected = index;
            session.error = Some(message);
        }
        self.draw_launcher();
    }

    fn choose_app(&mut self, index: usize, new: bool) {
        let Some(session) = &self.launcher.session else {
            return;
        };
        let app = &self.launcher.apps[index];
        let (id, name) = (app.id.clone(), app.name.clone());
        let query = session.query.clone();
        let running = session.running.get(&index).copied().filter(|w| w.exists());
        if let Some(window) = running.filter(|_| !new) {
            self.end_launcher(false);
            self.activate(window);
            tracing::debug!(app = name, "Launcher switched to the app");
        } else {
            let target = app.launch_target();
            let program = app.target.as_deref().and_then(program_file);
            // Started while the launcher has the focus, so that the app may
            // take it.
            if let Err(e) = shell::open(&target) {
                tracing::warn!("{name} could not be started: {e:#}");
                return;
            }
            self.expect_window(program, Some(id.clone()));
            self.end_launcher(false);
            tracing::debug!(app = name, "Launcher started the app");
        }
        self.launcher.history.record(&query, &id, now_secs());
        self.save_launcher_history();
    }

    /// The zone of `key` you are working in: that of the focused window if
    /// it is tiled there, otherwise the one under the mouse pointer.
    pub(super) fn working_zone(&self, key: &WsKey) -> Option<usize> {
        self.focused()
            .filter(|w| self.windows.get(w).is_some_and(|t| t.mode == Mode::Tiled))
            .and_then(|w| self.workspaces.get(key)?.zone_of(w.id()))
            .or_else(|| {
                let (x, y) = position::cursor_pos();
                self.workspaces.get(key)?.zone_at(x, y)
            })
    }

    /// Action `exec`: runs a command line as the launcher's `>` does; the
    /// window it opens goes into the zone you are working in.
    pub(super) fn exec(&mut self, line: &str) -> Result<(), String> {
        let place = self
            .current_key()
            .ok()
            .and_then(|key| Some((self.working_zone(&key)?, key)));
        let exe = start_command(line)?;
        tracing::info!(command = line, "Command started");
        if let (Some((zone, key)), Some(exe)) = (place, exe) {
            self.pending.push(PendingWindow {
                monitor: key.0,
                zone,
                exe,
                class: None,
                app_id: None,
                focus_ignored: self.focused(),
                until: Instant::now() + LAUNCH_WAIT,
            });
        }
        Ok(())
    }

    /// Runs a command line from the launcher's `>`.
    fn run_command(&mut self, line: &str) -> Result<(), String> {
        let exe = start_command(line)?;
        self.expect_window(exe, None);
        let commands = &mut self.launcher.commands;
        commands.retain(|c| c != line);
        commands.insert(0, line.to_owned());
        commands.truncate(MAX_COMMANDS);
        self.end_launcher(false);
        Ok(())
    }

    /// The next new window of `exe` (file name) or of the app `app_id`
    /// goes into the zone the launcher was opened from.
    fn expect_window(&mut self, exe: Option<String>, app_id: Option<String>) {
        let Some(session) = &self.launcher.session else {
            return;
        };
        let Some(zone) = session.zone else {
            return;
        };
        if exe.is_none() && app_id.is_none() {
            return;
        }
        self.pending.push(PendingWindow {
            monitor: session.monitor.clone(),
            zone,
            exe: exe.unwrap_or_default(),
            class: None,
            app_id,
            focus_ignored: session.previous,
            until: Instant::now() + LAUNCH_WAIT,
        });
    }

    fn save_launcher_history(&self) {
        let Some(path) = &self.launcher.history_path else {
            return;
        };
        let text = serde_json::to_string(&self.launcher.history).expect("history is serializable");
        if let Err(e) = paths::write_atomically(path, &text) {
            tracing::warn!("{} not writable: {e}", path.display());
        }
    }
}

/// Runs a command line as the Run dialog would: a path as it is, otherwise
/// the program in quotes or up to the first space and the rest as its
/// parameters. `%VARIABLES%` are expanded. Returns the file name of the
/// program whose window is expected, e.g. `notepad.exe`.
fn start_command(line: &str) -> Result<Option<String>, String> {
    let expanded = expand_env(line, |name| std::env::var(name).ok());
    let expanded = expanded.trim();
    let whole = Path::new(expanded);
    let program = if whole.is_absolute() && whole.exists() {
        shell::open(expanded).map_err(|e| format!("{e:#}"))?;
        expanded
    } else {
        let (program, parameters) = search::split_command(expanded).ok_or("nothing to run")?;
        shell::run(program, parameters).map_err(|e| format!("{e:#}"))?;
        program
    };
    Ok(program_file(program).or_else(|| {
        // `notepad`: the window belongs to `notepad.exe`.
        let name = Path::new(program)
            .file_name()?
            .to_string_lossy()
            .into_owned();
        (cfg!(windows) && !name.contains('.') && !name.contains(':')).then(|| format!("{name}.exe"))
    }))
}

/// What a window without an app is found by: its program's file name
/// without `.exe`, e.g. `mmc`.
pub(super) fn program_name(exe: &str) -> String {
    let name = exe.rsplit(['\\', '/']).next().unwrap_or(exe);
    // `get` and not slicing: four bytes from the end may lie inside a
    // character of a non-ASCII name.
    let stem = name.len().checked_sub(4);
    match stem.and_then(|at| Some((name.get(..at)?, name.get(at..)?))) {
        Some((stem, ext)) if ext.eq_ignore_ascii_case(".exe") => stem.to_owned(),
        _ => name.to_owned(),
    }
}

/// File name of a program path if it is an `.exe`, e.g. `Code.exe`.
#[cfg(windows)]
fn program_file(path: &str) -> Option<String> {
    let path = Path::new(path);
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        .then(|| path.file_name())
        .flatten()
        .map(|n| n.to_string_lossy().into_owned())
}

/// File name of a program path, e.g. `foot`: under Wayland a window is
/// known by its app_id, which most programs set to that name.
#[cfg(not(windows))]
fn program_file(path: &str) -> Option<String> {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn program_file_takes_only_exe_files() {
        assert_eq!(
            program_file(r"C:\Program Files\App\App.EXE"),
            Some("App.EXE".into())
        );
        assert_eq!(program_file(r"C:\WINDOWS\system32\eventvwr.msc"), None);
        assert_eq!(program_file("notepad"), None);
    }

    #[test]
    #[cfg(not(windows))]
    fn program_file_is_the_file_name() {
        assert_eq!(program_file("/usr/bin/foot"), Some("foot".into()));
        assert_eq!(program_file("firefox"), Some("firefox".into()));
        assert_eq!(program_file(""), None);
    }

    #[test]
    fn program_name_drops_folder_and_exe() {
        assert_eq!(program_name("mmc.exe"), "mmc");
        assert_eq!(program_name(r"C:\Windows\System32\MMC.EXE"), "MMC");
        assert_eq!(program_name("tool"), "tool");
        assert_eq!(program_name("é.exe"), "é");
        // The cut four bytes from the end lies inside a character.
        assert_eq!(program_name("日本語"), "日本語");
        assert_eq!(program_name("aé"), "aé");
    }
}
