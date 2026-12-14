//! What a popup menu is, without how it is drawn: its entries, where its
//! panels go, which entry is selected and what pointer and keys do to it.
//! Shared by both platforms (`tessera-linux` compiles this same file as its
//! `menu::model`, see the `#[path]` there), so that menus behave the same
//! on Windows and on Linux; the platform measures the labels, draws the
//! panels, runs the submenu timer and translates its input.

use std::collections::HashMap;

use tessera_core::config::Color;
use tessera_core::geometry::{Rect, scale_px};

/// A line of a menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Entry {
        /// What the menu returns when it is chosen; not 0.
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

    pub(crate) fn label(&self) -> &str {
        match self {
            Self::Entry { label, .. } | Self::Submenu { label, .. } => label,
            Self::Separator => "",
        }
    }

    /// Can be selected: an entry that is enabled, or a submenu.
    pub(crate) fn selectable(&self) -> bool {
        match self {
            Self::Entry { enabled, .. } => *enabled,
            Self::Submenu { items, .. } => !items.is_empty(),
            Self::Separator => false,
        }
    }
}

/// How a menu looks: the colours of the task bar it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub background: Color,
    pub highlight: Color,
    pub dpi: u32,
}

/// The pointer resting this long on an entry opens its submenu (or closes
/// the one open beside another entry); passing over entries on the way to
/// a submenu does not close it.
pub(crate) const SUBMENU_MS: u32 = 250;

/// A key that does something in a menu, translated by the platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuKey {
    Up,
    Down,
    /// Opens the submenu of the selected entry.
    Right,
    /// Closes the deepest submenu.
    Left,
    /// Closes the deepest submenu, or the menu.
    Escape,
    /// Enter or Space: chooses the selected entry or opens its submenu.
    Choose,
    /// Alt or F10: closes the menu.
    Close,
}

/// A menu or submenu that is open.
#[derive(Debug, Clone)]
pub(crate) struct Level {
    pub(crate) items: Vec<Item>,
    pub(crate) rect: Rect,
    pub(crate) selected: Option<usize>,
    /// In the menu before: the entry this submenu belongs to.
    pub(crate) parent: Option<usize>,
}

/// An open menu with its submenus, in physical pixels: what it shows and
/// how it reacts. The platform hands it pointer positions (in the
/// coordinates of [`MenuState::bounds`]) and keys, redraws it when
/// [`MenuState::look`] changes, keeps a timer of [`SUBMENU_MS`] running
/// while [`MenuState::pending`] is `Some` (restarted whenever it changes)
/// and calls [`MenuState::on_timer`] when it fires; it closes the menu
/// once [`MenuState::done`] is `Some`.
#[derive(Debug, Clone)]
pub(crate) struct MenuState {
    pub(crate) metrics: Metrics,
    /// The work area of the monitor the menu is on.
    pub(crate) bounds: Rect,
    pub(crate) levels: Vec<Level>,
    /// Entry (level, index) the pointer rests on, whose submenu opens (or
    /// whose level loses its submenu) when the timer fires.
    pub(crate) pending: Option<(usize, usize)>,
    /// `Some` once closed: the id chosen, if any.
    pub(crate) done: Option<Option<u32>>,
    /// Width of every label of the menu and its submenus, measured by the
    /// platform before it opens.
    widths: HashMap<String, i32>,
}

impl MenuState {
    /// The menu `items` opened at `point` (below and right of it, as far
    /// as `bounds` allow); `measure` gives the width of a label in the
    /// menu's font.
    pub(crate) fn open(
        items: &[Item],
        point: (i32, i32),
        bounds: Rect,
        dpi: u32,
        mut measure: impl FnMut(&str) -> i32,
    ) -> Self {
        let mut widths = HashMap::new();
        measure_all(items, &mut widths, &mut measure);
        let mut state = Self {
            metrics: Metrics::new(dpi),
            bounds,
            levels: Vec::new(),
            pending: None,
            done: None,
            widths,
        };
        let size = state.size_of(items);
        state.levels = vec![Level {
            items: items.to_vec(),
            rect: place_root(point, size, bounds),
            selected: None,
            parent: None,
        }];
        state
    }

    /// What decides the picture: the open levels and their selections.
    /// The menu needs drawing again when this changes.
    pub(crate) fn look(&self) -> (usize, Vec<Option<usize>>) {
        (
            self.levels.len(),
            self.levels.iter().map(|l| l.selected).collect(),
        )
    }

    /// The area all open levels cover.
    pub(crate) fn area(&self) -> Option<Rect> {
        self.levels.iter().map(|l| l.rect).reduce(|a, b| {
            Rect::from_ltrb(
                a.x.min(b.x),
                a.y.min(b.y),
                a.right().max(b.right()),
                a.bottom().max(b.bottom()),
            )
        })
    }

