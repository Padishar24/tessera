//! One tray icon as the host knows it: the properties of a
//! StatusNotifierItem (`org.kde.StatusNotifierItem`), read with `GetAll`
//! and taken apart here, and the picture to draw for it.
//!
//! An item names its icon (`IconName`, looked up in the icon themes or in
//! the item's own folder `IconThemePath`) or sends the pixels itself
//! (`IconPixmap`, several sizes as ARGB32 in network byte order); while it
//! asks for attention it may have another icon for that (`AttentionIcon*`).
//! Hosts prefer the name, as KDE's and waybar's do: a theme icon follows
//! the user's theme and is drawn sharp at any size.

use std::path::{Path, PathBuf};

use zbus::zvariant::Value;

use crate::dbus::{self, Properties};
use crate::icon::{self, Icon};

/// Where an item's object is when it registers with a bus name only.
pub(crate) const DEFAULT_PATH: &str = "/StatusNotifierItem";

/// What the item is up to (`Status`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Status {
    /// Shown normally.
    #[default]
    Active,
    /// Nothing to report: hosts may hide it, and the bar does.
    Passive,
    /// Wants the user's attention: shown with its attention icon if it has
    /// one.
    NeedsAttention,
}

impl Status {
    fn parse(text: &str) -> Self {
        match text {
            "Passive" => Self::Passive,
            "NeedsAttention" => Self::NeedsAttention,
            // "Active", and whatever a newer spec may add.
            _ => Self::Active,
        }
    }
}

/// A picture the item sends itself: `width` × `height` pixels of ARGB32
/// in network byte order (A, R, G, B, straight alpha).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawPixmap {
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) data: Vec<u8>,
}

impl RawPixmap {
    /// The data fits the size (items have been seen sending empty or cut
    /// pictures).
    fn is_valid(&self) -> bool {
        self.width > 0
            && self.height > 0
            && (self.width as usize)
                .checked_mul(self.height as usize)
                .and_then(|n| n.checked_mul(4))
                == Some(self.data.len())
    }

    /// As premultiplied BGRA, the format of [`Icon`].
    pub(crate) fn to_icon(&self) -> Option<Icon> {
        if !self.is_valid() {
            return None;
        }
        let multiply = |c: u8, a: u8| ((u16::from(c) * u16::from(a) + 127) / 255) as u8;
        let pixels = self
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|&[a, r, g, b]| [multiply(b, a), multiply(g, a), multiply(r, a), a])
            .collect();
        Some(Icon {
            width: self.width as u32,
            height: self.height as u32,
            pixels,
        })
    }
}

/// The picture among `pixmaps` to draw at `size` pixels: the smallest that
/// is at least that large (scaled down, which stays sharp), else the
/// largest (scaled up). Malformed ones are passed over.
pub(crate) fn best_pixmap(pixmaps: &[RawPixmap], size: u32) -> Option<&RawPixmap> {
    let size = i32::try_from(size).unwrap_or(i32::MAX);
    let valid = || pixmaps.iter().filter(|p| p.is_valid());
    let edge = |p: &RawPixmap| p.width.max(p.height);
    valid()
        .filter(|p| edge(p) >= size)
        .min_by_key(|p| edge(p))
        .or_else(|| valid().max_by_key(|p| edge(p)))
}

/// A tray icon: where its item is on the bus and what it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrayItem {
    /// `bus/path`, as the watcher lists it; names the item in clicks.
    pub(crate) key: String,
    /// The name it registered with: where calls go.
    pub(crate) bus: String,
    /// The unique name of its connection: where its signals come from.
    pub(crate) owner: String,
    pub(crate) path: String,
    /// Changes with every change of `props` (unique among all items).
    pub(crate) revision: u64,
    pub(crate) props: Props,
}

/// The properties of an item that the bar uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Props {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) status: Status,
    pub(crate) icon_name: String,
    /// A folder with the item's own icons, searched before the themes.
    pub(crate) icon_theme_path: String,
    pub(crate) icon_pixmaps: Vec<RawPixmap>,
    pub(crate) attention_icon_name: String,
    pub(crate) attention_pixmaps: Vec<RawPixmap>,
    /// The title of `ToolTip` (its description if it has no title).
    pub(crate) tooltip: String,
    /// A click should show the menu instead of activating the item.
    pub(crate) item_is_menu: bool,
    /// The object path of the item's `com.canonical.dbusmenu`, if it has
    /// one.
    pub(crate) menu: Option<String>,
}

