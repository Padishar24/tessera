//! Private windows: hidden while the screen is shared, back when it ends.
//!
//! Windows has no event for "screen sharing started", but the programs
//! that share show it: Teams, for example, draws a frame around the shared
//! screen, a window of its own (class `ScreenBorderWindow`) that exists
//! exactly as long as the sharing. Such indicator windows are configured
//! like rules; while one of them is shown, the screen counts as shared.

use serde::{Deserialize, Serialize};

use crate::rules::{Matcher, WindowProps};

/// How private windows are hidden.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HideMode {
    /// Moved to a virtual desktop of their own: their buttons in the
    /// taskbar disappear as well.
    #[default]
    Desktop,
    /// Minimized; their taskbar buttons (with their titles) stay.
    Minimize,
}

/// A window as written under `[[privacy.windows]]` or
/// `[[privacy.indicators]]`: like a rule, `exe` and `class` must match
/// completely, `title` only needs to be contained.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPattern {
    pub exe: Option<String>,
    pub class: Option<String>,
    pub title: Option<String>,
}

/// `[privacy]` in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacyConfig {
    /// Hide the windows automatically while an indicator window is shown
    /// (or the screen is cast, see `miracast`).
    pub auto: bool,
    pub hide: HideMode,
    /// Casting the screen via Miracast counts as sharing.
    pub miracast: bool,
    /// Windows that show that the screen is shared.
    pub indicators: Vec<WindowPattern>,
    /// The private windows.
    pub windows: Vec<WindowPattern>,
}

impl PrivacyConfig {
    /// Leaves out the private windows and indicators that, after what this
    /// version did not understand was left out of them (`warnings` of
    /// [`crate::lenient::from_str`]), have nothing left to recognize their
    /// windows by; returns a warning for each.
    pub fn leave_out_unusable(&mut self, warnings: &[String]) -> Vec<String> {
        let mut left_out = Vec::new();
        for (list, entries, needs_more_than_exe) in [
            ("windows", &mut self.windows, false),
            ("indicators", &mut self.indicators, true),
        ] {
            let touched = crate::lenient::touched(warnings, &format!("privacy.{list}"));
            for index in touched.into_iter().rev() {
                let Some(pattern) = entries.get(index) else {
                    continue;
                };
                let usable = pattern.class.is_some()
                    || pattern.title.is_some()
                    || (!needs_more_than_exe && pattern.exe.is_some());
                if !usable {
                    entries.remove(index);
                    left_out.push(format!(
                        "`privacy.{list}[{}]` left out: nothing this version understands is left \
                         to recognize the window by",
                        index + 1
                    ));
                }
            }
        }
        left_out
    }
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        Self {
            auto: true,
            hide: HideMode::Desktop,
            miracast: true,
            indicators: vec![WindowPattern {
                // The frame of Teams around the shared screen.
                exe: Some(r"ms-teams\.exe".into()),
                class: Some("ScreenBorderWindow".into()),
                title: None,
            }],
            windows: Vec::new(),
        }
    }
}

/// Compiled `[privacy]`.
#[derive(Debug, Clone, Default)]
pub struct Privacy {
    pub auto: bool,
    pub hide: HideMode,
    pub miracast: bool,
    indicators: Vec<Matcher>,
    windows: Vec<Matcher>,
}

