//! What a task bar shows, without how it is drawn: the platform-neutral part
//! of the task bar. `tessera-linux` compiles this same file as its
//! `taskbar::model` (see the `#[path]` there), so both platforms build bars
//! from the same types; it may only use what both crates have
//! (`crate::window::Window`, `crate::health`, `crate::sensors`).

use tessera_core::config::{BarPosition, Color};
use tessera_core::geometry::Rect;
use tessera_core::tree::ZoneMode;

use crate::health::Battery;
use crate::sensors::{Link, Media, Network, Volume};
use crate::window::Window;

/// How a window appears in the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    /// Has the keyboard focus.
    Focused,
    Visible,
    /// Covered by another window of its stack or by a monocle window.
    Hidden,
    Minimized,
}

/// A window in the bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub window: Window,
    pub title: String,
    pub state: TaskState,
    /// Belongs to a stack: stretched over the room of its zone, like the
    /// tabs above a stack.
    pub stacked: bool,
    /// Asks for attention (see [`Event::Attention`](crate::events::Event::Attention)).
    pub attention: bool,
}

/// How a workspace button looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceState {
    /// Shown on this monitor.
    Shown,
    /// Hidden, its windows are minimized.
    Hidden,
}

/// The button of a numbered workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceButton {
    pub number: u32,
    /// Number and name, e.g. `3: Mail`.
    pub label: String,
    pub state: SpaceState,
    /// For a group of windows in a zone (workspace mode "zone"): the left
    /// edge of the zone's segment in screen coordinates, where the button
    /// goes, before the windows of the segment. `None`: after the desktop
    /// buttons.
    pub anchor: Option<i32>,
}

/// The button that shows how a zone arranges its windows and changes it,
/// at the right end of the zone's part of the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZoneButton {
    /// 0-based index of the zone in its workspace.
    pub zone: usize,
    pub mode: ZoneMode,
    /// The right edge of the zone's segment in screen coordinates.
    pub right: i32,
}

/// Part of the bar above a zone (or above zones that lie on top of each
/// other) with the windows shown there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// Left and right edge in screen coordinates.
    pub left: i32,
    pub right: i32,
    pub tasks: Vec<Task>,
}

/// Contents of a task bar.
#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    /// Area of the bar in screen coordinates.
    pub rect: Rect,
    pub dpi: u32,
    /// The desktop buttons from left to right, each the 0-based index of
    /// its desktop (see [`desktop_order`]; the number of desktops stands
    /// for one that a click creates). Empty: no desktop selector.
    pub desktops: Vec<usize>,
    /// 0-based.
    pub current_desktop: Option<usize>,
    /// Desktops (0-based) with a window that asks for attention.
    pub attention_desktops: Vec<usize>,
    /// The desktop the private windows are hidden on (0-based): a lock
    /// instead of its number.
    pub private_desktop: Option<usize>,
    /// The desktop without windows that is offered to move on to: fainter.
    pub spare_desktop: Option<usize>,
    /// With workspaces: the current desktop as a label (e.g. `D2`) in
    /// place of the desktop buttons, which are left out then.
    pub desktop_label: Option<String>,
    /// The buttons of the workspaces of the monitor, after those of the
    /// desktops. Empty: none.
    pub spaces: Vec<SpaceButton>,
    /// From left to right, not overlapping.
    pub segments: Vec<Segment>,
    /// The buttons of the zones' modes; empty for none.
    pub zone_buttons: Vec<ZoneButton>,
    /// Date and time as shown; empty for none.
    pub clock: String,
    /// The indicators in order, each with the end of the bar it sits at
    /// (`Off`: left out).
    pub status: Vec<(Indicator, BarPosition)>,
    /// Where the button that opens the power menu sits.
    pub power_button: BarPosition,
    /// Readings in percent; otherwise as a picture only.
    pub percentages: bool,
    pub background: Color,
    pub highlight: Color,
    /// Marks what asks for attention.
    pub attention: Color,
    /// A close button at the right end of each entry that is wide enough.
    pub close_buttons: bool,
    /// A window is being dragged by its entry.
    pub drag: Option<DragMark>,
}

