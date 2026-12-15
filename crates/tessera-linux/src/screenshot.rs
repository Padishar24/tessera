//! Screenshots (Print and its variants): `grim` takes the picture, `slurp`
//! lets the user pick an area for it. Both are the usual tools of wlroots
//! compositors like river (`sudo apt install grim slurp`). The picture is
//! saved as a PNG file in `~/Pictures/Screenshots` (the XDG pictures
//! folder), copied to the clipboard if `wl-copy` is installed, and a
//! notification names the file.
//!
//! Runs on a thread of its own: picking an area waits for the user.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::Context;
use tessera_core::action::Shot;
use tessera_core::geometry::Rect;

use crate::apps::find_program;
use crate::shell::{self, MessageKind};

/// Takes the screenshot; `window`: the focused window's rect (for
/// [`Shot::Window`]). Fails at once if a program it needs is missing.
pub fn take(shot: Shot, window: Option<Rect>) -> anyhow::Result<()> {
    find_program("grim").context("Screenshots need grim: sudo apt install grim slurp")?;
    let geometry = match shot {
        Shot::Screen => Area::Screen,
        Shot::Region => {
            find_program("slurp").context("Picking an area needs slurp: sudo apt install slurp")?;
            Area::Pick
        }
        Shot::Window => Area::Rect(window.context("no window has the focus")?),
    };
    std::thread::Builder::new()
        .name("screenshot".into())
        .spawn(move || match shoot(&geometry) {
            Ok(Some(file)) => saved(&file),
            Ok(None) => {}
            Err(e) => shell::message_box("Screenshot", &format!("{e:#}"), MessageKind::Warning),
        })?;
    Ok(())
}

/// What the picture shows.
enum Area {
    Screen,
    /// Picked with `slurp`.
    Pick,
    Rect(Rect),
}

/// Takes the picture. `None` if picking the area was cancelled.
fn shoot(area: &Area) -> anyhow::Result<Option<PathBuf>> {
    let geometry = match area {
        Area::Screen => None,
        Area::Rect(rect) => Some(grim_geometry(*rect)),
        Area::Pick => {
            let output = Command::new("slurp")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .context("slurp could not be started")?;
            // Escape ends slurp with an error and no area.
            let picked = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if !output.status.success() || picked.is_empty() {
                return Ok(None);
            }
            Some(picked)
        }
    };
    let folder = folder();
    std::fs::create_dir_all(&folder)
        .with_context(|| format!("{} could not be created", folder.display()))?;
    let now = jiff::ZonedDateTime::now();
    let file = folder.join(file_name([
        i32::from(now.year()),
        i32::from(now.month()),
        i32::from(now.day()),
        i32::from(now.hour()),
        i32::from(now.minute()),
        i32::from(now.second()),
    ]));
    let mut grim = Command::new("grim");
    if let Some(geometry) = &geometry {
        grim.args(["-g", geometry]);
    }
    let status = grim
        .arg(&file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .context("grim could not be started")?;
    anyhow::ensure!(status.success(), "grim ended with {status}");
    Ok(Some(file))
}

/// Copies the picture to the clipboard (if `wl-copy` is there) and tells
/// where it was saved.
fn saved(file: &Path) {
    let copied = find_program("wl-copy").is_some_and(|_| copy(file).is_ok());
    let text = if copied {
        format!("Saved as {} and copied to the clipboard", file.display())
    } else {
        format!("Saved as {}", file.display())
    };
    shell::message_box("Screenshot", &text, MessageKind::Info);
}

fn copy(file: &Path) -> anyhow::Result<()> {
    let picture = std::fs::File::open(file)?;
    // wl-copy stays in the background to serve the clipboard; it forks, so
    // waiting for it returns at once.
    let status = Command::new("wl-copy")
        .args(["--type", "image/png"])
        .stdin(picture)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    anyhow::ensure!(status.success(), "wl-copy ended with {status}");
    Ok(())
}

/// `~/Pictures/Screenshots`, or the XDG pictures folder named otherwise.
fn folder() -> PathBuf {
    dirs::picture_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Pictures")))
        .unwrap_or_else(std::env::temp_dir)
        .join("Screenshots")
}

/// `Screenshot from 2026-12-15 10-43-03.png`, as GNOME names them, from
/// year, month, day, hour, minute and second.
fn file_name([year, month, day, hour, minute, second]: [i32; 6]) -> String {
    format!("Screenshot from {year:04}-{month:02}-{day:02} {hour:02}-{minute:02}-{second:02}.png")
}

/// `x,y wxh`, as `grim -g` and `slurp` write an area.
fn grim_geometry(rect: Rect) -> String {
    format!("{},{} {}x{}", rect.x, rect.y, rect.width, rect.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_and_file_name() {
        assert_eq!(
            grim_geometry(Rect::new(-1920, 0, 800, 600)),
            "-1920,0 800x600"
        );
        assert_eq!(
            file_name([2026, 12, 15, 10, 43, 3]),
            "Screenshot from 2026-12-15 10-43-03.png"
        );
    }
}