impl Props {
    /// The properties from the answer to `GetAll`; missing or mistyped
    /// ones keep their defaults.
    pub(crate) fn parse(props: &Properties) -> Self {
        let text = |name: &str| {
            props
                .get(name)
                .and_then(|v| dbus::as_str(v))
                .unwrap_or_default()
                .to_owned()
        };
        let pixmaps = |name: &str| props.get(name).map_or_else(Vec::new, |v| pixmaps(v));
        let (tooltip_title, tooltip_text) =
            props.get("ToolTip").map(|v| tooltip(v)).unwrap_or_default();
        let menu = props
            .get("Menu")
            .and_then(|v| dbus::as_str(v))
            // "/" is what some items send for "no menu".
            .filter(|path| path.len() > 1 && path.starts_with('/'))
            .map(str::to_owned);
        Self {
            id: text("Id"),
            title: text("Title"),
            status: Status::parse(&text("Status")),
            icon_name: text("IconName"),
            icon_theme_path: text("IconThemePath"),
            icon_pixmaps: pixmaps("IconPixmap"),
            attention_icon_name: text("AttentionIconName"),
            attention_pixmaps: pixmaps("AttentionIconPixmap"),
            tooltip: if tooltip_title.is_empty() {
                tooltip_text
            } else {
                tooltip_title
            },
            item_is_menu: props
                .get("ItemIsMenu")
                .is_some_and(|v| matches!(dbus::plain(v), Value::Bool(true))),
            menu,
        }
    }

    /// Shown in the bar: everything but passive items.
    pub(crate) fn visible(&self) -> bool {
        self.status != Status::Passive
    }

    /// The text of its tooltip: the tooltip's, else the title, else the id.
    pub(crate) fn tooltip_text(&self) -> &str {
        [&self.tooltip, &self.title, &self.id]
            .into_iter()
            .map(|s| s.trim())
            .find(|s| !s.is_empty())
            .unwrap_or_default()
    }

    /// The icon to show now, by name and as pictures: the attention icon
    /// while the item asks for attention and has one.
    fn current_icon(&self) -> (&str, &[RawPixmap]) {
        let attention = self.status == Status::NeedsAttention
            && (!self.attention_icon_name.is_empty() || !self.attention_pixmaps.is_empty());
        if attention {
            (&self.attention_icon_name, &self.attention_pixmaps)
        } else {
            (&self.icon_name, &self.icon_pixmaps)
        }
    }

    /// The picture to draw at `size` pixels: the named icon from the
    /// item's folder or the themes, else the best of its own pictures.
    pub(crate) fn load_icon(&self, size: u32) -> Option<Icon> {
        let (name, pixmaps) = self.current_icon();
        let named = (!name.is_empty())
            .then(|| {
                let own = (!self.icon_theme_path.is_empty())
                    .then(|| find_in_folder(Path::new(&self.icon_theme_path), name, size))
                    .flatten();
                own.and_then(|file| icon::load_file(&file, size))
                    .or_else(|| icon::load_named(name, size))
            })
            .flatten();
        named.or_else(|| {
            best_pixmap(pixmaps, size)
                .and_then(RawPixmap::to_icon)
                .map(|icon| icon::fit(icon, size))
        })
    }
}

/// The pictures of an `a(iiay)` value.
fn pixmaps(value: &Value<'_>) -> Vec<RawPixmap> {
    let Value::Array(items) = dbus::plain(value) else {
        return Vec::new();
    };
    items.iter().filter_map(pixmap).collect()
}

/// One `(iiay)` picture.
fn pixmap(value: &Value<'_>) -> Option<RawPixmap> {
    let Value::Structure(s) = dbus::plain(value) else {
        return None;
    };
    let [width, height, data] = s.fields() else {
        return None;
    };
    let (Value::I32(width), Value::I32(height)) = (dbus::plain(width), dbus::plain(height)) else {
        return None;
    };
    let data = match dbus::plain(data) {
        Value::Array(bytes) => bytes
            .iter()
            .map(|b| match b {
                Value::U8(b) => Some(*b),
                _ => None,
            })
            .collect::<Option<Vec<u8>>>()?,
        _ => return None,
    };
    Some(RawPixmap {
        width: *width,
        height: *height,
        data,
    })
}

