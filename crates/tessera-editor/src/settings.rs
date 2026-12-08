//! The settings window: the general options of `config.toml` (everything
//! but shortcuts, rules, scratchpads and layouts), saved as they are
//! changed.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Color32};
use tessera_core::config::{AutoApply, Color, Config, Displays, DragModifier, Memory, TaskBar};
use tessera_core::layout::{DEFAULT_LAYOUTS, Layouts};
use tessera_core::privacy::HideMode;

use crate::config_store;

/// Title of the window, also used to find it when it is opened again.
pub const TITLE: &str = "Tessera – settings";
/// How often `config.toml` is checked for changes made elsewhere.
const FILE_CHECK: Duration = Duration::from_secs(1);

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
    status: Option<Status>,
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
            status: None,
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
                toml::from_str::<Config>(&text)
                    .map_err(|e| format!("config.toml cannot be read: {e}"))
            });
        if let Ok(config) = &self.saved {
            self.edited = config.clone();
            self.time_format.clone_from(&config.taskbar.time_format);
            self.date_format.clone_from(&config.taskbar.date_format);
            self.clock_command.clone_from(&config.taskbar.clock_command);
        }
        self.layouts = Layouts::parse(&self.layouts_text())
            .map(|layouts| layouts.iter().map(|l| l.name.clone()).collect())
            .unwrap_or_default();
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

    fn form(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.edited;
        section(ui, "General", |ui| {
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
                        .width(220.0)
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
                "Arrange Miracast screens",
                "Tile windows and show the task bar also on a screen that is cast via \
                 Miracast (Win+K, extended). Off: Tessera leaves it alone, windows there \
                 stay where you put them.",
                |ui| {
                    ui.checkbox(&mut c.general.miracast_screens, "");
                },
            );
        });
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
        section(ui, "Appearance", |ui| {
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
            row(
                ui,
                "Tab bar above stacks",
                "Height of the tab bar above stacks, in pixels. Without the task bar only.",
                |ui| {
                    pixels(ui, &mut c.appearance.stack_bar_height, 16..=64);
                },
            );
            row(
                ui,
                "Close buttons on tabs",
                "A close button on each tab above a stack (middle-click closes too).",
                |ui| {
                    ui.checkbox(&mut c.appearance.stack_close_button, "");
                },
            );
        });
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
            let on = c.taskbar.enabled;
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
                "Time",
                "Windows format picture, e.g. HH:mm or h:mm tt. Empty hides the time.",
                |ui| {
                    if format_field(ui, &mut self.time_format) {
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
                    if format_field(ui, &mut self.date_format) {
                        c.taskbar.date_format = self.date_format.trim().to_owned();
                    }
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
            row_if(
                ui,
                on,
                "Window preview",
                "A live picture of the window while the pointer rests on its entry.",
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
                "Click on the clock opens",
                "A program, file or link, or a Store app as shell:AppsFolder\\<AppID> \
                 (PowerShell: Get-StartApps lists them). Empty: nothing.",
                |ui| {
                    if format_field(ui, &mut self.clock_command) {
                        c.taskbar.clock_command = self.clock_command.trim().to_owned();
                    }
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
                        .width(220.0)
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
        section(ui, "Monitors", |ui| {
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
                        .width(220.0)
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
                        .width(220.0)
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
        section(ui, "Screen sharing", |ui| {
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
                        .width(220.0)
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
        egui::CentralPanel::default().show(ui, |ui| {
            if let Err(e) = &self.saved {
                ui.colored_label(error(ui), e);
                ui.label("Repair config.toml first (tray menu, Open configuration).");
                return;
            }
            egui::ScrollArea::vertical()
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

fn section(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(8.0);
    ui.heading(title);
    egui::Grid::new(title)
        .num_columns(2)
        .min_col_width(200.0)
        .spacing([16.0, 8.0])
        .show(ui, add);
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

/// A text field for a format picture; `true` once an edit is complete.
fn format_field(ui: &mut egui::Ui, text: &mut String) -> bool {
    let response = ui.add(egui::TextEdit::singleline(text).desired_width(220.0));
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

fn modifier_label(modifier: DragModifier) -> &'static str {
    match modifier {
        DragModifier::Shift => "Shift is held",
        DragModifier::Ctrl => "Ctrl is held",
        DragModifier::Alt => "Alt is held",
        DragModifier::Always => "always",
    }
}

// Colors that work with the light and the dark theme (the window follows
// the Windows setting).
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
}
