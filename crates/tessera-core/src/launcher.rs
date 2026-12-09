//! The app launcher's search: how well an app's name or an open window's
//! title matches what was typed, what was picked before (`launcher.json`),
//! and command lines after `>`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// At most this many results are shown; `Ctrl+1` to `Ctrl+9` pick them.
pub const MAX_RESULTS: usize = 9;
/// Text typed before a command line, as in the Run dialog.
pub const COMMAND_PREFIX: char = '>';
/// Entries kept in the history; the least recently used go first.
const MAX_APPS: usize = 500;
const MAX_QUERIES: usize = 500;
/// The app picked last for exactly this text comes first.
const PICKED_BONUS: i32 = 2000;
/// A window matching as well as an app comes after it: the app's entry
/// already switches to its window.
const WINDOW_PENALTY: i32 = 50;

/// An app the launcher can start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// What starts it: `shell:AppsFolder\<id>`; also its key in the history.
    pub id: String,
    pub name: String,
    /// File name of its program without `.exe`, e.g. `code` for Visual
    /// Studio Code; matched like the name, but counts a little less.
    pub program: Option<String>,
}

/// An open window the launcher can switch to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenWindow {
    pub title: String,
    /// Name of its app, or its program; matched like the title, but counts
    /// a little less.
    pub app: Option<String>,
    /// It is the only window of this app (index into the apps): if the
    /// app is found further up, the window is left out, since the app's
    /// entry switches to it.
    pub only_of: Option<usize>,
}

/// A result of the search, as an index into the apps or the windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    App(usize),
    Window(usize),
}

/// How often and when apps were started from the launcher, and which app
/// was picked for which text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    pub apps: BTreeMap<String, Usage>,
    /// Typed text (lowercase) → the app picked for it last.
    pub queries: BTreeMap<String, Picked>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub count: u32,
    /// Seconds since 1970.
    pub last: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picked {
    pub app: String,
    pub last: u64,
}

impl History {
    /// `app` was started for `query` at `now` (seconds since 1970).
    pub fn record(&mut self, query: &str, app: &str, now: u64) {
        let usage = self.apps.entry(app.to_owned()).or_default();
        usage.count = usage.count.saturating_add(1);
        usage.last = now;
        let query = normalize(query);
        if !query.is_empty() {
            self.queries.insert(
                query,
                Picked {
                    app: app.to_owned(),
                    last: now,
                },
            );
        }
        prune(&mut self.apps, MAX_APPS, |u| u.last);
        prune(&mut self.queries, MAX_QUERIES, |p| p.last);
    }

    /// Extra points for apps started often and recently.
    fn boost(&self, app: &str, now: u64) -> i32 {
        let Some(usage) = self.apps.get(app) else {
            return 0;
        };
        let age = now.saturating_sub(usage.last);
        let recency = match age {
            0..=86_400 => 60,
            86_401..=604_800 => 30,
            604_801..=2_592_000 => 10,
            _ => 0,
        };
        usage.count.min(30) as i32 * 8 + recency
    }
}

/// Drops the oldest entries beyond `max`.
fn prune<V>(map: &mut BTreeMap<String, V>, max: usize, last: impl Fn(&V) -> u64) {
    if map.len() <= max {
        return;
    }
    let mut ages: Vec<u64> = map.values().map(&last).collect();
    ages.sort_unstable();
    let cutoff = ages[map.len() - max];
    map.retain(|_, v| last(v) >= cutoff);
    // Equal times at the cutoff: drop the rest by name.
    while map.len() > max {
        let Some(oldest) = map
            .iter()
            .filter(|(_, v)| last(v) == cutoff)
            .map(|(k, _)| k.clone())
            .next()
        else {
            break;
        };
        map.remove(&oldest);
    }
}

fn normalize(query: &str) -> String {
    query.trim().to_lowercase()
}

/// The apps to show for `query`, best first, as indexes into `apps`. With
/// nothing typed: the apps started most often and most recently.
pub fn rank(query: &str, apps: &[App], history: &History, now: u64) -> Vec<usize> {
    rank_with_windows(query, apps, &[], history, now)
        .into_iter()
        .filter_map(|hit| match hit {
            Hit::App(i) => Some(i),
            Hit::Window(_) => None,
        })
        .collect()
}

