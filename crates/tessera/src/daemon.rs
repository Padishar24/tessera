//! The daemon: startup, message loop and dispatching of events to the
//! window manager. Runs on the main thread.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use anyhow::Context;
use platform::events::{self, Event, EventHooks};
use platform::explorer;
use platform::hotkeys::{HookEvent, Hotkeys};
use platform::msgloop::{self, MessageWindow, Timers, Waker};
use platform::pipe::{EventHub, Reply};
use platform::shell::{self, MessageKind};
use platform::vdesk::{self, DesktopListener, DesktopManager, DesktopNotice};
use platform::{position, window};
use tessera_core::action::{Action, DEFAULT_KEY_MODE};
use tessera_core::config::{AutoApply, LoadedConfig, Memory};
use tessera_core::display::{Command, DisplayWatcher, RetryStep, SceneStep, Timer};
use tessera_core::events::{self as change, Event as Change, Summary};
use tessera_core::geometry::Rect;
use tessera_core::ipc::{MAX_SHORTCUT_SUSPENSION_SECS, Request, Response, SceneSummary, app_id};
use tessera_core::keys::Modifiers;
use tessera_core::placement::PlacementStore;
use tessera_core::scene::Scenes;
use tessera_core::state::SavedState;

use crate::paths::{self, load_config};
use crate::tray;
use crate::watch::{self, ConfigWatcher};
use crate::wm::{MonitorsRefreshed, Wm};

const INSTANCE_NAME: &str = "Tessera.Daemon";
const TITLE: &str = "Tessera";
/// How long an IPC request waits for the main thread.
const IPC_TIMEOUT: Duration = Duration::from_secs(5);
/// Timer: reload the configuration once no change has come in for a while.
const RELOAD_TIMER: usize = 100;
const RELOAD_DELAY_MS: u32 = 300;
/// Timer: save state periodically (if something has changed).
const SAVE_TIMER: usize = 101;
const SAVE_INTERVAL_MS: u32 = 30_000;
/// Timer: reinstall the keyboard hook as a precaution.
const HOOK_TIMER: usize = 102;
const HOOK_INTERVAL_MS: u32 = 5 * 60_000;
/// Timers of the [`DisplayWatcher`]: apply the automatic scene of a monitor
/// setup, read monitors again that are not identified yet, and read them
/// once Windows has stopped reporting display changes.
const SCENE_TIMER: usize = 103;
const MONITOR_RETRY_TIMER: usize = 104;
/// Timer: place the task bars again once the shell has stopped asking for
/// it (docking a bar is followed by dozens of such notifications).
const TASKBAR_TIMER: usize = 105;
const TASKBAR_DELAY_MS: u32 = 150;
const DISPLAY_TIMER: usize = 106;
/// Timer: switch the shortcuts on again once the time a window asked for
/// with [`Request::SuspendShortcuts`] is up.
const SUSPEND_TIMER: usize = 107;
/// First lines of `scenes.toml`.
const SCENES_HEADER: &str = "\
# Tessera - saved scenes
#
# Written by Tessera when a scene is saved (tray menu or
# `tesserac scene save <name>`); comments in this file are not kept.
# Per scene you can change:
#   auto   = true   apply it when exactly its monitors get connected; not
#                   when windows return to a monitor that comes back, and
#                   see auto_apply under [scenes] in config.toml
#   launch = true   when applying, start programs that have no window yet;
#                   needs the program paths, which are only saved with
#                   `tesserac scene save <name> --launch`
#   zone            zone (1-based) of a window on its monitor
";

/// Events from other threads or callbacks for the main thread.
enum AppEvent {
    Menu(String),
    Hotkey(Action),
    /// The modifiers of a `switch-window` shortcut were let go.
    SwitchReleased,
    /// Key pressed while window hints capture the keyboard.
    HintKey(u16, Modifiers),
    Ipc(Request, Sender<Response>),
    Desktop(DesktopNotice),
    /// `config.toml` or `layouts.toml` was saved.
    ConfigFileChanged,
}

struct Daemon {
    config_path: PathBuf,
    wm: Wm,
    events: Receiver<AppEvent>,
    hotkeys: Hotkeys,
    timers: Timers,
    /// Last error reported by the automatic reload (don't report it twice).
    last_reload_error: Option<String>,
    /// What of the configuration was left out, as last reported (don't
    /// report the same again).
    reported_warnings: Vec<String>,
    _watcher: Option<ConfigWatcher>,
    _hooks: EventHooks,
    _desktop_listener: Option<DesktopListener>,
    /// Last written content of `placement.json`.
    saved_placement: String,
    /// The keyboard hook captures all keys for the window hints.
    capturing: bool,
    /// The key mode whose keys count (`None`: those of `[keybindings]`).
    key_mode: Option<String>,
    /// The shortcuts are off while the shortcuts window records a
    /// combination ([`Request::SuspendShortcuts`]).
    shortcuts_suspended: bool,
    tray: tray::Tray,
    /// When the monitors are read and the automatic scene is applied.
    displays: DisplayWatcher,
    /// Clients subscribed to events (`tesserac subscribe`).
    hub: EventHub,
    /// The state as subscribers last saw it; kept only while there are any.
    last_summary: Option<Summary>,
}