/// A reading shown in the bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Indicator {
    Battery(Battery),
    /// Processor load in percent.
    Cpu(u8),
    /// Memory in use in percent.
    Memory(u8),
    /// Volume of the default playback device.
    Volume(Volume),
    Network(Network),
    /// What a media player plays, always `max_width` logical pixels wide:
    /// the bar does not move with the length of the title.
    Media {
        media: Media,
        max_width: u32,
    },
    /// The output of a module of the configuration (`[[taskbar.modules]]`,
    /// 0-based), at most `max_width` logical pixels wide.
    Custom {
        index: u8,
        text: String,
        max_width: u32,
    },
    /// The key mode that is active (`key-mode <name>`): its name, marked.
    KeyMode(String),
}

/// The widest a key mode's name is shown, in logical pixels.
const KEY_MODE_WIDTH: u32 = 200;

/// What an [`Indicator`] shows, without the reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndicatorKind {
    Battery,
    Cpu,
    Memory,
    Volume,
    Network,
    Media,
    /// A module of the configuration, 0-based.
    Custom(u8),
    KeyMode,
}

impl Indicator {
    pub fn kind(&self) -> IndicatorKind {
        match self {
            Self::Battery(_) => IndicatorKind::Battery,
            Self::Cpu(_) => IndicatorKind::Cpu,
            Self::Memory(_) => IndicatorKind::Memory,
            Self::Volume(_) => IndicatorKind::Volume,
            Self::Network(_) => IndicatorKind::Network,
            Self::Media { .. } => IndicatorKind::Media,
            Self::Custom { index, .. } => IndicatorKind::Custom(*index),
            Self::KeyMode(_) => IndicatorKind::KeyMode,
        }
    }

    /// The label before the reading (none for the battery, which has a
    /// symbol) and the reading, e.g. `CPU` and `7%`.
    pub fn text(&self) -> (&'static str, String) {
        match self {
            Self::Battery(b) => ("", format!("{}%", b.percent)),
            Self::Cpu(p) => ("CPU ", format!("{p}%")),
            Self::Memory(p) => ("RAM ", format!("{p}%")),
            Self::Volume(v) if v.muted => ("VOL ", "Mute".into()),
            Self::Volume(v) => ("VOL ", format!("{}%", v.percent)),
            Self::Network(n) => {
                let reading = match n.link {
                    Link::None => "Offline",
                    Link::Wired => "LAN",
                    Link::Wireless => "Wi-Fi",
                    Link::Mobile => "Mobile",
                    Link::Other => "Online",
                };
                ("NET ", reading.into())
            }
            Self::Media { media, .. } => {
                // What a click does, as on a player's button: pause while
                // it plays, play while it is paused.
                let symbol = if media.playing {
                    "\u{23F8}"
                } else {
                    "\u{25B6}"
                };
                let text = if media.artist.is_empty() {
                    media.title.clone()
                } else {
                    format!("{} \u{2013} {}", media.artist, media.title)
                };
                ("", format!("{symbol} {text}"))
            }
            Self::Custom { text, .. } => ("", text.clone()),
            Self::KeyMode(name) => ("", name.clone()),
        }
    }

    /// The reading in words, e.g. for a tooltip: `Processor 7%`.
    pub fn describe(&self) -> String {
        match self {
            Self::Battery(b) if b.plugged => format!("Battery {}%, plugged in", b.percent),
            Self::Battery(b) => format!("Battery {}%", b.percent),
            Self::Cpu(p) => format!("Processor {p}%"),
            Self::Memory(p) => format!("Memory {p}% in use"),
            Self::Volume(v) if v.muted => format!("Volume {}%, muted", v.percent),
            Self::Volume(v) => format!("Volume {}%", v.percent),
            Self::Network(n) => {
                let link = match n.link {
                    Link::None => return "Not connected".into(),
                    Link::Wired => "Wired",
                    Link::Wireless => "Wi-Fi",
                    Link::Mobile => "Mobile broadband",
                    Link::Other => "Connected",
                };
                if n.internet {
                    format!("{link}, internet")
                } else {
                    format!("{link}, no internet")
                }
            }
            Self::Media { media, .. } => {
                let state = if media.playing { "Playing" } else { "Paused" };
                if media.artist.is_empty() {
                    format!("{state}: {}", media.title)
                } else {
                    format!("{state}: {} \u{2013} {}", media.artist, media.title)
                }
            }
            Self::Custom { text, .. } => text.clone(),
            Self::KeyMode(name) => {
                format!("Key mode {name}: Escape or a click leaves it")
            }
        }
    }

