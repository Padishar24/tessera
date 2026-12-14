//! The `[Desktop Entry]` group of a `.desktop` file, as far as the launcher
//! needs it: what the app is called, what it starts, which icon it shows,
//! and whether it is listed at all.

use super::keyfile::{self, Group};

/// An application's desktop entry (`Type=Application`); string values are
/// unescaped.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct DesktopEntry {
    /// `Name`, translated to the user's language if it can be.
    pub name: String,
    /// The command line, still with its quoting and field codes (see
    /// [`exec`](super::exec)).
    pub exec: Option<String>,
    /// A program that must be installed for the entry to count.
    pub try_exec: Option<String>,
    /// An icon name of the icon theme, or the path of an image.
    pub icon: Option<String>,
    /// The working directory to start it in.
    pub path: Option<String>,
    /// Not listed in menus (but valid, e.g. for opening files).
    pub no_display: bool,
    /// Deleted: as if the file was not there.
    pub hidden: bool,
    pub only_show_in: Vec<String>,
    pub not_show_in: Vec<String>,
    /// Runs in a terminal.
    pub terminal: bool,
    /// The window class (app_id) its windows have, if not the file name.
    pub startup_wm_class: Option<String>,
}

impl DesktopEntry {
    /// The desktop entry of a `.desktop` file's text, with names translated
    /// for `locales` (see [`keyfile::locale_variants`]). `None` if it is no
    /// application (a link, a folder, a broken file) or has no name.
    pub fn parse(text: &str, locales: &[String]) -> Option<Self> {
        let groups = keyfile::parse(text);
        let group = keyfile::group(&groups, "Desktop Entry")?;
        if group.get("Type").map(str::trim) != Some("Application") {
            return None;
        }
        let string = |key: &str| string(&group, key);
        let name = group
            .localized("Name", locales)
            .map(keyfile::unescape)
            .filter(|n| !n.trim().is_empty())?;
        Some(Self {
            name,
            exec: string("Exec"),
            try_exec: string("TryExec"),
            icon: group
                .localized("Icon", locales)
                .map(keyfile::unescape)
                .filter(|s| !s.trim().is_empty()),
            path: string("Path"),
            no_display: group.flag("NoDisplay"),
            hidden: group.flag("Hidden"),
            only_show_in: group
                .get("OnlyShowIn")
                .map(|v| keyfile::list(v, ';'))
                .unwrap_or_default(),
            not_show_in: group
                .get("NotShowIn")
                .map(|v| keyfile::list(v, ';'))
                .unwrap_or_default(),
            terminal: group.flag("Terminal"),
            startup_wm_class: string("StartupWMClass"),
        })
    }

    /// Whether the entry is meant for the desktop that is one of `desktops`
    /// (`XDG_CURRENT_DESKTOP`, see [`current_desktops`]): not in
    /// `NotShowIn`, and in `OnlyShowIn` if it has that. Without a known
    /// desktop, entries only for certain desktops do not count.
    pub fn shown_in(&self, desktops: &[String]) -> bool {
        let named = |list: &[String]| {
            list.iter()
                .any(|d| desktops.iter().any(|c| c.eq_ignore_ascii_case(d)))
        };
        if named(&self.not_show_in) {
            return false;
        }
        self.only_show_in.is_empty() || named(&self.only_show_in)
    }

    /// Whether the launcher lists it: not deleted, not hidden from menus,
    /// meant for this desktop, and able to start something.
    pub fn listed(&self, desktops: &[String]) -> bool {
        !self.hidden && !self.no_display && self.exec.is_some() && self.shown_in(desktops)
    }
}

fn string(group: &Group, key: &str) -> Option<String> {
    group
        .get(key)
        .map(keyfile::unescape)
        .filter(|s| !s.trim().is_empty())
}

/// The names of the desktop environment in use (`XDG_CURRENT_DESKTOP`,
/// colon-separated, e.g. `pop:COSMIC`).
pub(crate) fn current_desktops() -> Vec<String> {
    desktops_from(std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref())
}

