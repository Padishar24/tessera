//! The settings window: the general options of `config.toml` (everything
//! but shortcuts, rules, scratchpads and layouts), saved as they are
//! changed.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use std::collections::HashMap;

use eframe::egui::{self, Color32};
use tessera_core::config::{
    AutoApply, BarPosition, Color, Config, Displays, DragModifier, Memory, MonitorConfig, TaskBar,
    Unplugged, WorkspaceMode,
};
use tessera_core::geometry::Rect;
use tessera_core::ipc::{Request, Response};
use tessera_core::layout::{DEFAULT_LAYOUTS, Layouts};
use tessera_core::monitor_id::{model_of, serial_of};
use tessera_core::privacy::HideMode;
use tessera_core::tree::ZoneMode;

use crate::{config_store, widgets};

/// Title of the window, also used to find it when it is opened again.
pub const TITLE: &str = "Tessera – settings";
/// How often `config.toml` is checked for changes made elsewhere.
const FILE_CHECK: Duration = Duration::from_secs(1);
/// Width of the label column and of the controls, so that they line up.
const LABEL_WIDTH: f32 = 190.0;
const CONTROL_WIDTH: f32 = 200.0;
/// The groups are no wider than this, also in a wide window.
const GROUP_WIDTH: f32 = 560.0;

/// The pages of the window, chosen at the top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Page {
    General,
    Appearance,
    TaskBar,
    Monitors,
    Sharing,
}

impl Page {
    const ALL: [Page; 5] = [
        Page::General,
        Page::Appearance,
        Page::TaskBar,
        Page::Monitors,
        Page::Sharing,
    ];

    fn title(self) -> &'static str {
        match self {
            Page::General => "General",
            Page::Appearance => "Appearance",
            Page::TaskBar => "Task bar",
            Page::Monitors => "Monitors",
            Page::Sharing => "Screen sharing",
        }
    }
}

struct Status {
    text: String,
    error: bool,
}

pub struct SettingsApp {
    config_path: PathBuf,
    layouts_path: PathBuf,
    modified: Option<SystemTime>,
    checked: Instant,
    /// The settings as the file has them; `Err` if it cannot be read.
    saved: Result<Config, String>,
    /// The settings as shown, with changes not written yet.
    edited: Config,
    /// Text fields, taken over on Enter or when they lose the focus.
    time_format: String,
    date_format: String,
    clock_command: String,
    layouts: Vec<String>,
    /// Number of zones of each layout.
    zone_counts: HashMap<String, usize>,
    /// The monitors Tessera arranges, asked for when the window opens.
    connected: Vec<Connected>,
    status: Option<Status>,
    page: Page,
}

/// A connected monitor, for its row of defaults.
struct Connected {
    name: String,
    model: Option<String>,
    serial: Option<String>,
    internal: bool,
}

impl Connected {
    /// The criteria of a new `[[monitors]]` entry for this monitor: its
    /// serial number if it has one, otherwise the laptop panel or the model.
    fn entry(&self) -> MonitorConfig {
        match (&self.serial, self.internal) {
            (Some(serial), _) => MonitorConfig {
                model: self.model.clone(),
                serial: Some(serial.clone()),
                ..MonitorConfig::default()
            },
            (None, true) => MonitorConfig {
                internal: Some(true),
                ..MonitorConfig::default()
            },
            (None, false) => MonitorConfig {
                model: self.model.clone(),
                ..MonitorConfig::default()
            },
        }
    }
}

/// The monitors Tessera arranges now; none if it does not run.
fn connected_monitors() -> Vec<Connected> {
    match tessera_win::pipe::call(&Request::QueryState, Duration::from_secs(2)) {
        Ok(Response::State(state)) => state
            .monitors
            .into_iter()
            .map(|m| Connected {
                name: if m.internal {
                    "Laptop panel".into()
                } else {
                    m.name
                },
                model: model_of(&m.id).map(str::to_owned),
                serial: serial_of(&m.id).map(str::to_owned),
                internal: m.internal,
            })
            .collect(),
        _ => Vec::new(),
    }
}

impl SettingsApp {
    pub fn new(config_path: PathBuf, layouts_path: PathBuf) -> Self {
        let mut app = Self {
            config_path,
            layouts_path,
            modified: None,
            checked: Instant::now(),
            saved: Ok(Config::default()),
            edited: Config::default(),
            time_format: String::new(),
            date_format: String::new(),
            clock_command: String::new(),
            layouts: Vec::new(),
            zone_counts: HashMap::new(),
            connected: connected_monitors(),
            status: None,
            page: Page::General,
        };
        app.reload();
        app
    }

    fn layouts_text(&self) -> String {
        std::fs::read_to_string(&self.layouts_path).unwrap_or_else(|_| DEFAULT_LAYOUTS.to_owned())
    }

