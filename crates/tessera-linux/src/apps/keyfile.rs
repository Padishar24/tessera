//! The key file format of freedesktop.org (`.desktop` files, `index.theme`
//! of icon themes, GTK's `settings.ini`): `[Group]` headers, `Key=Value`
//! lines, `#` comments, and localized keys like `Name[de]`.
//!
//! Written here instead of taken from a crate: the format is small, and the
//! few rules that matter (first group wins, escapes, lists) are easier to
//! check in a page of code with its tests than in a dependency.

/// One `[Group]` with its entries in file order: the key as written
/// (`Name[de]` included) and the raw value, still escaped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Group<'a> {
    pub name: &'a str,
    pub entries: Vec<(&'a str, &'a str)>,
}

impl<'a> Group<'a> {
    /// The raw value of `key`. A key that is there twice (invalid) counts
    /// with its first value.
    pub fn get(&self, key: &str) -> Option<&'a str> {
        self.entries
            .iter()
            .find_map(|&(k, v)| (k == key).then_some(v))
    }

    /// The value of `key` for the first of `locales` it is translated to
    /// (see [`locale_variants`]), else the untranslated one.
    pub fn localized(&self, key: &str, locales: &[String]) -> Option<&'a str> {
        locales
            .iter()
            .find_map(|locale| self.get(&format!("{key}[{locale}]")))
            .or_else(|| self.get(key))
    }

    /// `true`/`false` (and the `1`/`0` of old files); `false` when missing.
    pub fn flag(&self, key: &str) -> bool {
        matches!(self.get(key).map(str::trim), Some("true" | "1"))
    }
}

/// The groups of a key file, in file order. Lines before the first group
/// and lines that are neither a header nor `Key=Value` are ignored, so a
/// broken line costs that line, not the file.
pub(crate) fn parse(text: &str) -> Vec<Group<'_>> {
    let mut groups: Vec<Group> = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[') {
            if let Some(name) = name.trim_end().strip_suffix(']') {
                groups.push(Group {
                    name,
                    entries: Vec::new(),
                });
            }
            continue;
        }
        if let (Some(group), Some((key, value))) = (groups.last_mut(), line.split_once('=')) {
            // Spaces around `=` are allowed; spaces inside the value are
            // part of it.
            group.entries.push((key.trim_end(), value.trim_start()));
        }
    }
    groups
}

/// The first group named `name`.
pub(crate) fn group<'a>(groups: &[Group<'a>], name: &str) -> Option<Group<'a>> {
    groups.iter().find(|g| g.name == name).cloned()
}

/// A string value with its escapes resolved: `\s` space, `\n` newline, `\t`
/// tab, `\r` carriage return, `\\` backslash. Other backslashes stay as they
/// are, as `Exec` quoting has escapes of its own (see `exec`).
pub(crate) fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// A list value (`a;b;c;`): split at `;` but not at `\;`, without empty
/// items, each unescaped. Also takes `,`-separated lists like `Inherits` of
/// `index.theme` when `separator` is `,`.
pub(crate) fn list(value: &str, separator: char) -> Vec<String> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(next) if next == separator => current.push(next),
                Some(next) => {
                    current.push('\\');
                    current.push(next);
                }
                None => current.push('\\'),
            }
        } else if c == separator {
            items.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    items.push(current);
    items
        .into_iter()
        .map(|item| unescape(item.trim()))
        .filter(|item| !item.is_empty())
        .collect()
}

