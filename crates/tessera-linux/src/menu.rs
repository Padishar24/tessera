//! Context menus of the task bar.

use tessera_core::config::Color;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Entry {
        id: u32,
        label: String,
        checked: bool,
        enabled: bool,
    },
    Separator,
    Submenu {
        label: String,
        items: Vec<Item>,
    },
}

impl Item {
    pub fn entry(id: u32, label: impl Into<String>) -> Self {
        Self::Entry {
            id,
            label: label.into(),
            checked: false,
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub background: Color,
    pub highlight: Color,
    pub dpi: u32,
}