    fn size_of(&self, items: &[Item]) -> (i32, i32) {
        let widths: Vec<i32> = items
            .iter()
            .map(|item| self.widths.get(item.label()).copied().unwrap_or(0))
            .collect();
        panel_size(items, &widths, &self.metrics)
    }

    /// Opens the submenu of entry `row` of level `level` (closing deeper
    /// ones); with `select`, its first entry is selected (keyboard).
    fn open_submenu(&mut self, level: usize, row: usize, select: bool) {
        self.levels.truncate(level + 1);
        let parent = &self.levels[level];
        let Some(Item::Submenu { items, .. }) = parent.items.get(row) else {
            return;
        };
        let items = items.clone();
        let parent_rect = parent.rect;
        let row_rect = row_rects(&parent.items, parent_rect, &self.metrics)[row];
        self.levels[level].selected = Some(row);
        let size = self.size_of(&items);
        let rect = place_submenu(parent_rect, row_rect, size, self.bounds, &self.metrics);
        let selected = if select {
            step(&items, None, true)
        } else {
            None
        };
        self.levels.push(Level {
            items,
            rect,
            selected,
            parent: Some(row),
        });
    }

    /// The submenu timer fired.
    pub(crate) fn on_timer(&mut self) {
        let Some((level, row)) = self.pending.take() else {
            return;
        };
        if level >= self.levels.len() {
            return;
        }
        let is_submenu = matches!(
            self.levels[level].items.get(row),
            Some(Item::Submenu { .. })
        );
        if is_submenu {
            self.open_submenu(level, row, false);
        } else {
            self.levels.truncate(level + 1);
        }
    }

    /// The pointer moved to `x`/`y`.
    pub(crate) fn on_move(&mut self, x: i32, y: i32) {
        let Some((level, row)) = hit(&self.levels, &self.metrics, x, y) else {
            return;
        };
        // Back in a submenu: its entry in the menu before stays selected.
        for l in 1..=level {
            self.levels[l - 1].selected = self.levels[l].parent;
        }
        let Some(row) = row else {
            return;
        };
        let item = &self.levels[level].items[row];
        let selectable = item.selectable();
        let wants = matches!(item, Item::Submenu { .. }) && selectable;
        self.levels[level].selected = selectable.then_some(row);
        let open_here = self
            .levels
            .get(level + 1)
            .is_some_and(|sub| sub.parent == Some(row));
        let deeper = self.levels.len() > level + 1;
        if open_here {
            self.pending = None;
        } else if deeper || wants {
            self.pending = Some((level, row));
        } else {
            self.pending = None;
        }
    }

    /// A button was released at `x`/`y`.
    pub(crate) fn on_release(&mut self, x: i32, y: i32) {
        if let Some((level, Some(row))) = hit(&self.levels, &self.metrics, x, y) {
            self.choose(level, row);
        }
    }

    /// A button was pressed at `x`/`y`: beside the menu it closes it.
    pub(crate) fn on_press(&mut self, x: i32, y: i32) {
        if hit(&self.levels, &self.metrics, x, y).is_none() {
            self.done = Some(None);
        }
    }

    fn choose(&mut self, level: usize, row: usize) {
        match &self.levels[level].items[row] {
            Item::Entry {
                id, enabled: true, ..
            } => self.done = Some(Some(*id)),
            Item::Submenu { items, .. } if !items.is_empty() => {
                self.pending = None;
                self.open_submenu(level, row, false);
            }
            _ => {}
        }
    }

    pub(crate) fn on_key(&mut self, key: MenuKey) {
        let deepest = self.levels.len() - 1;
        let level = &mut self.levels[deepest];
        match key {
            MenuKey::Up | MenuKey::Down => {
                level.selected = step(&level.items, level.selected, key == MenuKey::Down);
                self.pending = None;
            }
            MenuKey::Right => {
                if let Some(row) = level.selected
                    && matches!(level.items[row], Item::Submenu { .. })
                {
                    self.open_submenu(deepest, row, true);
                }
            }
            MenuKey::Left => {
                if deepest > 0 {
                    self.levels.pop();
                }
            }
            MenuKey::Escape => {
                if deepest > 0 {
                    self.levels.pop();
                } else {
                    self.done = Some(None);
                }
            }
            MenuKey::Choose => {
                if let Some(row) = level.selected {
                    if matches!(level.items[row], Item::Submenu { .. }) {
                        self.open_submenu(deepest, row, true);
                    } else {
                        self.choose(deepest, row);
                    }
                }
            }
            MenuKey::Close => self.done = Some(None),
        }
    }
}