    fn reload(&mut self) {
        self.modified = file_modified(&self.config_path);
        self.saved = std::fs::read_to_string(&self.config_path)
            .map_err(|e| format!("{}: {e}", self.config_path.display()))
            .and_then(|text| {
                Config::from_toml(&text)
                    .map(|(config, _)| config)
                    .map_err(|e| format!("config.toml cannot be read: {e}"))
            });
        if let Ok(config) = &self.saved {
            self.edited = config.clone();
            self.time_format.clone_from(&config.taskbar.time_format);
            self.date_format.clone_from(&config.taskbar.date_format);
            self.clock_command.clone_from(&config.taskbar.clock_command);
        }
        let layouts = Layouts::parse(&self.layouts_text()).ok();
        let all = || layouts.iter().flat_map(Layouts::iter);
        self.layouts = all().map(|l| l.name.clone()).collect();
        self.zone_counts = all()
            .map(|l| {
                (
                    l.name.clone(),
                    l.zones(Rect::new(0, 0, 1920, 1080), 0).len(),
                )
            })
            .collect();
    }

    /// Reloads `config.toml` if it was changed elsewhere and nothing is
    /// waiting to be saved here.
    fn check_file(&mut self) {
        if self.checked.elapsed() < FILE_CHECK {
            return;
        }
        self.checked = Instant::now();
        let pending = self.saved.as_ref().is_ok_and(|saved| *saved != self.edited);
        if !pending && file_modified(&self.config_path) != self.modified {
            self.reload();
        }
    }

    /// Writes what changed into the file as it is on disk now, so that
    /// changes made elsewhere stay.
    fn save(&mut self) {
        let Ok(saved) = &self.saved else {
            return;
        };
        let keys = config_store::changed_options(saved, &self.edited).join(", ");
        tracing::info!(keys, "Saving settings");
        let result = std::fs::read_to_string(&self.config_path)
            .map_err(anyhow::Error::from)
            .and_then(|text| {
                config_store::set_options(&text, &self.layouts_text(), saved, &self.edited)
            })
            .and_then(|text| Ok(std::fs::write(&self.config_path, text)?));
        match result {
            Ok(()) => {
                let edited = self.edited.clone();
                self.reload();
                // What the file says now; edits that came in between stay.
                self.status = Some(Status {
                    text: "Saved to config.toml. Tessera uses it right away.".into(),
                    error: false,
                });
                if self.saved.as_ref().is_ok_and(|saved| *saved != edited) {
                    self.status = Some(Status {
                        text: "Saved; config.toml was also changed elsewhere.".into(),
                        error: false,
                    });
                }
            }
            Err(e) => {
                tracing::warn!("Settings not saved: {e:#}");
                // Back to what the file has, with the reason.
                self.reload();
                self.status = Some(Status {
                    text: format!("Not saved: {e:#}"),
                    error: true,
                });
            }
        }
    }

    /// Takes over what is typed in the text fields, also without Enter: a
    /// field that is no longer drawn (another page) cannot report that it
    /// lost the focus.
    fn take_text_fields(&mut self) {
        let taskbar = &mut self.edited.taskbar;
        taskbar.time_format = self.time_format.trim().to_owned();
        taskbar.date_format = self.date_format.trim().to_owned();
        taskbar.clock_command = self.clock_command.trim().to_owned();
    }

