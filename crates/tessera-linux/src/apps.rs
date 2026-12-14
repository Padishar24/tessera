//! The installed apps for the launcher.
//!
//! TODO: the XDG desktop entries (`applications/*.desktop` under
//! `$XDG_DATA_HOME` and `$XDG_DATA_DIRS`), with their icons.

use std::collections::HashSet;
use std::path::Path;

use crate::icon::Icon;
use crate::window::Window;

/// An app as the launcher lists it.
#[derive(Debug, Clone)]
pub struct App {
    /// The desktop file ID, e.g. `org.gnome.Nautilus.desktop`.
    pub id: String,
    pub name: String,
    /// The program its `Exec` line starts.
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

    /// What [`shell::open`](crate::shell::open) starts it with.
    pub fn launch_target(&self) -> String {
        self.id.clone()
    }
}

/// Reads the apps on a thread of its own and hands them to `deliver` there:
/// first without icons, then once more with the icons of the apps that are
/// not in `known_icons`. The second argument of `deliver` tells that this was
/// the last delivery.
pub fn read_in_background(
    _icon_size: u32,
    _known_icons: HashSet<String>,
    deliver: impl Fn(anyhow::Result<Vec<App>>, bool) + Send + 'static,
) {
    deliver(Ok(Vec::new()), true);
}

/// The desktop file ID of the app a window belongs to.
pub fn window_app_id(_window: Window) -> Option<String> {
    None
}