/// The locale names to look translated keys up by, best first, for a POSIX
/// locale `lang_COUNTRY.ENCODING@MODIFIER` as the Desktop Entry spec orders
/// them: `lang_COUNTRY@MODIFIER`, `lang_COUNTRY`, `lang@MODIFIER`, `lang`.
/// The encoding never counts. Empty for `C` and `POSIX`, which mean
/// "untranslated".
pub(crate) fn locale_variants(locale: &str) -> Vec<String> {
    let (rest, modifier) = match locale.split_once('@') {
        Some((rest, modifier)) => (rest, Some(modifier)),
        None => (locale, None),
    };
    let rest = rest.split('.').next().unwrap_or_default();
    let (lang, country) = match rest.split_once('_') {
        Some((lang, country)) => (lang, Some(country)),
        None => (rest, None),
    };
    if lang.is_empty() || lang == "C" || lang == "POSIX" {
        return Vec::new();
    }
    let mut variants = Vec::new();
    if let (Some(country), Some(modifier)) = (country, modifier) {
        variants.push(format!("{lang}_{country}@{modifier}"));
    }
    if let Some(country) = country {
        variants.push(format!("{lang}_{country}"));
    }
    if let Some(modifier) = modifier {
        variants.push(format!("{lang}@{modifier}"));
    }
    variants.push(lang.to_owned());
    variants
}

/// The locale names of the user's language for messages (`LC_ALL`, else
/// `LC_MESSAGES`, else `LANG`, as POSIX orders them), see
/// [`locale_variants`].
pub(crate) fn current_locales() -> Vec<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
        .map(|locale| locale_variants(&locale))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
# comment
ignored=before any group
[Desktop Entry]
Name = Files
Name[de]=Dateien
Exec=nautilus --new-window %U
NoDisplay=true
broken line
[Desktop Action new-window]
Name=New Window
";

    #[test]
    fn parses_groups_keys_and_values() {
        let groups = parse(SAMPLE);
        assert_eq!(groups.len(), 2);
        let entry = group(&groups, "Desktop Entry").unwrap();
        assert_eq!(entry.get("Name"), Some("Files"));
        assert_eq!(entry.get("Exec"), Some("nautilus --new-window %U"));
        assert_eq!(entry.get("ignored"), None);
        assert!(entry.flag("NoDisplay"));
        assert!(!entry.flag("Hidden"));
        let action = group(&groups, "Desktop Action new-window").unwrap();
        assert_eq!(action.get("Name"), Some("New Window"));
    }

    #[test]
    fn localized_prefers_the_best_translation() {
        let groups = parse(SAMPLE);
        let entry = group(&groups, "Desktop Entry").unwrap();
        let de = locale_variants("de_DE.UTF-8");
        assert_eq!(entry.localized("Name", &de), Some("Dateien"));
        let fr = locale_variants("fr_FR.UTF-8");
        assert_eq!(entry.localized("Name", &fr), Some("Files"));
        assert_eq!(entry.localized("Name", &[]), Some("Files"));
    }

    #[test]
    fn locale_variants_follow_the_spec_order() {
        assert_eq!(
            locale_variants("sr_RS.UTF-8@latin"),
            ["sr_RS@latin", "sr_RS", "sr@latin", "sr"]
        );
        assert_eq!(locale_variants("de_AT"), ["de_AT", "de"]);
        assert_eq!(locale_variants("en"), ["en"]);
        assert!(locale_variants("C.UTF-8").is_empty());
        assert!(locale_variants("POSIX").is_empty());
        assert!(locale_variants("").is_empty());
    }

    #[test]
    fn unescape_resolves_string_escapes() {
        assert_eq!(unescape(r"a\sb\tc\\d"), "a b\tc\\d");
        // `Exec` quoting escapes stay for the `Exec` parser.
        assert_eq!(unescape(r#"say \"hi\""#), r#"say \"hi\""#);
        assert_eq!(unescape("trailing\\"), "trailing\\");
    }

    #[test]
    fn list_splits_at_unescaped_separators() {
        assert_eq!(list("GNOME;KDE;", ';'), ["GNOME", "KDE"]);
        assert_eq!(list(r"a\;b;c", ';'), ["a;b", "c"]);
        assert_eq!(list("Pop, hicolor", ','), ["Pop", "hicolor"]);
        assert!(list("", ';').is_empty());
    }
}