    /// The row of pages at the top.
    fn page_tabs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for page in Page::ALL {
                if widgets::tab(ui, self.page == page, page.title()) && self.page != page {
                    self.take_text_fields();
                    self.page = page;
                }
            }
        });
    }

    fn form(&mut self, ui: &mut egui::Ui) {
        // Sliders with their value box as wide as the other controls.
        ui.spacing_mut().slider_width = CONTROL_WIDTH - 64.0;
        match self.page {
            Page::General => self.general_page(ui),
            Page::Appearance => self.appearance_page(ui),
            Page::TaskBar => self.taskbar_page(ui),
            Page::Monitors => self.monitors_page(ui),
            Page::Sharing => self.sharing_page(ui),
        }
    }

    fn general_page(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.edited;
        section(ui, "Windows", |ui| {
            row(
                ui,
                "Tile new windows",
                "Tile new windows automatically.",
                |ui| {
                    ui.checkbox(&mut c.general.auto_tile, "");
                },
            );
            row(
                ui,
                "Default layout",
                "Layout for monitors and desktops that have none of their own yet. \
                 Layouts are made in the zone editor.",
                |ui| {
                    egui::ComboBox::from_id_salt("default_layout")
                        .selected_text(&c.general.default_layout)
                        .width(CONTROL_WIDTH)
                        .show_ui(ui, |ui| {
                            for name in &self.layouts {
                                ui.selectable_value(
                                    &mut c.general.default_layout,
                                    name.clone(),
                                    name,
                                );
                            }
                        });
                },
            );
            const SMALLEST_TILE: &str = "A window that would make a tile narrower or lower than                  this (or smaller than its program allows) joins a stack instead, which                  spreads out again when there is room. 0: no limit.";
            row(ui, "Smallest tile width", SMALLEST_TILE, |ui| {
                pixels(ui, &mut c.general.min_tile_width, 0..=1600);
            });
            row(ui, "Smallest tile height", SMALLEST_TILE, |ui| {
                pixels(ui, &mut c.general.min_tile_height, 0..=1200);
            });
            row(
                ui,
                "Float fixed-size windows",
                "Windows that cannot be resized, e.g. dialogs, float automatically.",
                |ui| {
                    ui.checkbox(&mut c.general.float_fixed_size, "");
                },
            );
            row(
                ui,
                "Restore windows on exit",
                "On exit, tiled windows get their original size and position back.",
                |ui| {
                    ui.checkbox(&mut c.general.restore_on_exit, "");
                },
            );
            row(
                ui,
                "Pointer follows the focus",
                "When a shortcut moves the focus to a window on another monitor, the mouse \
                 pointer goes to the middle of that window, so that the next click or turn \
                 of the wheel lands there. Clicks leave the pointer alone.",
                |ui| {
                    ui.checkbox(&mut c.general.cursor_follows_focus, "");
                },
            );
            row(
                ui,
                "New windows at the pointer",
                "A new window goes into the zone under the mouse pointer. Off: into the \
                 zone that has the focus. A rule or scene that places it still wins.",
                |ui| {
                    ui.checkbox(&mut c.general.new_windows_at_pointer, "");
                },
            );
            row(
                ui,
                "Win+E opens a tab",
                "Win+E opens a new tab in the File Explorer window that is open (restoring \
                 it if minimized) instead of a new window. A shortcut of your own for \
                 Win+E takes precedence.",
                |ui| {
                    ui.checkbox(&mut c.general.explorer_tabs, "");
                },
            );
            row(
                ui,
                "Workspaces",
                "Numbered workspaces like in i3: each monitor shows one, the others are \
                 hidden with their windows minimized. Win+Alt+N shows workspace N \
                 where it is (move-to-zone N goes to Win+Ctrl+Shift+N), Win+Ctrl+N \
                 pulls it to the monitor you are on, Win+Alt+Shift+N moves the window \
                 there, Win+Ctrl+Alt+arrow moves the workspace to another monitor; \
                 shortcuts of your own for these keys take precedence. The task bar shows \
                 a button per workspace and the desktop as a label.",
                |ui| {
                    ui.checkbox(&mut c.general.workspaces, "");
                },
            );
            row(
                ui,
                "Workspace is",
                "Monitor: a workspace is a monitor's layout with its zones and windows, \
                 and every monitor shows one. Zone: a workspace is a group of windows in \
                 one zone, and every zone shows one; the keys then show, pull and move \
                 groups between zones (Win+Ctrl+Alt+arrow: to the neighbouring zone).",
                |ui| {
                    ui.add_enabled_ui(c.general.workspaces, |ui| {
                        egui::ComboBox::from_id_salt("workspace_mode")
                            .selected_text(workspace_mode_label(c.general.workspace_mode))
                            .width(CONTROL_WIDTH)
                            .show_ui(ui, |ui| {
                                for mode in [WorkspaceMode::Monitor, WorkspaceMode::Zone] {
                                    ui.selectable_value(
                                        &mut c.general.workspace_mode,
                                        mode,
                                        workspace_mode_label(mode),
                                    );
                                }
                            });
                    });
                },
            );
            row(
                ui,
                "Monitor unplugged",
                "What a monitor that goes away showed. Workspaces: they move to the \
                 remaining monitor as they are, hidden, and the one you worked in is shown \
                 there; they go back when the monitor returns. Windows: its windows join \
                 the workspace shown on the remaining monitor.",
                |ui| {
                    ui.add_enabled_ui(c.general.workspaces, |ui| {
                        egui::ComboBox::from_id_salt("unplugged")
                            .selected_text(unplugged_label(c.general.unplugged))
                            .width(CONTROL_WIDTH)
                            .show_ui(ui, |ui| {
                                for choice in [Unplugged::Workspaces, Unplugged::Windows] {
                                    ui.selectable_value(
                                        &mut c.general.unplugged,
                                        choice,
                                        unplugged_label(choice),
                                    );
                                }
                            });
                    });
                },
            );
        });
        section(ui, "Dragging", |ui| {
            row(
                ui,
                "Show zones while",
                "Key held while dragging a window to show the zones it can go into.",
                |ui| {
                    egui::ComboBox::from_id_salt("drag_modifier")
                        .selected_text(modifier_label(c.drag.modifier))
                        .width(CONTROL_WIDTH)
                        .show_ui(ui, |ui| {
                            for modifier in [
                                DragModifier::Shift,
                                DragModifier::Ctrl,
                                DragModifier::Alt,
                                DragModifier::Always,
                            ] {
                                ui.selectable_value(
                                    &mut c.drag.modifier,
                                    modifier,
                                    modifier_label(modifier),
                                );
                            }
                        });
                },
            );
        });
        ui.add_space(12.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new(
                    "Shortcuts: Keyboard shortcuts window. Layouts: zone editor.\n\
                     Rules and scratchpads: config.toml.",
                )
                .weak(),
            )
            .wrap(),
        );
    }

    fn appearance_page(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.edited;
        section(ui, "Gaps", |ui| {
            row(
                ui,
                "Between windows",
                "Gap between windows, in pixels.",
                |ui| {
                    pixels(ui, &mut c.gaps.inner, 0..=64);
                },
            );
            row(
                ui,
                "At the screen edges",
                "Gap between the zones and the edges of the screen, in pixels.",
                |ui| {
                    pixels(ui, &mut c.gaps.outer, 0..=64);
                },
            );
        });
        section(ui, "Focus and zones", |ui| {
            row(
                ui,
                "Active window border",
                "Colors the border of the focused window (Windows 11).",
                |ui| {
                    ui.checkbox(&mut c.appearance.active_border, "");
                    ui.add_enabled_ui(c.appearance.active_border, |ui| {
                        color(ui, &mut c.appearance.active_border_color);
                    });
                },
            );
            row(
                ui,
                "Zones",
                "Color of the zones shown while dragging a window.",
                |ui| {
                    color(ui, &mut c.appearance.zone_color);
                },
            );
            row(
                ui,
                "Zone under the pointer",
                "Color of the zone a dragged window would go into.",
                |ui| {
                    color(ui, &mut c.appearance.zone_highlight_color);
                },
            );
            row(ui, "Zone opacity", "How opaque the zones are.", |ui| {
                ui.add(
                    egui::Slider::new(&mut c.appearance.zone_opacity, 0.0..=1.0)
                        .step_by(0.05)
                        .fixed_decimals(2)
                        .clamping(egui::SliderClamping::Edits),
                );
            });
        });
        // With the task bar, stacks have no tab bar of their own.
        let tabs = !c.taskbar.enabled;
        section(ui, "Stacks", |ui| {
            row_if(
                ui,
                tabs,
                "Tab bar above stacks",
                "Height of the tab bar above stacks, in pixels. Without the task bar only.",
                |ui| {
                    pixels(ui, &mut c.appearance.stack_bar_height, 16..=64);
                },
            );
            row_if(
                ui,
                tabs,
                "Close buttons on tabs",
                "A close button on each tab above a stack (middle-click closes too). \
                 Without the task bar only.",
                |ui| {
                    ui.checkbox(&mut c.appearance.stack_close_button, "");
                },
            );
        });
    }

    fn taskbar_page(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.edited;
        let on = c.taskbar.enabled;
        section(ui, "Task bar", |ui| {
            row(
                ui,
                "Show the task bar",
                "A bar at the top of every monitor with the desktops, the windows above \
                 their zones, date and time.",
                |ui| {
                    ui.checkbox(&mut c.taskbar.enabled, "");
                },
            );
            row_if(
                ui,
                on,
                "Height",
                "Height of the task bar, in pixels.",
                |ui| {
                    pixels(ui, &mut c.taskbar.height, TaskBar::HEIGHTS);
                },
            );
            row_if(
                ui,
                on,
                "Window preview",
                "A live picture of the window while the pointer rests on its entry or drags it.",
                |ui| {
                    ui.checkbox(&mut c.taskbar.preview, "");
                },
            );
            row_if(
                ui,
                on,
                "Close buttons",
                "A close button at the right end of each window's entry.",
                |ui| {
                    ui.checkbox(&mut c.taskbar.close_buttons, "");
                },
            );
            row_if(
                ui,
                on,
                "Zone mode buttons",
                "A button at the end of each zone's part of the bar that shows how the \
                 zone arranges its windows (auto, stack, columns, rows, master, centered, \
                 dwindle); a click offers the others.",
                |ui| {
                    ui.checkbox(&mut c.taskbar.zone_mode_buttons, "");
                },
            );
            row_if(
                ui,
                on,
                "Attention marks",
                "Marks windows that ask for attention (their button in the Windows \
                 taskbar flashes) until they get the focus.",
                |ui| {
                    ui.checkbox(&mut c.taskbar.attention, "");
                    ui.add_enabled_ui(c.taskbar.attention, |ui| {
                        color(ui, &mut c.taskbar.attention_color);
                    });
                },
            );
        });
        section(ui, "Clock", |ui| {
            row_if(
                ui,
                on,
                "Time",
                "Windows format picture, e.g. HH:mm or h:mm tt. Empty hides the time.",
                |ui| {
                    if text_field(ui, &mut self.time_format) {
                        c.taskbar.time_format = self.time_format.trim().to_owned();
                    }
                },
            );
            row_if(
                ui,
                on,
                "Date",
                "Windows format picture, e.g. ddd d MMM or dddd d MMMM yyyy. Empty \
                 hides the date.",
                |ui| {
                    if text_field(ui, &mut self.date_format) {
                        c.taskbar.date_format = self.date_format.trim().to_owned();
                    }
                },
            );
            row_if(
                ui,
                on,
                "Click on the clock opens",
                "A program, file or link, or a Store app as shell:AppsFolder\\<AppID> \
                 (PowerShell: Get-StartApps lists them). Empty: nothing.",
                |ui| {
                    if text_field(ui, &mut self.clock_command) {
                        c.taskbar.clock_command = self.clock_command.trim().to_owned();
                    }
                },
            );
        });
        section(ui, "Indicators", |ui| {
            let placed = " Right: next to the clock. Left: at the left edge, before the \
                          desktop buttons.";
            row_if(
                ui,
                on,
                "Battery",
                &format!(
                    "The charge of the battery, only if the computer has one. A click \
                     opens the power settings.{placed}"
                ),
                |ui| position(ui, &mut c.taskbar.battery),
            );
            row_if(
                ui,
                on,
                "CPU",
                &format!("The processor load. A click opens the Task Manager.{placed}"),
                |ui| position(ui, &mut c.taskbar.cpu),
            );
            row_if(
                ui,
                on,
                "Memory",
                &format!("The memory in use. A click opens the Task Manager.{placed}"),
                |ui| position(ui, &mut c.taskbar.memory),
            );
            row_if(
                ui,
                on,
                "Volume",
                &format!(
                    "The volume of the playback device. A click mutes it, the mouse wheel \
                     changes it, a right-click opens the sound settings.{placed}"
                ),
                |ui| position(ui, &mut c.taskbar.volume),
            );
            row_if(
                ui,
                on,
                "Network",
                &format!(
                    "How the computer is connected (LAN, Wi-Fi, ...), marked without \
                     internet. A click opens the network settings.{placed}"
                ),
                |ui| position(ui, &mut c.taskbar.network),
            );
            row_if(
                ui,
                on,
                "Media",
                &format!(
                    "What a media player plays. A click plays or pauses, a middle-click \
                     skips to the next one, a right-click offers more. Modules that show \
                     a command's output are set in config.toml ([[taskbar.modules]]).\
                     {placed}"
                ),
                |ui| position(ui, &mut c.taskbar.media),
            );
            row_if(
                ui,
                on,
                "Power button",
                "A button that opens a menu to lock, sign out, sleep, restart or shut \
                 down the computer. Right: in the corner after the clock. Left: at the \
                 left edge.",
                |ui| position(ui, &mut c.taskbar.power_button),
            );
            let percentages = [
                c.taskbar.battery,
                c.taskbar.cpu,
                c.taskbar.memory,
                c.taskbar.volume,
            ]
            .iter()
            .any(|at| *at != BarPosition::Off);
            let readings = percentages
                || [c.taskbar.network, c.taskbar.media]
                    .iter()
                    .any(|at| *at != BarPosition::Off)
                || !c.taskbar.modules.is_empty();
            row_if(
                ui,
                on && percentages,
                "Percentages",
                "The readings as numbers. Off: as a picture only, the battery's fill \
                 and a gauge for processor, memory and volume.",
                |ui| {
                    ui.checkbox(&mut c.taskbar.percentages, "");
                },
            );
            let extras = readings || c.taskbar.power_button != BarPosition::Off;
            row_if(
                ui,
                on && extras,
                "Primary monitor only",
                "The indicators and the power button only on the task bar of the \
                 primary monitor (the main display in the Windows display settings). \
                 Off: on every monitor.",
                |ui| {
                    ui.checkbox(&mut c.taskbar.indicators_primary_only, "");
                },
            );
        });
    }

    fn monitors_page(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.edited;
        section(ui, "Arrangement", |ui| {
            row(
                ui,
                "Remember the arrangement",
                "For every combination of monitors: which window is in which zone, \
                 the layouts and zone modes. While Tessera runs, windows always go back \
                 to a monitor that comes back. Also after a restart: when monitors are \
                 connected, windows go where they were the last time exactly these \
                 monitors were connected, and a window you open again goes where it was \
                 when you closed it.",
                |ui| {
                    egui::ComboBox::from_id_salt("restore_memory")
                        .selected_text(memory_label(c.restore.memory))
                        .width(CONTROL_WIDTH)
                        .show_ui(ui, |ui| {
                            for memory in [Memory::Session, Memory::Disk] {
                                ui.selectable_value(
                                    &mut c.restore.memory,
                                    memory,
                                    memory_label(memory),
                                );
                            }
                        });
                },
            );
            row(
                ui,
                "Automatic scenes",
                "When a scene marked auto in scenes.toml is applied by itself. \
                 Only for new combinations goes best with remembering the \
                 arrangement also after a restart.",
                |ui| {
                    egui::ComboBox::from_id_salt("scenes_auto_apply")
                        .selected_text(auto_apply_label(c.scenes.auto_apply))
                        .width(CONTROL_WIDTH)
                        .show_ui(ui, |ui| {
                            for when in
                                [AutoApply::OnConnect, AutoApply::NewSetup, AutoApply::Never]
                            {
                                ui.selectable_value(
                                    &mut c.scenes.auto_apply,
                                    when,
                                    auto_apply_label(when),
                                );
                            }
                        });
                },
            );
            row(
                ui,
                "Arrange Miracast screens",
                "Tile windows and show the task bar also on a screen that is cast via \
                 Miracast (Win+K, extended). Off: Tessera leaves it alone, windows there \
                 stay where you put them.",
                |ui| {
                    ui.checkbox(&mut c.general.miracast_screens, "");
                },
            );
        });
        section(ui, "Detection", |ui| {
            row(
                ui,
                "Wait after a change",
                "Docking, closing the lid and waking up make Windows report several \
                 changes of the displays in a row. The monitors are read once it has \
                 been quiet this long.",
                |ui| {
                    ui.add(
                        egui::Slider::new(&mut c.displays.settle_ms, Displays::SETTLE_MS)
                            .suffix(" ms")
                            .clamping(egui::SliderClamping::Edits),
                    );
                },
            );
            row(
                ui,
                "Keep identifying for",
                "A monitor that Windows does not identify yet is read again every \
                 second for this long.",
                |ui| {
                    ui.add(
                        egui::Slider::new(
                            &mut c.displays.identify_seconds,
                            Displays::IDENTIFY_SECONDS,
                        )
                        .suffix(" s")
                        .clamping(egui::SliderClamping::Edits),
                    );
                },
            );
        });
        group(ui, "Start layout per monitor", |ui| {
            let choices = LayoutChoices {
                names: &self.layouts,
                zone_counts: &self.zone_counts,
                default: &c.general.default_layout.clone(),
            };
            const HELP: &str = "Layout and zone modes this monitor starts with where \
                 Tessera remembers nothing for it ([[monitors]] in config.toml).";
            let mut gone = drop_stale_modes(&mut c.monitors, &self.zone_counts, choices.default);
            let mut first = true;
            let mut separate = |ui: &mut egui::Ui| {
                if !std::mem::take(&mut first) {
                    ui.separator();
                }
            };
            for monitor in &self.connected {
                let fits = |e: &MonitorConfig| {
                    e.fits(
                        monitor.model.as_deref(),
                        monitor.serial.as_deref(),
                        monitor.internal,
                    )
                };
                let index = c.monitors.iter().position(fits);
                separate(ui);
                monitor_heading(ui, &monitor.name, HELP);
                gone.extend(monitor_defaults(
                    ui,
                    &monitor.name,
                    &mut c.monitors,
                    index,
                    &choices,
                    || monitor.entry(),
                ));
            }
            // Entries for monitors that are not connected now.
            let elsewhere: Vec<usize> = (0..c.monitors.len())
                .filter(|&i| {
                    !self.connected.iter().any(|m| {
                        c.monitors[i].fits(m.model.as_deref(), m.serial.as_deref(), m.internal)
                    })
                })
                .collect();
            for index in elsewhere {
                let label = format!("{} (not connected)", describe(&c.monitors[index]));
                separate(ui);
                monitor_heading(ui, &label, HELP);
                gone.extend(monitor_defaults(
                    ui,
                    &label,
                    &mut c.monitors,
                    Some(index),
                    &choices,
                    MonitorConfig::default,
                ));
            }
            if first {
                ui.weak("No monitors known: Tessera does not run.");
            }
            // Set back to the defaults: the entry is not needed. Entries the
            // window did not touch stay as written.
            gone.sort_unstable();
            gone.dedup();
            for index in gone.into_iter().rev() {
                c.monitors.remove(index);
            }
        });
    }

    fn sharing_page(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.edited;
        section(ui, "Private windows", |ui| {
            let windows = c.privacy.windows.len();
            row(
                ui,
                "Private windows",
                "Windows hidden while the screen is shared, listed under \
                 [[privacy.windows]] in config.toml.",
                |ui| {
                    if windows == 0 {
                        ui.colored_label(error(ui), "none configured");
                    } else {
                        ui.label(format!("{windows} configured"));
                    }
                },
            );
            row_if(
                ui,
                windows > 0,
                "Hide them automatically",
                "While Teams shares the screen (or a window under \
                 [[privacy.indicators]] is shown). Without this only the \
                 toggle-privacy shortcut hides them.",
                |ui| {
                    ui.checkbox(&mut c.privacy.auto, "");
                },
            );
            row_if(
                ui,
                windows > 0,
                "Hide them by",
                "A desktop of their own also removes their taskbar buttons; \
                 minimized windows keep them, with their titles.",
                |ui| {
                    egui::ComboBox::from_id_salt("privacy_hide")
                        .selected_text(hide_label(c.privacy.hide))
                        .width(CONTROL_WIDTH)
                        .show_ui(ui, |ui| {
                            for mode in [HideMode::Desktop, HideMode::Minimize] {
                                ui.selectable_value(&mut c.privacy.hide, mode, hide_label(mode));
                            }
                        });
                },
            );
            row_if(
                ui,
                windows > 0 && c.privacy.auto,
                "Also while casting",
                "Casting the screen via Miracast (Win+K) counts as sharing.",
                |ui| {
                    ui.checkbox(&mut c.privacy.miracast, "");
                },
            );
        });
    }
}