/// Measures the labels of `items` and of their submenus into `widths`.
fn measure_all(
    items: &[Item],
    widths: &mut HashMap<String, i32>,
    measure: &mut impl FnMut(&str) -> i32,
) {
    for item in items {
        let label = item.label();
        if !widths.contains_key(label) {
            widths.insert(label.to_owned(), measure(label));
        }
        if let Item::Submenu { items, .. } = item {
            measure_all(items, widths, measure);
        }
    }
}

// ----- Sizes, places, selection ------------------------------------------------

/// Sizes in physical pixels for a dpi.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Metrics {
    pub(crate) scale: f32,
    pub(crate) row: i32,
    pub(crate) separator: i32,
    /// Room around the entries.
    pub(crate) padding: i32,
    /// Room before the label (for the check mark) and after it (for the
    /// arrow of a submenu).
    pub(crate) text_left: i32,
    pub(crate) text_right: i32,
    pub(crate) min_width: i32,
    pub(crate) radius: f32,
}

impl Metrics {
    pub(crate) fn new(dpi: u32) -> Self {
        let px = |v: u32| scale_px(v, dpi);
        let scale = dpi as f32 / 96.0;
        Self {
            scale,
            row: px(28),
            separator: px(9),
            padding: px(4),
            text_left: px(28),
            text_right: px(28),
            min_width: px(150),
            radius: 6.0 * scale,
        }
    }
}

fn row_height(item: &Item, m: &Metrics) -> i32 {
    match item {
        Item::Separator => m.separator,
        _ => m.row,
    }
}

/// Size of a menu whose labels are `widths` wide.
fn panel_size(items: &[Item], widths: &[i32], m: &Metrics) -> (i32, i32) {
    let text = widths.iter().copied().max().unwrap_or(0);
    let width = (text + m.text_left + m.text_right).max(m.min_width) + 2 * m.padding;
    let height = items.iter().map(|i| row_height(i, m)).sum::<i32>() + 2 * m.padding;
    (width, height)
}

/// The rects of the entries of a menu at `rect`.
pub(crate) fn row_rects(items: &[Item], rect: Rect, m: &Metrics) -> Vec<Rect> {
    let mut y = rect.y + m.padding;
    items
        .iter()
        .map(|item| {
            let height = row_height(item, m);
            let row = Rect::new(rect.x + m.padding, y, rect.width - 2 * m.padding, height);
            y += height;
            row
        })
        .collect()
}

/// Place of a menu of `size` opened at `point`: below and right of it,
/// or above and left where the monitor ends.
fn place_root((x, y): (i32, i32), (w, h): (i32, i32), bounds: Rect) -> Rect {
    let x = if x + w > bounds.right() { x - w } else { x };
    let y = if y + h > bounds.bottom() { y - h } else { y };
    let x = x.min(bounds.right() - w).max(bounds.x);
    let y = y.min(bounds.bottom() - h).max(bounds.y);
    Rect::new(x, y, w, h)
}

/// Place of a submenu of `size` for the entry `row` of the menu `parent`:
/// right of it, level with the entry, or left of it where the monitor
/// ends.
fn place_submenu(parent: Rect, row: Rect, (w, h): (i32, i32), bounds: Rect, m: &Metrics) -> Rect {
    let x = if parent.right() + w > bounds.right() {
        parent.x - w
    } else {
        parent.right()
    };
    let y = row.y - m.padding;
    let x = x.min(bounds.right() - w).max(bounds.x);
    let y = y.min(bounds.bottom() - h).max(bounds.y);
    Rect::new(x, y, w, h)
}

/// The entry under a point: (level, entry), the entry `None` on a
/// separator or the room around the entries; `None` beside all menus.
/// Deeper menus lie on top.
fn hit(levels: &[Level], m: &Metrics, x: i32, y: i32) -> Option<(usize, Option<usize>)> {
    let (index, level) = levels
        .iter()
        .enumerate()
        .rev()
        .find(|(_, l)| l.rect.contains_point(x, y))?;
    let row = row_rects(&level.items, level.rect, m)
        .iter()
        .position(|r| r.contains_point(x, y))
        .filter(|&i| !matches!(level.items[i], Item::Separator));
    Some((index, row))
}

