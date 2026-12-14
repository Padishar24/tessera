//! The tray icon on Linux: a StatusNotifierItem over D-Bus (`ksni`, pure
//! Rust on zbus), with the same menu as on Windows.
//!
//! The item lives on a thread of `ksni`'s; the menu is built from a small
//! state ([`Item`]) that the daemon updates through the handle, and a chosen
//! entry hands its id to the handler of [`set_handler`] (which posts it to
//! the main thread), like `tray-icon`'s menu events on Windows.
//!
//! In the river session the tray host is waybar, started by
//! `~/.config/river/init` right before Tessera: it may register its
//! StatusNotifierWatcher only after Tessera started. So a missing watcher
//! is no error: the item waits on the bus and registers once a watcher
//! appears (and again when waybar is restarted). Without a session bus at
//! all there is no tray icon, only a warning in the log; Tessera runs on.

use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};

use super::{
    AUTOSTART, OPEN_CONFIG, OPEN_EDITOR, OPEN_LOGS, OPEN_SETTINGS, OPEN_SHORTCUTS, QUIT,
    RELOAD_CONFIG, SAVE_SCENE, SCENE_PREFIX,
};

/// Sizes of the icon offered to the hosts; each picks the one closest to
/// the size it shows.
const ICON_SIZES: [u32; 6] = [16, 22, 24, 32, 48, 64];

type Handler = Arc<dyn Fn(String) + Send + Sync>;

/// Who learns the chosen menu entries (see [`set_handler`]). Global like
/// `tray-icon`'s `MenuEvent` handler, so the daemon can set it before the
/// tray exists.
static HANDLER: Mutex<Option<Handler>> = Mutex::new(None);

/// The tray icon, if there is a session bus; the daemon keeps the menu up
/// to date through it.
pub struct Tray {
    handle: Option<Handle<Item>>,
}

/// Creates the tray icon. Never fails: without a D-Bus session bus there is
/// just no icon (logged).
pub fn create(autostart: bool) -> anyhow::Result<Tray> {
    let item = Item {
        autostart,
        scenes: Vec::new(),
    };
    let handle = match item.assume_sni_available(true).spawn() {
        Ok(handle) => Some(handle),
        Err(e) => {
            tracing::warn!("No tray icon: {e}");
            None
        }
    };
    Ok(Tray { handle })
}

/// Hands the id of every chosen menu entry to `handler` (on the tray's
/// thread); `None` ends that.
pub fn set_handler(handler: Option<impl Fn(String) + Send + Sync + 'static>) {
    *HANDLER.lock().unwrap_or_else(PoisonError::into_inner) =
        handler.map(|handler| Arc::new(handler) as Handler);
}

/// Passes a chosen entry on to the handler. Called on the tray's thread
/// while it holds its state, so the handler must not wait for the main
/// thread (the daemon's only sends and wakes).
fn dispatch(id: &str) {
    let handler = HANDLER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if let Some(handler) = handler {
        handler(id.to_owned());
    }
}

impl Tray {
    /// Checks or unchecks the autostart entry.
    pub fn set_autostart(&self, enabled: bool) {
        self.update(|item| item.autostart = enabled);
    }

    /// Rebuilds the "Scenes" submenu: one entry per scene (name, whether it
    /// is applied automatically), then the entry that saves the current
    /// arrangement for this monitor setup.
    pub fn set_scenes(&self, scenes: &[(String, bool)]) {
        let scenes = scenes.to_vec();
        self.update(move |item| item.scenes = scenes);
    }

    fn update(&self, change: impl FnOnce(&mut Item)) {
        if let Some(handle) = &self.handle
            && handle.update(change).is_none()
        {
            tracing::debug!("Tray icon gone, menu not updated");
        }
    }
}

impl Drop for Tray {
    /// Takes the item off the bus, so the hosts remove the icon at once.
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.shutdown().wait();
        }
    }
}

/// What the menu shows; the rest of it is fixed.
struct Item {
    autostart: bool,
    /// Name and whether it is applied automatically.
    scenes: Vec<(String, bool)>,
}

/// One entry of the menu, independent of `ksni` so that the layout can be
/// tested.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    /// Shown, but not selectable.
    Label(String),
    Separator,
    Action {
        id: String,
        label: String,
    },
    Check {
        id: String,
        label: String,
        checked: bool,
    },
    Submenu {
        label: String,
        entries: Vec<Entry>,
    },
}