impl eframe::App for SettingsApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.check_file();
        ctx.request_repaint_after(FILE_CHECK);

        egui::Panel::bottom("status").show(ui, |ui| {
            ui.add_space(4.0);
            match &self.status {
                Some(status) => {
                    ui.colored_label(if status.error { error(ui) } else { ok(ui) }, &status.text);
                }
                None => {
                    ui.weak(
                        "Changes are saved to config.toml and work right away while Tessera runs.",
                    );
                }
            }
            ui.add_space(4.0);
        });
        if self.saved.is_ok() {
            egui::Panel::top("pages").show(ui, |ui| {
                ui.add_space(6.0);
                self.page_tabs(ui);
                ui.add_space(4.0);
            });
        }
        egui::CentralPanel::default().show(ui, |ui| {
            if let Err(e) = &self.saved {
                ui.colored_label(error(ui), e);
                ui.label("Repair config.toml first (tray menu, Open configuration).");
                return;
            }
            egui::ScrollArea::vertical()
                .id_salt(self.page)
                .auto_shrink([false, false])
                .show(ui, |ui| self.form(ui));
        });

        // Saved once a change is complete: not while a slider or a color
        // is still being dragged.
        let changed = self.saved.as_ref().is_ok_and(|saved| *saved != self.edited);
        if changed && !ctx.input(|i| i.pointer.any_down()) {
            self.save();
        }
    }
}

