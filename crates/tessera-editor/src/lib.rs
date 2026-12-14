//! Tessera's graphical zone editor, shortcuts window and settings window.
//! They run as a separate process (`tessera editor`, `tessera shortcuts`,
//! `tessera settings`) so that their event loop does not get in the way of
//! the daemon's.
//!
//! On Linux (Wayland) they cannot do everything they do on Windows by
//! themselves: they learn the monitors from the daemon instead of from the
//! system, the daemon places and raises them (see `own_window`), and the
//! shortcuts window records shortcuts from its own key events (see
//! `keymap`).

// The platform layer: `tessera-win` on Windows, `tessera-linux` on Linux. Both
// have the same module API, so the code uses either one as `platform`.
#[cfg(target_os = "linux")]
extern crate tessera_linux as platform;
#[cfg(windows)]
extern crate tessera_win as platform;

mod app;
pub mod config_store;
#[cfg(target_os = "linux")]
mod keymap;
#[cfg(target_os = "linux")]
mod own_window;
mod settings;
mod shortcuts;
pub mod store;
mod widgets;

use std::path::PathBuf;
use std::time::Duration;

use eframe::egui;
use tessera_core::config::LoadedConfig;
use tessera_core::geometry::Rect;
use tessera_core::ipc::{Request, Response, StateSnapshot, app_id};
use tessera_core::layout::DEFAULT_LAYOUTS;

pub struct Options {
    pub config: LoadedConfig,
    pub layouts_path: PathBuf,
    /// Monitor ID; if omitted, the monitor under the mouse pointer.
    pub monitor: Option<String>,
    /// Layout to open first.
    pub layout: Option<String>,
}

pub fn run(options: Options) -> anyhow::Result<()> {
    let Some(_instance) = platform::instance::SingleInstance::acquire("Tessera.Editor")? else {
        tracing::info!("zone editor is already open");
        return Ok(());
    };

    // Which layouts the monitors are currently using – only known if the
    // daemon is running. On Linux also the monitors themselves.
    let state = match platform::pipe::call(&Request::QueryState, Duration::from_secs(2)) {
        Ok(Response::State(state)) => Some(state),
        _ => None,
    };
    let (monitors, current) = screens(options.monitor.as_deref(), state.as_ref());
    let monitor = monitors
        .get(current)
        .ok_or_else(|| anyhow::anyhow!("no monitor found"))?;
    let gaps = options.config.config.gaps;
    let targets: Vec<app::Target> = monitors
        .iter()
        .map(|m| {
            let (area, gap) = gaps.usable_area(m.work_area, m.dpi);
            app::Target {
                monitor_id: m.id.clone(),
                monitor_name: m.name.clone(),
                work_area: m.work_area,
                area,
                gap,
            }
        })
        .collect();
    let appearance = &options.config.config.appearance;
    let style = app::Style {
        zone: appearance.zone_color,
        highlight: appearance.zone_highlight_color,
        opacity: appearance.zone_opacity,
    };
    let text = std::fs::read_to_string(&options.layouts_path)
        .unwrap_or_else(|_| DEFAULT_LAYOUTS.to_owned());
    tracing::info!(monitor = monitor.id, "zone editor opened");

    // Rough initial position in logical points; the app sets the exact
    // position in physical pixels in the first frame.
    let scale = monitor.dpi as f32 / 96.0;
    let work = monitor.work_area;
    let viewport = egui::ViewportBuilder::default()
        .with_title("Tessera – zone editor")
        .with_app_id(app_id::EDITOR)
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_position(egui::pos2(work.x as f32 / scale, work.y as f32 / scale))
        .with_inner_size(egui::vec2(
            work.width as f32 / scale,
            work.height as f32 / scale,
        ));
    let native = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let usage = state.map_or_else(Vec::new, |state| {
        state
            .monitors
            .into_iter()
            .map(|m| app::MonitorUse {
                monitor_id: m.id,
                monitor_name: m.name,
                layout: m.layout,
            })
            .collect()
    });
    let setup = app::Setup {
        layouts_path: options.layouts_path,
        text,
        targets,
        current,
        style,
        usage,
        initial: options.layout,
    };
    eframe::run_native(
        "Tessera zone editor",
        native,
        Box::new(move |cc| Ok(Box::new(app::EditorApp::new(cc, setup)))),
    )
    .map_err(|e| anyhow::anyhow!("editor window: {e}"))
}