impl Privacy {
    /// Compiles the patterns; errors name the entry (1-based).
    pub fn compile(config: &PrivacyConfig) -> Result<Self, Vec<String>> {
        let mut errors = Vec::new();
        let mut compile = |list: &str, patterns: &[WindowPattern], needs_more_than_exe: bool| {
            let mut matchers = Vec::new();
            for (i, pattern) in patterns.iter().enumerate() {
                let context = format!("privacy.{list} {}", i + 1);
                if needs_more_than_exe && pattern.class.is_none() && pattern.title.is_none() {
                    // Every window of the program would count.
                    errors.push(format!("{context}: specify class or title"));
                    continue;
                }
                if pattern.exe.is_none() && pattern.class.is_none() && pattern.title.is_none() {
                    errors.push(format!("{context}: specify at least exe, class or title"));
                    continue;
                }
                matchers.push(Matcher::compile(
                    &context,
                    pattern.exe.as_deref(),
                    pattern.class.as_deref(),
                    pattern.title.as_deref(),
                    &mut errors,
                ));
            }
            matchers
        };
        let indicators = compile("indicators", &config.indicators, true);
        let windows = compile("windows", &config.windows, false);
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Self {
            auto: config.auto,
            hide: config.hide,
            miracast: config.miracast,
            indicators,
            windows,
        })
    }

    /// Are any private windows configured at all?
    pub fn has_windows(&self) -> bool {
        !self.windows.is_empty()
    }

    pub fn is_private(&self, props: WindowProps<'_>) -> bool {
        self.windows.iter().any(|m| m.matches(props))
    }

    /// Can a window of this class be an indicator? A cheap test before
    /// the program of the window is looked up.
    pub fn may_indicate(&self, class: &str) -> bool {
        self.indicators.iter().any(|m| m.class_matches(class))
    }

    /// Does this window show that the screen is shared?
    pub fn is_indicator(&self, props: WindowProps<'_>) -> bool {
        self.indicators.iter().any(|m| m.matches(props))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn privacy(text: &str) -> Privacy {
        let config: PrivacyConfig = toml::from_str(text).unwrap();
        Privacy::compile(&config).unwrap()
    }

    fn props<'a>(exe: &'a str, class: &'a str, title: &'a str) -> WindowProps<'a> {
        WindowProps { exe, class, title }
    }

    #[test]
    fn the_frame_of_teams_indicates_sharing_by_default() {
        let privacy = privacy("");
        assert!(privacy.miracast);
        assert!(privacy.may_indicate("ScreenBorderWindow"));
        assert!(!privacy.may_indicate("TeamsWebView"));
        assert!(privacy.is_indicator(props("ms-teams.exe", "ScreenBorderWindow", "")));
        // The same class in another program does not count.
        assert!(!privacy.is_indicator(props("other.exe", "ScreenBorderWindow", "")));
        assert!(!privacy.has_windows());
    }

    #[test]
    fn own_indicators_replace_the_default_ones() {
        let privacy = privacy(
            r#"
            [[indicators]]
            exe = 'chrome\.exe'
            title = "is sharing your screen"
            "#,
        );
        assert!(!privacy.is_indicator(props("ms-teams.exe", "ScreenBorderWindow", "")));
        // Without a class pattern every class may be one.
        assert!(privacy.may_indicate("Chrome_WidgetWin_1"));
        assert!(privacy.is_indicator(props(
            "chrome.exe",
            "Chrome_WidgetWin_1",
            "meet.example is sharing your screen."
        )));
    }

    #[test]
    fn private_windows_match_like_rules() {
        let privacy = privacy(
            r#"
            hide = "minimize"
            [[windows]]
            exe = 'OUTLOOK\.EXE'
            [[windows]]
            title = "salary"
            "#,
        );
        assert_eq!(privacy.hide, HideMode::Minimize);
        assert!(privacy.has_windows());
        assert!(privacy.is_private(props("outlook.exe", "Cls", "Inbox")));
        assert!(!privacy.is_private(props("myoutlook.exe", "Cls", "Inbox")));
        assert!(privacy.is_private(props("excel.exe", "Cls", "Salary 2027.xlsx")));
        assert!(!privacy.is_private(props("excel.exe", "Cls", "Budget.xlsx")));
    }

    #[test]
    fn invalid_entries_are_reported() {
        let config: PrivacyConfig = toml::from_str(
            "[[indicators]]\nexe = 'ms-teams\\.exe'\n[[windows]]\n[[windows]]\nexe = '['",
        )
        .unwrap();
        let errors = Privacy::compile(&config).unwrap_err();
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert!(errors[0].starts_with("privacy.indicators 1"));
        assert!(errors[1].starts_with("privacy.windows 1"));
        assert!(errors[2].starts_with("privacy.windows 2"));
        assert!(toml::from_str::<PrivacyConfig>("hide = 'hidden'").is_err());
    }

    #[test]
    fn options_of_a_newer_version_hide_rather_more_windows() {
        let text = "[privacy]\nhide = 'hidden'\nprograms = []\n\
                    [[privacy.windows]]\nexe = 'excel\\.exe'\nmonitor = 2\n";
        let (config, warnings) = crate::config::Config::from_toml(text).unwrap();
        // Unknown: left out; the default for a value it cannot read.
        assert_eq!(config.privacy.hide, HideMode::Desktop);
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        // The window stays private, on every monitor.
        let privacy = Privacy::compile(&config.privacy).unwrap();
        assert!(privacy.is_private(props("excel.exe", "Cls", "Budget.xlsx")));
    }
}