/// A group of settings under a heading, in a frame, as rows of label and
/// control (see [`row`]).
fn section(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    group(ui, title, |ui| {
        egui::Grid::new(title)
            .num_columns(2)
            .min_col_width(LABEL_WIDTH)
            .spacing([16.0, 10.0])
            .show(ui, add);
    });
}

/// A heading and a frame of the same width as every other group.
fn group(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    widgets::group(ui, title, GROUP_WIDTH, add);
}

/// The name of a monitor above its layout and zone modes.
fn monitor_heading(ui: &mut egui::Ui, name: &str, help: &str) {
    ui.label(egui::RichText::new(name).strong())
        .on_hover_text(help);
}

/// The layouts a monitor can start with.
struct LayoutChoices<'a> {
    names: &'a [String],
    zone_counts: &'a HashMap<String, usize>,
    /// `general.default_layout`, for monitors without a layout of their own.
    default: &'a str,
}

/// Layout and zone modes of the `[[monitors]]` entry `index` (none yet:
/// `new` makes one once something is chosen). Returns the entry when it
/// was just set back to the defaults: the caller drops it.
fn monitor_defaults(
    ui: &mut egui::Ui,
    id: &str,
    entries: &mut Vec<MonitorConfig>,
    index: Option<usize>,
    choices: &LayoutChoices<'_>,
    new: impl FnOnce() -> MonitorConfig,
) -> Option<usize> {
    let mut gone = None;
    let (old_layout, old_zones) = index
        .map(|i| (entries[i].layout.clone(), entries[i].zones.clone()))
        .unwrap_or_default();
    let default = format!("default ({})", choices.default);
    let mut layout = old_layout.clone();
    // The zone modes wrap below the layout in a narrow window.
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_id_salt(("monitor_layout", id))
            .selected_text(if layout.is_empty() { &default } else { &layout })
            .width(CONTROL_WIDTH)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut layout, String::new(), &default);
                for name in choices.names {
                    ui.selectable_value(&mut layout, name.clone(), name);
                }
            });
        let effective = if layout.is_empty() {
            choices.default
        } else {
            &layout
        };
        let count = choices.zone_counts.get(effective).copied().unwrap_or(0);
        // Another layout: its zones start out as auto.
        let mut zones = if layout == old_layout {
            old_zones.clone()
        } else {
            Vec::new()
        };
        let mut modes = if zones.len() == count {
            zones.clone()
        } else {
            vec![ZoneMode::Auto; count]
        };
        let shown = modes.clone();
        for (zone, mode) in modes.iter_mut().enumerate() {
            egui::ComboBox::from_id_salt(("monitor_zone", id, zone))
                .selected_text(mode_label(*mode))
                .width(80.0)
                .show_ui(ui, |ui| {
                    for choice in ZoneMode::ALL {
                        ui.selectable_value(mode, choice, mode_label(choice));
                    }
                });
        }
        if modes != shown {
            zones = modes;
        }
        // All auto is what a zone starts with anyway.
        if zones.iter().all(|&mode| mode == ZoneMode::Auto) {
            zones.clear();
        }
        if layout == old_layout && zones == old_zones {
            return;
        }
        let emptied = layout.is_empty() && zones.is_empty();
        match index {
            Some(i) => {
                entries[i].layout = layout;
                entries[i].zones = zones;
                gone = emptied.then_some(i);
            }
            None if emptied => {}
            None => entries.push(MonitorConfig {
                layout,
                zones,
                ..new()
            }),
        }
    });
    gone
}

