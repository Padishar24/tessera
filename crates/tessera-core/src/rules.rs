//! Window rules: which windows are ignored, float, or end up in
//! a specific zone, workspace or monitor?

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

/// Rule as written in `config.toml` under `[[rules]]`.
///
/// `exe` and `class` must match completely, `title` only needs to be
/// contained. All patterns are case-insensitive regular
/// expressions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleConfig {
    pub exe: Option<String>,
    pub class: Option<String>,
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignore: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub float: bool,
    /// Zone, 1-based.
    pub zone: Option<u8>,
    /// Workspace number (with `general.workspaces` on).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<u32>,
    /// The monitor, by the criteria of `[[monitors]]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitor: Option<MonitorMatch>,
}

/// A monitor as `[[monitors]]` entries name it: criteria that are not given
/// fit any monitor, e.g. `{ internal = true }` the laptop's own panel.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorMatch {
    /// Model code as in the monitor's identifier, e.g. `DELD12C`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Serial number as in the monitor's identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    /// `true`: the laptop's own panel; `false`: any other monitor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub internal: Option<bool>,
}

impl MonitorMatch {
    /// Does a monitor with this model, serial number and kind fit?
    pub fn fits(&self, model: Option<&str>, serial: Option<&str>, internal: bool) -> bool {
        monitor_fits(
            self.model.as_deref(),
            self.serial.as_deref(),
            self.internal,
            (model, serial, internal),
        )
    }

    fn is_empty(&self) -> bool {
        self.model.is_none() && self.serial.is_none() && self.internal.is_none()
    }
}

/// The wanted model, serial number and kind against those of a monitor;
/// criteria that are not given fit any monitor.
pub(crate) fn monitor_fits(
    model: Option<&str>,
    serial: Option<&str>,
    internal: Option<bool>,
    actual: (Option<&str>, Option<&str>, bool),
) -> bool {
    let same = |wanted: Option<&str>, actual: Option<&str>| {
        wanted.is_none_or(|w| actual.is_some_and(|a| a.eq_ignore_ascii_case(w)))
    };
    same(model, actual.0) && same(serial, actual.1) && internal.is_none_or(|i| i == actual.2)
}

/// What a matching rule means for a window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleEffect {
    pub ignore: bool,
    pub float: bool,
    pub zone: Option<u8>,
    pub workspace: Option<u32>,
    pub monitor: Option<MonitorMatch>,
}

/// Properties of a window that rules are checked against.
#[derive(Debug, Clone, Copy)]
pub struct WindowProps<'a> {
    /// File name of the executable, e.g. `notepad.exe`.
    pub exe: &'a str,
    pub class: &'a str,
    pub title: &'a str,
}

/// Compiled window patterns, shared by rules and scratchpads: `exe` and
/// `class` must match completely, `title` only needs to be contained.
#[derive(Debug, Clone)]
pub(crate) struct Matcher {
    exe: Option<Regex>,
    class: Option<Regex>,
    title: Option<Regex>,
}

impl Matcher {
    /// Compiles the given patterns; errors start with `context`, e.g.
    /// `rule 3`.
    pub(crate) fn compile(
        context: &str,
        exe: Option<&str>,
        class: Option<&str>,
        title: Option<&str>,
        errors: &mut Vec<String>,
    ) -> Self {
        let mut compile = |field: &str, pattern: Option<&str>, anchored: bool| {
            let pattern = pattern?;
            let source = if anchored {
                format!("^(?:{pattern})$")
            } else {
                pattern.to_owned()
            };
            match RegexBuilder::new(&source).case_insensitive(true).build() {
                Ok(re) => Some(re),
                Err(e) => {
                    errors.push(format!("{context}: invalid pattern for {field}: {e}"));
                    None
                }
            }
        };
        Self {
            exe: compile("exe", exe, true),
            class: compile("class", class, true),
            title: compile("title", title, false),
        }
    }

    pub(crate) fn matches(&self, props: WindowProps<'_>) -> bool {
        let matches =
            |re: &Option<Regex>, text: &str| re.as_ref().is_none_or(|re| re.is_match(text));
        matches(&self.exe, props.exe)
            && matches(&self.class, props.class)
            && matches(&self.title, props.title)
    }

    /// Only the class: can a window of this class match at all?
    pub(crate) fn class_matches(&self, class: &str) -> bool {
        self.class.as_ref().is_none_or(|re| re.is_match(class))
    }
}

#[derive(Debug, Clone)]
struct Rule {
    matcher: Matcher,
    effect: RuleEffect,
}

#[derive(Debug, Clone, Default)]
pub struct Rules(Vec<Rule>);

