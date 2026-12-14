//! The menus of tray items: a client of `com.canonical.dbusmenu`, the menu
//! protocol of StatusNotifierItems (libdbusmenu, Qt, Electron, `ksni`).
//!
//! The item exports its menu as a tree of numbered entries with
//! properties. Before it opens, the host says so (`AboutToShow`, which lets
//! the app fill in the menu), fetches the whole tree (`GetLayout`) and
//! turns it into the menu model both platforms share ([`Item`]); Tessera
//! shows it like its own menus (`menu::popup`). The entry the user chooses
//! goes back to the item as an `Event` "clicked" with its number.
//!
//! Submenus some apps fill only when they are about to open (Qt does), so a
//! submenu that comes without entries is asked for once more with its own
//! `AboutToShow` before the menu is shown: a menu can then be navigated
//! completely without talking to the app while it is open, the way
//! Tessera's menus run.

use zbus::blocking::Connection;
use zbus::zvariant::{OwnedValue, Value};

use crate::dbus::{self, Properties};
use crate::menu::Item;

pub(crate) const INTERFACE: &str = "com.canonical.dbusmenu";

/// How many empty submenus are asked for separately at most (each costs
/// two calls while the user waits for the menu).
const LAZY_SUBMENUS: usize = 16;

/// An entry of a dbusmenu layout with the properties the bar uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Node {
    pub(crate) id: i32,
    pub(crate) separator: bool,
    pub(crate) label: String,
    pub(crate) enabled: bool,
    pub(crate) visible: bool,
    /// For check boxes and radio buttons (`toggle-type`): whether it is on.
    pub(crate) toggled: Option<bool>,
    /// Has a submenu (`children-display` "submenu"), even if it came
    /// without entries.
    pub(crate) submenu: bool,
    pub(crate) children: Vec<Node>,
}

impl Node {
    /// The entry `id` with its properties (`a{sv}`) and children (`av`).
    fn new<'a>(id: i32, props: &Properties, children: impl Iterator<Item = &'a Value<'a>>) -> Self {
        let text = |name: &str| props.get(name).and_then(|v| dbus::as_str(v));
        let flag = |name: &str| match props.get(name).map(|v| dbus::plain(v)) {
            Some(Value::Bool(b)) => *b,
            // Both default to true.
            _ => true,
        };
        let toggled = match text("toggle-type") {
            Some("checkmark" | "radio") => Some(matches!(
                props.get("toggle-state").map(|v| dbus::plain(v)),
                Some(Value::I32(1))
            )),
            _ => None,
        };
        let children: Vec<Node> = children.filter_map(Node::from_value).collect();
        Self {
            id,
            separator: text("type") == Some("separator"),
            label: text("label").unwrap_or_default().to_owned(),
            enabled: flag("enabled"),
            visible: flag("visible"),
            toggled,
            submenu: text("children-display") == Some("submenu") || !children.is_empty(),
            children,
        }
    }

    /// An entry as it comes in the `av` of its parent: `(ia{sv}av)`.
    fn from_value(value: &Value<'_>) -> Option<Self> {
        let Value::Structure(s) = dbus::plain(value) else {
            return None;
        };
        let [id, props, children] = s.fields() else {
            return None;
        };
        let Value::I32(id) = dbus::plain(id) else {
            return None;
        };
        let children: Vec<&Value<'_>> = match dbus::plain(children) {
            Value::Array(items) => items.iter().collect(),
            _ => Vec::new(),
        };
        Some(Self::new(*id, &dbus::as_dict(props), children.into_iter()))
    }

    /// The entry `id` somewhere below this one (or this one).
    fn find_mut(&mut self, id: i32) -> Option<&mut Node> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter_mut().find_map(|c| c.find_mut(id))
    }

    /// The ids of the visible submenus below this one that came without
    /// entries.
    fn empty_submenus(&self, out: &mut Vec<i32>) {
        for child in self.children.iter().filter(|c| c.visible) {
            if child.submenu && child.children.is_empty() {
                out.push(child.id);
            }
            child.empty_submenus(out);
        }
    }
}

