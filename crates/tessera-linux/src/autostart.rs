//! Autostart via an XDG autostart entry:
//! `$XDG_CONFIG_HOME/autostart/tessera.desktop` (usually
//! `~/.config/autostart`), which desktop sessions and tools like `dex -a`
//! or systemd's `xdg-autostart-generator` start at login.
//!
//! Under river this entry is not what starts Tessera: Tessera is the
//! window manager of the session, so river must start it itself, from the
//! session's `~/.config/river/init` (e.g. a line `tessera &`). river does
//! not process autostart entries; the entry matters where a session or a
//! tool does, and keeps the tray's "start with the session" switch
//! meaningful.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;

/// File name of the entry in the autostart folder.
pub(crate) const ENTRY_NAME: &str = "tessera.desktop";
/// The group of a desktop entry that holds its keys.
const MAIN_GROUP: &str = "[Desktop Entry]";

/// Whether the entry exists and is not switched off with `Hidden=true`.
pub fn is_enabled() -> bool {
    entry_path().is_some_and(|path| is_enabled_at(&path))
}

/// Turns autostart on or off: writes an entry that starts `exe`, or
/// removes it.
pub fn set(enabled: bool, exe: &Path) -> anyhow::Result<()> {
    let path =
        entry_path().context("no configuration folder (neither XDG_CONFIG_HOME nor HOME)")?;
    set_at(&path, enabled, exe)
}

/// On Windows switches an entry of the former name over; there is none here.
pub fn migrate_legacy(_exe: &Path) -> anyhow::Result<bool> {
    Ok(false)
}

fn entry_path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("autostart").join(ENTRY_NAME))
}

fn is_enabled_at(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|text| !is_hidden(&text))
}

fn set_at(path: &Path, enabled: bool, exe: &Path) -> anyhow::Result<()> {
    if enabled {
        let entry = desktop_entry(exe)?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
        }
        fs::write(path, entry).with_context(|| path.display().to_string())?;
    } else if path.exists() {
        fs::remove_file(path).with_context(|| path.display().to_string())?;
    }
    Ok(())
}

/// The autostart entry that starts `exe`.
fn desktop_entry(exe: &Path) -> anyhow::Result<String> {
    Ok(format!(
        "{MAIN_GROUP}\n\
         Type=Application\n\
         Name=Tessera\n\
         Comment=Tiling window manager\n\
         Exec={}\n\
         Terminal=false\n",
        exec_value(exe)?
    ))
}

/// `exe` as the value of `Exec=` (Desktop Entry Specification, "The Exec
/// key"): quoted if it contains a reserved character, with `"`, `` ` ``,
/// `$` and `\` escaped inside the quotes; `%` doubled so it is no field
/// code; and then, as for every string value, `\` doubled.
fn exec_value(exe: &Path) -> anyhow::Result<String> {
    let text = exe
        .to_str()
        .with_context(|| format!("{} is not valid UTF-8", exe.display()))?;
    anyhow::ensure!(
        !text.contains(['\n', '\r']),
        "{} contains a line break",
        exe.display()
    );
    let reserved = |c: char| " \t\"'\\><~|&;$*?#()`".contains(c);
    let argument = if text.contains(reserved) {
        let mut quoted = String::from('"');
        for c in text.chars() {
            if matches!(c, '"' | '`' | '$' | '\\') {
                quoted.push('\\');
            }
            quoted.push(c);
        }
        quoted.push('"');
        quoted
    } else {
        text.to_owned()
    };
    Ok(argument.replace('%', "%%").replace('\\', "\\\\"))
}

/// Whether the main group of the desktop entry `text` has `Hidden=true`,
/// which the specification defines as "deleted": the entry is not started.
fn is_hidden(text: &str) -> bool {
    let mut in_main = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_main = line == MAIN_GROUP;
        } else if in_main
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "Hidden"
        {
            return value.trim() == "true";
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_quotes_only_what_needs_it() {
        let exec = |p: &str| exec_value(Path::new(p)).unwrap();
        assert_eq!(exec("/usr/bin/tessera"), "/usr/bin/tessera");
        assert_eq!(
            exec("/home/me/My Apps/tessera"),
            r#""/home/me/My Apps/tessera""#
        );
        // `$` escaped for the quotes, its backslash doubled for the file.
        assert_eq!(exec("/opt/$x/tessera"), r#""/opt/\\$x/tessera""#);
        assert_eq!(exec("/opt/a\\b"), r#""/opt/a\\\\b""#);
        assert_eq!(exec("/opt/100%/tessera"), "/opt/100%%/tessera");
        assert!(exec_value(Path::new("/opt/a\nb")).is_err());
    }

    #[test]
    fn hidden_counts_only_in_the_main_group() {
        assert!(!is_hidden("[Desktop Entry]\nExec=tessera\n"));
        assert!(is_hidden("[Desktop Entry]\nExec=tessera\nHidden = true\n"));
        assert!(!is_hidden("[Desktop Entry]\nHidden=false\n"));
        assert!(!is_hidden(
            "[Desktop Entry]\nExec=x\n[Desktop Action a]\nHidden=true\n"
        ));
    }

    #[test]
    fn set_writes_and_removes_the_entry() {
        let dir = std::env::temp_dir().join(format!("tessera-autostart-{}", std::process::id()));
        let path = dir.join("autostart").join(ENTRY_NAME);
        assert!(!is_enabled_at(&path));
        set_at(&path, true, Path::new("/usr/bin/tessera")).unwrap();
        assert!(is_enabled_at(&path));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("[Desktop Entry]\n"));
        assert!(text.contains("\nExec=/usr/bin/tessera\n"));
        // Switched off by hand: no longer enabled; turning it on again
        // replaces the entry.
        fs::write(&path, format!("{text}Hidden=true\n")).unwrap();
        assert!(!is_enabled_at(&path));
        set_at(&path, true, Path::new("/usr/bin/tessera")).unwrap();
        assert!(is_enabled_at(&path));
        set_at(&path, false, Path::new("/usr/bin/tessera")).unwrap();
        assert!(!path.exists());
        // Off when already off is fine.
        set_at(&path, false, Path::new("/usr/bin/tessera")).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}