impl Entry {
    fn action(id: &str, label: &str) -> Self {
        Self::Action {
            id: id.to_owned(),
            label: label.to_owned(),
        }
    }
}

/// The menu, in the order of the Windows one.
fn layout(autostart: bool, scenes: &[(String, bool)]) -> Vec<Entry> {
    vec![
        Entry::Label(concat!("Tessera ", env!("CARGO_PKG_VERSION")).to_owned()),
        Entry::Separator,
        Entry::Submenu {
            label: "Scenes".to_owned(),
            entries: scene_entries(scenes),
        },
        Entry::Separator,
        Entry::action(OPEN_SETTINGS, "Settings"),
        Entry::action(OPEN_CONFIG, "Open configuration"),
        Entry::action(RELOAD_CONFIG, "Reload configuration"),
        Entry::action(OPEN_EDITOR, "Open zone editor"),
        Entry::action(OPEN_SHORTCUTS, "Keyboard shortcuts"),
        Entry::action(OPEN_LOGS, "Open log folder"),
        Entry::Separator,
        Entry::Check {
            id: AUTOSTART.to_owned(),
            label: "Start with the session".to_owned(),
            checked: autostart,
        },
        Entry::Separator,
        // In the river session, Tessera quitting ends the session (see
        // `packaging/linux/river-init`): this is also its way out.
        Entry::action(QUIT, "Exit"),
    ]
}

fn scene_entries(scenes: &[(String, bool)]) -> Vec<Entry> {
    let mut entries = Vec::new();
    if scenes.is_empty() {
        entries.push(Entry::Label("No scenes saved yet".to_owned()));
    }
    for (name, auto) in scenes {
        let label = if *auto {
            format!("{name} (automatic)")
        } else {
            name.clone()
        };
        entries.push(Entry::Action {
            id: format!("{SCENE_PREFIX}{name}"),
            label,
        });
    }
    entries.push(Entry::Separator);
    entries.push(Entry::action(SAVE_SCENE, "Save for this monitor setup"));
    entries
}

/// A label as DBusMenu shows it: `_` marks the access key there, `__` is
/// an underscore.
fn menu_label(text: &str) -> String {
    text.replace('_', "__")
}

fn to_ksni(entry: Entry) -> ksni::MenuItem<Item> {
    match entry {
        Entry::Label(label) => StandardItem {
            label: menu_label(&label),
            enabled: false,
            ..Default::default()
        }
        .into(),
        Entry::Separator => ksni::MenuItem::Separator,
        Entry::Action { id, label } => StandardItem {
            label: menu_label(&label),
            activate: Box::new(move |_: &mut Item| dispatch(&id)),
            ..Default::default()
        }
        .into(),
        // Not checked here: the daemon switches autostart and then sets the
        // check mark to what it really is.
        Entry::Check { id, label, checked } => CheckmarkItem {
            label: menu_label(&label),
            checked,
            activate: Box::new(move |_: &mut Item| dispatch(&id)),
            ..Default::default()
        }
        .into(),
        Entry::Submenu { label, entries } => SubMenu {
            label: menu_label(&label),
            submenu: entries.into_iter().map(to_ksni).collect(),
            ..Default::default()
        }
        .into(),
    }
}

/// The icon in the sizes of [`ICON_SIZES`], as StatusNotifierItem wants
/// it: ARGB32 in network byte order.
static ICONS: LazyLock<Vec<ksni::Icon>> = LazyLock::new(|| {
    ICON_SIZES
        .iter()
        .map(|&size| ksni::Icon {
            width: size as i32,
            height: size as i32,
            data: argb(super::icon_rgba(size)),
        })
        .collect()
});

/// RGBA pixels to ARGB.
fn argb(mut rgba: Vec<u8>) -> Vec<u8> {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.rotate_right(1);
    }
    rgba
}