    /// High enough to be marked.
    pub fn alarming(&self) -> bool {
        match self {
            Self::Battery(b) => !b.plugged && b.percent <= 15,
            Self::Cpu(p) | Self::Memory(p) => *p >= 90,
            Self::Network(n) => !n.internet,
            Self::Volume(_) | Self::Media { .. } | Self::Custom { .. } | Self::KeyMode(_) => false,
        }
    }

    /// Text of any length: as wide as it is, up to this many logical
    /// pixels; `None` for readings of a fixed width.
    pub fn max_width(&self) -> Option<u32> {
        match self {
            Self::Media { max_width, .. } | Self::Custom { max_width, .. } => Some(*max_width),
            Self::KeyMode(_) => Some(KEY_MODE_WIDTH),
            _ => None,
        }
    }
}

/// How a bar shows a drag: the entry of the dragged window steps back and
/// the place it would go to is marked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DragMark {
    pub window: Window,
    pub target: Option<DropMark>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropMark {
    /// The button of the n-th desktop (0-based).
    Desktop(usize),
    /// The button of the workspace with this number.
    Space(u32),
    /// Left or right of the entry of a window.
    Before(Window),
    After(Window),
    /// Together with a window.
    Onto(Window),
    /// The room between two screen x positions, e.g. above a zone.
    Span {
        left: i32,
        right: i32,
    },
}

/// What the pointer is over while something is dragged along the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spot {
    /// Button of the n-th desktop (0-based).
    Desktop(usize),
    /// Button of the workspace with this number.
    Space(u32),
    /// The entry of a window; `permille` runs from its left edge (0) to its
    /// right edge (1000).
    Task { window: Window, permille: i32 },
    /// The room for windows, where there is none.
    Free,
}

/// What a click on the bar hits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarHit {
    /// Button of the n-th desktop (0-based).
    Desktop(usize),
    /// Button of the workspace with this number.
    Space(u32),
    Task(Window),
    /// The close button on the entry of a window.
    Close(Window),
    /// The date and time.
    Clock,
    Indicator(IndicatorKind),
    /// The power button.
    Power,
    /// The mode button of the zone with this index.
    ZoneMode(usize),
}

/// Marks the desktop of the hidden private windows, in the task bar and in
/// its name.
pub const PRIVATE_SYMBOL: &str = "\u{1F512}";

/// Number of desktop buttons: one for every desktop up to the last one
/// that holds windows and one more to move on to, which may not exist yet.
/// The current desktop always has a button, but an empty one does not earn
/// a further button.
///
/// `existing` is the number of desktops, `current` and `last_used` are
/// 0-based.
pub fn desktop_buttons(existing: usize, current: Option<usize>, last_used: Option<usize>) -> usize {
    if existing == 0 {
        return 0;
    }
    let used = last_used.map_or(1, |i| i + 2);
    let current = current.map_or(0, |i| i + 1);
    used.max(current).min(existing + 1)
}

/// The desktop buttons from left to right (0-based desktop indices) and
/// the spare one among them, the desktop without windows to move on to.
/// The private desktop, if there is one, comes last; the others are
/// numbered and counted as in [`desktop_buttons`] without it. A button
/// for a desktop that does not exist yet stands for `existing`, the index
/// a new desktop gets.
pub fn desktop_order(
    existing: usize,
    private: Option<usize>,
    current: Option<usize>,
    last_used: Option<usize>,
) -> (Vec<usize>, Option<usize>) {
    let private = private.filter(|p| *p < existing);
    let regular: Vec<usize> = (0..existing).filter(|i| Some(*i) != private).collect();
    let position =
        |desktop: Option<usize>| desktop.and_then(|d| regular.iter().position(|r| *r == d));
    let (current, last_used) = (position(current), position(last_used));
    let count = desktop_buttons(regular.len(), current, last_used);
    let mut order: Vec<usize> = (0..count)
        .map(|k| regular.get(k).copied().unwrap_or(existing))
        .collect();
    let spare = count
        .checked_sub(1)
        .filter(|k| last_used.is_none_or(|used| *k > used) && Some(*k) != current)
        .map(|k| order[k]);
    if let Some(private) = private
        && !order.is_empty()
    {
        order.push(private);
    }
    (order, spare)
}