/// Zone modes that no longer fit the layout they are for, after the
/// default layout changed, are dropped, so the settings can still be
/// saved. Returns the entries emptied by that.
fn drop_stale_modes(
    entries: &mut [MonitorConfig],
    zone_counts: &HashMap<String, usize>,
    default: &str,
) -> Vec<usize> {
    let mut emptied = Vec::new();
    for (index, entry) in entries.iter_mut().enumerate() {
        let layout = if entry.layout.is_empty() {
            default
        } else {
            &entry.layout
        };
        // A layout whose zones are not known: leave it to the check on save.
        let Some(&count) = zone_counts.get(layout) else {
            continue;
        };
        if entry.zones.is_empty() || entry.zones.len() == count {
            continue;
        }
        entry.zones.clear();
        if entry.layout.is_empty() {
            emptied.push(index);
        }
    }
    emptied
}

/// Which monitor a `[[monitors]]` entry is for, in words.
fn describe(entry: &MonitorConfig) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(model) = &entry.model {
        parts.push(model.clone());
    }
    if let Some(serial) = &entry.serial {
        parts.push(format!("serial {serial}"));
    }
    match entry.internal {
        Some(true) => parts.push("laptop panel".into()),
        Some(false) => parts.push("external".into()),
        None => {}
    }
    parts.join(", ")
}

