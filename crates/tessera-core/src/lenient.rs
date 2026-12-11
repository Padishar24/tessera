//! Reading TOML files that a newer version of Tessera may have written.
//!
//! Options this version does not know are left out, and so are values it
//! does not understand (the option keeps its default then); each one
//! becomes a warning instead of making the whole file invalid. An entry of
//! a list (`[[rules]]`, `[[monitors]]`, …) with such an option is left out
//! as a whole: without the option it could mean something else, e.g. a rule
//! that matches more windows. Lists named in [`Policy`] keep the entry and
//! lose only the option. Syntax errors stay errors.

use std::fmt;

use serde::de::DeserializeOwned;

/// Which lists keep an entry that has an option this version does not
/// understand, by their path, e.g. `privacy.windows`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Policy<'a> {
    /// Entries with an unknown option keep the rest.
    pub keep_on_unknown: &'a [&'a str],
    /// Entries with a value that cannot be read keep the rest.
    pub keep_on_bad_value: &'a [&'a str],
}

/// A step on the way to a value in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Key(String),
    Index(usize),
}

/// Where in the file, e.g. `taskbar.zone_mode_buttons` or `rules[2].monitor`
/// (entries counted from 1, as people do).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Path(Vec<Step>);

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, step) in self.0.iter().enumerate() {
            match step {
                Step::Key(key) => {
                    if i > 0 {
                        f.write_str(".")?;
                    }
                    let plain = !key.is_empty()
                        && key
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
                    if plain {
                        f.write_str(key)?;
                    } else {
                        write!(f, "\"{key}\"")?;
                    }
                }
                Step::Index(index) => write!(f, "[{}]", index + 1)?,
            }
        }
        Ok(())
    }
}

impl Path {
    fn from_ignored(path: &serde_ignored::Path<'_>) -> Self {
        fn walk(path: &serde_ignored::Path<'_>, steps: &mut Vec<Step>) {
            use serde_ignored::Path as P;
            match path {
                P::Root => {}
                P::Seq { parent, index } => {
                    walk(parent, steps);
                    steps.push(Step::Index(*index));
                }
                P::Map { parent, key } => {
                    walk(parent, steps);
                    steps.push(Step::Key(key.clone()));
                }
                P::Some { parent } | P::NewtypeStruct { parent } | P::NewtypeVariant { parent } => {
                    walk(parent, steps)
                }
            }
        }
        let mut steps = Vec::new();
        walk(path, &mut steps);
        Self(steps)
    }

    /// `None` if a step is not known (nothing that could be left out).
    fn from_tracked(path: &serde_path_to_error::Path) -> Option<Self> {
        use serde_path_to_error::Segment;
        let mut steps = Vec::new();
        for segment in path.iter() {
            match segment {
                Segment::Seq { index } => steps.push(Step::Index(*index)),
                Segment::Map { key } => steps.push(Step::Key(key.clone())),
                Segment::Enum { .. } => {}
                Segment::Unknown => return None,
            }
        }
        Some(Self(steps))
    }

    /// The list entry the path leads into, unless that list keeps its
    /// entries (`keep`): then the path itself. `None`: the whole file.
    fn to_leave_out(&self, keep: &[&str]) -> Option<Self> {
        if self.0.is_empty() {
            return None;
        }
        let Some(at) = self.0.iter().position(|s| matches!(s, Step::Index(_))) else {
            return Some(self.clone());
        };
        let list = Self(self.0[..at].to_vec()).to_string();
        if keep.contains(&list.as_str()) && at + 1 < self.0.len() {
            Some(self.clone())
        } else {
            Some(Self(self.0[..=at].to_vec()))
        }
    }

    fn is_entry(&self) -> bool {
        matches!(self.0.last(), Some(Step::Index(_)))
    }

    /// Removes what the path leads to; false if it is not there.
    fn remove_from(&self, table: &mut toml::Table) -> bool {
        fn remove_in(value: &mut toml::Value, steps: &[Step]) -> bool {
            match (value, steps) {
                (toml::Value::Table(t), [Step::Key(k)]) => t.remove(k).is_some(),
                (toml::Value::Array(a), [Step::Index(i)]) if *i < a.len() => {
                    a.remove(*i);
                    true
                }
                (toml::Value::Table(t), [Step::Key(k), rest @ ..]) => {
                    t.get_mut(k).is_some_and(|v| remove_in(v, rest))
                }
                (toml::Value::Array(a), [Step::Index(i), rest @ ..]) => {
                    a.get_mut(*i).is_some_and(|v| remove_in(v, rest))
                }
                _ => false,
            }
        }
        let mut root = toml::Value::Table(std::mem::take(table));
        let removed = remove_in(&mut root, &self.0);
        if let toml::Value::Table(t) = root {
            *table = t;
        }
        removed
    }
}

