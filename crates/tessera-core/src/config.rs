//! Schema and validation of `config.toml`.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::action::{Action, Cycle, DEFAULT_KEY_MODE, Direction, Level, MediaKey, Shot};
use crate::geometry::{Rect, scale_px};
use crate::keys::KeyCombo;
use crate::layout::{DEFAULT_LAYOUTS, Layouts};
use crate::privacy::{Privacy, PrivacyConfig};
use crate::rules::{RuleConfig, Rules};
use crate::scratchpad::{ScratchpadConfig, Scratchpads};
use crate::tree::ZoneMode;

/// The bundled default configuration; copied to
/// `%APPDATA%\Tessera\config.toml` on first start.
pub const DEFAULT_CONFIG: &str = include_str!("../../../config/config.toml");

/// Raw form of `config.toml`, as deserialized.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub general: General,
    pub gaps: Gaps,
    pub appearance: Appearance,
    pub taskbar: TaskBar,
    pub drag: Drag,
    pub displays: Displays,
    pub restore: Restore,
    pub scenes: SceneSettings,
    /// Layout and zone modes per monitor (`[[monitors]]`).
    pub monitors: Vec<MonitorConfig>,
    /// Windows hidden while the screen is shared.
    pub privacy: PrivacyConfig,
    /// Key combination → action, e.g. `"win+alt+h" = "focus left"`.
    pub keybindings: BTreeMap<String, String>,
    /// Key modes, by name: key → action, keys without a modifier allowed,
    /// e.g. `[key_modes.resize]` with `"h" = "resize shrink"`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub key_modes: BTreeMap<String, BTreeMap<String, String>>,
    pub rules: Vec<RuleConfig>,
    pub scratchpads: Vec<ScratchpadConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    /// Tile new windows automatically.
    pub auto_tile: bool,
    /// Layout for monitors without a saved assignment.
    pub default_layout: String,
    /// Windows without a resizable frame float automatically.
    pub float_fixed_size: bool,
    /// On exit, restore tiled windows to their original size.
    pub restore_on_exit: bool,
    /// Win+E opens a new tab in an existing File Explorer window instead of a
    /// new window (unless `win+e` is bound to something else).
    pub explorer_tabs: bool,
    /// Numbered workspaces; on, they take the keys of
    /// [`workspace_keys`] that are not bound to something else.
    pub workspaces: bool,
    /// What a workspace is: a whole monitor's layout, or a group of windows
    /// in one zone.
    pub workspace_mode: WorkspaceMode,
    /// Arrange windows and show the task bar also on screens that are cast
    /// via Miracast (extended). Off: Tessera leaves them alone.
    pub miracast_screens: bool,
    /// Smallest tile in logical pixels: a window that would make a tile
    /// narrower or lower than that joins a stack instead. 0: no limit.
    pub min_tile_width: u32,
    pub min_tile_height: u32,
    /// After a shortcut moved the focus to a window on another monitor, the
    /// mouse pointer goes to the middle of that window.
    pub cursor_follows_focus: bool,
    /// The keys every desktop has (Alt+Tab, Alt+F4, Super+L, Print, the
    /// volume, media and brightness keys, see [`desktop_keys`]) where they
    /// are not bound to something else. Only where nothing else provides
    /// them, see [`DESKTOP_KEYS_APPLY`].
    pub desktop_keys: bool,
}

impl Default for General {
    fn default() -> Self {
        Self {
            auto_tile: true,
            default_layout: "single".into(),
            float_fixed_size: true,
            restore_on_exit: true,
            explorer_tabs: false,
            workspaces: false,
            workspace_mode: WorkspaceMode::Monitor,
            miracast_screens: false,
            min_tile_width: 400,
            min_tile_height: 300,
            cursor_follows_focus: false,
            desktop_keys: true,
        }
    }
}

/// What a workspace is (`general.workspace_mode`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceMode {
    /// A monitor's layout with its zones and windows; every monitor shows
    /// one.
    #[default]
    Monitor,
    /// A group of windows in one zone; every zone shows one.
    Zone,
}

/// Gaps in logical pixels (scaled per monitor by the DPI factor).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gaps {
    /// Between windows within a zone.
    pub inner: u32,
    /// Between zone and edge of the work area.
    pub outer: u32,
}

impl Default for Gaps {
    fn default() -> Self {
        Self { inner: 8, outer: 8 }
    }
}

impl Gaps {
    /// Usable area of a work area (minus outer gap) and the
    /// inner gap, both scaled for `dpi`.
    pub fn usable_area(&self, work_area: Rect, dpi: u32) -> (Rect, i32) {
        let outer = scale_px(self.outer, dpi);
        (
            Rect::new(
                work_area.x + outer,
                work_area.y + outer,
                work_area.width - 2 * outer,
                work_area.height - 2 * outer,
            ),
            scale_px(self.inner, dpi),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    /// Color the border of the active window (Windows 11).
    pub active_border: bool,
    pub active_border_color: Color,
    pub zone_color: Color,
    pub zone_highlight_color: Color,
    /// Opacity of the zone overlay, 0.0 – 1.0.
    pub zone_opacity: f32,
    /// Height of the tab bar above stacks in logical pixels.
    pub stack_bar_height: u32,
    /// Close button on each tab of a stack's tab bar.
    pub stack_close_button: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            active_border: true,
            active_border_color: Color::rgb(0x62, 0xa0, 0xea),
            zone_color: Color::rgb(0x30, 0x30, 0x38),
            zone_highlight_color: Color::rgb(0x35, 0x84, 0xe4),
            zone_opacity: 0.45,
            stack_bar_height: 28,
            stack_close_button: true,
        }
    }
}

