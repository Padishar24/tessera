//! The installed apps for the launcher: the XDG desktop entries
//! (`applications/*.desktop`) under `$XDG_DATA_HOME` and each folder of
//! `$XDG_DATA_DIRS`, which includes the apps Flatpak exports. Read on a
//! thread of its own, since the icons take a moment.
//!
//! An app is known by its desktop file ID (`org.gnome.Nautilus.desktop`):
//! the path of its file below `applications`, with `/` turned into `-`. A
//! file in an earlier folder hides one with the same ID in a later folder,
//! even when it is hidden itself: that is how a user removes an app from
//! the menus (a copy with `NoDisplay=true` or `Hidden=true` in
//! `~/.local/share/applications`).
//!
//! Windows are matched to their apps by the Wayland app_id (see
//! [`window_app_id`]), with an index the reading thread builds, so that the
//! main thread only looks it up.

mod entry;
mod exec;
pub(crate) mod keyfile;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use crate::icon::{self, Icon};
use crate::window::Window;

pub(crate) use entry::{DesktopEntry, current_desktops};
pub(crate) use exec::{
    Context as ExecContext, command_line, find_program, program as exec_program, terminal,
};

/// What [`App::launch_target`] starts with: [`shell::open`](crate::shell::open)
/// starts the desktop entry with the ID after it.
pub(crate) const LAUNCH_SCHEME: &str = "desktop:";

/// Folders below `applications` deeper than this are not read (they would
/// only come from a link that loops).
const MAX_DEPTH: usize = 8;

/// An app as the launcher lists it.
#[derive(Debug, Clone)]
pub struct App {
    /// The desktop file ID, e.g. `org.gnome.Nautilus.desktop`.
    pub id: String,
    pub name: String,
    /// The program its `Exec` line starts: `firefox`, `/usr/bin/steam`; for
    /// a Flatpak app its command or app ID rather than `flatpak`.
    pub target: Option<String>,
    /// `None` if it could not be read, or was not asked for.
    pub icon: Option<Icon>,
}

impl App {
    /// File name of the program, e.g. `code`.
    pub fn program(&self) -> Option<String> {
        let path = Path::new(self.target.as_deref()?);
        path.file_name().map(|s| s.to_string_lossy().into_owned())
    }

    /// What [`shell::open`](crate::shell::open) starts it with:
    /// `desktop:<id>`, which runs its `Exec` line.
    pub fn launch_target(&self) -> String {
        format!("{LAUNCH_SCHEME}{}", self.id)
    }
}

/// Reads the apps on a thread of its own and hands them to `deliver` there:
/// first without icons, which is quick, then once more with the icons (at
/// `icon_size` pixels) of the apps that are not in `known_icons`, if there
/// are any. The second argument of `deliver` tells that this was the last
/// delivery.
pub fn read_in_background(
    icon_size: u32,
    known_icons: HashSet<String>,
    deliver: impl Fn(anyhow::Result<Vec<App>>, bool) + Send + 'static,
) {
    let spawned = std::thread::Builder::new()
        .name("apps".into())
        .spawn(move || {
            let found = scan(
                &data_dirs(),
                &keyfile::current_locales(),
                &entry::current_desktops(),
                |program| find_program(program).is_some(),
            );
            *INDEX.lock().unwrap_or_else(PoisonError::into_inner) =
                Some(Arc::new(Index::new(&found)));
            let mut apps: Vec<App> = found.iter().map(Found::app).collect();
            let missing = apps.iter().any(|a| !known_icons.contains(&a.id));
            deliver(Ok(apps.clone()), !missing);
            if !missing {
                return;
            }
            // Read afresh each time, so that icons of apps installed since
            // are found.
            let themes = icon::refresh_themes();
            for (app, found) in apps.iter_mut().zip(&found) {
                if !known_icons.contains(&app.id) {
                    app.icon = found
                        .entry
                        .icon
                        .as_deref()
                        .and_then(|name| icon::load_with(&themes, name, icon_size));
                }
            }
            deliver(Ok(apps), true);
        });
    if let Err(e) = spawned {
        tracing::warn!("Could not start reading the apps: {e}");
    }
}

/// The desktop file ID of the app a window belongs to, found by the
/// window's Wayland app_id: `<app_id>.desktop`, the same ignoring case, the
/// app whose `StartupWMClass` is the app_id, or the one app whose program
/// is called like it. `None` before the apps were read.
pub fn window_app_id(window: Window) -> Option<String> {
    let app_id = window.class();
    index()?.app_of(&app_id).map(str::to_owned)
}

/// The `Icon` of the app with this desktop file ID (as the last reading
/// found it).
pub(crate) fn icon_name(id: &str) -> Option<String> {
    index()?.icons.get(id).cloned()
}