/// Apps and open windows to show for `query`, best first. Windows are
/// found by their title or their app; they are only searched once
/// something is typed. Equal windows keep their order in `windows`.
pub fn rank_with_windows(
    query: &str,
    apps: &[App],
    windows: &[OpenWindow],
    history: &History,
    now: u64,
) -> Vec<Hit> {
    let query = normalize(query);
    let picked = history.queries.get(&query).map(|p| p.app.as_str());
    let named = |name: &str, other: Option<&str>| {
        let by_name = match_score(&query, name);
        let by_other = other.and_then(|o| match_score(&query, o)).map(|s| s - 100);
        by_name.max(by_other)
    };
    let mut scored: Vec<(i32, Hit)> = apps
        .iter()
        .enumerate()
        .filter_map(|(i, app)| {
            let score = if query.is_empty() {
                let boost = history.boost(&app.id, now);
                (boost > 0).then_some(boost)?
            } else {
                let base = named(&app.name, app.program.as_deref())?;
                let bonus = if picked == Some(app.id.as_str()) {
                    PICKED_BONUS
                } else {
                    0
                };
                base + bonus + history.boost(&app.id, now)
            };
            Some((score, Hit::App(i)))
        })
        .collect();
    if !query.is_empty() {
        scored.extend(windows.iter().enumerate().filter_map(|(i, window)| {
            let base = named(&window.title, window.app.as_deref())?;
            Some((base - WINDOW_PENALTY, Hit::Window(i)))
        }));
    }
    // Equal scores: apps before windows; apps with shorter names first,
    // then alphabetically; windows in their given order.
    scored.sort_by(|(sa, a), (sb, b)| {
        sb.cmp(sa).then_with(|| match (a, b) {
            (Hit::App(a), Hit::App(b)) => apps[*a]
                .name
                .len()
                .cmp(&apps[*b].name.len())
                .then_with(|| apps[*a].name.cmp(&apps[*b].name)),
            (Hit::App(_), Hit::Window(_)) => std::cmp::Ordering::Less,
            (Hit::Window(_), Hit::App(_)) => std::cmp::Ordering::Greater,
            (Hit::Window(a), Hit::Window(b)) => a.cmp(b),
        })
    });
    let mut found = Vec::new();
    for (_, hit) in scored {
        if let Hit::Window(i) = hit
            && windows[i]
                .only_of
                .is_some_and(|app| found.contains(&Hit::App(app)))
        {
            continue;
        }
        found.push(hit);
        if found.len() == MAX_RESULTS {
            break;
        }
    }
    found
}

/// How well `text` matches the lowercase `query`; `None`: not at all.
/// From best to worst: the whole name, its beginning, the beginning of a
/// word, the initials (`vsc` → Visual Studio Code), several words each
/// beginning a word (`stu cod`), anywhere, the letters in order.
pub fn match_score(query: &str, text: &str) -> Option<i32> {
    let text = text.to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    if text == query {
        return Some(1000);
    }
    let length_penalty = (text.chars().count() as i32 - query.chars().count() as i32).clamp(0, 50);
    if text.starts_with(query) {
        return Some(900 - length_penalty);
    }
    let words: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if let Some(index) = words.iter().position(|w| w.starts_with(query)) {
        return Some(800 - (index as i32 * 10).min(50) - length_penalty);
    }
    let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
    if query.chars().count() >= 2 && initials.starts_with(query) {
        return Some(750 - length_penalty);
    }
    let parts: Vec<&str> = query.split_whitespace().collect();
    if parts.len() > 1 && parts.iter().all(|p| words.iter().any(|w| w.starts_with(p))) {
        return Some(700 - length_penalty);
    }
    if let Some(at) = text.find(query) {
        return Some(600 - (text[..at].chars().count() as i32).min(50));
    }
    subsequence(query, &text).map(|gaps| 300 - gaps.min(200))
}

