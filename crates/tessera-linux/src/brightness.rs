//! The brightness of the built-in screen (the brightness keys).
//!
//! The backlight is a device in `/sys/class/backlight`; when there are
//! several, the one systemd would pick: `firmware` (ACPI) before `platform`
//! before `raw` (the GPU's own). Its level is read from there and written
//! through logind (`org.freedesktop.login1.Session.SetBrightness`), which
//! lets the user of the active session change it without being root. Without
//! logind, `brightnessctl` (setuid or with a udev rule) is the fallback.
//!
//! Runs on a thread of its own: logind may take a moment, and the brightness
//! keys must not hold up the main thread.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::Context;

use crate::dbus::{self, Bus};

const BACKLIGHT: &str = "/sys/class/backlight";
const LOGIND: &str = "org.freedesktop.login1";
/// The session of the caller.
const SESSION_PATH: &str = "/org/freedesktop/login1/session/auto";
const SESSION: &str = "org.freedesktop.login1.Session";

/// A backlight device and its range.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Backlight {
    name: String,
    current: u32,
    max: u32,
}

/// Changes the brightness by `percent` points of the full range (negative:
/// darker). It never goes fully dark: the lowest step keeps the backlight
/// on.
pub fn change(percent: i32) {
    let spawned = std::thread::Builder::new()
        .name("brightness".into())
        .spawn(move || {
            if let Err(e) = set(percent) {
                tracing::warn!("Brightness not changed: {e:#}");
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("Brightness not changed: {e}");
    }
}

fn set(percent: i32) -> anyhow::Result<()> {
    let device = backlight(Path::new(BACKLIGHT)).context("no backlight in /sys/class/backlight")?;
    let target = stepped(device.current, device.max, percent);
    if target == device.current {
        return Ok(());
    }
    match logind_set(&device.name, target) {
        Ok(()) => Ok(()),
        Err(e) => {
            tracing::debug!("logind did not set the brightness ({e}), trying brightnessctl");
            brightnessctl(&device.name, target)
                .context("neither logind nor brightnessctl could set it")
        }
    }
}

/// The level `percent` points of `max` away from `current`, at least 1 %
/// of `max` (and at least 1), at most `max`.
fn stepped(current: u32, max: u32, percent: i32) -> u32 {
    if max == 0 {
        return 0;
    }
    let step = (i64::from(max) * i64::from(percent) / 100).clamp(-i64::from(max), i64::from(max));
    // A step of less than one unit (a coarse backlight) still moves.
    let step = match step {
        0 if percent > 0 => 1,
        0 if percent < 0 => -1,
        step => step,
    };
    let lowest = (i64::from(max) / 100).max(1);
    (i64::from(current) + step).clamp(lowest, i64::from(max)) as u32
}

/// The backlight systemd would pick among the devices in `dir`.
fn backlight(dir: &Path) -> Option<Backlight> {
    let mut found: Vec<(u8, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .map(|path| {
            let kind = std::fs::read_to_string(path.join("type")).unwrap_or_default();
            (rank(kind.trim()), path)
        })
        .collect();
    found.sort();
    found.into_iter().find_map(|(_, path)| {
        let read = |file: &str| -> Option<u32> {
            std::fs::read_to_string(path.join(file))
                .ok()?
                .trim()
                .parse()
                .ok()
        };
        Some(Backlight {
            name: path.file_name()?.to_str()?.to_owned(),
            current: read("brightness")?,
            max: read("max_brightness").filter(|&max| max > 0)?,
        })
    })
}

/// Order of the kinds of backlight: lower first.
fn rank(kind: &str) -> u8 {
    match kind {
        "firmware" => 0,
        "platform" => 1,
        "raw" => 2,
        _ => 3,
    }
}

fn logind_set(name: &str, level: u32) -> zbus::Result<()> {
    let conn = dbus::connect(Bus::System)?;
    conn.call_method(
        Some(LOGIND),
        SESSION_PATH,
        Some(SESSION),
        "SetBrightness",
        &("backlight", name, level),
    )?;
    Ok(())
}

fn brightnessctl(name: &str, level: u32) -> anyhow::Result<()> {
    let status = Command::new("brightnessctl")
        .args(["--quiet", "--device", name, "set", &level.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .context("brightnessctl is not installed")?;
    anyhow::ensure!(status.success(), "brightnessctl ended with {status}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_stay_in_range_and_never_go_dark() {
        assert_eq!(stepped(50, 100, 5), 55);
        assert_eq!(stepped(50, 100, -5), 45);
        assert_eq!(stepped(98, 100, 5), 100);
        assert_eq!(stepped(3, 100, -5), 1);
        // 1 % of a large range is the floor.
        assert_eq!(stepped(10_000, 96_000, -50), 960);
        // A coarse backlight still moves by one.
        assert_eq!(stepped(3, 7, 5), 4);
        assert_eq!(stepped(3, 7, -5), 2);
        assert_eq!(stepped(1, 7, -5), 1);
        assert_eq!(stepped(0, 0, 5), 0);
    }

    #[test]
    fn picks_the_backlight_systemd_would() {
        let dir = std::env::temp_dir().join(format!("tessera-backlight-{}", std::process::id()));
        let device = |name: &str, kind: &str, current: u32, max: u32| {
            let path = dir.join(name);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("type"), format!("{kind}\n")).unwrap();
            std::fs::write(path.join("brightness"), format!("{current}\n")).unwrap();
            std::fs::write(path.join("max_brightness"), format!("{max}\n")).unwrap();
        };
        device("intel_backlight", "raw", 400, 1000);
        device("acpi_video0", "firmware", 7, 15);
        assert_eq!(
            backlight(&dir),
            Some(Backlight {
                name: "acpi_video0".into(),
                current: 7,
                max: 15,
            })
        );
        std::fs::remove_dir_all(dir.join("acpi_video0")).unwrap();
        assert_eq!(
            backlight(&dir).map(|b| b.name),
            Some("intel_backlight".into())
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(backlight(&dir), None);
    }
}