impl ksni::Tray for Item {
    /// A click opens the menu, as on Windows; there is nothing else to
    /// activate.
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "tessera".into()
    }

    fn title(&self) -> String {
        "Tessera".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        ICONS.clone()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Tessera".into(),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        layout(self.autostart, &self.scenes)
            .into_iter()
            .map(to_ksni)
            .collect()
    }

    fn watcher_online(&self) {
        tracing::info!("Tray host appeared, tray icon registered");
    }

    /// Keeps waiting for a watcher (`true`): a tray host may still start.
    fn watcher_offline(&self, reason: ksni::OfflineReason) -> bool {
        match reason {
            ksni::OfflineReason::No => {
                tracing::info!("Tray host gone; the tray icon waits for another one");
            }
            reason => tracing::info!(
                "No tray host (StatusNotifierWatcher) yet, the tray icon waits for one: {reason:?}"
            ),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(entries: &[Entry]) -> Vec<&str> {
        entries
            .iter()
            .filter_map(|e| match e {
                Entry::Action { id, .. } | Entry::Check { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn menu_has_the_windows_entries_in_order() {
        let menu = layout(true, &[]);
        assert_eq!(
            ids(&menu),
            [
                OPEN_SETTINGS,
                OPEN_CONFIG,
                RELOAD_CONFIG,
                OPEN_EDITOR,
                OPEN_SHORTCUTS,
                OPEN_LOGS,
                AUTOSTART,
                QUIT
            ]
        );
        assert!(matches!(&menu[0], Entry::Label(l) if l.starts_with("Tessera ")));
        assert!(menu.contains(&Entry::Check {
            id: AUTOSTART.into(),
            label: "Start with the session".into(),
            checked: true,
        }));
        assert!(matches!(menu.last(), Some(Entry::Action { label, .. }) if label == "Exit"));
    }

    #[test]
    fn autostart_check_follows_the_state() {
        let checked = |menu: Vec<Entry>| {
            menu.into_iter().find_map(|e| match e {
                Entry::Check { checked, .. } => Some(checked),
                _ => None,
            })
        };
        assert_eq!(checked(layout(false, &[])), Some(false));
        assert_eq!(checked(layout(true, &[])), Some(true));
    }

    #[test]
    fn scenes_submenu() {
        assert_eq!(
            scene_entries(&[]),
            [
                Entry::Label("No scenes saved yet".into()),
                Entry::Separator,
                Entry::action(SAVE_SCENE, "Save for this monitor setup"),
            ]
        );
        let entries = scene_entries(&[("Desk".into(), true), ("Sofa".into(), false)]);
        assert_eq!(
            entries[..2],
            [
                Entry::action("scene:Desk", "Desk (automatic)"),
                Entry::action("scene:Sofa", "Sofa"),
            ]
        );
        assert_eq!(ids(&entries), ["scene:Desk", "scene:Sofa", SAVE_SCENE]);
    }

    #[test]
    fn underscores_are_no_access_keys() {
        assert_eq!(menu_label("my_scene"), "my__scene");
        assert_eq!(menu_label("Settings"), "Settings");
    }

    #[test]
    fn icon_is_argb() {
        assert_eq!(argb(vec![1, 2, 3, 4, 5, 6, 7, 8]), [4, 1, 2, 3, 8, 5, 6, 7]);
        assert_eq!(ICONS.len(), ICON_SIZES.len());
        for icon in ICONS.iter() {
            assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
        }
    }

    #[test]
    fn chosen_entries_reach_the_handler() {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        set_handler(Some(move |id| {
            let _ = tx.lock().unwrap().send(id);
        }));
        let mut item = Item {
            autostart: false,
            scenes: Vec::new(),
        };
        let quit = to_ksni(Entry::action(QUIT, "Exit"));
        let ksni::MenuItem::Standard(quit) = quit else {
            panic!("a standard item");
        };
        (quit.activate)(&mut item);
        assert_eq!(rx.try_recv().as_deref(), Ok(QUIT));
        set_handler(None::<fn(String)>);
        (quit.activate)(&mut item);
        assert!(rx.try_recv().is_err());
    }

    /// The item on a private session bus (`TESSERA_TEST_PRIVATE_BUS=1`),
    /// where a test watcher may appear later and click an entry: the id
    /// must arrive at the handler within `TESSERA_TEST_WAIT` seconds.
    #[test]
    #[ignore = "needs a private session bus"]
    fn tray_on_a_private_bus() {
        if std::env::var_os("TESSERA_TEST_PRIVATE_BUS").is_none() {
            return;
        }
        let wait = std::env::var("TESSERA_TEST_WAIT")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(5);
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        set_handler(Some(move |id| {
            let _ = tx.lock().unwrap().send(id);
        }));
        let tray = create(true).expect("never fails");
        println!("item on the bus: {}", tray.handle.is_some());
        tray.set_scenes(&[("my_scene".into(), true)]);
        tray.set_autostart(false);
        let chosen = rx.recv_timeout(std::time::Duration::from_secs(wait));
        println!("chosen: {chosen:?}");
        drop(tray);
        set_handler(None::<fn(String)>);
    }
}