fn desktops_from(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or_default()
        .split(':')
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIREFOX: &str = "\
[Desktop Entry]
Version=1.0
Type=Application
Name=Firefox Web Browser
Name[de]=Firefox-Webbrowser
GenericName=Web Browser
Exec=firefox %u
TryExec=firefox
Icon=firefox
Terminal=false
StartupWMClass=firefox
Path=/tmp/some\\sdir

[Desktop Action new-window]
Name=Open a New Window
Exec=firefox -new-window
";

    fn de() -> Vec<String> {
        keyfile::locale_variants("de_DE.UTF-8")
    }

    #[test]
    fn parses_an_application() {
        let entry = DesktopEntry::parse(FIREFOX, &de()).unwrap();
        assert_eq!(entry.name, "Firefox-Webbrowser");
        assert_eq!(entry.exec.as_deref(), Some("firefox %u"));
        assert_eq!(entry.try_exec.as_deref(), Some("firefox"));
        assert_eq!(entry.icon.as_deref(), Some("firefox"));
        assert_eq!(entry.path.as_deref(), Some("/tmp/some dir"));
        assert_eq!(entry.startup_wm_class.as_deref(), Some("firefox"));
        assert!(!entry.terminal && !entry.no_display && !entry.hidden);
        assert!(entry.listed(&[]));
        // The untranslated name without a matching locale.
        let entry = DesktopEntry::parse(FIREFOX, &[]).unwrap();
        assert_eq!(entry.name, "Firefox Web Browser");
    }

    #[test]
    fn only_applications_with_a_name_count() {
        let link = "[Desktop Entry]\nType=Link\nName=Docs\nURL=https://example.com\n";
        assert_eq!(DesktopEntry::parse(link, &[]), None);
        let nameless = "[Desktop Entry]\nType=Application\nExec=x\n";
        assert_eq!(DesktopEntry::parse(nameless, &[]), None);
        let other_group = "[Something]\nType=Application\nName=X\n";
        assert_eq!(DesktopEntry::parse(other_group, &[]), None);
    }

    #[test]
    fn hidden_no_display_and_exec_less_entries_are_not_listed() {
        let base = "[Desktop Entry]\nType=Application\nName=X\nExec=x\n";
        assert!(DesktopEntry::parse(base, &[]).unwrap().listed(&[]));
        for extra in ["NoDisplay=true\n", "Hidden=true\n"] {
            let text = format!("{base}{extra}");
            assert!(!DesktopEntry::parse(&text, &[]).unwrap().listed(&[]));
        }
        let no_exec = "[Desktop Entry]\nType=Application\nName=X\nDBusActivatable=true\n";
        assert!(!DesktopEntry::parse(no_exec, &[]).unwrap().listed(&[]));
    }

    #[test]
    fn show_in_follows_the_current_desktops() {
        let text = "[Desktop Entry]\nType=Application\nName=X\nExec=x\nOnlyShowIn=COSMIC;\n";
        let entry = DesktopEntry::parse(text, &[]).unwrap();
        assert!(entry.shown_in(&desktops_from(Some("pop:COSMIC"))));
        assert!(!entry.shown_in(&desktops_from(Some("river"))));
        assert!(!entry.shown_in(&desktops_from(None)));

        let text = "[Desktop Entry]\nType=Application\nName=X\nExec=x\nNotShowIn=GNOME;KDE;\n";
        let entry = DesktopEntry::parse(text, &[]).unwrap();
        assert!(!entry.shown_in(&desktops_from(Some("KDE"))));
        assert!(entry.shown_in(&desktops_from(Some("COSMIC"))));
        assert!(entry.shown_in(&desktops_from(None)));
    }

    #[test]
    fn desktops_are_colon_separated() {
        assert_eq!(desktops_from(Some("pop:COSMIC")), ["pop", "COSMIC"]);
        assert!(desktops_from(Some("")).is_empty());
    }
}