/// Bar at the top of every monitor: desktops, the windows on the monitor
/// above their zones, date and time. Takes the place of the tab bars above
/// stacks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskBar {
    pub enabled: bool,
    /// Height in logical pixels.
    pub height: u32,
    /// Windows format picture for the time, e.g. `HH:mm`; empty hides it.
    pub time_format: String,
    /// Windows format picture for the date, e.g. `ddd d MMM`; empty hides it.
    pub date_format: String,
    /// Marks windows that ask for attention (their taskbar button flashes).
    pub attention: bool,
    pub attention_color: Color,
    /// A live picture of the window appears while the pointer rests on its
    /// entry.
    pub preview: bool,
    /// A close button at the right end of each window's entry.
    pub close_buttons: bool,
    /// Opened by a click on the date and time: a program, file or link, or
    /// a Store app as `shell:AppsFolder\<AppID>`. Empty: nothing.
    pub clock_command: String,
    /// Charge of the battery, if the computer has one.
    pub battery: BarPosition,
    /// Processor load.
    pub cpu: BarPosition,
    /// Memory in use.
    pub memory: BarPosition,
    /// Volume of the default playback device: a click mutes it, the mouse
    /// wheel changes it.
    pub volume: BarPosition,
    /// How the computer is connected (wired, Wi-Fi, ...) and whether it
    /// reaches the internet.
    pub network: BarPosition,
    /// What a media player plays: a click plays or pauses.
    pub media: BarPosition,
    /// The width of the media module, in logical pixels; a longer title is
    /// cut off.
    pub media_width: u32,
    /// Modules that show the output of a command (`[[taskbar.modules]]`).
    pub modules: Vec<TaskBarModule>,
    /// A button that opens a menu to lock, sign out, sleep, restart or shut
    /// down.
    pub power_button: BarPosition,
    /// The indicators show their readings in percent; otherwise as a
    /// picture only (the battery's fill, a gauge for processor and memory).
    pub percentages: bool,
    /// The indicators and the power button only on the task bar of the
    /// primary monitor; the other task bars leave them out.
    pub indicators_primary_only: bool,
    /// A button at the end of each zone's part of the bar that shows how
    /// the zone arranges its windows (auto, stack, columns, rows, master, centered, dwindle); a click
    /// offers the others.
    pub zone_mode_buttons: bool,
}

/// A module of the task bar that shows the output of a command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskBarModule {
    /// The command line, run as the Run dialog would; its first line of
    /// output is shown. No output: the module is left out.
    pub command: String,
    /// Seconds between runs (at least [`TaskBarModule::MIN_INTERVAL`]);
    /// with `watch`, the wait before the command is started again after it
    /// ended.
    pub interval: u32,
    /// The command keeps running and prints a line for every update; an
    /// empty line leaves the module out until the next one.
    pub watch: bool,
    pub position: BarPosition,
    /// Command line run by a click on the module; empty: nothing.
    pub click: String,
    /// The widest it gets, in logical pixels.
    pub width: u32,
}

impl TaskBarModule {
    /// Shortest interval between runs, in seconds.
    pub const MIN_INTERVAL: u32 = 2;
    /// Longest a run may take, in seconds; it is stopped then.
    pub const MAX_RUN: u32 = 30;
}

impl Default for TaskBarModule {
    fn default() -> Self {
        Self {
            command: String::new(),
            interval: 60,
            watch: false,
            position: BarPosition::Right,
            click: String::new(),
            width: 200,
        }
    }
}

/// Where an indicator or the power button of the task bar sits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BarPosition {
    /// At the left edge, before the desktop buttons.
    Left,
    /// Next to the clock at the right edge (the power button: in the
    /// corner after it).
    #[default]
    Right,
    /// Not shown.
    Off,
}

impl TaskBar {
    /// Allowed range of [`TaskBar::height`].
    pub const HEIGHTS: std::ops::RangeInclusive<u32> = 16..=96;
}

impl Default for TaskBar {
    fn default() -> Self {
        Self {
            enabled: false,
            height: 30,
            time_format: "HH:mm".into(),
            date_format: "ddd d MMM".into(),
            attention: true,
            attention_color: Color::rgb(0xe6, 0x61, 0x00),
            preview: true,
            close_buttons: true,
            clock_command: String::new(),
            battery: BarPosition::Right,
            cpu: BarPosition::Right,
            memory: BarPosition::Right,
            volume: BarPosition::Off,
            network: BarPosition::Off,
            media: BarPosition::Off,
            media_width: 240,
            modules: Vec::new(),
            power_button: BarPosition::Right,
            percentages: true,
            indicators_primary_only: false,
            zone_mode_buttons: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DragModifier {
    Shift,
    Ctrl,
    Alt,
    /// Show zones on every drag.
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Drag {
    /// Key held while dragging to show zones.
    pub modifier: DragModifier,
}

impl Default for Drag {
    fn default() -> Self {
        Self {
            modifier: DragModifier::Shift,
        }
    }
}

/// When the monitors are read after the displays changed (docking, closing
/// the lid, waking up); see [`crate::display`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Displays {
    /// Quiet time in milliseconds after Windows last reported a change
    /// before the monitors are read.
    pub settle_ms: u32,
    /// How long in seconds monitors that are not identified yet are read
    /// again, before the GDI names that stand in for them stay.
    pub identify_seconds: u32,
}

impl Displays {
    pub const SETTLE_MS: std::ops::RangeInclusive<u32> = 0..=10_000;
    pub const IDENTIFY_SECONDS: std::ops::RangeInclusive<u32> = 0..=120;
}

impl Default for Displays {
    fn default() -> Self {
        Self {
            settle_ms: 500,
            identify_seconds: 15,
        }
    }
}

/// What Tessera remembers of the arrangement (see [`crate::placement`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Restore {
    pub memory: Memory,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Memory {
    /// Windows return to a monitor that comes back while Tessera runs.
    Session,
    /// Also after a restart: when monitors are connected, their windows go
    /// where they were the last time exactly these monitors were connected,
    /// and a window that is opened again goes where it was closed.
    #[default]
    Disk,
}

/// When scenes marked `auto` are applied by themselves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SceneSettings {
    pub auto_apply: AutoApply,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AutoApply {
    /// Whenever exactly the scene's monitors are connected.
    OnConnect,
    /// Only to monitors that Tessera has not arranged together before.
    #[default]
    NewSetup,
    Never,
}

/// Defaults for a monitor (`[[monitors]]`): layout and zone modes it starts
/// with where nothing is remembered for it. The first entry whose criteria
/// all fit applies.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorConfig {
    /// Model code as in the monitor's identifier, e.g. `DELD12C`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Serial number as in the monitor's identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    /// `true`: the laptop's own panel; `false`: any other monitor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub internal: Option<bool>,
    /// Layout from `layouts.toml`; empty: `general.default_layout`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub layout: String,
    /// Mode of each zone of the layout, e.g. `["auto", "stack"]`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub zones: Vec<ZoneMode>,
}

impl MonitorConfig {
    /// Does the entry fit a monitor with this model, serial number and
    /// kind? Criteria that are not given fit any monitor.
    pub fn fits(&self, model: Option<&str>, serial: Option<&str>, internal: bool) -> bool {
        crate::rules::monitor_fits(
            self.model.as_deref(),
            self.serial.as_deref(),
            self.internal,
            (model, serial, internal),
        )
    }
}

/// Color in the format `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

impl FromStr for Color {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let hex = s
            .strip_prefix('#')
            .filter(|h| h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()))
            .ok_or_else(|| format!("invalid color `{s}`, expected `#rrggbb`"))?;
        let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap();
        Ok(Color::rgb(channel(0), channel(2), channel(4)))
    }
}