impl Rules {
    /// Compiles the rules; errors contain the rule number (1-based).
    pub fn compile(configs: &[RuleConfig]) -> Result<Self, Vec<String>> {
        let mut rules = Vec::with_capacity(configs.len());
        let mut errors = Vec::new();

        for (i, cfg) in configs.iter().enumerate() {
            let n = i + 1;
            if cfg.exe.is_none() && cfg.class.is_none() && cfg.title.is_none() {
                errors.push(format!("rule {n}: specify at least exe, class or title"));
                continue;
            }
            if !cfg.ignore
                && !cfg.float
                && cfg.zone.is_none()
                && cfg.workspace.is_none()
                && cfg.monitor.is_none()
            {
                errors.push(format!(
                    "rule {n}: specify ignore, float, zone, workspace or monitor"
                ));
                continue;
            }
            if cfg.zone == Some(0) {
                errors.push(format!("rule {n}: zones start at 1"));
                continue;
            }
            if cfg.workspace.is_some_and(|w| !(1..=99).contains(&w)) {
                errors.push(format!("rule {n}: workspaces go from 1 to 99"));
                continue;
            }
            if cfg.monitor.as_ref().is_some_and(MonitorMatch::is_empty) {
                errors.push(format!("rule {n}: monitor needs model, serial or internal"));
                continue;
            }

            let matcher = Matcher::compile(
                &format!("rule {n}"),
                cfg.exe.as_deref(),
                cfg.class.as_deref(),
                cfg.title.as_deref(),
                &mut errors,
            );
            rules.push(Rule {
                matcher,
                effect: RuleEffect {
                    ignore: cfg.ignore,
                    float: cfg.float,
                    zone: cfg.zone,
                    workspace: cfg.workspace,
                    monitor: cfg.monitor.clone(),
                },
            });
        }

        if errors.is_empty() {
            Ok(Rules(rules))
        } else {
            Err(errors)
        }
    }

    /// Effect of the first matching rule, otherwise `None`.
    pub fn find(&self, props: WindowProps<'_>) -> Option<RuleEffect> {
        self.0
            .iter()
            .find(|r| r.matcher.matches(props))
            .map(|r| r.effect.clone())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(exe: Option<&str>, class: Option<&str>, title: Option<&str>) -> RuleConfig {
        RuleConfig {
            exe: exe.map(Into::into),
            class: class.map(Into::into),
            title: title.map(Into::into),
            float: true,
            ..Default::default()
        }
    }

    fn props<'a>(exe: &'a str, class: &'a str, title: &'a str) -> WindowProps<'a> {
        WindowProps { exe, class, title }
    }

    /// `workspace` and `monitor` are effects of their own; zero and a
    /// monitor without criteria are mistakes.
    #[test]
    fn rules_send_windows_to_a_workspace_or_monitor() {
        let to = |workspace, monitor| RuleConfig {
            exe: Some("outlook\\.exe".into()),
            workspace,
            monitor,
            ..Default::default()
        };
        let panel = MonitorMatch {
            internal: Some(true),
            ..Default::default()
        };
        let rules = Rules::compile(&[to(Some(3), None), to(None, Some(panel.clone()))]).unwrap();
        let effect = rules.find(props("OUTLOOK.EXE", "x", "y")).unwrap();
        assert_eq!(effect.workspace, Some(3));
        assert_eq!(rules.len(), 2);

        let errors = Rules::compile(&[
            to(Some(0), None),
            to(None, Some(MonitorMatch::default())),
            to(None, None),
        ])
        .unwrap_err();
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert!(errors[0].contains("workspaces go from 1 to 99"));
        assert!(Rules::compile(&[to(Some(100), None)]).is_err());
        assert!(errors[1].contains("monitor needs"));
        assert!(errors[2].contains("workspace or monitor"));

        // Criteria that are not given fit any monitor; names ignore case.
        assert!(panel.fits(Some("BOE0A1B"), None, true));
        assert!(!panel.fits(Some("BOE0A1B"), None, false));
        let dell = MonitorMatch {
            model: Some("DELD12C".into()),
            ..Default::default()
        };
        assert!(dell.fits(Some("deld12c"), Some("123"), false));
        assert!(!dell.fits(None, None, false));
    }

    #[test]
    fn exe_and_class_match_fully_title_partially() {
        let rules = Rules::compile(&[
            rule(Some("code.exe"), None, None),
            rule(None, Some("#32770"), None),
            rule(None, None, Some("Picture-in-Picture")),
        ])
        .unwrap();

        assert!(
            rules
                .find(props("Code.exe", "Chrome_WidgetWin_1", "x"))
                .is_some()
        );
        assert!(
            rules
                .find(props("vscode.exe", "Chrome_WidgetWin_1", "x"))
                .is_none()
        );
        assert!(rules.find(props("a.exe", "#32770", "Save As")).is_some());
        assert!(rules.find(props("a.exe", "#327701", "")).is_none());
        assert!(
            rules
                .find(props(
                    "firefox.exe",
                    "MozillaDialogClass",
                    "Picture-in-Picture – Video"
                ))
                .is_some()
        );
    }

    #[test]
    fn all_given_fields_must_match_and_first_rule_wins() {
        let mut ignore = rule(Some("explorer.exe"), Some("OperationStatusWindow"), None);
        ignore.float = false;
        ignore.ignore = true;
        let rules = Rules::compile(&[ignore, rule(Some("explorer.exe"), None, None)]).unwrap();

        let effect = rules
            .find(props("explorer.exe", "OperationStatusWindow", ""))
            .unwrap();
        assert!(effect.ignore && !effect.float);
        let effect = rules
            .find(props("explorer.exe", "CabinetWClass", ""))
            .unwrap();
        assert!(effect.float && !effect.ignore);
    }

    #[test]
    fn reports_invalid_rules() {
        let mut no_effect = rule(Some("a.exe"), None, None);
        no_effect.float = false;
        let errors = Rules::compile(&[
            rule(None, None, None),
            no_effect,
            rule(Some("("), None, None),
            RuleConfig {
                exe: Some("a.exe".into()),
                zone: Some(0),
                ..Default::default()
            },
        ])
        .unwrap_err();
        assert_eq!(errors.len(), 4);
        assert!(errors[2].starts_with("rule 3"));
    }
}