/// Opens the shortcuts window for `config_path`; if it is open already,
/// brings it to the front.
pub fn run_shortcuts(config_path: PathBuf, layouts_path: PathBuf) -> anyhow::Result<()> {
    let Some(_instance) = platform::instance::SingleInstance::acquire("Tessera.Shortcuts")? else {
        bring_to_front(app_id::SHORTCUTS, shortcuts::TITLE);
        return Ok(());
    };
    tracing::info!("shortcuts window opened");
    let viewport = egui::ViewportBuilder::default()
        .with_title(shortcuts::TITLE)
        .with_app_id(app_id::SHORTCUTS)
        .with_inner_size(egui::vec2(820.0, 720.0))
        .with_min_inner_size(egui::vec2(560.0, 360.0));
    let native = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Tessera shortcuts",
        native,
        Box::new(move |cc| {
            dark(cc);
            Ok(Box::new(shortcuts::ShortcutsApp::new(
                config_path,
                layouts_path,
            )))
        }),
    )
    .map_err(|e| anyhow::anyhow!("shortcuts window: {e}"))
}

/// Opens the settings window for `config_path`; if it is open already,
/// brings it to the front.
pub fn run_settings(config_path: PathBuf, layouts_path: PathBuf) -> anyhow::Result<()> {
    let Some(_instance) = platform::instance::SingleInstance::acquire("Tessera.Settings")? else {
        bring_to_front(app_id::SETTINGS, settings::TITLE);
        return Ok(());
    };
    tracing::info!("settings window opened");
    let viewport = egui::ViewportBuilder::default()
        .with_title(settings::TITLE)
        .with_app_id(app_id::SETTINGS)
        .with_inner_size(egui::vec2(600.0, 720.0))
        .with_min_inner_size(egui::vec2(480.0, 360.0));
    let native = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Tessera settings",
        native,
        Box::new(move |cc| {
            dark(cc);
            Ok(Box::new(settings::SettingsApp::new(
                config_path,
                layouts_path,
            )))
        }),
    )
    .map_err(|e| anyhow::anyhow!("settings window: {e}"))
}

/// The settings and shortcuts windows are dark like the zone editor,
/// whatever app mode Windows is set to; the title bar too.
fn dark(cc: &eframe::CreationContext<'_>) {
    cc.egui_ctx.set_theme(egui::Theme::Dark);
    cc.egui_ctx
        .send_viewport_cmd(egui::ViewportCommand::SetTheme(egui::SystemTheme::Dark));
}

/// A monitor as the zone editor needs it (physical pixels on Windows,
/// river's logical pixels on Linux).
#[derive(Debug, Clone, PartialEq)]
struct Screen {
    id: String,
    name: String,
    work_area: Rect,
    dpi: u32,
}

/// The monitors and the index of the one to edit first: `requested`, else
/// the one under the mouse pointer, else the first.
#[cfg(windows)]
fn screens(requested: Option<&str>, _state: Option<&StateSnapshot>) -> (Vec<Screen>, usize) {
    let monitors = platform::monitor::enumerate();
    let (x, y) = platform::position::cursor_pos();
    let current = requested
        .and_then(|id| monitors.iter().position(|m| m.id == id))
        .or_else(|| monitors.iter().position(|m| m.rect.contains_point(x, y)))
        .unwrap_or(0);
    let screens = monitors
        .into_iter()
        .map(|m| Screen {
            id: m.id,
            name: m.name,
            work_area: m.work_area,
            dpi: m.dpi,
        })
        .collect();
    (screens, current)
}

/// The monitors and the index of the one to edit first. Only the daemon
/// knows the monitors under Wayland (it reads them from river; this
/// process has no such connection), so they come from its `state`. Without
/// a daemon the editor still opens, on a stand-in monitor of 1920×1080
/// wherever the compositor puts it, so that layouts can be edited.
#[cfg(target_os = "linux")]
fn screens(requested: Option<&str>, state: Option<&StateSnapshot>) -> (Vec<Screen>, usize) {
    match state.filter(|s| !s.monitors.is_empty()) {
        Some(state) => screens_from_state(state, requested),
        None => {
            tracing::warn!("Tessera is not running: the editor does not know the monitors");
            let fallback = Screen {
                id: "default".into(),
                name: "Monitor".into(),
                work_area: Rect::new(0, 0, 1920, 1080),
                dpi: 96,
            };
            (vec![fallback], 0)
        }
    }
}