fn mode_label(mode: ZoneMode) -> &'static str {
    mode.name()
}

fn row(ui: &mut egui::Ui, label: &str, help: &str, add: impl FnOnce(&mut egui::Ui)) {
    row_if(ui, true, label, help, add);
}

/// A row that is greyed out unless `enabled`, e.g. the task bar's while it
/// is off.
fn row_if(
    ui: &mut egui::Ui,
    enabled: bool,
    label: &str,
    help: &str,
    add: impl FnOnce(&mut egui::Ui),
) {
    ui.add_enabled(enabled, egui::Label::new(label))
        .on_hover_text(help);
    ui.horizontal(|ui| {
        ui.add_enabled_ui(enabled, add);
    })
    .response
    .on_hover_text(help);
    ui.end_row();
}

fn pixels(ui: &mut egui::Ui, value: &mut u32, range: std::ops::RangeInclusive<u32>) {
    ui.add(
        egui::Slider::new(value, range)
            .suffix(" px")
            .clamping(egui::SliderClamping::Edits),
    );
}

fn color(ui: &mut egui::Ui, value: &mut Color) {
    let mut rgb = [value.r, value.g, value.b];
    if ui.color_edit_button_srgb(&mut rgb).changed() {
        *value = Color::rgb(rgb[0], rgb[1], rgb[2]);
    }
    ui.weak(value.to_string());
}