/// The letters of `query` (spaces ignored) appear in `text` in order: the
/// number of letters skipped between them.
fn subsequence(query: &str, text: &str) -> Option<i32> {
    let mut chars = text.chars();
    let mut gaps = 0;
    let mut started = false;
    for q in query.chars().filter(|c| !c.is_whitespace()) {
        loop {
            let c = chars.next()?;
            if c == q {
                started = true;
                break;
            }
            if started {
                gaps += 1;
            }
        }
    }
    Some(gaps)
}

/// The command line after `>`, if the text is one (spaces before it are
/// allowed); empty while nothing follows.
pub fn command_line(query: &str) -> Option<&str> {
    query
        .trim_start()
        .strip_prefix(COMMAND_PREFIX)
        .map(str::trim)
}

/// Program and parameters of a command line: the program in quotes or up
/// to the first space. `None` for an empty line.
pub fn split_command(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let (program, rest) = match line.strip_prefix('"') {
        Some(quoted) => match quoted.find('"') {
            Some(end) => (&quoted[..end], &quoted[end + 1..]),
            None => (quoted, ""),
        },
        None => match line.find(char::is_whitespace) {
            Some(end) => (&line[..end], &line[end..]),
            None => (line, ""),
        },
    };
    let program = program.trim();
    (!program.is_empty()).then_some((program, rest.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, name: &str, program: Option<&str>) -> App {
        App {
            id: id.into(),
            name: name.into(),
            program: program.map(Into::into),
        }
    }

    fn apps() -> Vec<App> {
        vec![
            app("vscode", "Visual Studio Code", Some("code")),
            app("vs", "Visual Studio 2022", Some("devenv")),
            app("term", "Terminal", None),
            app("teams", "Microsoft Teams", None),
            app("calc", "Rechner", None),
            app("notepad", "Notepad++", Some("notepad++")),
            app("edge", "Microsoft Edge", Some("msedge")),
        ]
    }

    fn names(apps: &[App], ranked: &[usize]) -> Vec<String> {
        ranked.iter().map(|&i| apps[i].name.clone()).collect()
    }

    #[test]
    fn match_kinds_are_ordered() {
        let exact = match_score("terminal", "Terminal").unwrap();
        let start = match_score("term", "Terminal").unwrap();
        let word = match_score("code", "Visual Studio Code").unwrap();
        let initials = match_score("vsc", "Visual Studio Code").unwrap();
        let words = match_score("stu cod", "Visual Studio Code").unwrap();
        let inside = match_score("udio", "Visual Studio Code").unwrap();
        let letters = match_score("vscd", "Visual Studio Code").unwrap();
        assert!(exact > start && start > word && word > initials);
        assert!(initials > words && words > inside && inside > letters);
        assert_eq!(match_score("xyz", "Terminal"), None);
    }

    #[test]
    fn ranks_by_match_then_shorter_name() {
        let apps = apps();
        let history = History::default();
        // Same match and length: alphabetically.
        let ranked = rank("vis", &apps, &history, 0);
        assert_eq!(
            names(&apps, &ranked),
            ["Visual Studio 2022", "Visual Studio Code"]
        );
        assert_eq!(
            names(&apps, &rank("code", &apps, &history, 0))[0],
            "Visual Studio Code"
        );
        assert_eq!(names(&apps, &rank("te", &apps, &history, 0))[0], "Terminal");
        // By program name.
        assert_eq!(
            names(&apps, &rank("msedge", &apps, &history, 0)),
            ["Microsoft Edge"]
        );
    }

    #[test]
    fn the_app_picked_for_a_query_comes_first() {
        let apps = apps();
        let mut history = History::default();
        history.record("te", "teams", 100);
        assert_eq!(
            names(&apps, &rank("te", &apps, &history, 200))[0],
            "Microsoft Teams"
        );
        // Only for exactly that text.
        assert_eq!(
            names(&apps, &rank("ter", &apps, &history, 200))[0],
            "Terminal"
        );
        assert_eq!(
            names(&apps, &rank(" TE ", &apps, &history, 200))[0],
            "Microsoft Teams"
        );
    }

    #[test]
    fn empty_query_lists_used_apps_by_frequency() {
        let apps = apps();
        let mut history = History::default();
        assert!(rank("", &apps, &history, 0).is_empty());
        history.record("", "calc", 10);
        history.record("", "edge", 10);
        history.record("", "edge", 10);
        assert_eq!(
            names(&apps, &rank("", &apps, &history, 10)),
            ["Microsoft Edge", "Rechner"]
        );
    }

    fn window(title: &str, app: Option<&str>, only_of: Option<usize>) -> OpenWindow {
        OpenWindow {
            title: title.into(),
            app: app.map(Into::into),
            only_of,
        }
    }

    #[test]
    fn windows_are_found_by_title_and_app() {
        let apps = apps();
        let history = History::default();
        let windows = vec![
            window("Invoice 2026.pdf - Acrobat", Some("Acrobat"), None),
            window("Notes - Obsidian", Some("Obsidian"), None),
        ];
        let ranked = rank_with_windows("invoice", &apps, &windows, &history, 0);
        assert_eq!(ranked, [Hit::Window(0)]);
        // By the app as well, but after an app that matches as well.
        assert_eq!(
            rank_with_windows("obsidian", &apps, &windows, &history, 0),
            [Hit::Window(1)]
        );
        let windows = vec![window("Terminal", Some("Terminal"), None)];
        assert_eq!(
            rank_with_windows("terminal", &apps, &windows, &history, 0),
            [Hit::App(2), Hit::Window(0)]
        );
        // Nothing typed: only apps.
        let mut history = History::default();
        history.record("", "term", 10);
        assert_eq!(
            rank_with_windows("", &apps, &windows, &history, 10),
            [Hit::App(2)]
        );
    }

    #[test]
    fn the_only_window_of_a_found_app_is_left_out() {
        let apps = apps();
        let history = History::default();
        let windows = vec![
            window("Terminal", Some("Terminal"), Some(2)),
            window("PowerShell", Some("Terminal"), None),
        ];
        assert_eq!(
            rank_with_windows("terminal", &apps, &windows, &history, 0),
            [Hit::App(2), Hit::Window(1)]
        );
        // Found only by its title: listed.
        let windows = vec![window("build log", Some("Terminal"), Some(2))];
        assert_eq!(
            rank_with_windows("build", &apps, &windows, &history, 0),
            [Hit::Window(0)]
        );
    }

    #[test]
    fn history_drops_the_oldest_entries() {
        let mut history = History::default();
        for i in 0..(MAX_APPS as u64 + 5) {
            history.record(&format!("q{i}"), &format!("app{i}"), i);
        }
        assert_eq!(history.apps.len(), MAX_APPS);
        assert_eq!(history.queries.len(), MAX_QUERIES);
        assert!(!history.apps.contains_key("app0"));
        assert!(history.apps.contains_key(&format!("app{}", MAX_APPS + 4)));
    }

    #[test]
    fn history_roundtrips_and_tolerates_missing_fields() {
        let mut history = History::default();
        history.record("te", "term", 5);
        let json = serde_json::to_string(&history).unwrap();
        assert_eq!(serde_json::from_str::<History>(&json).unwrap(), history);
        assert_eq!(
            serde_json::from_str::<History>("{}").unwrap(),
            History::default()
        );
    }

    #[test]
    fn recognizes_command_lines() {
        assert_eq!(command_line("> notepad x.txt"), Some("notepad x.txt"));
        assert_eq!(command_line("  >cmd"), Some("cmd"));
        assert_eq!(command_line(">"), Some(""));
        assert_eq!(command_line("note"), None);
    }

    #[test]
    fn splits_program_and_parameters() {
        assert_eq!(split_command("notepad x.txt"), Some(("notepad", "x.txt")));
        assert_eq!(
            split_command(r#""C:\Program Files\App\app.exe" -a "b c""#),
            Some((r"C:\Program Files\App\app.exe", r#"-a "b c""#))
        );
        assert_eq!(split_command("  calc  "), Some(("calc", "")));
        assert_eq!(split_command(r#""unclosed"#), Some(("unclosed", "")));
        assert_eq!(split_command("   "), None);
        assert_eq!(split_command(r#""" x"#), None);
    }
}