/// The daemon's monitors and the index of the one to edit first:
/// `requested`, else the one with the focused window (a Wayland client
/// does not know where the pointer is), else the primary one.
#[cfg(any(target_os = "linux", test))]
fn screens_from_state(state: &StateSnapshot, requested: Option<&str>) -> (Vec<Screen>, usize) {
    let screens: Vec<Screen> = state
        .monitors
        .iter()
        .map(|m| Screen {
            id: m.id.clone(),
            name: m.name.clone(),
            work_area: m.work_area,
            dpi: m.dpi,
        })
        .collect();
    let focused = state
        .foreground
        .and_then(|f| state.windows.iter().find(|w| w.hwnd == f))
        .and_then(|w| w.monitor.as_deref());
    let index_of = |id: &str| screens.iter().position(|s| s.id == id);
    let current = requested
        .and_then(index_of)
        .or_else(|| focused.and_then(index_of))
        .or_else(|| state.monitors.iter().position(|m| m.primary))
        .unwrap_or(0);
    (screens, current)
}

/// For a second start of the shortcuts or settings window: brings the open
/// one to the front instead. On Windows found by its title; on Linux the
/// daemon raises it by its app ID (a Wayland client cannot see other
/// windows). Without the daemon nothing happens there.
#[cfg(windows)]
fn bring_to_front(_app_id: &str, title: &str) {
    if let Some(window) = platform::window::enumerate()
        .into_iter()
        .find(|w| w.title() == title)
    {
        platform::position::focus(window);
    }
}

#[cfg(target_os = "linux")]
fn bring_to_front(app_id: &str, _title: &str) {
    if !own_window::raise(app_id) {
        tracing::info!("`{app_id}` is already open");
    }
}

#[cfg(test)]
mod tests {
    use tessera_core::ipc::{MonitorState, ShowState, WindowState};

    use super::*;

    fn monitor(id: &str, x: i32, primary: bool) -> MonitorState {
        MonitorState {
            id: id.into(),
            name: format!("Monitor {id}"),
            device: id.into(),
            rect: Rect::new(x, 0, 1920, 1080),
            work_area: Rect::new(x, 30, 1920, 1050),
            dpi: 96,
            primary,
            internal: false,
            paused: false,
            layout: "columns".into(),
            zones: Vec::new(),
            zone_modes: Vec::new(),
        }
    }

    fn window(hwnd: u64, monitor: &str) -> WindowState {
        WindowState {
            hwnd,
            exe: "foot".into(),
            class: "foot".into(),
            title: String::new(),
            rect: Rect::new(0, 0, 100, 100),
            show: ShowState::Normal,
            resizable: true,
            tiled: true,
            zone: Some(1),
            monitor: Some(monitor.into()),
            desktop: None,
            on_other_desktop: false,
            rule_float: false,
            rule_zone: None,
            rule_workspace: None,
            scratchpad: None,
        }
    }

    #[test]
    fn monitors_come_from_the_daemon_state() {
        let mut state = StateSnapshot {
            monitors: vec![monitor("A", 0, false), monitor("B", 1920, true)],
            windows: vec![window(7, "A")],
            ..Default::default()
        };
        let (screens, current) = screens_from_state(&state, None);
        assert_eq!(screens.len(), 2);
        assert_eq!(screens[1].id, "B");
        assert_eq!(screens[1].work_area, Rect::new(1920, 30, 1920, 1050));
        // No focus: the primary monitor.
        assert_eq!(current, 1);
        // The monitor of the focused window.
        state.foreground = Some(7);
        assert_eq!(screens_from_state(&state, None).1, 0);
        // The requested one, if it exists.
        assert_eq!(screens_from_state(&state, Some("B")).1, 1);
        assert_eq!(screens_from_state(&state, Some("gone")).1, 0);
    }
}
