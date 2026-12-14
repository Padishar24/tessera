//! Starting the session's autostart entries (XDG Autostart): the
//! `.desktop` files in `~/.config/autostart` and `/etc/xdg/autostart`, which
//! apps like Nextcloud put there to start with every login. Desktop
//! sessions (COSMIC, GNOME, KDE) start them themselves; river does not, so
//! Tessera does, as its window manager.
//!
//! Only when asked: the river init sets [`VARIABLE`] for Tessera's first
//! start in a session and not when it starts it again after a crash or a
//! restart, so the apps do not start twice. Programs Tessera starts do not
//! inherit the variable (see `shell::spawn`).
//!
//! The apps start once a tray is there (Tessera's task bar serves one) or
//! after [`TRAY_WAIT`]: Qt apps look for a tray only when they start, and
//! without one leave their icon out for good.
//!
//! Which entries count follows systemd's `xdg-autostart-generator`:
//! a file in the user's folder replaces one of the same name in the
//! system's (and with `Hidden=true` switches it off), and entries that are
//! switched off (`X-GNOME-Autostart-enabled=false`), are meant for other
//! desktops (`OnlyShowIn`, `NotShowIn` against `XDG_CURRENT_DESKTOP`),
//! belong to a phase of gnome-session (`X-GNOME-Autostart-Phase`), have a
//! program that is not installed (`TryExec`), or have an
//! `AutostartCondition` other than `if-exists`/`unless-exists` are left
//! out.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::apps::{self, DesktopEntry, ExecContext, keyfile};

/// Set to `1` in Tessera's environment to start the autostart entries.
pub(crate) const VARIABLE: &str = "TESSERA_XDG_AUTOSTART";

/// How long to wait for a tray before starting the apps anyway (a session
/// without a task bar has none).
const TRAY_WAIT: Duration = Duration::from_secs(5);

const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";