/// Reads `text` like `toml::from_str`, but leaves out what this version does
/// not understand (see the module); returns what was left out, one warning
/// each.
pub fn from_str<T: DeserializeOwned>(
    text: &str,
    policy: Policy<'_>,
) -> Result<(T, Vec<String>), toml::de::Error> {
    // Syntax errors with their line, as before.
    let mut table: toml::Table = toml::from_str(text)?;
    let mut warnings = Vec::new();
    // Each round leaves out at least one thing; a file has only so many.
    for _ in 0..256 {
        let mut track = serde_path_to_error::Track::new();
        let mut unknown: Vec<Path> = Vec::new();
        let tracked =
            serde_path_to_error::Deserializer::new(toml::Value::Table(table.clone()), &mut track);
        let result: Result<T, _> =
            serde_ignored::deserialize(tracked, |path| unknown.push(Path::from_ignored(&path)));
        match result {
            Ok(value) => {
                // Unknown options in list entries: the entries go.
                let mut entries: Vec<(Path, Path)> = unknown
                    .iter()
                    .filter_map(|path| {
                        let out = path.to_leave_out(policy.keep_on_unknown)?;
                        out.is_entry().then(|| (out, path.clone()))
                    })
                    .collect();
                if entries.is_empty() {
                    warnings.extend(
                        unknown
                            .iter()
                            .map(|path| format!("`{path}` is not known to this version: ignored")),
                    );
                    return Ok((value, warnings));
                }
                // From the last entry on, so the indexes stay right.
                entries.sort_by(|(a, _), (b, _)| index_order(b, a));
                entries.dedup_by(|(a, _), (b, _)| a == b);
                for (entry, option) in entries {
                    if entry.remove_from(&mut table) {
                        let name = option.0[entry.0.len()..].to_vec();
                        warnings.push(format!(
                            "`{entry}` left out: `{}` is not known to this version",
                            Path(name)
                        ));
                    }
                }
            }
            Err(error) => {
                let out = Path::from_tracked(&track.path()).and_then(|path| {
                    path.to_leave_out(policy.keep_on_bad_value)
                        .map(|o| (path, o))
                });
                let Some((path, out)) = out else {
                    return Err(error);
                };
                if !out.remove_from(&mut table) {
                    return Err(error);
                }
                let message = error.message().trim_end_matches('\n');
                warnings.push(if out == path {
                    format!("`{path}`: {message}; the default is used")
                } else {
                    format!("`{out}` left out: `{path}`: {message}")
                });
            }
        }
    }
    // Not reached with a real file.
    toml::from_str(text).map(|value| (value, warnings))
}

/// The entries of `list` (0-based, ascending) that something was left out
/// of, as told by the `warnings` of [`from_str`].
pub fn touched(warnings: &[String], list: &str) -> Vec<usize> {
    let prefix = format!("`{list}[");
    let mut entries: Vec<usize> = warnings
        .iter()
        .filter_map(|w| {
            let rest = w.strip_prefix(&prefix)?;
            let number: usize = rest[..rest.find(']')?].parse().ok()?;
            number.checked_sub(1)
        })
        .collect();
    entries.sort_unstable();
    entries.dedup();
    entries
}