/// Title and description of a `ToolTip` value `(sa(iiay)ss)`.
fn tooltip(value: &Value<'_>) -> (String, String) {
    let Value::Structure(s) = dbus::plain(value) else {
        return Default::default();
    };
    let text = |i: usize| {
        s.fields()
            .get(i)
            .and_then(dbus::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    (text(2), text(3))
}

/// How deep [`find_in_folder`] looks into an item's icon folder (a theme
/// laid out as `hicolor/22x22/apps/name.png` is three folders deep).
const FOLDER_DEPTH: usize = 4;
/// How many entries it reads at most, so a folder like `/` costs little.
const FOLDER_ENTRIES: usize = 4000;

/// The file of the icon `name` in an item's own folder (`IconThemePath`):
/// directly in it (Chromium writes its icons there) or in theme folders
/// below it. An SVG fits any size; of PNGs the one in the folder whose
/// size (`22x22`) is the smallest at least `size`, else the largest.
pub(crate) fn find_in_folder(folder: &Path, name: &str, size: u32) -> Option<PathBuf> {
    let mut found: Vec<(PathBuf, bool)> = Vec::new();
    let mut pending = vec![(folder.to_path_buf(), 0)];
    let mut budget = FOLDER_ENTRIES;
    while let Some((dir, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if depth < FOLDER_DEPTH {
                    pending.push((path, depth + 1));
                }
                continue;
            }
            let (Some(stem), Some(ext)) = (path.file_stem(), path.extension()) else {
                continue;
            };
            if stem != name {
                continue;
            }
            match ext.to_str() {
                Some("svg" | "svgz") => found.push((path, true)),
                Some("png") => found.push((path, false)),
                _ => {}
            }
        }
    }
    if let Some((svg, _)) = found.iter().find(|(_, svg)| *svg) {
        return Some(svg.clone());
    }
    // The size of a PNG from the folder it is in (0: not known).
    let size_of = |path: &Path| {
        path.ancestors()
            .skip(1)
            .filter_map(|dir| dir.file_name()?.to_str())
            .find_map(|dir| {
                let (w, h) = dir.split_once('x')?;
                let h = h.split('@').next()?;
                Some(w.parse::<u32>().ok()?.max(h.parse::<u32>().ok()?))
            })
            .unwrap_or(0)
    };
    let pngs: Vec<(u32, &PathBuf)> = found.iter().map(|(p, _)| (size_of(p), p)).collect();
    pngs.iter()
        .filter(|(s, _)| *s >= size)
        .min_by_key(|(s, _)| *s)
        .or_else(|| pngs.iter().max_by_key(|(s, _)| *s))
        .map(|(_, p)| (*p).clone())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use zbus::zvariant::StructureBuilder;

    use super::*;
    use crate::dbus::tests::owned;

    fn raw(width: i32, height: i32) -> RawPixmap {
        RawPixmap {
            width,
            height,
            data: vec![0; (width * height * 4) as usize],
        }
    }

    #[test]
    fn argb_in_network_order_becomes_premultiplied_bgra() {
        let p = RawPixmap {
            width: 2,
            height: 1,
            // Opaque red, half transparent white.
            data: vec![255, 255, 0, 0, 128, 255, 255, 255],
        };
        let icon = p.to_icon().unwrap();
        assert_eq!((icon.width, icon.height), (2, 1));
        assert_eq!(icon.pixels, [0, 0, 255, 255, 128, 128, 128, 128]);
        // Data that does not fit the size is no picture.
        let cut = RawPixmap {
            width: 2,
            height: 2,
            data: vec![0; 12],
        };
        assert!(cut.to_icon().is_none());
        assert!(raw(0, 0).to_icon().is_none());
    }

    #[test]
    fn the_smallest_picture_that_is_large_enough_wins() {
        let pixmaps = [raw(16, 16), raw(48, 48), raw(22, 22), raw(64, 64)];
        assert_eq!(best_pixmap(&pixmaps, 20).unwrap().width, 22);
        assert_eq!(best_pixmap(&pixmaps, 16).unwrap().width, 16);
        assert_eq!(best_pixmap(&pixmaps, 40).unwrap().width, 48);
        // None large enough: the largest.
        assert_eq!(best_pixmap(&pixmaps, 128).unwrap().width, 64);
        // Malformed ones do not count.
        let broken = [
            RawPixmap {
                width: 32,
                height: 32,
                data: vec![1, 2, 3],
            },
            raw(16, 16),
        ];
        assert_eq!(best_pixmap(&broken, 32).unwrap().width, 16);
        assert!(best_pixmap(&[], 16).is_none());
    }

    fn pixmap_value(width: i32, height: i32) -> Value<'static> {
        let data = vec![255u8; (width * height * 4) as usize];
        Value::from(vec![Value::from(
            StructureBuilder::new()
                .add_field(width)
                .add_field(height)
                .add_field(data)
                .build()
                .unwrap(),
        )])
    }

    #[test]
    fn properties_from_get_all() {
        let tooltip = StructureBuilder::new()
            .add_field("")
            .add_field(Vec::<(i32, i32, Vec<u8>)>::new())
            .add_field("Network")
            .add_field("Connected")
            .build()
            .unwrap();
        let mut props: Properties = HashMap::new();
        props.insert("Id".into(), owned("nm-applet"));
        props.insert("Title".into(), owned("Network Manager"));
        props.insert("Status".into(), owned("NeedsAttention"));
        props.insert("IconName".into(), owned("nm-signal-75"));
        props.insert("IconPixmap".into(), owned(pixmap_value(2, 2)));
        props.insert("ToolTip".into(), owned(tooltip));
        props.insert("ItemIsMenu".into(), owned(true));
        props.insert(
            "Menu".into(),
            owned(zbus::zvariant::ObjectPath::try_from("/MenuBar").unwrap()),
        );
        let p = Props::parse(&props);
        assert_eq!(p.id, "nm-applet");
        assert_eq!(p.status, Status::NeedsAttention);
        assert_eq!(p.icon_name, "nm-signal-75");
        assert_eq!(p.icon_pixmaps, [raw_filled(2, 2)]);
        assert_eq!(p.tooltip, "Network");
        assert_eq!(p.tooltip_text(), "Network");
        assert!(p.item_is_menu);
        assert_eq!(p.menu.as_deref(), Some("/MenuBar"));
        assert!(p.visible());
        // Without an attention icon the normal one stays.
        assert_eq!(p.current_icon().0, "nm-signal-75");

        // Nothing but an id: defaults, the id as the tooltip.
        let mut props: Properties = HashMap::new();
        props.insert("Id".into(), owned("x"));
        props.insert("Status".into(), owned("Passive"));
        props.insert(
            "Menu".into(),
            owned(zbus::zvariant::ObjectPath::try_from("/").unwrap()),
        );
        let p = Props::parse(&props);
        assert_eq!(p.status, Status::Passive);
        assert!(!p.visible() && !p.item_is_menu);
        assert_eq!(p.menu, None);
        assert_eq!(p.tooltip_text(), "x");
    }

    fn raw_filled(width: i32, height: i32) -> RawPixmap {
        RawPixmap {
            width,
            height,
            data: vec![255; (width * height * 4) as usize],
        }
    }

    #[test]
    fn attention_icon_while_asking_for_attention() {
        let mut p = Props {
            icon_name: "normal".into(),
            attention_icon_name: "alarm".into(),
            ..Props::default()
        };
        assert_eq!(p.current_icon().0, "normal");
        p.status = Status::NeedsAttention;
        assert_eq!(p.current_icon().0, "alarm");
    }

    #[test]
    fn own_pictures_are_drawn_when_there_is_no_name() {
        let p = Props {
            icon_pixmaps: vec![raw_filled(64, 64), raw_filled(16, 16)],
            ..Props::default()
        };
        let icon = p.load_icon(32).unwrap();
        assert_eq!((icon.width, icon.height), (32, 32));
        assert!(Props::default().load_icon(32).is_none());
    }

    #[test]
    fn icons_in_the_items_own_folder() {
        let dir = std::env::temp_dir().join(format!("tessera-tray-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in [
            "hicolor/16x16/apps",
            "hicolor/48x48/apps",
            "hicolor/22x22@2/apps",
        ] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        std::fs::write(dir.join("hicolor/16x16/apps/app.png"), b"").unwrap();
        std::fs::write(dir.join("hicolor/48x48/apps/app.png"), b"").unwrap();
        std::fs::write(dir.join("hicolor/22x22@2/apps/app.png"), b"").unwrap();
        std::fs::write(dir.join("other.png"), b"").unwrap();
        let found = |size| find_in_folder(&dir, "app", size).unwrap();
        assert!(found(20).ends_with("hicolor/22x22@2/apps/app.png"));
        assert!(found(30).ends_with("hicolor/48x48/apps/app.png"));
        assert!(found(96).ends_with("hicolor/48x48/apps/app.png"));
        assert!(found(16).ends_with("hicolor/16x16/apps/app.png"));
        // Directly in the folder, and an SVG beats every PNG.
        assert!(
            find_in_folder(&dir, "other", 16)
                .unwrap()
                .ends_with("other.png")
        );
        std::fs::write(dir.join("app.svg"), b"").unwrap();
        assert!(found(16).ends_with("app.svg"));
        assert!(find_in_folder(&dir, "missing", 16).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