/// Starts the autostart entries on a thread of its own if [`VARIABLE`]
/// asks for it, once per process.
pub(crate) fn start_if_asked() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if std::env::var_os(VARIABLE).is_none_or(|v| v != "1") || STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("autostart".into())
        .spawn(|| {
            wait_for_tray(TRAY_WAIT);
            let files = entries(
                &folders(),
                &apps::current_desktops(),
                dirs::config_dir().as_deref(),
                |program| apps::find_program(program).is_some(),
            );
            for file in files {
                tracing::info!("Autostart: {}", file.display());
                if let Err(e) = crate::shell::launch(&file) {
                    tracing::warn!("Autostart of {} failed: {e:#}", file.display());
                }
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("Autostart entries not started: {e}");
    }
}

/// Waits until some program serves the tray watcher, at most `limit`.
fn wait_for_tray(limit: Duration) {
    let Ok(conn) = crate::dbus::connect(crate::dbus::Bus::Session) else {
        return;
    };
    let Ok(bus) = zbus::blocking::fdo::DBusProxy::new(&conn) else {
        return;
    };
    let Ok(name) = zbus::names::BusName::try_from(WATCHER_NAME) else {
        return;
    };
    let until = Instant::now() + limit;
    while Instant::now() < until {
        if bus.name_has_owner(name.clone()).unwrap_or(false) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    tracing::debug!("Autostart: no tray after {limit:?}, starting the apps anyway");
}

/// The autostart folders, most important first: `$XDG_CONFIG_HOME/autostart`
/// (`~/.config/autostart`), then those of `$XDG_CONFIG_DIRS` (`/etc/xdg`).
fn folders() -> Vec<PathBuf> {
    folders_from(
        dirs::config_dir(),
        std::env::var("XDG_CONFIG_DIRS").ok().as_deref(),
    )
}

fn folders_from(config_home: Option<PathBuf>, config_dirs: Option<&str>) -> Vec<PathBuf> {
    let system = config_dirs
        .filter(|d| !d.trim().is_empty())
        .unwrap_or("/etc/xdg");
    let mut folders: Vec<PathBuf> = Vec::new();
    let candidates = config_home.into_iter().chain(
        system
            .split(':')
            .filter(|d| d.starts_with('/'))
            .map(PathBuf::from),
    );
    for dir in candidates {
        let folder = dir.join("autostart");
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

/// The `.desktop` files of `folders` to start, sorted by file name. A file
/// name seen in an earlier folder hides the later ones of that name.
fn entries(
    folders: &[PathBuf],
    desktops: &[String],
    config_home: Option<&Path>,
    installed: impl Fn(&str) -> bool,
) -> Vec<PathBuf> {
    let mut seen: Vec<String> = Vec::new();
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for folder in folders {
        let Ok(dir) = std::fs::read_dir(folder) else {
            continue;
        };
        let mut names: Vec<(String, PathBuf)> = dir
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                name.ends_with(".desktop").then(|| (name, e.path()))
            })
            .collect();
        names.sort();
        for (name, path) in names {
            if seen.contains(&name) {
                continue;
            }
            seen.push(name.clone());
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if starts(&name, &text, desktops, config_home, &installed) {
                files.push((name, path));
            }
        }
    }
    files.sort();
    files.into_iter().map(|(_, path)| path).collect()
}

/// Whether the autostart entry `name` with the text `text` is to start.
fn starts(
    name: &str,
    text: &str,
    desktops: &[String],
    config_home: Option<&Path>,
    installed: &impl Fn(&str) -> bool,
) -> bool {
    // Tessera's own entry (see `autostart`): it runs already.
    if name == crate::autostart::ENTRY_NAME {
        return false;
    }
    let groups = keyfile::parse(text);
    let Some(group) = keyfile::group(&groups, "Desktop Entry") else {
        return false;
    };
    let Some(entry) = DesktopEntry::parse(text, &[]) else {
        return false;
    };
    let value = |key: &str| group.get(key).map(str::trim).filter(|v| !v.is_empty());
    if entry.hidden
        || value("X-GNOME-Autostart-enabled") == Some("false")
        || value("X-GNOME-Autostart-Phase").is_some()
        || !entry.shown_in(desktops)
    {
        return false;
    }
    if let Some(program) = &entry.try_exec
        && !installed(program)
    {
        return false;
    }
    let Some(exec) = &entry.exec else {
        return false;
    };
    let context = ExecContext {
        icon: None,
        name: &entry.name,
        file: None,
    };
    let Ok(argv) = apps::command_line(exec, &context) else {
        return false;
    };
    match apps::exec_program(&argv) {
        Some(program) if program.rsplit('/').next() == Some("tessera") => return false,
        Some(program) if installed(program) => {}
        _ => return false,
    }
    match value("AutostartCondition") {
        None => true,
        Some(condition) => condition_holds(condition, config_home),
    }
}

/// `if-exists <file>` and `unless-exists <file>` (relative to
/// `$XDG_CONFIG_HOME`); other conditions belong to certain desktops.
fn condition_holds(condition: &str, config_home: Option<&Path>) -> bool {
    let (kind, file) = condition
        .split_once(char::is_whitespace)
        .unwrap_or((condition, ""));
    let file = file.trim();
    let exists = || config_home.is_some_and(|home| !file.is_empty() && home.join(file).exists());
    match kind {
        "if-exists" => exists(),
        "unless-exists" => !exists(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, text: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(name), text).unwrap();
    }

    fn entry(exec: &str, extra: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName=App\nExec={exec}\n{extra}")
    }

    /// A fresh folder of its own for the test `name`.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tessera-xdg-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(files: &[PathBuf]) -> Vec<String> {
        files
            .iter()
            .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn picks_the_entries_meant_for_this_session() {
        let root = scratch("entries");
        let user = root.join("user/autostart");
        let system = root.join("system/autostart");
        write(
            &user,
            "nextcloud.desktop",
            &entry("\"/usr/bin/nextcloud\" --background", ""),
        );
        write(
            &system,
            "nm-applet.desktop",
            &entry("nm-applet", "NotShowIn=KDE;GNOME;COSMIC;"),
        );
        write(
            &system,
            "cosmic.desktop",
            &entry("cosmic-initial-setup", "OnlyShowIn=COSMIC"),
        );
        write(
            &system,
            "keyring.desktop",
            &entry("keyring", "OnlyShowIn=GNOME;Unity;MATE;"),
        );
        write(
            &system,
            "phase.desktop",
            &entry("dirs", "X-GNOME-Autostart-Phase=Initialization"),
        );
        write(
            &system,
            "off.desktop",
            &entry("off", "X-GNOME-Autostart-enabled=false"),
        );
        write(
            &system,
            "missing.desktop",
            &entry("missing", "TryExec=not-installed"),
        );
        write(&system, "gone.desktop", &entry("gone-program", ""));
        write(
            &system,
            "orca.desktop",
            &entry("orca", "AutostartCondition=GSettings a b"),
        );
        write(
            &system,
            "link.desktop",
            "[Desktop Entry]\nType=Link\nName=L\nURL=x\n",
        );
        write(&system, "notes.txt", &entry("notes", ""));
        // Switched off by the user's file of the same name.
        write(&system, "clipit.desktop", &entry("clipit", ""));
        write(&user, "clipit.desktop", &entry("clipit", "Hidden=true"));
        // Tessera itself.
        write(&user, "tessera.desktop", &entry("tessera", ""));
        write(
            &user,
            "other-tessera.desktop",
            &entry("/home/u/.local/bin/tessera", ""),
        );

        let installed = |p: &str| !matches!(p, "not-installed" | "gone-program");
        let files = entries(&[user, system], &["river".into()], None, installed);
        assert_eq!(names(&files), ["nextcloud.desktop", "nm-applet.desktop"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn exists_conditions_look_in_the_config_folder() {
        let dir = scratch("condition");
        write(&dir, "flag", "");
        let home = Some(dir.as_path());
        assert!(condition_holds("if-exists flag", home));
        assert!(!condition_holds("unless-exists flag", home));
        assert!(!condition_holds("if-exists other", home));
        assert!(condition_holds("unless-exists other", home));
        assert!(!condition_holds("GNOME3 if-session gnome", home));
        assert!(!condition_holds("if-exists flag", None));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn folders_put_the_users_first() {
        let folders = folders_from(Some("/home/u/.config".into()), Some("/etc/xdg:/opt/x:rel"));
        let expected: Vec<PathBuf> = [
            "/home/u/.config/autostart",
            "/etc/xdg/autostart",
            "/opt/x/autostart",
        ]
        .map(PathBuf::from)
        .into();
        assert_eq!(folders, expected);
        assert_eq!(
            folders_from(None, None),
            [PathBuf::from("/etc/xdg/autostart")]
        );
    }
}