/// Joins horizontal spans (left, right) that overlap, e.g. those of zones
/// lying on top of each other, and sorts them from left to right.
pub fn merge_spans(spans: impl IntoIterator<Item = (i32, i32)>) -> Vec<(i32, i32)> {
    let mut spans: Vec<(i32, i32)> = spans.into_iter().filter(|(l, r)| r > l).collect();
    spans.sort_unstable();
    let mut merged: Vec<(i32, i32)> = Vec::with_capacity(spans.len());
    for (left, right) in spans {
        match merged.last_mut() {
            Some(last) if left < last.1 => last.1 = last.1.max(right),
            _ => merged.push((left, right)),
        }
    }
    merged
}

/// Index of the segment `x` lies in, otherwise of the nearest one.
pub fn nearest_segment(segments: &[Segment], x: i32) -> Option<usize> {
    let distance = |s: &Segment| (s.left - x).max(x - (s.right - 1)).max(0);
    (0..segments.len()).min_by_key(|&i| distance(&segments[i]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(left: i32, right: i32, tasks: Vec<Task>) -> Segment {
        Segment { left, right, tasks }
    }

    #[test]
    fn desktops_up_to_the_last_one_in_use_and_one_more() {
        // Nothing anywhere: the current desktop and one to move on to.
        assert_eq!(desktop_buttons(3, Some(0), None), 1);
        assert_eq!(desktop_buttons(3, Some(0), Some(0)), 2);
        // Buttons count by position: unused desktops in between stay.
        assert_eq!(desktop_buttons(6, Some(0), Some(3)), 5);
        // All desktops in use: the further one does not exist yet.
        assert_eq!(desktop_buttons(3, Some(1), Some(2)), 4);
        // An empty current desktop is shown but does not earn another one.
        assert_eq!(desktop_buttons(4, Some(2), Some(0)), 3);
        assert_eq!(desktop_buttons(3, Some(2), None), 3);
        // Never more than one that would have to be created.
        assert_eq!(desktop_buttons(2, Some(1), Some(5)), 3);
        // Desktops cannot be read.
        assert_eq!(desktop_buttons(0, None, None), 0);
        assert_eq!(desktop_buttons(3, None, None), 1);
    }

    #[test]
    fn the_private_desktop_comes_last_and_the_spare_one_is_marked() {
        // Desktops 1 and 2 in use, the private one created as the 4th.
        assert_eq!(
            desktop_order(4, Some(3), Some(0), Some(1)),
            (vec![0, 1, 2, 3], Some(2))
        );
        // All others in use: the button for a new desktop stands for
        // index 4, the private desktop stays last.
        assert_eq!(
            desktop_order(4, Some(3), Some(0), Some(2)),
            (vec![0, 1, 2, 4, 3], Some(4))
        );
        // A desktop created after the private one: shown before it.
        assert_eq!(
            desktop_order(5, Some(2), Some(0), Some(3)),
            (vec![0, 1, 3, 4, 2], Some(4))
        );
        // On the private desktop: no regular button is current.
        assert_eq!(
            desktop_order(4, Some(3), Some(3), Some(1)),
            (vec![0, 1, 2, 3], Some(2))
        );
        // An empty current desktop at the end is not the spare one.
        assert_eq!(
            desktop_order(3, None, Some(2), Some(0)),
            (vec![0, 1, 2], None)
        );
        // Without a private desktop as before.
        assert_eq!(
            desktop_order(3, None, Some(0), Some(0)),
            (vec![0, 1], Some(1))
        );
        assert_eq!(desktop_order(0, None, None, None), (vec![], None));
    }

    #[test]
    fn overlapping_spans_are_joined() {
        // Two zones on top of each other left, one right of them.
        let merged = merge_spans([(1608, 2192), (1008, 1600), (1008, 1300), (5, 5)]);
        assert_eq!(merged, [(1008, 1600), (1608, 2192)]);
        // Touching is not overlapping.
        assert_eq!(merge_spans([(0, 10), (10, 20)]), [(0, 10), (10, 20)]);
        assert_eq!(merge_spans([(0, 10), (9, 20), (19, 30)]), [(0, 30)]);
    }

    #[test]
    fn nearest_segment_for_windows_outside_all_zones() {
        let segments = [segment(100, 200, vec![]), segment(300, 400, vec![])];
        assert_eq!(nearest_segment(&segments, 150), Some(0));
        assert_eq!(nearest_segment(&segments, 300), Some(1));
        assert_eq!(nearest_segment(&segments, 240), Some(0));
        assert_eq!(nearest_segment(&segments, 260), Some(1));
        assert_eq!(nearest_segment(&segments, 9000), Some(1));
        assert_eq!(nearest_segment(&[], 0), None);
    }
}