pub fn run(config_override: Option<PathBuf>) -> anyhow::Result<()> {
    let Some(_instance) = platform::instance::SingleInstance::acquire(INSTANCE_NAME)? else {
        tracing::warn!("Tessera is already running");
        shell::message_box(TITLE, "Tessera is already running.", MessageKind::Info);
        return Ok(());
    };

    // Switch an autostart entry under the former name over to this exe.
    if let Ok(exe) = std::env::current_exe() {
        match platform::autostart::migrate_legacy(&exe) {
            Ok(true) => tracing::info!("Autostart switched from TilingMgr to Tessera"),
            Ok(false) => {}
            Err(e) => tracing::warn!("Could not switch old autostart entry: {e:#}"),
        }
    }

    let config_path = match config_override {
        Some(path) => path,
        None => paths::ensure_config()?,
    };
    let config = load_config(&config_path).unwrap_or_else(|e| {
        report_error(
            &config_path,
            &e,
            "The built-in default configuration is used.",
        );
        LoadedConfig::builtin()
    });

    let desktops = vdesk::init_com()
        .and_then(|()| DesktopManager::new())
        .inspect_err(|e| tracing::warn!("Desktop assignment not available: {e:#}"))
        .ok();
    // The undocumented API can break after Windows updates; tiling and zones
    // still work then, only desktop actions don't.
    let desktop_control = match vdesk::probe() {
        Ok(probe) => {
            tracing::info!(
                desktops = probe.desktops.len(),
                "Virtual desktops controllable"
            );
            true
        }
        Err(e) => {
            tracing::warn!(
                build = vdesk::os_build().unwrap_or_default(),
                "Virtual desktops not controllable: {e}"
            );
            false
        }
    };

    let mut window = MessageWindow::new()?;
    if !window.watch_shell() {
        tracing::warn!("The shell reports no windows asking for attention");
    }
    if !window.watch_power() {
        tracing::warn!("The system reports no waking up from standby");
    }
    let waker = window.waker();
    let (tx, app_events) = mpsc::channel();

    let menu_tx = tx.clone();
    tray::set_handler(Some(move |id| {
        let _ = menu_tx.send(AppEvent::Menu(id));
        waker.wake();
    }));
    let hotkey_tx = tx.clone();
    let hotkeys = Hotkeys::start(move |event| {
        let _ = hotkey_tx.send(match event {
            HookEvent::Action(action) => AppEvent::Hotkey(action),
            HookEvent::Key { vk, mods } => AppEvent::HintKey(vk, mods),
            HookEvent::Released => AppEvent::SwitchReleased,
        });
        waker.wake();
    })?;
    let desktop_tx = tx.clone();
    let desktop_listener = desktop_control
        .then(|| {
            vdesk::listen(move |notice| {
                let _ = desktop_tx.send(AppEvent::Desktop(notice));
                waker.wake();
            })
            .inspect_err(|e| tracing::warn!("Desktop events not available: {e}"))
            .ok()
        })
        .flatten();
    let watch_tx = tx.clone();
    let watcher = watch::watch(&config_path, move || {
        let _ = watch_tx.send(AppEvent::ConfigFileChanged);
        waker.wake();
    })
    .inspect_err(|e| tracing::warn!("Automatic reload not available: {e:#}"))
    .ok();
    let hub = EventHub::new();
    if let Err(e) = platform::pipe::serve(move |line| handle_ipc_line(line, &tx, waker), &hub) {
        tracing::error!("IPC not available, tesserac cannot reach the daemon: {e:#}");
    }

    let tray = tray::create(platform::autostart::is_enabled())?;
    let desktop_notices = desktop_listener.is_some();
    let mut daemon = Daemon {
        config_path,
        wm: Wm::new(
            config,
            desktops,
            desktop_control,
            desktop_notices,
            window.timers(),
        ),
        events: app_events,
        hotkeys,
        timers: window.timers(),
        last_reload_error: None,
        reported_warnings: Vec::new(),
        _watcher: watcher,
        _hooks: EventHooks::install(waker)?,
        _desktop_listener: desktop_listener,
        saved_placement: String::new(),
        capturing: false,
        key_mode: None,
        shortcuts_suspended: false,
        tray,
        displays: DisplayWatcher::default(),
        hub,
        last_summary: None,
    };
    daemon.apply_bindings();
    daemon.report_warnings();
    daemon
        .wm
        .init_launcher(waker, paths::launcher_file_for(&daemon.config_path));
    daemon.displays.set_timing(daemon.wm.config.config.displays);
    let placement = daemon.load_placement();
    daemon.wm.restore_placement(placement);
    daemon.wm.adopt_existing(window::enumerate());
    // A window only takes its place on the monitor it is on, and on exit
    // windows went back to where they were before they were tiled: what was
    // remembered for these monitors puts them back on theirs.
    if daemon.wm.config.config.restore.memory == Memory::Disk {
        daemon.wm.apply_learned(true);
    }
    // The screen may be shared already.
    daemon.wm.scan_indicators();
    daemon.clean_scenes();
    daemon.refresh_scene_menu();

    tracing::info!(
        config = %daemon.config_path.display(),
        bindings = daemon.wm.config.bindings.len(),
        rules = daemon.wm.config.rules.len(),
        windows = daemon.wm.window_count(),
        "Tessera started"
    );

    daemon.timers.set(SAVE_TIMER, SAVE_INTERVAL_MS);
    // The window manager read the monitors when it started.
    daemon.monitors_read(MonitorsRefreshed::default());
    daemon.timers.set(HOOK_TIMER, HOOK_INTERVAL_MS);
    daemon.wm.flush_taskbars();
    msgloop::run(|| daemon.process_events());

    // Hidden private windows back to their desktops first: the state
    // knows nothing of the desktop they were on.
    daemon.wm.end_privacy();
    daemon.save_placement();
    daemon.wm.shutdown();
    tray::set_handler(None::<fn(String)>);
    drop(daemon);
    drop(window);
    tracing::info!("Tessera stopped");
    Ok(())
}