/// A label as shown: `_` marks the access key in dbusmenu labels (dropped,
/// Tessera's menus have none), `__` is an underscore.
pub(crate) fn label(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            if chars.peek() == Some(&'_') {
                chars.next();
                out.push('_');
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// A menu ready to show: the entries in Tessera's model, and for each id
/// handed out there the number of the dbusmenu entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Menu {
    pub(crate) items: Vec<Item>,
    /// `ids[i]` belongs to the entry with id `i + 1` (Tessera's ids are not
    /// 0, dbusmenu's may be).
    ids: Vec<i32>,
}

impl Menu {
    /// The dbusmenu entry of the id the menu returned.
    pub(crate) fn dbus_id(&self, chosen: u32) -> Option<i32> {
        let index = usize::try_from(chosen).ok()?.checked_sub(1)?;
        self.ids.get(index).copied()
    }

    /// The menu of the children of `root`.
    pub(crate) fn from_layout(root: &Node) -> Self {
        let mut menu = Self::default();
        menu.items = menu.convert(&root.children);
        menu
    }

    /// `nodes` as menu items: hidden ones left out, separators only between
    /// entries (none at the ends, never two in a row).
    fn convert(&mut self, nodes: &[Node]) -> Vec<Item> {
        let mut items: Vec<Item> = Vec::new();
        for node in nodes.iter().filter(|n| n.visible) {
            if node.separator {
                if items.last().is_some_and(|i| *i != Item::Separator) {
                    items.push(Item::Separator);
                }
                continue;
            }
            let text = label(&node.label);
            let item = if node.submenu && node.enabled {
                Item::Submenu {
                    label: text,
                    items: self.convert(&node.children),
                }
            } else {
                self.ids.push(node.id);
                Item::Entry {
                    id: self.ids.len() as u32,
                    label: text,
                    checked: node.toggled == Some(true),
                    // A disabled submenu shows as a disabled entry.
                    enabled: node.enabled && !node.submenu,
                }
            };
            items.push(item);
        }
        if items.last() == Some(&Item::Separator) {
            items.pop();
        }
        items
    }
}

/// The layout below the entry `parent`, all levels deep.
fn get_layout(conn: &Connection, bus: &str, path: &str, parent: i32) -> zbus::Result<Node> {
    let reply = conn.call_method(
        Some(bus),
        path,
        Some(INTERFACE),
        "GetLayout",
        &(parent, -1i32, Vec::<String>::new()),
    )?;
    let (_revision, (id, props, children)): (u32, (i32, Properties, Vec<OwnedValue>)) =
        reply.body().deserialize()?;
    Ok(Node::new(id, &props, children.iter().map(|c| &**c)))
}

/// Tells the item that the entry `id` is about to open. Errors do not
/// matter: not every item implements it (or needs to).
fn about_to_show(conn: &Connection, bus: &str, path: &str, id: i32) {
    if let Err(e) = conn.call_method(Some(bus), path, Some(INTERFACE), "AboutToShow", &(id,)) {
        tracing::trace!(bus, path, id, "AboutToShow failed: {e}");
    }
}

/// The whole menu of the item `bus` at the object `path`, ready to open.
pub(crate) fn fetch(conn: &Connection, bus: &str, path: &str) -> zbus::Result<Menu> {
    about_to_show(conn, bus, path, 0);
    let mut root = get_layout(conn, bus, path, 0)?;
    let mut empty = Vec::new();
    root.empty_submenus(&mut empty);
    for id in empty.into_iter().take(LAZY_SUBMENUS) {
        about_to_show(conn, bus, path, id);
        match get_layout(conn, bus, path, id) {
            Ok(filled) => {
                if let Some(node) = root.find_mut(id) {
                    node.children = filled.children;
                }
            }
            Err(e) => tracing::debug!(bus, path, id, "Submenu not read: {e}"),
        }
    }
    Ok(Menu::from_layout(&root))
}

/// Tells the item that its entry `id` was chosen.
pub(crate) fn clicked(conn: &Connection, bus: &str, path: &str, id: i32) -> zbus::Result<()> {
    conn.call_method(
        Some(bus),
        path,
        Some(INTERFACE),
        "Event",
        &(id, "clicked", Value::I32(0), 0u32),
    )
    .map(drop)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use zbus::zvariant::StructureBuilder;

    use super::*;
    use crate::dbus::tests::owned;

    /// An entry as an item sends it: `(ia{sv}av)`.
    fn entry(
        id: i32,
        props: &[(&str, Value<'static>)],
        children: Vec<Value<'static>>,
    ) -> Value<'static> {
        let props: HashMap<String, Value<'static>> = props
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.try_clone().unwrap()))
            .collect();
        let children: Vec<Value<'static>> = children
            .into_iter()
            .map(|c| Value::Value(Box::new(c)))
            .collect();
        Value::from(
            StructureBuilder::new()
                .add_field(id)
                .add_field(props)
                .append_field(Value::Array(children.into()))
                .build()
                .unwrap(),
        )
    }

    fn text(s: &str) -> Value<'static> {
        Value::from(s.to_owned())
    }

    fn root(children: Vec<Value<'static>>) -> Node {
        let value = entry(0, &[("children-display", text("submenu"))], children);
        Node::from_value(&value).unwrap()
    }

    #[test]
    fn labels_lose_their_access_keys() {
        assert_eq!(label("_Open"), "Open");
        assert_eq!(label("Save _As…"), "Save As…");
        assert_eq!(label("my__scene"), "my_scene");
        assert_eq!(label("a___b"), "a_b");
        assert_eq!(label("plain"), "plain");
        assert_eq!(label("end_"), "end");
    }

    #[test]
    fn a_layout_becomes_the_shared_menu() {
        let layout = root(vec![
            entry(1, &[("label", text("_Show window"))], vec![]),
            entry(2, &[("type", text("separator"))], vec![]),
            entry(
                3,
                &[
                    ("label", text("Notifications")),
                    ("toggle-type", text("checkmark")),
                    ("toggle-state", Value::I32(1)),
                ],
                vec![],
            ),
            entry(
                4,
                &[
                    ("label", text("Quiet")),
                    ("toggle-type", text("radio")),
                    ("toggle-state", Value::I32(0)),
                    ("enabled", Value::Bool(false)),
                ],
                vec![],
            ),
            entry(
                5,
                &[("label", text("Hidden")), ("visible", Value::Bool(false))],
                vec![],
            ),
            entry(
                6,
                &[
                    ("label", text("More")),
                    ("children-display", text("submenu")),
                ],
                vec![entry(7, &[("label", text("A__B"))], vec![])],
            ),
            entry(8, &[("type", text("separator"))], vec![]),
            entry(9, &[("type", text("separator"))], vec![]),
            entry(10, &[("label", text("Quit"))], vec![]),
            entry(11, &[("type", text("separator"))], vec![]),
        ]);
        let menu = Menu::from_layout(&layout);
        let entry = |id, label: &str, checked, enabled| Item::Entry {
            id,
            label: label.to_owned(),
            checked,
            enabled,
        };
        assert_eq!(
            menu.items,
            [
                entry(1, "Show window", false, true),
                Item::Separator,
                entry(2, "Notifications", true, true),
                entry(3, "Quiet", false, false),
                Item::Submenu {
                    label: "More".into(),
                    items: vec![entry(4, "A_B", false, true)],
                },
                Item::Separator,
                entry(5, "Quit", false, true),
            ]
        );
        // The ids handed out map back to the item's numbers.
        assert_eq!(menu.dbus_id(1), Some(1));
        assert_eq!(menu.dbus_id(2), Some(3));
        assert_eq!(menu.dbus_id(4), Some(7));
        assert_eq!(menu.dbus_id(5), Some(10));
        assert_eq!(menu.dbus_id(0), None);
        assert_eq!(menu.dbus_id(6), None);
    }

    #[test]
    fn empty_and_disabled_submenus() {
        let mut layout = root(vec![
            entry(
                1,
                &[
                    ("label", text("Lazy")),
                    ("children-display", text("submenu")),
                ],
                vec![],
            ),
            entry(
                2,
                &[
                    ("label", text("Off")),
                    ("children-display", text("submenu")),
                    ("enabled", Value::Bool(false)),
                ],
                vec![entry(3, &[("label", text("x"))], vec![])],
            ),
        ]);
        let mut empty = Vec::new();
        layout.empty_submenus(&mut empty);
        assert_eq!(empty, [1]);
        // Filled in later, as `fetch` does.
        let filled = root(vec![entry(4, &[("label", text("Now"))], vec![])]);
        layout.find_mut(1).unwrap().children = filled.children;
        let menu = Menu::from_layout(&layout);
        assert_eq!(
            menu.items,
            [
                Item::Submenu {
                    label: "Lazy".into(),
                    items: vec![Item::entry(1, "Now")],
                },
                Item::Entry {
                    id: 2,
                    label: "Off".into(),
                    checked: false,
                    enabled: false,
                },
            ]
        );
        assert_eq!(menu.dbus_id(1), Some(4));
        assert_eq!(menu.dbus_id(2), Some(2));
    }

    #[test]
    fn the_root_as_get_layout_returns_it() {
        let mut props: Properties = HashMap::new();
        props.insert("children-display".into(), owned("submenu"));
        let children = [owned(entry(1, &[("label", text("One"))], vec![]))];
        let node = Node::new(0, &props, children.iter().map(|c| &**c));
        assert_eq!(node.children.len(), 1);
        assert_eq!(node.children[0].label, "One");
        assert!(node.submenu);
    }
}