impl TryFrom<String> for Color {
    type Error = String;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<Color> for String {
    fn from(c: Color) -> Self {
        c.to_string()
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("syntax error: {0}")]
    Syntax(#[from] toml::de::Error),
    #[error("invalid configuration:\n  - {}", .0.join("\n  - "))]
    Invalid(Vec<String>),
    #[error("layouts.toml: {0}")]
    Layouts(Box<ConfigError>),
}

/// Validated, ready-to-use configuration.
#[derive(Debug, Clone)]
pub struct LoadedConfig {
    pub config: Config,
    /// Sorted by key combination.
    pub bindings: Vec<(KeyCombo, Action)>,
    /// The key modes by lowercase name, each sorted by key combination;
    /// Escape leaves every one.
    pub key_modes: BTreeMap<String, Vec<(KeyCombo, Action)>>,
    pub rules: Rules,
    pub scratchpads: Scratchpads,
    pub privacy: Privacy,
    pub layouts: Layouts,
    /// What was left out because this version does not understand it (e.g.
    /// options of a newer version), for people to see; the rest is used.
    pub warnings: Vec<String>,
}

impl Config {
    /// The lists whose entries keep what this version understands of them:
    /// a private window or an indicator with an unknown option is still
    /// one, and leaving out the option rather makes it fit more windows,
    /// so that more are hidden rather than fewer.
    /// Scratchpads keep theirs too: they are known by their place in the
    /// list (`toggle-scratchpad N`).
    const KEEP_ENTRIES: &[&str] = &["privacy.windows", "privacy.indicators", "scratchpads"];

    /// Reads `config.toml` as far as this version understands it, e.g. one
    /// that a newer version wrote: what it does not know is left out (see
    /// [`crate::lenient`]), one warning each.
    pub fn from_toml(text: &str) -> Result<(Self, Vec<String>), toml::de::Error> {
        crate::lenient::from_str(
            text,
            crate::lenient::Policy {
                keep_on_unknown: Self::KEEP_ENTRIES,
                keep_on_bad_value: Self::KEEP_ENTRIES,
            },
        )
    }
}

impl LoadedConfig {
    /// `config.toml` with the built-in layouts.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        Self::parse_with_layouts(text, DEFAULT_LAYOUTS)
    }

    /// `config.toml` and `layouts.toml`.
    pub fn parse_with_layouts(text: &str, layouts: &str) -> Result<Self, ConfigError> {
        let (mut config, mut warnings) = Config::from_toml(text)?;
        let (layouts, layout_warnings, left_out) =
            Layouts::parse_with_warnings(layouts).map_err(|e| ConfigError::Layouts(Box::new(e)))?;
        warnings.extend(
            layout_warnings
                .into_iter()
                .map(|w| format!("layouts.toml: {w}")),
        );
        let unusable = config.privacy.leave_out_unusable(&warnings);
        warnings.extend(unusable);
        let mut loaded = Self::validate_with(config, layouts, &left_out)?;
        warnings.append(&mut loaded.warnings);
        loaded.warnings = warnings;
        Ok(loaded)
    }

    /// The built-in default configuration (guaranteed valid by a test).
    pub fn builtin() -> Self {
        Self::parse(DEFAULT_CONFIG).expect("built-in default configuration is valid")
    }

    pub fn validate(config: Config, layouts: Layouts) -> Result<Self, ConfigError> {
        Self::validate_with(config, layouts, &[])
    }

    /// `left_out`: layouts of `layouts.toml` that this version left out
    /// (see [`Layouts::parse_with_warnings`]); what uses them gets the
    /// default layout instead.
    fn validate_with(
        mut config: Config,
        layouts: Layouts,
        left_out: &[String],
    ) -> Result<Self, ConfigError> {
        let mut errors = Vec::new();
        // Shortcuts with a key or an action of a newer version are left
        // out; the rest of the file still counts.
        let mut warnings = Vec::new();

        let gone = |name: &str| layouts.get(name).is_none() && left_out.iter().any(|l| l == name);
        if gone(&config.general.default_layout)
            && let Some(first) = layouts.iter().next()
        {
            warnings.push(format!(
                "general.default_layout: layout `{}` was left out of layouts.toml; `{}` is used",
                config.general.default_layout, first.name
            ));
            config.general.default_layout.clone_from(&first.name);
        }
        for (index, monitor) in config.monitors.iter_mut().enumerate() {
            if !monitor.layout.is_empty() && gone(&monitor.layout) {
                warnings.push(format!(
                    "monitors[{}].layout: layout `{}` was left out of layouts.toml; the default \
                     layout is used",
                    index + 1,
                    monitor.layout
                ));
                monitor.layout.clear();
                monitor.zones.clear();
            }
        }

        if !(0.0..=1.0).contains(&config.appearance.zone_opacity) {
            errors.push("appearance.zone_opacity must be between 0.0 and 1.0".to_owned());
        }
        if !TaskBar::HEIGHTS.contains(&config.taskbar.height) {
            errors.push(format!(
                "taskbar.height must be between {} and {}",
                TaskBar::HEIGHTS.start(),
                TaskBar::HEIGHTS.end()
            ));
        }
        if !Displays::SETTLE_MS.contains(&config.displays.settle_ms) {
            errors.push(format!(
                "displays.settle_ms must be between {} and {}",
                Displays::SETTLE_MS.start(),
                Displays::SETTLE_MS.end()
            ));
        }
        if !Displays::IDENTIFY_SECONDS.contains(&config.displays.identify_seconds) {
            errors.push(format!(
                "displays.identify_seconds must be between {} and {}",
                Displays::IDENTIFY_SECONDS.start(),
                Displays::IDENTIFY_SECONDS.end()
            ));
        }
        if layouts.get(&config.general.default_layout).is_none() {
            errors.push(format!(
                "general.default_layout: layout `{}` does not exist in layouts.toml",
                config.general.default_layout
            ));
        }
        for (index, monitor) in config.monitors.iter().enumerate() {
            let entry = format!("monitors[{}]", index + 1);
            if monitor.model.is_none() && monitor.serial.is_none() && monitor.internal.is_none() {
                errors.push(format!(
                    "{entry}: needs `model`, `serial` or `internal` to say which monitor it is for"
                ));
            }
            let layout = if monitor.layout.is_empty() {
                &config.general.default_layout
            } else {
                &monitor.layout
            };
            match layouts.get(layout) {
                None if !monitor.layout.is_empty() => errors.push(format!(
                    "{entry}.layout: layout `{layout}` does not exist in layouts.toml"
                )),
                Some(found) if !monitor.zones.is_empty() => {
                    let count = found.zones(Rect::new(0, 0, 1920, 1080), 0).len();
                    if monitor.zones.len() != count {
                        errors.push(format!(
                            "{entry}.zones: layout `{layout}` has {count} zones, {} modes given",
                            monitor.zones.len()
                        ));
                    }
                }
                _ => {}
            }
        }

        let mut bindings: BTreeMap<KeyCombo, (String, Action)> = BTreeMap::new();
        for (combo_text, action_text) in &config.keybindings {
            let combo = match combo_text.parse::<KeyCombo>() {
                Ok(c) => c,
                Err(e) => {
                    warnings.push(format!("keybindings `{combo_text}` left out: {e}"));
                    continue;
                }
            };
            let action = match action_text.parse::<Action>() {
                Ok(a) => a,
                Err(e) => {
                    warnings.push(format!("keybindings `{combo_text}` left out: {e}"));
                    continue;
                }
            };
            if let Some((other, _)) = bindings.insert(combo, (combo_text.clone(), action)) {
                errors.push(format!(
                    "keybindings: `{other}` and `{combo_text}` are the same key combination"
                ));
            }
        }

        if config.general.explorer_tabs {
            let win_e = "win+e".parse::<KeyCombo>().expect("valid key combination");
            bindings
                .entry(win_e)
                .or_insert_with(|| ("win+e".to_owned(), Action::OpenExplorer));
        }

        let rules = Rules::compile(&config.rules).unwrap_or_else(|e| {
            errors.extend(e);
            Rules::default()
        });
        if !config.general.workspaces {
            for (i, rule) in config.rules.iter().enumerate() {
                if rule.workspace.is_some() {
                    warnings.push(format!(
                        "rule {}: `workspace` has no effect while general.workspaces is off",
                        i + 1
                    ));
                }
            }
        }
        let scratchpads = Scratchpads::compile(&config.scratchpads).unwrap_or_else(|e| {
            errors.extend(e);
            Scratchpads::default()
        });
        let privacy = Privacy::compile(&config.privacy).unwrap_or_else(|e| {
            errors.extend(e);
            Privacy::default()
        });
        for (i, pad) in config.scratchpads.iter().enumerate() {
            let Some(key) = &pad.key else {
                continue;
            };
            let Ok(number) = u8::try_from(i + 1) else {
                continue;
            };
            match key.parse::<KeyCombo>() {
                Ok(combo) => {
                    let action = Action::ToggleScratchpad(number);
                    if let Some((other, _)) = bindings.insert(combo, (key.clone(), action)) {
                        errors.push(format!(
                            "scratchpad {number}: key `{key}` is already bound as `{other}`"
                        ));
                    }
                }
                Err(e) => warnings.push(format!("scratchpad {number}: key `{key}` left out: {e}")),
            }
        }

        if config.general.workspaces {
            let keys = workspace_keys(|combo| bindings.get(&combo).map(|(_, a)| *a));
            for (combo, action) in keys {
                bindings.insert(combo, (combo.to_string(), action));
            }
        }

        if config.general.desktop_keys && DESKTOP_KEYS_APPLY {
            for (combo, action) in desktop_keys() {
                bindings
                    .entry(combo)
                    .or_insert_with(|| (combo.to_string(), action));
            }
        }

        let key_modes = key_modes(&config.key_modes, &mut errors, &mut warnings);
        // A shortcut to a key mode that does not exist would do nothing.
        bindings.retain(|_, (text, action)| match action {
            Action::KeyMode(name)
                if *name != DEFAULT_KEY_MODE && !key_modes.contains_key(*name) =>
            {
                warnings.push(format!(
                    "keybindings `{text}` left out: key mode `{name}` is not in [key_modes]"
                ));
                false
            }
            _ => true,
        });

        if !errors.is_empty() {
            return Err(ConfigError::Invalid(errors));
        }
        Ok(Self {
            bindings: bindings.into_iter().map(|(c, (_, a))| (c, a)).collect(),
            key_modes,
            rules,
            scratchpads,
            privacy,
            layouts,
            config,
            warnings,
        })
    }
}

/// The key modes of `[key_modes]`: names in lowercase, keys parsed (no
/// modifier needed), Escape bound to leave each. A key or action that does
/// not parse is left out with a warning, as in `[keybindings]`.
fn key_modes(
    modes: &BTreeMap<String, BTreeMap<String, String>>,
    errors: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> BTreeMap<String, Vec<(KeyCombo, Action)>> {
    let escape = KeyCombo::parse_in_mode("escape").expect("valid key");
    let leave = Action::KeyMode(DEFAULT_KEY_MODE);
    let mut result = BTreeMap::new();
    for (name, keys) in modes {
        let entry = format!("key_modes.{name}");
        let lower = name.to_ascii_lowercase();
        if lower == DEFAULT_KEY_MODE {
            errors.push(format!(
                "{entry}: `{DEFAULT_KEY_MODE}` is the name for leaving a key mode"
            ));
            continue;
        }
        if lower.is_empty()
            || !lower
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            errors.push(format!(
                "{entry}: a name of letters a-z, digits, - and _ is needed"
            ));
            continue;
        }
        let mut bindings: BTreeMap<KeyCombo, (String, Action)> = BTreeMap::new();
        for (combo_text, action_text) in keys {
            let parsed = KeyCombo::parse_in_mode(combo_text)
                .map_err(|e| e.to_string())
                .and_then(|combo| {
                    let action = action_text.parse::<Action>().map_err(|e| e.to_string())?;
                    Ok((combo, action))
                });
            let (combo, action) = match parsed {
                Ok(pair) => pair,
                Err(e) => {
                    warnings.push(format!("{entry} `{combo_text}` left out: {e}"));
                    continue;
                }
            };
            if combo == escape {
                warnings.push(format!(
                    "{entry} `{combo_text}` left out: Escape always leaves the key mode"
                ));
                continue;
            }
            if let Some((other, _)) = bindings.insert(combo, (combo_text.clone(), action)) {
                errors.push(format!(
                    "{entry}: `{other}` and `{combo_text}` are the same key combination"
                ));
            }
        }
        bindings.insert(escape, ("escape".into(), leave));
        let bindings: Vec<(KeyCombo, Action)> =
            bindings.into_iter().map(|(c, (_, a))| (c, a)).collect();
        if result.insert(lower, bindings).is_some() {
            errors.push(format!("{entry}: another key mode has the same name"));
        }
    }
    // A key mode may switch to another: that one has to exist.
    let names: Vec<String> = result.keys().cloned().collect();
    for (name, bindings) in &mut result {
        bindings.retain(|(combo, action)| match action {
            Action::KeyMode(to) if *to != DEFAULT_KEY_MODE && !names.iter().any(|n| n == *to) => {
                warnings.push(format!(
                    "key_modes.{name} `{combo}` left out: key mode `{to}` is not in [key_modes]"
                ));
                false
            }
            _ => true,
        });
    }
    result
}

/// The keys that workspaces take when they are on (`general.workspaces`),
/// given the action each key is bound to already: Win+Alt+N shows
/// workspace N unless it is bound to something other than `move-to-zone N`,
/// which then goes to a free Win+Ctrl+Shift+N; Win+Ctrl+N pulls workspace N
/// to the monitor in use, Win+Alt+Shift+N moves the window to workspace N
/// and Win+Ctrl+Alt+arrow the workspace to another monitor, where free. A
/// pair whose key is bound already replaces that binding.
pub fn workspace_keys(bound: impl Fn(KeyCombo) -> Option<Action>) -> Vec<(KeyCombo, Action)> {
    let combo = |text: String| text.parse::<KeyCombo>().expect("valid key combination");
    let mut keys = Vec::new();
    for n in 1..=9u8 {
        let show = combo(format!("win+alt+{n}"));
        match bound(show) {
            None => keys.push((show, Action::ShowWorkspace(n))),
            Some(Action::MoveToZone(zone)) if zone == n => {
                keys.push((show, Action::ShowWorkspace(n)));
                let zone_key = combo(format!("win+ctrl+shift+{n}"));
                if bound(zone_key).is_none() {
                    keys.push((zone_key, Action::MoveToZone(n)));
                }
            }
            Some(_) => {}
        }
        let pull = combo(format!("win+ctrl+{n}"));
        if bound(pull).is_none() {
            keys.push((pull, Action::PullWorkspace(n)));
        }
        let send = combo(format!("win+alt+shift+{n}"));
        if bound(send).is_none() {
            keys.push((send, Action::MoveToWorkspace(n)));
        }
    }
    for direction in [
        Direction::Left,
        Direction::Right,
        Direction::Up,
        Direction::Down,
    ] {
        let key = combo(format!("win+ctrl+alt+{direction}"));
        if bound(key).is_none() {
            keys.push((key, Action::MoveWorkspace(direction)));
        }
    }
    keys
}

/// Whether `general.desktop_keys` binds anything here: on Windows, Windows
/// itself handles these keys; under river nothing does.
pub const DESKTOP_KEYS_APPLY: bool = !cfg!(windows);

/// The keys every desktop has, with what they do (`general.desktop_keys`);
/// each only where it is not bound to something else.
pub fn desktop_keys() -> Vec<(KeyCombo, Action)> {
    [
        ("alt+tab", Action::SwitchWindow(Cycle::Next)),
        ("alt+shift+tab", Action::SwitchWindow(Cycle::Prev)),
        ("alt+f4", Action::Close),
        ("win+l", Action::Lock),
        ("ctrl+alt+delete", Action::PowerMenu),
        ("ctrl+shift+escape", Action::TaskManager),
        ("ctrl+escape", Action::Launch),
        ("win+e", Action::OpenExplorer),
        ("print", Action::Screenshot(Shot::Screen)),
        ("shift+print", Action::Screenshot(Shot::Region)),
        ("win+shift+s", Action::Screenshot(Shot::Region)),
        ("alt+print", Action::Screenshot(Shot::Window)),
        ("volumeup", Action::Volume(Level::Up)),
        ("volumedown", Action::Volume(Level::Down)),
        ("volumemute", Action::Mute),
        ("micmute", Action::MicMute),
        ("mediaplay", Action::Media(MediaKey::PlayPause)),
        ("medianext", Action::Media(MediaKey::Next)),
        ("mediaprev", Action::Media(MediaKey::Prev)),
        ("mediastop", Action::Media(MediaKey::Stop)),
        ("brightnessup", Action::Brightness(Level::Up)),
        ("brightnessdown", Action::Brightness(Level::Down)),
    ]
    .into_iter()
    .map(|(text, action)| (text.parse().expect("valid key combination"), action))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_config_is_valid() {
        let loaded = LoadedConfig::builtin();
        assert!(!loaded.bindings.is_empty());
        assert!(!loaded.rules.is_empty());
        let focus_left = "win+alt+h".parse::<KeyCombo>().unwrap();
        assert!(
            loaded
                .bindings
                .contains(&(focus_left, Action::Focus(Direction::Left)))
        );
        // Workspaces are off: zones on Win+Alt+N.
        let win_alt_3 = "win+alt+3".parse::<KeyCombo>().unwrap();
        assert!(
            loaded
                .bindings
                .contains(&(win_alt_3, Action::MoveToZone(3)))
        );
        assert!(!loaded.config.general.workspaces);
    }

    #[test]
    fn workspaces_take_their_keys_unless_bound_otherwise() {
        let action_for = |text: &str, key: &str| {
            let combo = key.parse::<KeyCombo>().unwrap();
            LoadedConfig::parse(text)
                .unwrap()
                .bindings
                .iter()
                .find(|(c, _)| *c == combo)
                .map(|(_, action)| *action)
        };
        let builtin_on = DEFAULT_CONFIG.replace("workspaces = false", "workspaces = true");
        assert_ne!(builtin_on, DEFAULT_CONFIG);
        for (key, action) in [
            ("win+alt+3", Action::ShowWorkspace(3)),
            ("win+alt+shift+3", Action::MoveToWorkspace(3)),
            ("win+ctrl+alt+left", Action::MoveWorkspace(Direction::Left)),
            ("win+ctrl+3", Action::PullWorkspace(3)),
            ("win+ctrl+shift+3", Action::MoveToZone(3)),
        ] {
            assert_eq!(action_for(&builtin_on, key), Some(action), "{key}");
            assert_ne!(action_for(DEFAULT_CONFIG, key), Some(action), "{key}");
        }
        // Without bindings of their own: only the workspace keys.
        let on = "[general]\nworkspaces = true\n";
        assert_eq!(action_for(on, "win+alt+3"), Some(Action::ShowWorkspace(3)));
        assert_eq!(action_for(on, "win+ctrl+3"), Some(Action::PullWorkspace(3)));
        assert_eq!(action_for(on, "win+ctrl+shift+3"), None);
        // A key bound to something else keeps it.
        let other =
            format!("{on}[keybindings]\n\"win+alt+3\" = \"quit\"\n\"win+ctrl+3\" = \"hint\"\n");
        assert_eq!(action_for(&other, "win+alt+3"), Some(Action::Quit));
        assert_eq!(action_for(&other, "win+ctrl+3"), Some(Action::Hint));
        let taken = format!(
            "{on}[keybindings]\n\"win+alt+3\" = \"move-to-zone 3\"\n\"win+ctrl+shift+3\" = \"quit\"\n"
        );
        assert_eq!(
            action_for(&taken, "win+alt+3"),
            Some(Action::ShowWorkspace(3))
        );
        assert_eq!(action_for(&taken, "win+ctrl+shift+3"), Some(Action::Quit));
        // Another zone on Win+Alt+N is a binding of its own.
        let zone = format!("{on}[keybindings]\n\"win+alt+3\" = \"move-to-zone 1\"\n");
        assert_eq!(action_for(&zone, "win+alt+3"), Some(Action::MoveToZone(1)));
        // Scratchpad keys come first.
        let pad = format!(
            "{on}[[scratchpads]]\nname = \"n\"\nexe = \"n.exe\"\nkey = \"win+alt+shift+2\"\n"
        );
        assert_eq!(
            action_for(&pad, "win+alt+shift+2"),
            Some(Action::ToggleScratchpad(1))
        );
    }

    #[test]
    fn explorer_tabs_binds_win_e_unless_bound() {
        let win_e = "win+e".parse::<KeyCombo>().unwrap();
        let action_for = |text: &str| {
            let loaded = LoadedConfig::parse(text).unwrap();
            loaded
                .bindings
                .iter()
                .find(|(combo, _)| *combo == win_e)
                .map(|(_, action)| *action)
        };
        assert_eq!(action_for("[general]\ndesktop_keys = false"), None);
        assert_eq!(
            action_for("[general]\nexplorer_tabs = true"),
            Some(Action::OpenExplorer)
        );
        assert_eq!(
            action_for("[general]\nexplorer_tabs = true\n[keybindings]\n\"win+e\" = \"quit\""),
            Some(Action::Quit)
        );
    }

    /// Under river the usual desktop keys work unless turned off; a key
    /// bound to something else keeps that. Windows handles them itself.
    #[test]
    fn desktop_keys_fill_the_free_keys() {
        let combo = |text: &str| text.parse::<KeyCombo>().unwrap();
        let action_for = |text: &str, key: &str| {
            let loaded = LoadedConfig::parse(text).unwrap();
            loaded
                .bindings
                .iter()
                .find(|(c, _)| *c == combo(key))
                .map(|(_, action)| *action)
        };
        let on = |action| DESKTOP_KEYS_APPLY.then_some(action);
        assert_eq!(
            action_for("", "alt+tab"),
            on(Action::SwitchWindow(Cycle::Next))
        );
        assert_eq!(action_for("", "volumeup"), on(Action::Volume(Level::Up)));
        assert_eq!(
            action_for("", "print"),
            on(Action::Screenshot(Shot::Screen))
        );
        assert_eq!(
            action_for("[general]\ndesktop_keys = false", "alt+tab"),
            None
        );
        assert_eq!(
            action_for("[keybindings]\n\"alt+f4\" = \"quit\"", "alt+f4"),
            Some(Action::Quit)
        );
        // The built-in configuration leaves them all free.
        let builtin = LoadedConfig::builtin();
        for (key, action) in desktop_keys() {
            let bound = builtin.bindings.iter().find(|(c, _)| *c == key);
            assert_eq!(bound.map(|(_, a)| *a), on(action), "{key}");
        }
    }

    #[test]
    fn scratchpad_keys_become_bindings() {
        let text = r#"
            [general]
            desktop_keys = false

            [[scratchpads]]
            name = "term"
            exe = 'WindowsTerminal\.exe'
            key = "win+alt+t"

            [[scratchpads]]
            name = "notes"
            title = "scratch"
        "#;
        let loaded = LoadedConfig::parse(text).unwrap();
        assert_eq!(loaded.scratchpads.len(), 2);
        let key = "win+alt+t".parse::<KeyCombo>().unwrap();
        assert_eq!(loaded.bindings, vec![(key, Action::ToggleScratchpad(1))]);

        let clash = format!("{text}\n[keybindings]\n\"win+alt+t\" = \"quit\"\n");
        let ConfigError::Invalid(errors) = LoadedConfig::parse(&clash).unwrap_err() else {
            panic!("expected validation errors");
        };
        assert_eq!(errors.len(), 1, "{errors:#?}");
    }

    /// A key mode: plain keys, Escape added to leave it, a shortcut that
    /// enters it; mistakes left out with a warning or refused.
    #[test]
    fn key_modes_are_read() {
        let text = r#"
[keybindings]
"win+alt+r" = "launch"
"win+alt+s" = "key-mode resize"
"win+alt+x" = "key-mode nowhere"

[key_modes.Resize]
"h" = "resize shrink"
"shift+l" = "resize grow"
"j" = "key-mode nowhere"
"escape" = "quit"
"q" = "fly"
"#;
        let loaded = LoadedConfig::parse(text).unwrap();
        let resize = &loaded.key_modes["resize"];
        let keys: Vec<String> = resize
            .iter()
            .map(|(combo, action)| format!("{combo} = {action}"))
            .collect();
        assert_eq!(resize.len(), 3, "{keys:?}");
        assert!(resize.contains(&(
            KeyCombo::parse_in_mode("escape").unwrap(),
            Action::KeyMode(DEFAULT_KEY_MODE)
        )));
        assert!(resize.contains(&(
            KeyCombo::parse_in_mode("h").unwrap(),
            Action::Resize(crate::action::Resize::Shrink)
        )));
        let enter = "win+alt+s".parse::<KeyCombo>().unwrap();
        assert!(
            loaded
                .bindings
                .contains(&(enter, Action::KeyMode("resize")))
        );
        let nowhere = "win+alt+x".parse::<KeyCombo>().unwrap();
        assert!(!loaded.bindings.iter().any(|(c, _)| *c == nowhere));
        // win+alt+x, "j", "escape" and "q".
        assert_eq!(loaded.warnings.len(), 4, "{:?}", loaded.warnings);

        let ConfigError::Invalid(errors) =
            LoadedConfig::parse("[key_modes.default]\n\"h\" = \"quit\"\n").unwrap_err()
        else {
            panic!("refused");
        };
        assert!(errors[0].contains("leaving a key mode"), "{errors:?}");
    }

    /// Rules with `workspace` and `monitor`; a workspace without workspaces
    /// switched on is worth a warning.
    #[test]
    fn rules_with_workspace_and_monitor_are_read() {
        let loaded = LoadedConfig::parse(
            "[[rules]]\nexe = \"outlook\\\\.exe\"\nworkspace = 3\nmonitor = { internal = true }\n",
        )
        .unwrap();
        assert_eq!(loaded.config.rules[0].workspace, Some(3));
        assert_eq!(
            loaded.config.rules[0]
                .monitor
                .as_ref()
                .and_then(|m| m.internal),
            Some(true)
        );
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
        assert!(loaded.warnings[0].contains("rule 1"));
        let on = LoadedConfig::parse(
            "[general]\nworkspaces = true\n[[rules]]\nexe = \"a\"\nworkspace = 2\n",
        )
        .unwrap();
        assert!(on.warnings.is_empty(), "{:?}", on.warnings);
    }

    #[test]
    fn empty_file_uses_defaults() {
        let loaded = LoadedConfig::parse("").unwrap();
        assert_eq!(loaded.config.general, General::default());
        assert_eq!(loaded.config.gaps, Gaps::default());
        let desktop = if DESKTOP_KEYS_APPLY {
            desktop_keys().len()
        } else {
            0
        };
        assert_eq!(loaded.bindings.len(), desktop);
    }

    #[test]
    fn partial_sections_keep_other_defaults() {
        let loaded = LoadedConfig::parse("[gaps]\ninner = 4\n").unwrap();
        assert_eq!(loaded.config.gaps, Gaps { inner: 4, outer: 8 });
    }

    #[test]
    fn colors_parse_and_print() {
        let loaded =
            LoadedConfig::parse("[appearance]\nactive_border_color = \"#FF8000\"\n").unwrap();
        assert_eq!(
            loaded.config.appearance.active_border_color,
            Color::rgb(255, 128, 0)
        );
        assert_eq!(Color::rgb(255, 128, 0).to_string(), "#ff8000");
        // Not a color: the default, with a warning.
        let odd = LoadedConfig::parse("[appearance]\nactive_border_color = \"red\"\n").unwrap();
        assert_eq!(
            odd.config.appearance.active_border_color,
            Appearance::default().active_border_color
        );
        assert_eq!(odd.warnings.len(), 1, "{:?}", odd.warnings);
    }

    #[test]
    fn taskbar_is_off_by_default_and_validated() {
        assert!(!LoadedConfig::builtin().config.taskbar.enabled);
        assert_eq!(LoadedConfig::builtin().config.taskbar, TaskBar::default());
        let loaded = LoadedConfig::parse(
            "[taskbar]
enabled = true
date_format = \"\"
",
        );
        let taskbar = loaded.unwrap().config.taskbar;
        assert!(taskbar.enabled);
        assert_eq!(taskbar.time_format, "HH:mm");
        assert!(taskbar.date_format.is_empty());
        assert_eq!(taskbar.attention_color, Color::rgb(0xe6, 0x61, 0x00));
        assert!(taskbar.attention);
        assert!(taskbar.preview);
        let quiet = LoadedConfig::parse("[taskbar]\nattention = false\n");
        assert!(!quiet.unwrap().config.taskbar.attention);
        let plain = LoadedConfig::parse("[taskbar]\npreview = false\n");
        assert!(!plain.unwrap().config.taskbar.preview);
        let colored = LoadedConfig::parse("[taskbar]\nattention_color = \"#ff0080\"\n");
        let color = colored.unwrap().config.taskbar.attention_color;
        assert_eq!(color, Color::rgb(0xff, 0x00, 0x80));
        assert!(matches!(
            LoadedConfig::parse(
                "[taskbar]
height = 4
"
            ),
            Err(ConfigError::Invalid(_))
        ));
    }

    #[test]
    fn monitor_defaults_are_checked_and_fit_by_their_criteria() {
        let loaded = LoadedConfig::parse(
            r#"
            [[monitors]]
            model = "DELD12C"
            layout = "columns-2"
            zones = ["auto", "stack"]

            [[monitors]]
            internal = true
            zones = ["stack"]
            "#,
        )
        .unwrap()
        .config;
        let [wide, laptop] = &loaded.monitors[..] else {
            panic!("two entries");
        };
        assert!(wide.fits(Some("deld12c"), Some("GSR6KK3"), false));
        assert!(!wide.fits(Some("DELA07B"), None, false));
        assert!(!wide.fits(None, None, false));
        assert!(laptop.fits(Some("BOE0B44"), None, true));
        assert!(!laptop.fits(Some("BOE0B44"), None, false));
        assert_eq!(laptop.zones, [ZoneMode::Stack]);

        let ConfigError::Invalid(errors) = LoadedConfig::parse(
            r#"
            [[monitors]]
            layout = "columns-2"

            [[monitors]]
            model = "X"
            layout = "nope"

            [[monitors]]
            serial = "1"
            layout = "columns-2"
            zones = ["auto"]
            "#,
        )
        .unwrap_err() else {
            panic!("expected validation errors");
        };
        assert_eq!(errors.len(), 3, "{errors:#?}");
        assert!(errors[0].starts_with("monitors[1]:"));
        assert!(errors[1].starts_with("monitors[2].layout:"));
        assert!(errors[2].starts_with("monitors[3].zones:"));
    }

    #[test]
    fn the_arrangement_is_remembered_on_disk_by_default() {
        let builtin = LoadedConfig::builtin().config;
        assert_eq!(builtin.restore.memory, Memory::Disk);
        assert_eq!(builtin.scenes.auto_apply, AutoApply::NewSetup);
        // A file from before these sections existed gets the same.
        let loaded = LoadedConfig::parse("[gaps]\ninner = 4\n").unwrap().config;
        assert_eq!(loaded.restore, builtin.restore);
        assert_eq!(loaded.scenes, builtin.scenes);
        let loaded = LoadedConfig::parse(
            "[restore]\nmemory = \"session\"\n\n[scenes]\nauto_apply = \"on-connect\"\n",
        )
        .unwrap()
        .config;
        assert_eq!(loaded.restore.memory, Memory::Session);
        assert_eq!(loaded.scenes.auto_apply, AutoApply::OnConnect);
        let odd = LoadedConfig::parse("[scenes]\nauto_apply = \"always\"\n").unwrap();
        assert_eq!(odd.config.scenes.auto_apply, AutoApply::NewSetup);
        assert!(odd.warnings[0].starts_with("`scenes.auto_apply`:"));
    }

    #[test]
    fn scratchpads_keep_their_numbers_with_options_of_a_newer_version() {
        let text = r#"
            [general]
            desktop_keys = false

            [[scratchpads]]
            name = "first"
            exe = 'a\.exe'
            dock = "left"

            [[scratchpads]]
            name = "second"
            exe = 'b\.exe'
            key = "win+alt+t"
        "#;
        let loaded = LoadedConfig::parse(text).unwrap();
        assert_eq!(loaded.config.scratchpads.len(), 2);
        let key = "win+alt+t".parse::<KeyCombo>().unwrap();
        assert_eq!(loaded.bindings, vec![(key, Action::ToggleScratchpad(2))]);
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
    }

    #[test]
    fn layouts_a_version_cannot_draw_are_left_out_and_not_used() {
        let layouts = format!(
            "{}\n[[layout]]\nname = \"spiral\"\nspiral = 5\n",
            DEFAULT_LAYOUTS.replace("\r\n", "\n")
        );
        let text = r#"
            [general]
            default_layout = "spiral"

            [[monitors]]
            model = "DELD12C"
            layout = "spiral"
            zones = ["stack"]
        "#;
        let loaded = LoadedConfig::parse_with_layouts(text, &layouts).unwrap();
        assert!(loaded.layouts.get("spiral").is_none());
        let first = loaded.layouts.iter().next().unwrap().name.clone();
        assert_eq!(loaded.config.general.default_layout, first);
        assert!(loaded.config.monitors[0].layout.is_empty());
        assert!(loaded.config.monitors[0].zones.is_empty());
        // The unknown option, the layout, and the two that used it.
        assert_eq!(loaded.warnings.len(), 4, "{:#?}", loaded.warnings);
        // A layout that is wrong in this version too is still an error.
        let broken = format!("{layouts}\n[[layout]]\nname = \"empty\"\n");
        assert!(LoadedConfig::parse_with_layouts("", &broken).is_err());
    }

    #[test]
    fn private_windows_with_nothing_left_to_recognize_them_by_are_left_out() {
        let text = r#"
            [[privacy.windows]]
            window_id = "x"

            [[privacy.windows]]
            exe = 'outlook\.exe'

            [[privacy.indicators]]
            exe = 'zoom\.exe'
            region = "border"
        "#;
        let loaded = LoadedConfig::parse(text).unwrap();
        assert_eq!(loaded.config.privacy.windows.len(), 1);
        assert!(loaded.config.privacy.indicators.is_empty());
        assert_eq!(loaded.warnings.len(), 4, "{:#?}", loaded.warnings);
        // Without anything this version does not know, such an entry is
        // still an error.
        assert!(LoadedConfig::parse("[[privacy.windows]]\n").is_err());
    }

    #[test]
    fn unknown_options_are_reported_but_the_rest_counts() {
        let loaded = LoadedConfig::parse("[gaps]\ninnner = 4\nouter = 2\n").unwrap();
        assert_eq!(loaded.config.gaps.outer, 2);
        assert_eq!(
            loaded.warnings,
            ["`gaps.innner` is not known to this version: ignored"]
        );
        // Syntax errors still make the file invalid.
        assert!(matches!(
            LoadedConfig::parse("[gaps]\ninner = \n"),
            Err(ConfigError::Syntax(_))
        ));
    }

    #[test]
    fn a_file_of_a_newer_version_still_counts() {
        // (CI checks the files out with CRLF.)
        let builtin_text = DEFAULT_CONFIG.replace("\r\n", "\n");
        let text = format!(
            "{builtin_text}
[[rules]]
exe = 'later\\.exe'
float = true
monitor = 2

[[rules]]
exe = 'now\\.exe'
float = true
"
        )
        .replace("[general]\n", "[general]\nfuture_option = true\n")
        .replace(
            "workspace_mode = \"monitor\"",
            "workspace_mode = \"galaxy\"",
        )
        .replace(
            "[keybindings]\n",
            "[keybindings]\n\"win+alt+hyper\" = \"quit\"\n\"win+ctrl+alt+y\" = \"teleport\"\n",
        );
        let loaded = LoadedConfig::parse(&text).unwrap();
        let builtin = LoadedConfig::builtin();
        assert_eq!(loaded.config.general, builtin.config.general);
        assert_eq!(loaded.rules.len(), builtin.rules.len() + 1);
        assert_eq!(loaded.bindings, builtin.bindings);
        assert_eq!(loaded.warnings.len(), 5, "{:#?}", loaded.warnings);
    }

    #[test]
    fn task_bar_modules_with_options_of_a_newer_version_are_left_out() {
        let text = r#"
            [taskbar]
            volume = "left"

            [[taskbar.modules]]
            command = "weather.exe"
            interval = 600

            [[taskbar.modules]]
            command = "later.exe"
            colour = "red"

            [[taskbar.modules]]
            command = "clock.exe"
            watch = true
            position = "left"
        "#;
        let loaded = LoadedConfig::parse(text).unwrap();
        let taskbar = &loaded.config.taskbar;
        assert_eq!(taskbar.volume, BarPosition::Left);
        assert_eq!(taskbar.network, BarPosition::Off);
        let commands: Vec<_> = taskbar.modules.iter().map(|m| m.command.as_str()).collect();
        assert_eq!(commands, ["weather.exe", "clock.exe"]);
        assert_eq!(taskbar.modules[0].interval, 600);
        assert_eq!(taskbar.modules[0].width, 200);
        assert!(taskbar.modules[1].watch);
        assert_eq!(loaded.warnings.len(), 1, "{:#?}", loaded.warnings);
    }

    #[test]
    fn collects_all_semantic_errors() {
        let text = r#"
            [appearance]
            zone_opacity = 1.5

            [keybindings]
            "win+alt+h" = "focus left"
            "alt+win+h" = "focus right"
            "win+foo" = "quit"
            "win+alt+q" = "explode"

            [[rules]]
            exe = "("
            float = true
        "#;
        let ConfigError::Invalid(errors) = LoadedConfig::parse(text).unwrap_err() else {
            panic!("expected validation errors");
        };
        // The unknown key and action are left out with a warning instead.
        assert_eq!(errors.len(), 3, "{errors:#?}");
        let without_errors = text
            .replace("zone_opacity = 1.5", "")
            .replace("\"alt+win+h\" = \"focus right\"", "")
            .replace("exe = \"(\"", "exe = \"a\"");
        let loaded = LoadedConfig::parse(&without_errors).unwrap();
        assert_eq!(loaded.warnings.len(), 2, "{:#?}", loaded.warnings);
    }
}