/// The `.desktop` file of the app with this ID: as the last reading found
/// it, or searched for if it is not known (yet).
pub(crate) fn entry_file(id: &str) -> Option<PathBuf> {
    if let Some(file) = index().and_then(|index| index.files.get(id).cloned()) {
        return Some(file);
    }
    data_dirs().iter().find_map(|dir| {
        desktop_files(&dir.join("applications"))
            .into_iter()
            .find_map(|(found, file)| (found == id).then_some(file))
    })
}

/// The folders with `applications` and `icons` below them, most important
/// first: `$XDG_DATA_HOME` (`~/.local/share`), then those of
/// `$XDG_DATA_DIRS` (`/usr/local/share:/usr/share`), then Flatpak's
/// exports if the session did not add them.
pub(crate) fn data_dirs() -> Vec<PathBuf> {
    data_dirs_from(
        dirs::data_dir(),
        std::env::var("XDG_DATA_DIRS").ok().as_deref(),
    )
}

fn data_dirs_from(data_home: Option<PathBuf>, data_dirs: Option<&str>) -> Vec<PathBuf> {
    let system = data_dirs
        .filter(|d| !d.trim().is_empty())
        .unwrap_or("/usr/local/share:/usr/share");
    let flatpak_user = data_home
        .as_ref()
        .map(|home| home.join("flatpak/exports/share"));
    let mut dirs: Vec<PathBuf> = Vec::new();
    // Relative paths are invalid in these variables and ignored.
    let candidates = data_home
        .into_iter()
        .chain(
            system
                .split(':')
                .filter(|d| d.starts_with('/'))
                .map(PathBuf::from),
        )
        .chain(flatpak_user)
        .chain(Some(PathBuf::from("/var/lib/flatpak/exports/share")));
    for dir in candidates {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// A desktop entry the launcher lists.
#[derive(Debug, Clone)]
struct Found {
    id: String,
    file: PathBuf,
    entry: DesktopEntry,
    /// What its `Exec` line runs.
    argv: Vec<String>,
}

impl Found {
    fn app(&self) -> App {
        App {
            id: self.id.clone(),
            name: self.entry.name.clone(),
            target: exec::program(&self.argv).map(str::to_owned),
            icon: None,
        }
    }
}

/// The listed desktop entries below `<dir>/applications` of each of
/// `dirs`, by name. `installed` tells whether the program of a `TryExec`
/// is there.
fn scan(
    dirs: &[PathBuf],
    locales: &[String],
    desktops: &[String],
    installed: impl Fn(&str) -> bool,
) -> Vec<Found> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for dir in dirs {
        for (id, file) in desktop_files(&dir.join("applications")) {
            // The first file of an ID hides the others, whatever it is.
            if !seen.insert(id.clone()) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let Some(entry) = DesktopEntry::parse(&text, locales) else {
                continue;
            };
            if !entry.listed(desktops) || entry.try_exec.as_deref().is_some_and(|p| !installed(p)) {
                continue;
            }
            let context = ExecContext {
                icon: entry.icon.as_deref(),
                name: &entry.name,
                file: file.to_str(),
            };
            let Ok(argv) = command_line(entry.exec.as_deref().unwrap_or_default(), &context) else {
                tracing::debug!("{}: unusable Exec line", file.display());
                continue;
            };
            found.push(Found {
                id,
                file,
                entry,
                argv,
            });
        }
    }
    found.sort_by_cached_key(|f| (f.entry.name.to_lowercase(), f.id.clone()));
    found
}

/// The `.desktop` files below `root` with their desktop file IDs: the path
/// below `root` with `/` as `-` (`kde/konsole.desktop` is
/// `kde-konsole.desktop`). Links are followed.
fn desktop_files(root: &Path) -> Vec<(String, PathBuf)> {
    fn walk(dir: &Path, prefix: &str, depth: usize, out: &mut Vec<(String, PathBuf)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            if meta.is_dir() && depth < MAX_DEPTH {
                walk(&path, &format!("{prefix}{name}-"), depth + 1, out);
            } else if meta.is_file() && name.ends_with(".desktop") {
                out.push((format!("{prefix}{name}"), path));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, "", 0, &mut out);
    out.sort();
    out
}

/// The listed apps, for finding the app of a window and an app's file.
#[derive(Debug, Default)]
struct Index {
    files: HashMap<String, PathBuf>,
    icons: HashMap<String, String>,
    /// Desktop file ID without `.desktop` → ID.
    exact: HashMap<String, String>,
    /// The same in lowercase.
    lower: HashMap<String, String>,
    /// `StartupWMClass` in lowercase → ID.
    wm_class: HashMap<String, String>,
    /// File name of the program in lowercase → ID; `None` if several apps
    /// start it (the app_id of their windows tells nothing then).
    program: HashMap<String, Option<String>>,
}

impl Index {
    fn new(found: &[Found]) -> Self {
        let mut index = Self::default();
        for f in found {
            let id = &f.id;
            index.files.insert(id.clone(), f.file.clone());
            if let Some(icon) = &f.entry.icon {
                index.icons.insert(id.clone(), icon.clone());
            }
            let stem = id.strip_suffix(".desktop").unwrap_or(id);
            index.exact.insert(stem.to_owned(), id.clone());
            index
                .lower
                .entry(stem.to_lowercase())
                .or_insert_with(|| id.clone());
            if let Some(class) = &f.entry.startup_wm_class {
                index
                    .wm_class
                    .entry(class.to_lowercase())
                    .or_insert_with(|| id.clone());
            }
            if let Some(program) = exec::program(&f.argv) {
                let name = program.rsplit('/').next().unwrap_or(program);
                index
                    .program
                    .entry(name.to_lowercase())
                    .and_modify(|e| *e = None)
                    .or_insert_with(|| Some(id.clone()));
            }
        }
        index
    }

    fn app_of(&self, app_id: &str) -> Option<&str> {
        if app_id.is_empty() {
            return None;
        }
        let lower = app_id.to_lowercase();
        self.exact
            .get(app_id)
            .or_else(|| self.lower.get(&lower))
            .or_else(|| self.wm_class.get(&lower))
            .or_else(|| self.program.get(&lower)?.as_ref())
            .map(String::as_str)
    }
}

/// The index of the last reading; swapped whole, so the main thread holds
/// the lock only for cloning an `Arc`.
static INDEX: Mutex<Option<Arc<Index>>> = Mutex::new(None);

fn index() -> Option<Arc<Index>> {
    INDEX.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// A folder of its own below the system's temporary folder, removed
    /// at the end of the test.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("tessera-apps-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, relative: &str, text: &str) {
            let file = self.0.join(relative);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn entry(name: &str, exec: &str, extra: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\n{extra}")
    }

    #[test]
    fn data_dirs_add_flatpak_exports_once() {
        let home = PathBuf::from("/home/u/.local/share");
        assert_eq!(
            data_dirs_from(Some(home.clone()), None),
            [
                home.clone(),
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
                home.join("flatpak/exports/share"),
                PathBuf::from("/var/lib/flatpak/exports/share"),
            ]
        );
        // Pop!_OS has them in the variable already, first.
        let set = "/home/u/.local/share/flatpak/exports/share:/var/lib/flatpak/exports/share/:\
                   relative/ignored:/usr/share";
        assert_eq!(
            data_dirs_from(Some(home.clone()), Some(set)),
            [
                home.clone(),
                home.join("flatpak/exports/share"),
                PathBuf::from("/var/lib/flatpak/exports/share"),
                PathBuf::from("/usr/share"),
            ]
        );
    }

    #[test]
    fn desktop_file_ids_name_subfolders() {
        let dir = TempDir::new();
        dir.write("a.desktop", "");
        dir.write("kde/konsole.desktop", "");
        dir.write("wine/Programs/Game.desktop", "");
        dir.write("readme.txt", "");
        let ids: Vec<String> = desktop_files(&dir.0)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(
            ids,
            [
                "a.desktop",
                "kde-konsole.desktop",
                "wine-Programs-Game.desktop"
            ]
        );
    }

    #[test]
    fn scan_lists_apps_and_earlier_folders_hide_later_ones() {
        let user = TempDir::new();
        let system = TempDir::new();
        // The user hid the system's editor and has an own terminal.
        user.write(
            "applications/editor.desktop",
            &entry("Editor", "editor", "NoDisplay=true\n"),
        );
        user.write("applications/term.desktop", &entry("Term", "myterm", ""));
        system.write(
            "applications/editor.desktop",
            &entry("Editor", "editor %F", ""),
        );
        system.write(
            "applications/term.desktop",
            &entry("Old Term", "oldterm", ""),
        );
        system.write(
            "applications/sub/zed.desktop",
            &entry(
                "Zed",
                "env A=1 zed %U",
                "Icon=zed\nStartupWMClass=dev.zed.Zed\n",
            ),
        );
        system.write(
            "applications/cosmic-only.desktop",
            &entry("Cosmic Only", "c", "OnlyShowIn=COSMIC;\n"),
        );
        system.write(
            "applications/missing.desktop",
            &entry("Missing", "m", "TryExec=not-installed\n"),
        );
        system.write(
            "applications/link.desktop",
            "[Desktop Entry]\nType=Link\nName=L\nURL=x\n",
        );
        system.write(
            "applications/broken.desktop",
            &entry("Broken", "\"unclosed", ""),
        );
        let dirs = [user.0.clone(), system.0.clone()];
        let found = scan(&dirs, &[], &["river".into()], |p| p != "not-installed");
        let apps: Vec<App> = found.iter().map(Found::app).collect();
        let summary: Vec<(&str, &str, Option<&str>)> = apps
            .iter()
            .map(|a| (a.id.as_str(), a.name.as_str(), a.target.as_deref()))
            .collect();
        assert_eq!(
            summary,
            [
                ("term.desktop", "Term", Some("myterm")),
                ("sub-zed.desktop", "Zed", Some("zed")),
            ]
        );
        assert_eq!(apps[1].launch_target(), "desktop:sub-zed.desktop");
        assert_eq!(found[0].file, user.0.join("applications/term.desktop"));

        let found = scan(&dirs, &[], &["COSMIC".into()], |_| true);
        assert!(found.iter().any(|f| f.id == "cosmic-only.desktop"));
        assert!(found.iter().any(|f| f.id == "missing.desktop"));
    }

    fn found(id: &str, exec: &str, wm_class: Option<&str>) -> Found {
        Found {
            id: id.into(),
            file: PathBuf::from(format!("/apps/{id}")),
            entry: DesktopEntry {
                name: id.into(),
                exec: Some(exec.into()),
                icon: Some(format!("icon-{id}")),
                startup_wm_class: wm_class.map(Into::into),
                ..DesktopEntry::default()
            },
            argv: command_line(exec, &ExecContext::default()).unwrap(),
        }
    }

    #[test]
    fn index_finds_the_app_of_an_app_id() {
        let index = Index::new(&[
            found("org.gnome.Nautilus.desktop", "nautilus --new-window", None),
            found("Alacritty.desktop", "alacritty", None),
            found(
                "chrome.desktop",
                "/opt/google/chrome/chrome",
                Some("Google-chrome"),
            ),
            found("steam-game.desktop", "/usr/bin/steam-runner", None),
            found("lo-writer.desktop", "libreoffice --writer", None),
            found("lo-calc.desktop", "libreoffice --calc", None),
            found(
                "org.mozilla.firefox.desktop",
                "flatpak run --command=firefox org.mozilla.firefox",
                None,
            ),
        ]);
        let app_of = |app_id| index.app_of(app_id);
        assert_eq!(
            app_of("org.gnome.Nautilus"),
            Some("org.gnome.Nautilus.desktop")
        );
        assert_eq!(app_of("alacritty"), Some("Alacritty.desktop"));
        assert_eq!(app_of("google-chrome"), Some("chrome.desktop"));
        assert_eq!(app_of("steam-runner"), Some("steam-game.desktop"));
        assert_eq!(app_of("firefox"), Some("org.mozilla.firefox.desktop"));
        // Two apps start `libreoffice`: its app_id does not tell which.
        assert_eq!(app_of("libreoffice"), None);
        assert_eq!(app_of("unknown"), None);
        assert_eq!(app_of(""), None);
        assert_eq!(
            index.icons.get("Alacritty.desktop").map(String::as_str),
            Some("icon-Alacritty.desktop")
        );
    }

    #[test]
    fn program_is_the_file_name_of_the_target() {
        let app = |target: Option<&str>| App {
            id: "x.desktop".into(),
            name: "X".into(),
            target: target.map(Into::into),
            icon: None,
        };
        assert_eq!(app(Some("/usr/bin/steam")).program(), Some("steam".into()));
        assert_eq!(app(Some("firefox")).program(), Some("firefox".into()));
        assert_eq!(app(None).program(), None);
    }

    /// Lists the apps of this machine with their icons (read-only):
    /// `cargo test -p tessera-linux -- --ignored --nocapture lists_installed`.
    #[test]
    #[ignore = "reads the apps installed on this machine"]
    fn lists_installed_apps() {
        let (tx, rx) = std::sync::mpsc::channel();
        read_in_background(48, HashSet::new(), move |apps, done| {
            tx.send((apps.unwrap(), done)).unwrap();
        });
        let (first, done) = rx.recv().unwrap();
        assert!(first.iter().all(|a| a.icon.is_none()));
        assert!(!done || first.is_empty());
        let (apps, done) = if done {
            (first, done)
        } else {
            rx.recv().unwrap()
        };
        assert!(done);
        let with_icons = apps.iter().filter(|a| a.icon.is_some()).count();
        println!("{} apps, {with_icons} with icons", apps.len());
        for app in &apps {
            let icon = app.icon.as_ref().map_or("no icon".to_owned(), |i| {
                format!("{}x{}", i.width, i.height)
            });
            println!(
                "{:<50} {:<35} {:<25} {icon}",
                app.id,
                app.name,
                app.target.as_deref().unwrap_or("-")
            );
        }
    }
}