/// Later list entries first.
fn index_order(a: &Path, b: &Path) -> std::cmp::Ordering {
    let index = |p: &Path| match p.0.last() {
        Some(Step::Index(i)) => *i,
        _ => 0,
    };
    index(a).cmp(&index(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Default, Deserialize, PartialEq)]
    #[serde(default)]
    struct File {
        general: General,
        rules: Vec<Rule>,
        private: Vec<Rule>,
        keys: std::collections::BTreeMap<String, String>,
    }

    #[derive(Debug, Deserialize, PartialEq)]
    #[serde(default)]
    struct General {
        on: bool,
        mode: Mode,
        count: u8,
    }

    impl Default for General {
        fn default() -> Self {
            Self {
                on: true,
                mode: Mode::Two,
                count: 3,
            }
        }
    }

    #[derive(Debug, Default, Deserialize, PartialEq)]
    #[serde(rename_all = "lowercase")]
    enum Mode {
        One,
        #[default]
        Two,
    }

    #[derive(Debug, Default, Deserialize, PartialEq)]
    struct Rule {
        exe: Option<String>,
        title: Option<String>,
    }

    const POLICY: Policy<'static> = Policy {
        keep_on_unknown: &["private"],
        keep_on_bad_value: &["private"],
    };

    fn read(text: &str) -> (File, Vec<String>) {
        from_str(text, POLICY).unwrap()
    }

    #[test]
    fn a_file_this_version_understands_has_no_warnings() {
        let (file, warnings) = read(
            "[general]\non = false\nmode = \"one\"\n[[rules]]\nexe = \"a\"\n[keys]\n\"win+x\" = \"y\"\n",
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(!file.general.on);
        assert_eq!(file.general.mode, Mode::One);
        assert_eq!(file.rules.len(), 1);
    }

    #[test]
    fn unknown_options_and_sections_are_ignored() {
        let (file, warnings) = read("[general]\non = false\nnew = 1\n[later]\nx = 2\n");
        assert!(!file.general.on);
        assert_eq!(
            warnings,
            [
                "`general.new` is not known to this version: ignored",
                "`later` is not known to this version: ignored",
            ]
        );
    }

    #[test]
    fn a_value_this_version_cannot_read_falls_back_to_the_default() {
        let (file, warnings) = read("[general]\non = false\nmode = \"three\"\ncount = \"x\"\n");
        // The other options stay, the two keep their defaults.
        assert!(!file.general.on);
        assert_eq!(file.general.mode, Mode::Two);
        assert_eq!(file.general.count, 3);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        let mode = warnings.iter().find(|w| w.starts_with("`general.mode`:"));
        let mode = mode.expect("a warning for the mode");
        assert!(mode.contains("unknown variant `three`"), "{mode}");
        assert!(mode.ends_with("the default is used"), "{mode}");
        assert!(warnings.iter().any(|w| w.starts_with("`general.count`:")));
    }

    #[test]
    fn list_entries_with_unknown_options_are_left_out() {
        let (file, warnings) = read(
            "[[rules]]\nexe = \"a\"\n[[rules]]\nexe = \"b\"\nmonitor = 2\n\
             [[rules]]\nexe = \"c\"\n[[rules]]\nexe = \"d\"\nmonitor = 1\n",
        );
        let exes: Vec<_> = file.rules.iter().map(|r| r.exe.as_deref()).collect();
        assert_eq!(exes, [Some("a"), Some("c")]);
        assert_eq!(
            warnings,
            [
                "`rules[4]` left out: `monitor` is not known to this version",
                "`rules[2]` left out: `monitor` is not known to this version",
            ]
        );
        // With a value that cannot be read, too.
        let (file, warnings) = read("[[rules]]\nexe = 5\n[[rules]]\nexe = \"b\"\n");
        assert_eq!(file.rules.len(), 1);
        assert!(warnings[0].starts_with("`rules[1]` left out: `rules[1].exe`:"));
    }

    #[test]
    fn lists_that_keep_their_entries_lose_only_the_option() {
        let (file, warnings) = read("[[private]]\nexe = \"a\"\nmonitor = 2\ntitle = 5\n");
        assert_eq!(file.private.len(), 1);
        assert_eq!(file.private[0].exe.as_deref(), Some("a"));
        assert_eq!(file.private[0].title, None);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
    }

    #[test]
    fn map_entries_with_odd_values_are_left_out() {
        let (file, warnings) = read("[keys]\n\"win+x\" = \"y\"\n\"win+z\" = 5\n");
        assert_eq!(file.keys.len(), 1);
        assert!(warnings[0].starts_with("`keys.\"win+z\"`:"), "{warnings:?}");
    }

    #[test]
    fn syntax_errors_stay_errors_with_their_line() {
        let error = from_str::<File>("[general]\non = \n", POLICY).unwrap_err();
        assert!(error.span().is_some());
    }
}