/// The next entry that can be selected after (or before) `from`, around
/// the end; the first (last) one without a selection.
fn step(items: &[Item], from: Option<usize>, down: bool) -> Option<usize> {
    let n = items.len();
    if n == 0 {
        return None;
    }
    let start = match (from, down) {
        (Some(i), true) => i + 1,
        (Some(i), false) => i + n - 1,
        (None, true) => 0,
        (None, false) => n - 1,
    };
    (0..n)
        .map(|k| {
            if down {
                (start + k) % n
            } else {
                (start + n - k) % n
            }
        })
        .find(|&i| items[i].selectable())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<Item> {
        vec![
            Item::entry(1, "Float"),
            Item::Submenu {
                label: "Move to desktop".into(),
                items: vec![Item::entry(100, "Desktop 1")],
            },
            Item::Entry {
                id: 2,
                label: "Here".into(),
                checked: true,
                enabled: false,
            },
            Item::Separator,
            Item::entry(3, "Close"),
        ]
    }

    #[test]
    fn a_menu_is_as_wide_as_its_longest_label() {
        let m = Metrics::new(96);
        let items = items();
        // Short labels: the smallest width.
        assert_eq!(panel_size(&items, &[20, 30, 10, 0, 25], &m).0, 150 + 8);
        // A long one: it and the room before and after it.
        assert_eq!(
            panel_size(&items, &[200, 30, 10, 0, 25], &m).0,
            200 + 56 + 8
        );
        // Four entries and a separator.
        assert_eq!(panel_size(&items, &[0; 5], &m).1, 4 * 28 + 9 + 8);
        // Twice as large at 192 dpi.
        let m2 = Metrics::new(192);
        assert_eq!(panel_size(&items, &[0; 5], &m2).1, 2 * (4 * 28 + 9 + 8));
    }

    #[test]
    fn menus_stay_on_the_monitor() {
        let bounds = Rect::new(0, 32, 1920, 1048);
        // Below and right of the pointer.
        assert_eq!(
            place_root((100, 40), (200, 300), bounds),
            Rect::new(100, 40, 200, 300)
        );
        // At the right edge: left of it; at the bottom: above it.
        assert_eq!(
            place_root((1900, 1000), (200, 300), bounds),
            Rect::new(1700, 700, 200, 300)
        );
        // Monitors left of the primary one have negative coordinates.
        let left = Rect::new(-1920, 0, 1920, 1200);
        assert_eq!(place_root((-1910, 10), (200, 300), left).x, -1910);

        let m = Metrics::new(96);
        let parent = Rect::new(100, 40, 200, 300);
        let row = Rect::new(104, 72, 192, 28);
        // Right of the menu, its first entry level with the entry.
        assert_eq!(
            place_submenu(parent, row, (180, 100), bounds, &m),
            Rect::new(300, 68, 180, 100)
        );
        // No room at the right: left of it.
        let parent = Rect::new(1700, 40, 200, 300);
        assert_eq!(place_submenu(parent, row, (180, 100), bounds, &m).x, 1520);
        // Near the bottom it moves up.
        let low = Rect::new(104, 1050, 192, 28);
        assert_eq!(
            place_submenu(Rect::new(100, 800, 200, 300), low, (180, 100), bounds, &m).y,
            980
        );
    }

    #[test]
    fn the_selection_skips_what_cannot_be_chosen() {
        let items = items();
        assert_eq!(step(&items, None, true), Some(0));
        assert_eq!(step(&items, Some(0), true), Some(1));
        // Past the disabled entry and the separator.
        assert_eq!(step(&items, Some(1), true), Some(4));
        // Around the end.
        assert_eq!(step(&items, Some(4), true), Some(0));
        assert_eq!(step(&items, None, false), Some(4));
        assert_eq!(step(&items, Some(4), false), Some(1));
        assert_eq!(step(&items, Some(0), false), Some(4));
        assert_eq!(step(&[Item::Separator], None, true), None);
    }

    #[test]
    fn entries_are_found_under_the_pointer() {
        let m = Metrics::new(96);
        let root = Level {
            items: items(),
            rect: Rect::new(100, 40, 200, 4 * 28 + 9 + 8),
            selected: None,
            parent: None,
        };
        let sub = Level {
            items: vec![Item::entry(100, "Desktop 1")],
            rect: Rect::new(290, 68, 180, 36),
            selected: None,
            parent: Some(1),
        };
        let levels = vec![root, sub];
        // First entry, then the separator (no entry) and the last one.
        assert_eq!(hit(&levels, &m, 150, 50), Some((0, Some(0))));
        assert_eq!(hit(&levels, &m, 150, 40 + 4 + 3 * 28 + 4), Some((0, None)));
        assert_eq!(
            hit(&levels, &m, 150, 40 + 4 + 3 * 28 + 9 + 5),
            Some((0, Some(4)))
        );
        // The submenu lies on top where they overlap.
        assert_eq!(hit(&levels, &m, 295, 80), Some((1, Some(0))));
        // Beside both.
        assert_eq!(hit(&levels, &m, 600, 80), None);
        assert_eq!(hit(&levels, &m, 50, 50), None);
    }
}