/// A text field, as wide as the other controls; `true` once an edit is
/// complete.
fn text_field(ui: &mut egui::Ui, text: &mut String) -> bool {
    // The field's margins come on top of the desired width.
    let margin = ui.spacing().button_padding.x * 2.0;
    let response = ui.add(egui::TextEdit::singleline(text).desired_width(CONTROL_WIDTH - margin));
    response.lost_focus() || (response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
}

fn hide_label(mode: HideMode) -> &'static str {
    match mode {
        HideMode::Desktop => "moving them to a desktop",
        HideMode::Minimize => "minimizing them",
    }
}

fn memory_label(memory: Memory) -> &'static str {
    match memory {
        Memory::Session => "while Tessera runs",
        Memory::Disk => "also after a restart",
    }
}

fn auto_apply_label(when: AutoApply) -> &'static str {
    match when {
        AutoApply::OnConnect => "whenever its monitors connect",
        AutoApply::NewSetup => "only for new combinations",
        AutoApply::Never => "never",
    }
}

/// Choice of where an item of the task bar sits: left, right or nowhere,
/// as three buttons side by side that line up from row to row.
fn position(ui: &mut egui::Ui, value: &mut BarPosition) {
    const GAP: f32 = 2.0;
    ui.spacing_mut().item_spacing.x = GAP;
    let width = (CONTROL_WIDTH - 2.0 * GAP) / 3.0;
    for (at, label) in [
        (BarPosition::Left, "Left"),
        (BarPosition::Right, "Right"),
        (BarPosition::Off, "Off"),
    ] {
        let button = egui::Button::selectable(*value == at, label).min_size(egui::vec2(width, 0.0));
        if ui.add(button).clicked() {
            *value = at;
        }
    }
}

fn workspace_mode_label(mode: WorkspaceMode) -> &'static str {
    match mode {
        WorkspaceMode::Monitor => "A monitor's layout",
        WorkspaceMode::Zone => "A group in a zone",
    }
}

fn unplugged_label(choice: Unplugged) -> &'static str {
    match choice {
        Unplugged::Workspaces => "Move its workspaces",
        Unplugged::Windows => "Move its windows",
    }
}

fn modifier_label(modifier: DragModifier) -> &'static str {
    match modifier {
        DragModifier::Shift => "Shift is held",
        DragModifier::Ctrl => "Ctrl is held",
        DragModifier::Alt => "Alt is held",
        DragModifier::Always => "always",
    }
}

// Colors from the theme (the window is always dark, see `dark` in lib.rs).
fn error(ui: &egui::Ui) -> Color32 {
    ui.visuals().error_fg_color
}

fn ok(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(140, 220, 140)
    } else {
        Color32::from_rgb(30, 120, 40)
    }
}

fn file_modified(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_drag_modifier_has_a_label() {
        for modifier in [
            DragModifier::Shift,
            DragModifier::Ctrl,
            DragModifier::Alt,
            DragModifier::Always,
        ] {
            assert!(!modifier_label(modifier).is_empty());
        }
    }

    #[test]
    fn modes_that_no_longer_fit_the_default_layout_are_dropped() {
        let counts = HashMap::from([("single".to_owned(), 1), ("halves".to_owned(), 2)]);
        let stack = |layout: &str, zones: usize| MonitorConfig {
            model: Some("X".into()),
            layout: layout.into(),
            zones: vec![ZoneMode::Stack; zones],
            ..MonitorConfig::default()
        };
        // The default layout went from "single" to "halves".
        let mut entries = vec![
            stack("", 1),       // was for "single": emptied
            stack("single", 1), // own layout: fits
            stack("halves", 1), // own layout, wrong count: keeps its layout
            stack("", 2),       // fits the new default
            stack("gone", 3),   // unknown layout: left to the check
            MonitorConfig {
                model: Some("Y".into()),
                ..MonitorConfig::default()
            }, // written by hand without anything: untouched
        ];
        let emptied = drop_stale_modes(&mut entries, &counts, "halves");
        assert_eq!(emptied, vec![0]);
        let zones: Vec<usize> = entries.iter().map(|e| e.zones.len()).collect();
        assert_eq!(zones, vec![0, 1, 0, 2, 3, 0]);
        assert_eq!(entries[2].layout, "halves");
    }
}