/// Runs on the IPC thread: pass the request to the main thread and wait for
/// the response. A subscription stays on the IPC side.
fn handle_ipc_line(line: &str, tx: &Sender<AppEvent>, waker: Waker) -> Reply {
    let response = match serde_json::from_str::<Request>(line) {
        Err(e) => Response::Error {
            message: format!("invalid request: {e}"),
        },
        Ok(Request::Subscribe { events }) => match change::check_names(&events) {
            Ok(events) => {
                let ack = serde_json::to_string(&Response::Ok).expect("response is serializable");
                return Reply::Stream { ack, events };
            }
            Err(message) => Response::Error { message },
        },
        Ok(request) => {
            let (reply_tx, reply_rx) = mpsc::channel();
            if tx.send(AppEvent::Ipc(request, reply_tx)).is_err() {
                Response::Error {
                    message: "daemon is shutting down".into(),
                }
            } else {
                waker.wake();
                reply_rx
                    .recv_timeout(IPC_TIMEOUT)
                    .unwrap_or_else(|_| Response::Error {
                        message: "daemon not responding (open dialog?)".into(),
                    })
            }
        }
    };
    Reply::Line(serde_json::to_string(&response).expect("response is serializable"))
}

impl Daemon {
    fn process_events(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                AppEvent::Menu(id) => self.on_menu(&id),
                AppEvent::Hotkey(action) => {
                    let before = position::foreground();
                    if let Err(message) = self.run_action(action) {
                        tracing::info!("{action}: {message}");
                    }
                    self.cursor_follows(before);
                    if action == Action::Hint {
                        // The hook started capturing on its own; end it right
                        // away if no hints are shown.
                        self.capturing = self.wm.hints_active();
                        self.hotkeys.set_capture(self.capturing);
                    }
                }
                AppEvent::SwitchReleased => {
                    let before = position::foreground();
                    self.wm.end_switch();
                    self.cursor_follows(before);
                }
                AppEvent::HintKey(vk, mods) => {
                    let before = position::foreground();
                    self.wm.on_hint_key(vk, mods);
                    self.cursor_follows(before);
                    // Still typing: restart the hook's own time limit too.
                    if self.wm.hints_active() {
                        self.hotkeys.set_capture(true);
                    }
                }
                AppEvent::Ipc(request, reply) => {
                    let _ = reply.send(self.on_ipc(request));
                }
                AppEvent::Desktop(notice) => self.wm.on_desktop_notice(notice),
                // Debounce: editors often write several times in quick succession.
                AppEvent::ConfigFileChanged => self.timers.set(RELOAD_TIMER, RELOAD_DELAY_MS),
            }
        }
        for event in events::drain() {
            match event {
                Event::Window(kind, window) => self.wm.on_window_event(kind, window),
                Event::DisplayChanged | Event::WorkAreaChanged => self.on_displays_changing(),
                Event::Timer(DISPLAY_TIMER) => self.on_monitors_changed(),
                Event::Timer(SUSPEND_TIMER) => self.suspend_shortcuts(0),
                Event::Timer(RELOAD_TIMER) => self.on_config_file_changed(),
                Event::Timer(SAVE_TIMER) => self.save_placement(),
                Event::Timer(HOOK_TIMER) => self.hotkeys.reinstall(),
                Event::Timer(SCENE_TIMER) => self.apply_auto_scene(),
                Event::Timer(MONITOR_RETRY_TIMER) => self.retry_monitors(),
                Event::Timer(TASKBAR_TIMER) => {
                    self.timers.kill(TASKBAR_TIMER);
                    self.refresh_monitors();
                }
                Event::Awake(wake) => {
                    tracing::info!(?wake, "Awake again");
                    self.hotkeys.reinstall();
                    // Read the monitors once they have settled: windows that
                    // Windows moved meanwhile go back onto their tiles.
                    self.on_displays_changing();
                }
                Event::Timer(id) => self.wm.on_timer(id),
                Event::TabClicked { bar, x, middle } => self.wm.on_tab_clicked(bar, x, middle),
                Event::Attention(window) => self.wm.on_attention(window),
                Event::TaskBarDragged {
                    bar,
                    from,
                    x,
                    y,
                    dropped,
                } => self.wm.on_taskbar_dragged(bar, from, x, y, dropped),
                Event::TaskBarDragCanceled => self.wm.on_taskbar_drag_canceled(),
                Event::TaskBarWheel { bar, x, steps } => self.wm.on_taskbar_wheel(bar, x, steps),
                Event::TaskBarHover { bar, x } => self.wm.on_taskbar_hover(bar, x),
                Event::TaskBarClicked { bar, x, button } => {
                    self.wm.on_taskbar_clicked(bar, x, button);
                }
                Event::TaskBarsDisplaced { restarted } => {
                    if self.wm.taskbars_displaced(restarted) {
                        self.timers.set(TASKBAR_TIMER, TASKBAR_DELAY_MS);
                    }
                }
                // The switcher draws with the launcher's window; the two are
                // never open at once.
                Event::Launcher(input) if self.wm.switcher_active() => {
                    self.wm.on_switcher_input(input);
                }
                Event::Launcher(input) => self.wm.on_launcher_input(input),
            }
        }
        if self.wm.take_leave_key_mode() {
            let _ = self.set_key_mode(DEFAULT_KEY_MODE);
        }
        self.wm.poll_launcher();
        self.wm.poll_modules();
        self.wm.flush_taskbars();
        self.publish_changes();
        // Hints end on their own (timeout, a window was chosen): release the
        // keyboard then.
        let capture = self.wm.hints_active();
        if capture != self.capturing {
            self.capturing = capture;
            self.hotkeys.set_capture(capture);
        }
    }

    /// Tells the subscribers what changed since the last look. Nothing is
    /// compared while there are none.
    fn publish_changes(&mut self) {
        if self.hub.subscribers() == 0 {
            self.last_summary = None;
            return;
        }
        let Some(summary) = self.wm.summary() else {
            return;
        };
        // The first look after a client subscribed is the starting point.
        if let Some(old) = &self.last_summary {
            for event in change::diff(old, &summary) {
                self.publish(&event);
            }
        }
        self.last_summary = Some(summary);
    }

    fn publish(&self, event: &Change) {
        self.hub.publish(event.name(), &event.to_line());
    }

    /// Windows reports a change of the displays: read the monitors once it
    /// is over.
    fn on_displays_changing(&mut self) {
        self.wm.displays_settling();
        let command = self.displays.changed();
        self.run_display_command(command);
    }

    fn on_monitors_changed(&mut self) {
        let command = self.displays.settled();
        self.run_display_command(command);
        self.refresh_monitors();
    }

    fn retry_monitors(&mut self) {
        self.timers.kill(MONITOR_RETRY_TIMER);
        match self.displays.retry_due(self.wm.monitors_unchanged()) {
            RetryStep::Read => self.refresh_monitors(),
            RetryStep::Wait(command) => self.run_display_command(command),
            RetryStep::GiveUp => {
                tracing::warn!("Monitors still not identified, using their device names");
            }
        }
    }

    fn refresh_monitors(&mut self) {
        // A display change is still going on: the monitors are read once
        // it is over, not in between.
        if self.displays.may_read() {
            let refreshed = self.wm.refresh_monitors();
            self.monitors_read(refreshed);
        }
    }

    /// The window manager has read the monitors.
    fn monitors_read(&mut self, refreshed: MonitorsRefreshed) {
        let identified = !self.wm.monitor_ids_provisional();
        let after = self.displays.read(refreshed, identified);
        for command in after.commands {
            self.run_display_command(command);
        }
        if after.gave_up {
            tracing::warn!("Monitors still not identified, using their device names");
        }
    }

    fn run_display_command(&self, command: Command) {
        let id = |timer| match timer {
            Timer::Settle => DISPLAY_TIMER,
            Timer::Retry => MONITOR_RETRY_TIMER,
            Timer::Scene => SCENE_TIMER,
        };
        match command {
            Command::Set(timer, ms) => self.timers.set(id(timer), ms),
            Command::Kill(timer) => self.timers.kill(id(timer)),
        }
    }

    /// Applies the automatic scene for the connected monitors, if there is
    /// one.
    fn apply_auto_scene(&mut self) {
        self.timers.kill(SCENE_TIMER);
        match self.displays.scene_due(!self.wm.monitor_ids_provisional()) {
            SceneStep::Nothing => return,
            SceneStep::Wait(command) => {
                self.run_display_command(command);
                return;
            }
            SceneStep::Skip => {
                // The monitors that stayed get their layouts and zone modes
                // for these monitors; the windows that went back are where
                // they belong.
                if self.wm.config.config.restore.memory == Memory::Disk {
                    self.wm.apply_learned(false);
                }
                tracing::info!(
                    "Windows went back to their monitors, the automatic scene is not applied"
                );
                return;
            }
            SceneStep::Apply => {}
        }
        let known = self.wm.knows_setup();
        if known && self.wm.config.config.restore.memory == Memory::Disk {
            self.wm.apply_learned(true);
        }
        match self.wm.config.config.scenes.auto_apply {
            AutoApply::Never => return,
            AutoApply::NewSetup if known => {
                tracing::info!(
                    "These monitors were arranged together before, the automatic scene is not applied"
                );
                return;
            }
            AutoApply::NewSetup | AutoApply::OnConnect => {}
        }
        let scenes = match self.load_scenes() {
            Ok(scenes) => scenes,
            Err(e) => {
                tracing::warn!("{e:#}");
                return;
            }
        };
        let Some(scene) = scenes.auto_for(&self.wm.monitor_keys()) else {
            return;
        };
        tracing::info!(scene = scene.name, "Monitor setup has an automatic scene");
        if let Err(message) = self.wm.apply_scene(&scene) {
            tracing::warn!("{message}");
        }
    }

    fn load_scenes(&self) -> anyhow::Result<Scenes> {
        let path = paths::scenes_file_for(&self.config_path);
        let mut scenes = match std::fs::read_to_string(&path) {
            Ok(text) => Scenes::parse(&text).with_context(|| path.display().to_string())?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Scenes::default(),
            Err(e) => return Err(e).with_context(|| path.display().to_string()),
        };
        scenes.map_monitor_ids(|id| self.wm.current_monitor_id(id));
        Ok(scenes)
    }

    /// Writes `scenes.toml` again if it still contains the window titles
    /// that older versions saved, or program paths of scenes without
    /// `launch`: they can contain sensitive data.
    fn clean_scenes(&mut self) {
        let path = paths::scenes_file_for(&self.config_path);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        // A file that does not parse is reported when it is loaded.
        let Ok(mut scenes) = Scenes::parse(&text) else {
            return;
        };
        let dropped_paths = scenes.drop_unused_paths();
        if !dropped_paths && !Scenes::has_window_titles(&text) {
            return;
        }
        match self.write_scenes(&scenes) {
            Ok(()) => tracing::info!("Removed sensitive data from {}", path.display()),
            Err(e) => tracing::warn!("{e:#}"),
        }
    }

    fn write_scenes(&mut self, scenes: &Scenes) -> anyhow::Result<()> {
        let path = paths::scenes_file_for(&self.config_path);
        let text = format!("{SCENES_HEADER}\n{}", scenes.to_toml());
        paths::write_atomically(&path, &text).with_context(|| path.display().to_string())?;
        self.refresh_scene_menu();
        Ok(())
    }

    fn refresh_scene_menu(&self) {
        let entries = match self.load_scenes() {
            Ok(scenes) => scenes
                .scenes
                .iter()
                .map(|s| (s.name.clone(), s.auto))
                .collect(),
            Err(e) => {
                tracing::warn!("{e:#}");
                Vec::new()
            }
        };
        self.tray.set_scenes(&entries);
    }

    fn save_scene(&mut self, name: &str, auto: bool, launch: bool) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("a scene needs a name".into());
        }
        let mut scenes = self.load_scenes().map_err(|e| format!("{e:#}"))?;
        let scene = self.wm.capture_scene(name, auto, launch);
        let summary = format!(
            "scene `{name}` saved: {} monitor(s), {} window(s)",
            scene.monitors.len(),
            scene.window_count()
        );
        scenes.upsert(scene);
        self.write_scenes(&scenes).map_err(|e| format!("{e:#}"))?;
        tracing::info!(scene = name, auto, launch, "Scene saved");
        Ok(summary)
    }

    fn apply_scene(&mut self, name: &str) -> Result<String, String> {
        let scenes = self.load_scenes().map_err(|e| format!("{e:#}"))?;
        let scene = scenes
            .get(name)
            .ok_or_else(|| format!("there is no scene `{name}`"))?;
        self.wm.apply_scene(scene)
    }

    fn delete_scene(&mut self, name: &str) -> Result<String, String> {
        let mut scenes = self.load_scenes().map_err(|e| format!("{e:#}"))?;
        if !scenes.remove(name) {
            return Err(format!("there is no scene `{name}`"));
        }
        self.write_scenes(&scenes).map_err(|e| format!("{e:#}"))?;
        Ok(format!("scene `{name}` deleted"))
    }

    fn scene_summaries(&self) -> Result<Vec<SceneSummary>, String> {
        let scenes = self.load_scenes().map_err(|e| format!("{e:#}"))?;
        let current = self.wm.monitor_keys();
        Ok(scenes
            .scenes
            .iter()
            .map(|s| SceneSummary {
                name: s.name.clone(),
                auto: s.auto,
                launch: s.launch,
                monitors: s
                    .monitors
                    .iter()
                    .map(|m| {
                        self.wm
                            .monitor_name(&m.id)
                            .map_or_else(|| m.name.clone(), ToOwned::to_owned)
                    })
                    .collect(),
                windows: s.window_count(),
                current_monitors: s.fits(&current),
            })
            .collect())
    }

    fn on_menu(&mut self, id: &str) {
        match id {
            tray::OPEN_CONFIG => open(&self.config_path),
            tray::RELOAD_CONFIG => {
                if let Err(e) = self.reload_config() {
                    report_error(
                        &self.config_path,
                        &e,
                        "The previous configuration remains active.",
                    );
                }
            }
            tray::OPEN_EDITOR => self.open_editor(),
            tray::OPEN_SHORTCUTS => self.open_shortcuts(),
            tray::OPEN_SETTINGS => self.open_settings(),
            tray::OPEN_LOGS => open(&paths::log_dir()),
            tray::AUTOSTART => self.toggle_autostart(),
            tray::SAVE_SCENE => {
                // Named after the monitors, applied automatically with them.
                // Without a display name, a monitor is called `\\.\DISPLAY1`.
                let names: Vec<&str> = self
                    .wm
                    .monitor_names()
                    .into_iter()
                    .map(|n| n.trim_start_matches(r"\\.\"))
                    .collect();
                let name = names.join(" + ");
                match self.save_scene(&name, true, false) {
                    Ok(summary) => tracing::info!("{summary}"),
                    Err(message) => shell::message_box_async(
                        TITLE,
                        &format!("The scene could not be saved:\n\n{message}"),
                        MessageKind::Warning,
                    ),
                }
            }
            tray::QUIT => msgloop::quit(0),
            other if other.starts_with(tray::SCENE_PREFIX) => {
                let name = &other[tray::SCENE_PREFIX.len()..];
                if let Err(message) = self.apply_scene(name) {
                    tracing::warn!("{message}");
                    shell::message_box_async(TITLE, &message, MessageKind::Warning);
                }
            }
            other => tracing::warn!("unknown menu item `{other}`"),
        }
    }

    fn on_ipc(&mut self, request: Request) -> Response {
        let result = match request {
            Request::QueryState => return Response::State(self.wm.snapshot()),
            Request::SetLayout { monitor, layout } => self.wm.set_layout_on(&monitor, &layout),
            Request::Action { action } => {
                let before = position::foreground();
                let result = action
                    .parse::<Action>()
                    .map_err(|e| e.to_string())
                    .and_then(|action| {
                        self.run_action(action)?;
                        // No modifiers to let go of: switch at once.
                        if let Action::SwitchWindow(_) = action {
                            self.wm.end_switch();
                        }
                        Ok(())
                    });
                self.cursor_follows(before);
                result
            }
            Request::SaveScene { name, auto, launch } => {
                self.save_scene(&name, auto, launch).map(drop)
            }
            Request::ApplyScene { name } => self.apply_scene(&name).map(drop),
            Request::DeleteScene { name } => self.delete_scene(&name).map(drop),
            // Taken care of on the IPC thread.
            Request::Subscribe { .. } => Err("subscribe on a connection of its own".into()),
            Request::ShowOwnWindow { app_id, monitor } => {
                self.show_own_window(&app_id, monitor.as_deref())
            }
            Request::SuspendShortcuts { seconds } => {
                self.suspend_shortcuts(seconds);
                Ok(())
            }
            Request::ListScenes => {
                return match self.scene_summaries() {
                    Ok(scenes) => Response::Scenes { scenes },
                    Err(message) => Response::Error { message },
                };
            }
        };
        match result {
            Ok(()) => Response::Ok,
            Err(message) => Response::Error { message },
        }
    }

    /// After a shortcut, an action on the pipe or a key in the window hints or
    /// the launcher (not a click: the pointer is where the user wants it):
    /// with `cursor_follows_focus`, the pointer follows the focus to a window
    /// on another monitor.
    fn cursor_follows(&self, before: Option<window::Window>) {
        if !self.wm.config.config.general.cursor_follows_focus {
            return;
        }
        let now = position::foreground();
        if let Some(now) = now.filter(|now| Some(*now) != before)
            && position::move_cursor_to(now)
        {
            tracing::debug!(hwnd = now.id(), "Pointer follows the focus");
        }
    }

    fn run_action(&mut self, action: Action) -> Result<(), String> {
        match action {
            Action::Quit => {
                msgloop::quit(0);
                Ok(())
            }
            Action::ReloadConfig => self.reload_config().map_err(|e| format!("{e:#}")),
            Action::OpenEditor => {
                self.open_editor();
                Ok(())
            }
            Action::OpenShortcuts => {
                self.open_shortcuts();
                Ok(())
            }
            Action::OpenSettings => {
                self.open_settings();
                Ok(())
            }
            Action::OpenExplorer => {
                explorer::open_tab_or_window().map_err(|e| format!("{}: {e:#}", action.label()))
            }
            Action::KeyMode(name) => self.set_key_mode(name),
            other => self.wm.run_action(other),
        }
    }

    fn reload_config(&mut self) -> anyhow::Result<()> {
        self.wm.config = load_config(&self.config_path)?;
        self.report_warnings();
        // The key mode may be gone or have other keys now.
        if self.key_mode.take().is_some() {
            self.wm.set_key_mode(None);
            tracing::info!("Key mode left: configuration reloaded");
        }
        self.apply_bindings();
        self.displays.set_timing(self.wm.config.config.displays);
        // A Miracast screen arranged or left alone because of a setting is
        // no monitor that came or went: no automatic scene for it.
        if let Some(refreshed) = self.wm.config_changed() {
            self.monitors_read(MonitorsRefreshed {
                connections_changed: false,
                ..refreshed
            });
        }
        tracing::info!(
            bindings = self.wm.config.bindings.len(),
            rules = self.wm.config.rules.len(),
            "Configuration reloaded"
        );
        self.publish(&Change::ConfigReloaded {
            warnings: self.wm.config.warnings.len(),
        });
        Ok(())
    }

    /// Logs what of the configuration was left out because this version
    /// does not understand it (e.g. options of a newer version) and tells
    /// the user without a blocking dialog, unless it was the same last time.
    fn report_warnings(&mut self) {
        let warnings = &self.wm.config.warnings;
        for warning in warnings {
            tracing::warn!("Configuration: {warning}");
        }
        if warnings.is_empty() || *warnings == self.reported_warnings {
            self.reported_warnings.clone_from(warnings);
            return;
        }
        const SHOWN: usize = 12;
        let mut list: Vec<String> = warnings
            .iter()
            .take(SHOWN)
            .map(|w| format!("• {w}"))
            .collect();
        if warnings.len() > SHOWN {
            list.push(format!(
                "… and {} more (see the log)",
                warnings.len() - SHOWN
            ));
        }
        shell::message_box_async(
            TITLE,
            &format!(
                "This version of Tessera does not understand everything in {} \
                 (it may come from a newer version). Left out:\n\n{}\n\n\
                 Everything else is in use.",
                self.config_path.display(),
                list.join("\n")
            ),
            MessageKind::Warning,
        );
        self.reported_warnings.clone_from(warnings);
    }

    /// Automatic reload after saving. Errors are reported without a blocking
    /// dialog so that tiling keeps running.
    fn on_config_file_changed(&mut self) {
        self.timers.kill(RELOAD_TIMER);
        match self.reload_config() {
            Ok(()) => self.last_reload_error = None,
            Err(e) => {
                let message = format!("{e:#}");
                tracing::error!("Configuration faulty: {message}");
                if self.last_reload_error.as_ref() != Some(&message) {
                    shell::message_box_async(
                        TITLE,
                        &format!(
                            "{message}

The previous configuration remains active."
                        ),
                        MessageKind::Warning,
                    );
                    self.last_reload_error = Some(message);
                }
            }
        }
    }

    /// What the last runs remembered: `placement.json`, or while there is
    /// none, `state.json` of an earlier version.
    fn load_placement(&mut self) -> PlacementStore {
        let path = paths::placement_file_for(&self.config_path);
        let Ok(text) = std::fs::read_to_string(&path) else {
            let state = self.load_state();
            if !state.workspaces.is_empty() {
                tracing::info!(
                    workspaces = state.workspaces.len(),
                    "Arrangement taken over from state.json"
                );
            }
            return PlacementStore::from_state(state);
        };
        match PlacementStore::from_json(&text) {
            Ok(store) => {
                self.saved_placement = text;
                store
            }
            Err(e) => {
                // Kept for a look; a new one is written.
                let mut kept = path.as_os_str().to_owned();
                kept.push(".unreadable");
                let _ = std::fs::copy(&path, &kept);
                tracing::warn!(
                    "{} unreadable, kept as placement.json.unreadable: {e}",
                    path.display()
                );
                PlacementStore::default()
            }
        }
    }

    /// `state.json` of a version before 1.12. It stays in place, so that
    /// such a version still finds it.
    fn load_state(&self) -> SavedState {
        let path = paths::state_file_for(&self.config_path);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return SavedState::default();
        };
        serde_json::from_str(&text).unwrap_or_else(|e| {
            tracing::warn!("{} unreadable: {e}", path.display());
            SavedState::default()
        })
    }

    /// Writes `placement.json` if something has changed since the last time.
    fn save_placement(&mut self) {
        let text = self.wm.placement().to_json();
        if text == self.saved_placement {
            return;
        }
        let path = paths::placement_file_for(&self.config_path);
        match paths::write_atomically(&path, &text) {
            Ok(()) => self.saved_placement = text,
            Err(e) => tracing::warn!("{} not writable: {e}", path.display()),
        }
    }

    fn toggle_autostart(&mut self) {
        let enabled = !platform::autostart::is_enabled();
        let result = std::env::current_exe()
            .map_err(anyhow::Error::from)
            .and_then(|exe| platform::autostart::set(enabled, &exe));
        match result {
            Ok(()) => tracing::info!(enabled, "Autostart changed"),
            Err(e) => {
                tracing::error!("Autostart: {e:#}");
                shell::message_box_async(TITLE, &format!("{e:#}"), MessageKind::Warning);
            }
        }
        self.tray.set_autostart(platform::autostart::is_enabled());
    }

    /// Starts the zone editor as a separate process for the current monitor.
    fn open_editor(&mut self) {
        let mut args = vec!["editor".to_owned()];
        if let Some((monitor, layout)) = self.wm.editor_target() {
            args.extend([
                "--monitor".to_owned(),
                monitor,
                "--layout".to_owned(),
                layout,
            ]);
        }
        self.start_window("Zone editor", &args);
    }

    fn open_shortcuts(&mut self) {
        self.start_window("Shortcuts window", &["shortcuts".to_owned()]);
    }

    fn open_settings(&mut self) {
        self.start_window("Settings window", &["settings".to_owned()]);
    }

    /// Starts `tessera.exe` with the same configuration and `args`, e.g.
    /// the zone editor.
    fn start_window(&self, what: &str, args: &[String]) {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(e) => {
                tracing::error!("Program path unknown: {e}");
                return;
            }
        };
        let mut command = std::process::Command::new(exe);
        command.arg("--config").arg(&self.config_path).args(args);
        if let Err(e) = command.spawn() {
            tracing::error!("{what} could not be started: {e}");
        }
    }

    /// Gives the keyboard hook the shortcuts that count now: those of the
    /// key mode, otherwise those of `[keybindings]`; none while they are
    /// suspended.
    fn apply_bindings(&mut self) {
        let config = &self.wm.config;
        let mode = self
            .key_mode
            .as_deref()
            .and_then(|name| config.key_modes.get(name));
        let bindings: &[_] = if self.shortcuts_suspended {
            &[]
        } else {
            mode.unwrap_or(&config.bindings)
        };
        for error in self.hotkeys.set_bindings(bindings, mode.is_some()) {
            tracing::warn!("Shortcut {error}");
        }
    }

    /// [`Request::SuspendShortcuts`]: no shortcut counts for `seconds`
    /// (at most [`MAX_SHORTCUT_SUSPENSION_SECS`]), or from now on again
    /// with 0. A new request replaces the time limit of the previous one.
    fn suspend_shortcuts(&mut self, seconds: u32) {
        let seconds = seconds.min(MAX_SHORTCUT_SUSPENSION_SECS);
        let suspend = seconds > 0;
        if suspend {
            self.timers.set(SUSPEND_TIMER, seconds * 1000);
        } else {
            self.timers.kill(SUSPEND_TIMER);
        }
        if suspend != self.shortcuts_suspended {
            self.shortcuts_suspended = suspend;
            tracing::info!(suspend, "Shortcuts suspended for recording");
            self.apply_bindings();
        }
    }

    /// [`Request::ShowOwnWindow`]: raises one of Tessera's own windows
    /// and, with `monitor`, places it over that monitor's work area. Only
    /// Tessera's windows (by their app ID), so that the request cannot be
    /// used to shove arbitrary windows around.
    fn show_own_window(&mut self, id: &str, monitor: Option<&str>) -> Result<(), String> {
        if !app_id::ALL.contains(&id) {
            return Err(format!("`{id}` is not a window of Tessera"));
        }
        let Some(window) = window::enumerate().into_iter().find(|w| w.class() == id) else {
            return Err(format!("no window `{id}` (yet)"));
        };
        if let Some(monitor) = monitor {
            let work_area = self
                .wm
                .snapshot()
                .monitors
                .into_iter()
                .find(|m| m.id == monitor)
                .map(|m| m.work_area)
                .ok_or_else(|| format!("monitor `{monitor}` does not exist"))?;
            position::set_rect(window, frame_around(work_area));
            tracing::debug!(hwnd = window.id(), monitor, "Own window placed");
        }
        position::focus(window);
        Ok(())
    }

    /// `key-mode <name>`: from now on only the keys of that mode count,
    /// until Escape, a click on its label or `key-mode default`.
    fn set_key_mode(&mut self, name: &str) -> Result<(), String> {
        let mode = if name == DEFAULT_KEY_MODE {
            None
        } else if self.wm.config.key_modes.contains_key(name) {
            Some(name.to_owned())
        } else {
            return Err(format!("key mode `{name}` is not in [key_modes]"));
        };
        if mode == self.key_mode {
            return Ok(());
        }
        match &mode {
            Some(name) => tracing::info!(mode = %name, "Key mode"),
            None => tracing::info!("Key mode left"),
        }
        self.key_mode = mode;
        self.apply_bindings();
        self.wm.set_key_mode(self.key_mode.as_deref());
        Ok(())
    }
}

/// The rectangle to give a window so that its content fills `area`
/// exactly: river draws its border outside the content, and Tessera's
/// rectangles include it (see `tessera_linux::river::model::BORDER`).
#[cfg(target_os = "linux")]
fn frame_around(area: Rect) -> Rect {
    use platform::river::model::BORDER;
    Rect::new(
        area.x - BORDER,
        area.y - BORDER,
        area.width + 2 * BORDER,
        area.height + 2 * BORDER,
    )
}

/// Windows has no visible frame outside a window's rectangle.
#[cfg(not(target_os = "linux"))]
fn frame_around(area: Rect) -> Rect {
    area
}

fn report_error(path: &Path, error: &anyhow::Error, consequence: &str) {
    tracing::error!("Configuration {} faulty: {error:#}", path.display());
    shell::message_box(
        TITLE,
        &format!("Error in {}:\n\n{error:#}\n\n{consequence}", path.display()),
        MessageKind::Warning,
    );
}

fn open(path: &Path) {
    if let Err(e) = shell::open_path(path) {
        tracing::error!("Could not open {}: {e:#}", path.display());
    }
}
