//! Task bar at the top of a monitor: the virtual desktops, the windows on
//! the monitor above the zones they are in, date and time. Registered with
//! the shell as an app bar, so Windows keeps its strip out of the work area
//! (also for maximized windows). Clicks reach the daemon as
//! [`Event::TaskBarClicked`].
//!
//! The bar is not topmost: nothing overlaps the reserved strip unless the
//! user drags a window there, and a full-screen application simply covers
//! it.

use std::cell::Cell;
use std::collections::HashMap;
use std::mem::size_of;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use tessera_core::config::{BarPosition, Color};
use tessera_core::geometry::{Rect, scale_px};
use tessera_core::tree::ZoneMode;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::Shell::{
    ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABN_POSCHANGED, APPBARDATA,
    SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GWLP_USERDATA, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
    MA_NOACTIVATE, RegisterWindowMessageW, SM_CXDRAG, SM_CYDRAG, WM_APP, WM_CAPTURECHANGED,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_RBUTTONUP,
};
use windows::core::w;

use crate::events::{self, Event, MouseButton};
use crate::health::Battery;
use crate::icon;
use crate::layered::{LayeredWindow, Options};
use crate::menu;
use crate::sensors::{Link, Media, Network, Volume};
use crate::window::Window;

/// Message the shell sends its app bar notifications with.
const WM_APPBAR: u32 = WM_APP + 2;

/// The pointer has left the window (asked for with `TrackMouseEvent`).
const WM_MOUSELEAVE: u32 = 0x02A3;
/// One notch of the wheel.
const WHEEL_NOTCH: i32 = 120;

/// A bar is moved at most [`MAX_MOVES`] times within this time. Moving it
/// changes the work area, which makes the daemon dock it again; should the
/// shell answer that with yet another position every time, the bar would
/// otherwise wander without end.
const MOVE_WINDOW: Duration = Duration::from_secs(5);
const MAX_MOVES: u32 = 6;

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
    /// Asks for attention (see [`Event::Attention`]).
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

/// The readings of the network indicator; the widest sets its width.
const NETWORK_READINGS: [&str; 5] = ["LAN", "Wi-Fi", "Mobile", "Online", "Offline"];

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
    fn text(&self) -> (&'static str, String) {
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
    fn alarming(&self) -> bool {
        match self {
            Self::Battery(b) => !b.plugged && b.percent <= 15,
            Self::Cpu(p) | Self::Memory(p) => *p >= 90,
            Self::Network(n) => !n.internet,
            Self::Volume(_) | Self::Media { .. } | Self::Custom { .. } | Self::KeyMode(_) => false,
        }
    }

    /// Text of any length: as wide as it is, up to this many logical
    /// pixels; `None` for readings of a fixed width.
    fn max_width(&self) -> Option<u32> {
        match self {
            Self::Media { max_width, .. } | Self::Custom { max_width, .. } => Some(*max_width),
            Self::KeyMode(_) => Some(KEY_MODE_WIDTH),
            _ => None,
        }
    }
}

/// The widest reading: the room an indicator keeps, so that the bar does
/// not shift as the reading changes.
const WIDEST_READING: &str = "100%";

/// Size of the battery symbol at 96 dpi: body, terminal and the lightning
/// bolt shown while plugged in (its room is kept also without it).
const BATTERY_BODY: (u32, u32) = (20, 11);
const BATTERY_TERMINAL: (u32, u32) = (2, 5);
const BOLT_WIDTH: u32 = 8;

/// Room at both ends of an indicator.
fn status_padding(dpi: u32) -> i32 {
    scale_px(6, dpi)
}

/// Width of the battery symbol with the room for the bolt (and the gap
/// before the reading, if there is one).
fn battery_width(dpi: u32, reading: bool) -> i32 {
    let gap = if reading { 3 } else { 0 };
    scale_px(
        BATTERY_BODY.0 + BATTERY_TERMINAL.0 + 3 + BOLT_WIDTH + gap,
        dpi,
    )
}

/// Size of the gauge of processor and memory without percentages, at 96
/// dpi.
const GAUGE: (u32, u32) = (28, 6);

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

/// Square close button at the right end of an entry. Entries too narrow to
/// keep some room for the icon and title next to it get none
/// (middle-click still closes them).
fn close_rect(entry: Rect) -> Option<Rect> {
    let size = entry.height;
    (entry.width >= 3 * size).then(|| Rect::new(entry.right() - size, entry.y, size, size))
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

/// Where the parts of a bar are, in screen coordinates.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Regions {
    desktops: Vec<Rect>,
    /// The label of the current desktop ([`Bar::desktop_label`]).
    desktop_label: Option<Rect>,
    /// One per workspace button.
    spaces: Vec<Rect>,
    /// One per zone button in the order of [`Bar::zone_buttons`]; empty
    /// rects if there is no room.
    zone_buttons: Vec<Rect>,
    /// One per task in the order of [`Bar::tasks`]; empty rects if there is
    /// no room.
    tasks: Vec<Rect>,
    clock: Option<Rect>,
    /// One per indicator in the order of [`Bar::status`]; `None` if there
    /// is no room.
    indicators: Vec<Option<Rect>>,
    power: Option<Rect>,
    /// The room the tasks share, between desktops and clock.
    room: Rect,
}

impl Bar {
    /// All tasks from left to right.
    fn tasks(&self) -> impl Iterator<Item = &Task> {
        self.segments.iter().flat_map(|s| &s.tasks)
    }

    /// Lays the bar out: desktops at the left, the clock at the right (given
    /// the width of its text) and in between the tasks, each segment at its
    /// place as far as it lies between the two. The power button and the
    /// indicators (given the width of each) go to the outer end of their
    /// side: before the desktops or after the clock. What does not fit is
    /// left out.
    ///
    /// Within a segment the windows of a stack are stretched over all the
    /// room, like the tabs above a stack; other windows keep a moderate
    /// width and line up from the left.
    fn regions(
        &self,
        clock_width: i32,
        status_widths: &[i32],
        label_width: i32,
        space_widths: &[i32],
    ) -> Regions {
        let px = |v: u32| scale_px(v, self.dpi);
        let r = self.rect;
        let inset = px(3);
        let gap = px(4);
        let padding = px(10);
        let (top, height) = (r.y + inset, r.height - 2 * inset);
        let button = height.max(px(24));

        let mut left = r.x + gap;
        let mut right = r.right() - gap;
        let mut power = None;
        let mut indicators = vec![None; self.status.len()];
        // (index, width) of the indicators at one end, in order.
        let widths = |side: BarPosition| {
            status_widths
                .iter()
                .zip(&self.status)
                .enumerate()
                .filter(move |(_, (_, (_, at)))| *at == side)
                .map(|(i, (w, _))| (i, w + 2 * status_padding(self.dpi)))
        };
        if self.power_button == BarPosition::Left && left + button <= right {
            power = Some(Rect::new(left, top, button, height));
            left += button + gap;
        }
        let start = left;
        // The last ones go first.
        for (i, width) in widths(BarPosition::Left) {
            if left + width > right {
                break;
            }
            indicators[i] = Some(Rect::new(left, top, width, height));
            left += width;
        }
        if left > start {
            left += gap;
        }
        let desktop_width = height.max(px(24));
        let mut desktops = Vec::with_capacity(self.desktops.len());
        for _ in &self.desktops {
            desktops.push(Rect::new(left, top, desktop_width, height));
            left += desktop_width + px(2);
        }
        if !self.desktops.is_empty() {
            left += gap;
        }
        let desktop_label = self.desktop_label.as_ref().map(|_| {
            let width = (label_width + 2 * px(6)).max(desktop_width);
            let rect = Rect::new(left, top, width, height);
            left += width + gap;
            rect
        });
        // The workspaces: as wide as their labels, at least square. Those
        // of zones are placed below, at their segments.
        let space_width = |i: usize| {
            let text = space_widths.get(i).copied().unwrap_or(0);
            (text + 2 * px(8)).max(desktop_width)
        };
        let mut spaces = vec![Rect::default(); self.spaces.len()];
        let mut unanchored = false;
        for (i, space) in self.spaces.iter().enumerate() {
            if space.anchor.is_none() {
                let width = space_width(i);
                spaces[i] = Rect::new(left, top, width, height);
                left += width + px(2);
                unanchored = true;
            }
        }
        if unanchored {
            left += gap;
        }

        if self.power_button == BarPosition::Right && right - button >= left {
            let rect = Rect::new(right - button, top, button, height);
            power = Some(rect);
            right = rect.x - gap;
        }

        // At the right edge; left out if it does not fit.
        let clock = Rect::new(
            right - clock_width - 2 * padding,
            top,
            clock_width + 2 * padding,
            height,
        );
        let clock = (clock_width > 0 && clock.x >= left).then_some(clock);
        if let Some(clock) = clock {
            right = clock.x - gap;
        }
        // From the clock to the left; the leftmost ones go first.
        let end = right;
        let at_right: Vec<(usize, i32)> = widths(BarPosition::Right).collect();
        for &(i, width) in at_right.iter().rev() {
            if right - width < left {
                break;
            }
            right -= width;
            indicators[i] = Some(Rect::new(right, top, width, height));
        }
        if right < end {
            right -= gap;
        }

        // The buttons of the groups of each zone at the start of its
        // segment (as far as there is room); the windows follow them.
        let mut anchored: Vec<i32> = self.spaces.iter().filter_map(|s| s.anchor).collect();
        anchored.sort_unstable();
        anchored.dedup();
        let mut after_buttons: Vec<(i32, i32)> = Vec::new();
        for anchor in anchored {
            let mut x = anchor.max(left);
            for (i, space) in self.spaces.iter().enumerate() {
                if space.anchor != Some(anchor) {
                    continue;
                }
                let width = space_width(i);
                if x + width > right {
                    break;
                }
                spaces[i] = Rect::new(x, top, width, height);
                x += width + px(2);
            }
            after_buttons.push((anchor, x + gap - px(2)));
        }
        let start_of = |segment: &Segment| {
            let from = segment.left.max(left);
            after_buttons
                .iter()
                .find(|(anchor, _)| *anchor == segment.left)
                .map_or(from, |(_, end)| from.max(*end))
        };
        // The zone buttons at the end of each segment, square; the windows
        // end before them.
        let mut zone_buttons = vec![Rect::default(); self.zone_buttons.len()];
        let mut ends: Vec<i32> = self.zone_buttons.iter().map(|b| b.right).collect();
        ends.sort_unstable();
        ends.dedup();
        let mut before_buttons: Vec<(i32, i32)> = Vec::new();
        for end in ends {
            let members: Vec<usize> = (0..self.zone_buttons.len())
                .filter(|&i| self.zone_buttons[i].right == end)
                .collect();
            let count = members.len() as i32;
            let total = count * button + (count - 1) * px(2);
            let to = end.min(right);
            let from = to - total;
            // No room left of them: none.
            let segment_left = self
                .segments
                .iter()
                .find(|s| s.right == end)
                .map_or(left, |s| start_of(s).max(left));
            if from < segment_left {
                continue;
            }
            for (k, &i) in members.iter().enumerate() {
                let x = from + k as i32 * (button + px(2));
                zone_buttons[i] = Rect::new(x, top, button, height);
            }
            before_buttons.push((end, from - gap));
        }
        let end_of = |segment: &Segment| {
            let to = segment.right.min(right);
            before_buttons
                .iter()
                .find(|(end, _)| *end == segment.right)
                .map_or(to, |(_, before)| to.min(*before))
        };

        // Room of each segment between desktops and clock. The windows of a
        // segment that has (almost) none there move in with a neighbor.
        let minimum = px(48);
        let mut slots: Vec<(i32, i32, Vec<&Task>)> = Vec::new();
        let mut homeless: Vec<&Task> = Vec::new();
        for segment in self.segments.iter().filter(|s| !s.tasks.is_empty()) {
            let (from, to) = (start_of(segment), end_of(segment));
            if to - from >= minimum {
                let mut tasks = std::mem::take(&mut homeless);
                tasks.extend(&segment.tasks);
                slots.push((from, to, tasks));
            } else if let Some((_, _, tasks)) = slots.last_mut() {
                tasks.extend(&segment.tasks);
            } else {
                homeless.extend(&segment.tasks);
            }
        }
        if !homeless.is_empty() {
            slots.push((left, right.max(left), homeless));
        }

        let spacing = px(2);
        let mut tasks = Vec::new();
        for (from, to, members) in slots {
            let count = members.len() as i32;
            let stacked = members.iter().filter(|t| t.stacked).count() as i32;
            let room = (to - from - spacing * (count - 1)).max(0);
            let plain = (room / count).min(px(220));
            // What the other windows leave goes to the stack.
            let stretched = (room - (count - stacked) * plain) / stacked.max(1);
            let mut x = from;
            for task in members {
                let width = if task.stacked { stretched } else { plain };
                tasks.push(Rect::new(x, top, width, height));
                x += width + spacing;
            }
        }

        Regions {
            desktops,
            desktop_label,
            spaces,
            zone_buttons,
            tasks,
            clock,
            indicators,
            power,
            room: Rect::new(left, top, (right - left).max(0), height),
        }
    }
}

impl Regions {
    /// Hit test at `x` in screen coordinates. The whole height of the bar
    /// counts, so the pointer can simply be pushed against the screen edge.
    fn hit(&self, bar: &Bar, x: i32) -> Option<BarHit> {
        let within = |r: &Rect| (r.x..r.right()).contains(&x);
        if let Some(i) = self.desktops.iter().position(within) {
            return bar.desktops.get(i).map(|d| BarHit::Desktop(*d));
        }
        if let Some(i) = self.spaces.iter().position(within) {
            return bar.spaces.get(i).map(|s| BarHit::Space(s.number));
        }
        if let Some(i) = self.zone_buttons.iter().position(within) {
            return bar.zone_buttons.get(i).map(|b| BarHit::ZoneMode(b.zone));
        }
        if self.clock.as_ref().is_some_and(within) {
            return Some(BarHit::Clock);
        }
        if self.power.as_ref().is_some_and(within) {
            return Some(BarHit::Power);
        }
        let indicator = self
            .indicators
            .iter()
            .position(|r| r.as_ref().is_some_and(within));
        if let Some(i) = indicator {
            return bar.status.get(i).map(|(s, _)| BarHit::Indicator(s.kind()));
        }
        let i = self.tasks.iter().position(within)?;
        let task = bar.tasks().nth(i)?;
        let on_close = bar.close_buttons
            && close_rect(self.tasks[i]).is_some_and(|c| (c.x..c.right()).contains(&x));
        Some(if on_close {
            BarHit::Close(task.window)
        } else {
            BarHit::Task(task.window)
        })
    }

    /// What a dragged window is over at `x` in screen coordinates. The gap
    /// before an entry belongs to it, so the target does not flicker between
    /// two entries.
    fn spot(&self, bar: &Bar, x: i32) -> Option<Spot> {
        if let Some(i) = self
            .desktops
            .iter()
            .position(|r| (r.x..r.right()).contains(&x))
        {
            return bar.desktops.get(i).map(|d| Spot::Desktop(*d));
        }
        if let Some(i) = self
            .spaces
            .iter()
            .position(|r| (r.x..r.right()).contains(&x))
        {
            return bar.spaces.get(i).map(|s| Spot::Space(s.number));
        }
        let gap = scale_px(2, bar.dpi);
        let entry = bar
            .tasks()
            .zip(&self.tasks)
            .find(|(_, r)| r.width > 0 && (r.x - gap..r.right()).contains(&x));
        if let Some((task, r)) = entry {
            return Some(Spot::Task {
                window: task.window,
                permille: ((x - r.x).max(0) * 1000 / r.width).min(1000),
            });
        }
        (self.room.x..self.room.right())
            .contains(&x)
            .then_some(Spot::Free)
    }
}

pub struct TaskBar {
    window: LayeredWindow,
    shown: Option<(Bar, Regions)>,
    /// Icons per window and size in px, fetched once (`None`: the window has
    /// none). The bitmaps belong to the render target of `window`.
    icons: HashMap<(Window, i32), Option<ID2D1Bitmap>>,
    /// Known to the shell as an app bar.
    registered: bool,
    /// Strip last requested from the shell.
    requested: Option<Rect>,
    /// Strip the bar occupies.
    strip: Option<Rect>,
    /// Start of the current [`MOVE_WINDOW`] and the moves within it.
    moves: (Instant, u32),
}

impl TaskBar {
    /// `id` comes back in [`Event::TaskBarClicked`].
    pub fn new(id: usize) -> anyhow::Result<Self> {
        Ok(Self {
            window: LayeredWindow::new(Options {
                class: w!("Tessera.TaskBar"),
                title: w!("Tessera Task Bar"),
                click_through: false,
                topmost: false,
                activatable: false,
                wndproc: Some(wndproc),
                user_data: id as isize,
            })?,
            shown: None,
            icons: HashMap::new(),
            registered: false,
            requested: None,
            strip: None,
            moves: (Instant::now(), 0),
        })
    }

    /// Reserves a strip of `height` pixels at the top of `monitor` (its full
    /// rect) and returns where it is; the shell puts it below other app bars
    /// at that edge. Without a shell the plain top strip is used, which then
    /// is not kept free by Windows.
    ///
    /// The shell is only asked to move the bar when the request differs from
    /// the last one: every move changes the work area, which leads back
    /// here.
    pub fn dock(&mut self, monitor: Rect, height: i32) -> Rect {
        let plain = Rect::new(monitor.x, monitor.y, monitor.width, height);
        let mut data = self.appbar_data();
        if !self.registered {
            // SAFETY: valid structure for our own window.
            self.registered = unsafe { SHAppBarMessage(ABM_NEW, &mut data) } != 0;
            self.requested = None;
            if !self.registered {
                tracing::warn!("Task bar could not be registered as an app bar");
            }
        }
        if !self.registered {
            self.strip = Some(plain);
            return plain;
        }
        data.rc = to_win(plain);
        // SAFETY: valid structure; the shell adjusts `rc`.
        unsafe { SHAppBarMessage(ABM_QUERYPOS, &mut data) };
        data.rc.bottom = data.rc.top + height;
        let request = from_win(data.rc);
        if self.requested != Some(request) && self.may_move() {
            // SAFETY: as above.
            unsafe { SHAppBarMessage(ABM_SETPOS, &mut data) };
            self.requested = Some(request);
            let granted = from_win(data.rc);
            // Anything but a strip on this monitor is not usable.
            let usable = !granted.is_empty() && monitor.intersection(&granted) == granted;
            self.strip = Some(if usable { granted } else { plain });
        }
        self.strip.unwrap_or(plain)
    }

    /// Counts a move of the bar; `false` once there were too many in a
    /// short time (see [`MOVE_WINDOW`]).
    fn may_move(&mut self) -> bool {
        let (start, count) = &mut self.moves;
        if start.elapsed() > MOVE_WINDOW {
            (*start, *count) = (Instant::now(), 0);
        }
        *count += 1;
        if *count == MAX_MOVES + 1 {
            tracing::warn!("Task bar keeps being moved by the shell, leaving it where it is");
        }
        *count <= MAX_MOVES
    }

    /// Gives the strip back and hides the bar.
    pub fn undock(&mut self) {
        if self.registered {
            // SAFETY: valid structure for our own window.
            unsafe { SHAppBarMessage(ABM_REMOVE, &mut self.appbar_data()) };
            self.registered = false;
        }
        self.requested = None;
        self.strip = None;
        self.shown = None;
        self.window.hide();
    }

    /// The shell announced a new taskbar and may no longer know the bar; the
    /// next [`TaskBar::dock`] registers it again. Explorer also announces
    /// that without having forgotten its app bars (e.g. when the scaling of
    /// the primary display changes), and registering a known bar fails:
    /// hence it is removed first, which does nothing if it is unknown.
    pub fn forget_registration(&mut self) {
        // SAFETY: valid structure for our own window.
        unsafe { SHAppBarMessage(ABM_REMOVE, &mut self.appbar_data()) };
        self.registered = false;
        self.requested = None;
    }

    /// The strip the bar occupies while docked.
    pub fn strip(&self) -> Option<Rect> {
        self.strip
    }

    /// Draws the bar (only on changes).
    pub fn show(&mut self, bar: Bar) -> anyhow::Result<()> {
        if self.shown.as_ref().is_none_or(|(shown, _)| *shown != bar) {
            let regions = self.draw(&bar)?;
            self.shown = Some((bar, regions));
        }
        Ok(())
    }

    /// What is at the x position relative to the bar.
    pub fn hit_at(&self, x: i32) -> Option<BarHit> {
        let (bar, regions) = self.shown.as_ref()?;
        regions.hit(bar, bar.rect.x + x)
    }

    /// What a dragged window is over at the screen position `x`.
    pub fn spot_at(&self, x: i32) -> Option<Spot> {
        let (bar, regions) = self.shown.as_ref()?;
        regions.spot(bar, x)
    }

    /// Where the entry of a window is on the screen.
    pub fn task_rect(&self, window: Window) -> Option<Rect> {
        let (bar, regions) = self.shown.as_ref()?;
        let index = bar.tasks().position(|t| t.window == window)?;
        regions.tasks.get(index).copied().filter(|r| r.width > 0)
    }

    /// Where the mode button of zone `zone` is on the screen.
    pub fn zone_button_rect(&self, zone: usize) -> Option<Rect> {
        let (bar, regions) = self.shown.as_ref()?;
        let index = bar.zone_buttons.iter().position(|b| b.zone == zone)?;
        regions
            .zone_buttons
            .get(index)
            .copied()
            .filter(|r| r.width > 0)
    }

    /// Where the indicator of `kind` is on the screen.
    pub fn indicator_rect(&self, kind: IndicatorKind) -> Option<Rect> {
        let (bar, regions) = self.shown.as_ref()?;
        let index = bar.status.iter().position(|(s, _)| s.kind() == kind)?;
        regions.indicators.get(index).copied().flatten()
    }

    /// Where the power button is on the screen.
    pub fn power_rect(&self) -> Option<Rect> {
        self.shown.as_ref()?.1.power
    }

    /// The window of the bar, e.g. to post messages to.
    pub fn hwnd(&self) -> HWND {
        self.window.hwnd()
    }

    /// Shows a menu at a point on the screen, in the colours of the bar,
    /// and returns the id of the chosen entry, see [`menu::popup`]. The bar
    /// has the focus afterwards.
    pub fn menu(&self, x: i32, y: i32, items: &[menu::Item]) -> Option<u32> {
        let (bar, _) = self.shown.as_ref()?;
        let style = menu::Style {
            background: bar.background,
            highlight: bar.highlight,
            dpi: bar.dpi,
        };
        menu::popup(self.window.hwnd(), x, y, items, &style)
    }

    fn appbar_data(&self) -> APPBARDATA {
        APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: self.window.hwnd(),
            uCallbackMessage: WM_APPBAR,
            uEdge: ABE_TOP,
            ..Default::default()
        }
    }

    fn draw(&mut self, bar: &Bar) -> anyhow::Result<Regions> {
        let scale = bar.dpi as f32 / 96.0;
        let size = 12.5 * scale;
        let normal = self
            .window
            .text_format(size, DWRITE_FONT_WEIGHT_NORMAL, false)?;
        let bold = self
            .window
            .text_format(size, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?;
        let centered = self
            .window
            .text_format(size, DWRITE_FONT_WEIGHT_NORMAL, true)?;
        let centered_bold = self
            .window
            .text_format(size, DWRITE_FONT_WEIGHT_SEMI_BOLD, true)?;
        let width = |text: &str| -> anyhow::Result<i32> {
            if text.is_empty() {
                return Ok(0);
            }
            Ok(self.window.text_width(text, &normal)?.ceil() as i32)
        };
        // Without percentages a gauge takes the place of the reading; the
        // battery has its fill.
        let reading_width = if bar.percentages {
            width(WIDEST_READING)?
        } else {
            scale_px(GAUGE.0, bar.dpi)
        };
        let mut label_widths: HashMap<&str, i32> = HashMap::new();
        let mut status_widths = Vec::with_capacity(bar.status.len());
        for (indicator, _) in &bar.status {
            let (label, reading) = indicator.text();
            if let Some(max) = indicator.max_width() {
                let max = scale_px(max, bar.dpi);
                status_widths.push(match indicator {
                    // Always as wide: a new track does not move the others.
                    Indicator::Media { .. } => max,
                    // As wide as the text, up to its limit.
                    _ => width(&reading)?.min(max),
                });
                // The rest is cut off.
                continue;
            }
            let symbol = match indicator {
                Indicator::Battery(_) if !bar.percentages => {
                    status_widths.push(battery_width(bar.dpi, false));
                    continue;
                }
                Indicator::Battery(_) => battery_width(bar.dpi, true),
                _ => 0,
            };
            let label_width = width(label)?;
            if !label.is_empty() {
                label_widths.insert(label, label_width);
            }
            // The widest of its readings, so that the bar does not shift.
            let reading_width = match indicator {
                Indicator::Network(_) => NETWORK_READINGS
                    .iter()
                    .map(|r| width(r))
                    .try_fold(0, |widest, w| w.map(|w| w.max(widest)))?,
                Indicator::Volume(_) if bar.percentages => reading_width.max(width("Mute")?),
                _ => reading_width,
            };
            status_widths.push(symbol + label_width + reading_width);
        }
        let space_widths = bar
            .spaces
            .iter()
            .map(|s| width(&s.label))
            .collect::<anyhow::Result<Vec<i32>>>()?;
        let label_width = bar.desktop_label.as_deref().map_or(Ok(0), width)?;
        let regions = bar.regions(
            width(&bar.clock)?,
            &status_widths,
            label_width,
            &space_widths,
        );

        let padding = scale_px(8, bar.dpi);
        let radius = 5.0 * scale;
        let white = Color::rgb(255, 255, 255);
        let icon_size = scale_px(16, bar.dpi);
        let icon_gap = scale_px(6, bar.dpi);

        // Fetched before drawing, so a slow application doesn't hold up the
        // render target.
        self.icons
            .retain(|(w, size), _| *size == icon_size && bar.tasks().any(|t| t.window == *w));
        let fetched: Vec<_> = bar
            .tasks()
            .map(|t| t.window)
            .filter(|w| !self.icons.contains_key(&(*w, icon_size)))
            .map(|w| (w, icon::load(w, icon_size as u32, bar.dpi)))
            .collect();

        let icons = &mut self.icons;
        let result = self.window.present(bar.rect, |p| {
            for (window, icon) in fetched {
                let bitmap = icon
                    .map(|i| p.bitmap(i.width, i.height, &i.pixels))
                    .transpose()?;
                icons.insert((window, icon_size), bitmap);
            }
            // Opaque background: fully transparent pixels would be click-through.
            p.fill(bar.rect, bar.background, 0.94, 0.0)?;

            for (&i, rect) in bar.desktops.iter().zip(&regions.desktops) {
                let current = bar.current_desktop == Some(i);
                let (format, alpha) = if current {
                    p.fill(*rect, bar.highlight, 0.95, radius)?;
                    (&centered_bold, 1.0)
                } else if bar.spare_desktop == Some(i) {
                    p.fill(*rect, white, 0.03, radius)?;
                    (&centered, 0.35)
                } else {
                    p.fill(*rect, white, 0.08, radius)?;
                    (&centered, 0.7)
                };
                let label = if bar.private_desktop == Some(i) {
                    PRIVATE_SYMBOL.to_owned()
                } else {
                    (i + 1).to_string()
                };
                p.text(&label, *rect, format, white, alpha)?;
                if bar.attention_desktops.contains(&i) {
                    let size = scale_px(7, bar.dpi);
                    let dot = Rect::new(rect.right() - size, rect.y, size, size);
                    p.fill(dot, bar.attention, 1.0, size as f32 / 2.0)?;
                }
            }

            // Only a label: no button to click or to drop on.
            if let (Some(label), Some(rect)) = (&bar.desktop_label, regions.desktop_label) {
                p.text(label, rect, &centered_bold, white, 0.6)?;
            }

            for (space, rect) in bar.spaces.iter().zip(&regions.spaces) {
                // No room for it.
                if rect.width <= 0 {
                    continue;
                }
                let (format, alpha) = match space.state {
                    SpaceState::Shown => {
                        p.fill(*rect, white, 0.22, radius)?;
                        p.stroke(*rect, bar.highlight, 0.95, 1.5 * scale.max(1.0), radius)?;
                        (&centered_bold, 1.0)
                    }
                    SpaceState::Hidden => {
                        p.fill(*rect, white, 0.08, radius)?;
                        (&centered, 0.7)
                    }
                };
                p.text(&space.label, *rect, format, white, alpha)?;
            }

            for (zone, rect) in bar.zone_buttons.iter().zip(&regions.zone_buttons) {
                if rect.width <= 0 {
                    continue;
                }
                p.fill(*rect, white, 0.08, radius)?;
                draw_zone_mode(p, *rect, zone.mode, scale, white)?;
            }

            // A window looks the same in a stack as elsewhere; only its
            // state counts.
            for (task, rect) in bar.tasks().zip(regions.tasks.iter().copied()) {
                if rect.width <= 0 {
                    continue;
                }
                let (format, alpha) = match task.state {
                    TaskState::Focused => {
                        p.fill(rect, bar.highlight, 0.95, radius)?;
                        (&bold, 1.0)
                    }
                    _ if task.attention => {
                        p.fill(rect, bar.attention, 0.9, radius)?;
                        (&bold, 1.0)
                    }
                    TaskState::Visible => {
                        p.fill(rect, white, 0.1, radius)?;
                        (&normal, 0.9)
                    }
                    TaskState::Hidden => {
                        p.fill(rect, white, 0.1, radius)?;
                        (&normal, 0.65)
                    }
                    TaskState::Minimized => (&normal, 0.45),
                };
                let icon = icons
                    .get(&(task.window, icon_size))
                    .and_then(Option::as_ref);
                let close = close_rect(rect).filter(|_| bar.close_buttons);
                let mut text_left = rect.x + padding;
                let text_right = close.map_or(rect.right() - padding, |c| c.x);
                if let Some(bitmap) = icon {
                    // Too narrow for a title: just the icon, centered.
                    let x = if rect.width < icon_size + 2 * padding + 3 * icon_gap {
                        rect.x + (rect.width - icon_size) / 2
                    } else {
                        text_left
                    };
                    let y = rect.y + (rect.height - icon_size) / 2;
                    if x >= rect.x {
                        p.image(bitmap, Rect::new(x, y, icon_size, icon_size), alpha);
                    }
                    text_left = x + icon_size + icon_gap;
                }
                if text_right > text_left {
                    let text = Rect::new(text_left, rect.y, text_right - text_left, rect.height);
                    p.text(&task.title, text, format, white, alpha)?;
                }
                if let Some(c) = close {
                    // A small "x" in the middle of the button, as on tabs.
                    let (cx, cy) = c.center();
                    let (cx, cy) = (cx as f32, cy as f32);
                    let arm = 4.0 * scale;
                    let width = (1.5 * scale).max(1.0);
                    let alpha = alpha * 0.85;
                    p.line(
                        (cx - arm, cy - arm),
                        (cx + arm, cy + arm),
                        white,
                        alpha,
                        width,
                    )?;
                    p.line(
                        (cx - arm, cy + arm),
                        (cx + arm, cy - arm),
                        white,
                        alpha,
                        width,
                    )?;
                }
            }

            if let Some(drag) = bar.drag {
                let rect_of = |window: Window| {
                    bar.tasks()
                        .zip(regions.tasks.iter().copied())
                        .find(|(t, r)| t.window == window && r.width > 0)
                        .map(|(_, r)| r)
                };
                // The dragged window steps back, its target comes forward.
                if let Some(r) = rect_of(drag.window) {
                    p.fill(r, bar.background, 0.6, radius)?;
                }
                let line = scale_px(3, bar.dpi);
                let frame = 2.0 * scale.max(1.0);
                match drag.target {
                    Some(DropMark::Desktop(i)) => {
                        let button = bar.desktops.iter().position(|d| *d == i);
                        if let Some(r) = button.and_then(|b| regions.desktops.get(b)) {
                            p.stroke(*r, white, 0.95, frame, radius)?;
                        }
                    }
                    Some(DropMark::Space(number)) => {
                        let button = bar.spaces.iter().position(|s| s.number == number);
                        if let Some(r) = button.and_then(|b| regions.spaces.get(b)) {
                            p.stroke(*r, white, 0.95, frame, radius)?;
                        }
                    }
                    Some(DropMark::Before(window)) => {
                        if let Some(r) = rect_of(window) {
                            let mark = Rect::new(r.x - line, r.y, line, r.height);
                            p.fill(mark, white, 0.95, 0.0)?;
                        }
                    }
                    Some(DropMark::After(window)) => {
                        if let Some(r) = rect_of(window) {
                            let mark = Rect::new(r.right(), r.y, line, r.height);
                            p.fill(mark, white, 0.95, 0.0)?;
                        }
                    }
                    Some(DropMark::Onto(window)) => {
                        if let Some(r) = rect_of(window) {
                            p.stroke(r, white, 0.95, frame, radius)?;
                        }
                    }
                    Some(DropMark::Span { left, right }) => {
                        let room = regions.room;
                        let (from, to) = (left.max(room.x), right.min(room.right()));
                        if to > from {
                            let area = Rect::new(from, room.y, to - from, room.height);
                            p.fill(area, white, 0.1, radius)?;
                            p.stroke(area, white, 0.8, frame, radius)?;
                        }
                    }
                    None => {}
                }
            }

            if let Some(rect) = regions.clock {
                p.text(&bar.clock, rect, &centered, white, 0.95)?;
            }

            let status_padding = status_padding(bar.dpi);
            for ((indicator, _), rect) in bar.status.iter().zip(&regions.indicators) {
                let Some(rect) = *rect else {
                    continue;
                };
                // A key mode stands out: the keys do something else now.
                if let Indicator::KeyMode(name) = indicator {
                    p.fill(rect, bar.attention, 0.9, radius)?;
                    p.text(name, rect, &centered_bold, white, 1.0)?;
                    continue;
                }
                let color = if indicator.alarming() {
                    bar.attention
                } else {
                    white
                };
                let mut x = rect.x + status_padding;
                if let Indicator::Battery(battery) = *indicator {
                    draw_battery(p, battery, x, rect, color, bar)?;
                    if !bar.percentages {
                        continue;
                    }
                    x += battery_width(bar.dpi, true);
                }
                // A label a little dimmer than the reading.
                let (label, reading) = indicator.text();
                let end = rect.right() - status_padding;
                if let Some(&label_width) = label_widths.get(label) {
                    p.text(
                        label,
                        Rect::new(x, rect.y, end - x, rect.height),
                        &normal,
                        white,
                        0.6,
                    )?;
                    x += label_width;
                }
                // Gauges without percentages; text that is a reading of
                // its own (network, media, modules) always as text.
                let level = match indicator {
                    Indicator::Cpu(level) | Indicator::Memory(level) => Some(*level),
                    Indicator::Volume(v) if v.muted => Some(0),
                    Indicator::Volume(v) => Some(v.percent),
                    _ => None,
                };
                match level {
                    Some(level) if !bar.percentages => {
                        let (w, h) = (scale_px(GAUGE.0, bar.dpi), scale_px(GAUGE.1, bar.dpi));
                        let gauge = Rect::new(x, rect.y + (rect.height - h) / 2, w, h);
                        draw_gauge(p, gauge, level, color)?;
                    }
                    _ => {
                        let text = Rect::new(x, rect.y, (end - x).max(0), rect.height);
                        p.text(&reading, text, &normal, color, 0.95)?;
                    }
                }
            }

            if let Some(rect) = regions.power {
                p.fill(rect, white, 0.08, radius)?;
                let (cx, cy) = rect.center();
                let (cx, cy) = (cx as f32, cy as f32);
                let r = 5.5 * scale;
                let stroke = (1.6 * scale).max(1.0);
                // A circle open at the top with a stroke into the gap.
                p.arc((cx, cy), r, 40.0, 280.0, white, 0.9, stroke)?;
                p.line(
                    (cx, cy - r - 1.5 * scale),
                    (cx, cy - 0.5 * scale),
                    white,
                    0.9,
                    stroke,
                )?;
            }
            Ok(())
        });
        if result.is_err() {
            // The render target gets recreated; the icons were made for the old one.
            self.icons.clear();
        }
        result.map(|()| regions)
    }
}

/// The picture of a zone mode, centered in `rect`: how the windows of the
/// zone are arranged.
fn draw_zone_mode(
    p: &crate::layered::Painter,
    rect: Rect,
    mode: ZoneMode,
    scale: f32,
    color: Color,
) -> windows::core::Result<()> {
    let size = (14.0 * scale).round() as i32;
    let (cx, cy) = rect.center();
    let (x, y) = (cx - size / 2, cy - size / 2);
    let gap = (2.0 * scale).round().max(1.0) as i32;
    let line = 1.3 * scale.max(1.0);
    let radius = 1.5 * scale;
    let alpha = 0.85;
    let half = (size - gap) / 2;
    let third = (size - 2 * gap) / 3;
    let boxes: Vec<Rect> = match mode {
        // One window beside two split ones.
        ZoneMode::Auto => vec![
            Rect::new(x, y, half, size),
            Rect::new(x + half + gap, y, size - half - gap, half),
            Rect::new(
                x + half + gap,
                y + half + gap,
                size - half - gap,
                size - half - gap,
            ),
        ],
        // Windows behind one another: a frame with a tab row.
        ZoneMode::Stack => vec![
            Rect::new(x, y, size, size),
            Rect::new(x, y, size / 2, size / 4 + 1),
        ],
        ZoneMode::Columns => (0..3)
            .map(|i| Rect::new(x + i * (third + gap), y, third, size))
            .collect(),
        ZoneMode::Rows => (0..3)
            .map(|i| Rect::new(x, y + i * (third + gap), size, third))
            .collect(),
        // A wide window on the left, the others above each other.
        ZoneMode::Master => {
            let main = (size - gap) * 3 / 5;
            let right = x + main + gap;
            let width = size - main - gap;
            (0..3)
                .map(|i| Rect::new(right, y + i * (third + gap), width, third))
                .chain([Rect::new(x, y, main, size)])
                .collect()
        }
        // A wide window in the middle, narrow ones on both sides.
        ZoneMode::Centered => {
            let side = (size - 2 * gap) / 4;
            let main = size - 2 * gap - 2 * side;
            vec![
                Rect::new(x, y, side, size),
                Rect::new(x + side + gap, y, main, size),
                Rect::new(x + side + gap + main + gap, y, side, size),
            ]
        }
        // Each window half of the one before.
        ZoneMode::Dwindle => {
            let right = x + half + gap;
            let width = size - half - gap;
            let below = y + half + gap;
            let quarter = (width - gap) / 2;
            vec![
                Rect::new(x, y, half, size),
                Rect::new(right, y, width, half),
                Rect::new(right, below, quarter, size - half - gap),
                Rect::new(
                    right + quarter + gap,
                    below,
                    width - quarter - gap,
                    size - half - gap,
                ),
            ]
        }
    };
    for b in boxes {
        p.stroke(b, color, alpha, line, radius)?;
    }
    Ok(())
}

/// A horizontal gauge filled from the left by `percent`.
fn draw_gauge(
    p: &crate::layered::Painter,
    gauge: Rect,
    percent: u8,
    color: Color,
) -> windows::core::Result<()> {
    let radius = gauge.height as f32 / 2.0;
    p.fill(gauge, Color::rgb(255, 255, 255), 0.18, radius)?;
    // At least a dot, so that an idle processor still shows its gauge.
    let level = (gauge.width * i32::from(percent.min(100)) + 50) / 100;
    let level = level.max(gauge.height);
    let fill = Rect::new(gauge.x, gauge.y, level, gauge.height);
    p.fill(fill, color, 0.9, radius)
}

/// The battery symbol at `x`, vertically centered in `rect`: a body filled
/// as far as it is charged, the terminal at its right end and a lightning
/// bolt after it while plugged in.
fn draw_battery(
    p: &crate::layered::Painter,
    battery: Battery,
    x: i32,
    rect: Rect,
    color: Color,
    bar: &Bar,
) -> windows::core::Result<()> {
    let px = |v: u32| scale_px(v, bar.dpi);
    let scale = bar.dpi as f32 / 96.0;
    let (width, height) = (px(BATTERY_BODY.0), px(BATTERY_BODY.1));
    let body = Rect::new(x, rect.y + (rect.height - height) / 2, width, height);
    let frame = (1.2 * scale).max(1.0);
    p.stroke(body, color, 0.85, frame, 2.0 * scale)?;
    let (tw, th) = (px(BATTERY_TERMINAL.0), px(BATTERY_TERMINAL.1));
    let terminal = Rect::new(body.right(), body.y + (height - th) / 2, tw, th);
    p.fill(terminal, color, 0.85, 0.0)?;
    let inner = px(2);
    let room = width - 2 * inner;
    let level = (room * i32::from(battery.percent.min(100)) + 50) / 100;
    if level > 0 {
        let fill = Rect::new(body.x + inner, body.y + inner, level, height - 2 * inner);
        let fill_color = if battery.plugged {
            bar.highlight
        } else {
            color
        };
        p.fill(fill, fill_color, 0.95, scale)?;
    }
    if battery.plugged {
        let left = (terminal.right() + px(3)) as f32;
        let w = px(BOLT_WIDTH) as f32;
        let (top, bottom) = (body.y as f32 - scale, body.bottom() as f32 + scale);
        let middle = (top + bottom) / 2.0;
        let stroke = (1.4 * scale).max(1.0);
        let points = [
            (left + w * 0.75, top),
            (left + w * 0.15, middle + scale),
            (left + w * 0.85, middle - scale),
            (left + w * 0.25, bottom),
        ];
        for pair in points.windows(2) {
            p.line(pair[0], pair[1], Color::rgb(255, 255, 255), 0.9, stroke)?;
        }
    }
    Ok(())
}

impl Drop for TaskBar {
    fn drop(&mut self) {
        self.undock();
    }
}

fn to_win(r: Rect) -> RECT {
    RECT {
        left: r.x,
        top: r.y,
        right: r.right(),
        bottom: r.bottom(),
    }
}

fn from_win(r: RECT) -> Rect {
    Rect::from_ltrb(r.left, r.top, r.right, r.bottom)
}

/// Message Explorer broadcasts after a (re)start; app bars have to register
/// again then.
fn taskbar_created() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    // SAFETY: valid, null-terminated string.
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) })
}

/// The left button is held down on a bar.
#[derive(Clone, Copy)]
struct Press {
    hwnd: isize,
    /// Where it went down, relative to the bar.
    x: i32,
    y: i32,
    /// The pointer has moved far enough since for this to be a drag.
    dragging: bool,
}

thread_local! {
    static PRESS: Cell<Option<Press>> = const { Cell::new(None) };
    /// Wheel movement that has not added up to a notch yet (touchpads
    /// report fractions).
    static WHEEL: Cell<i32> = const { Cell::new(0) };
}

/// Position in a mouse message; negative while the captured pointer is left
/// of or above the window.
fn client_point(lparam: LPARAM) -> (i32, i32) {
    (
        i32::from(lparam.0 as u16 as i16),
        i32::from((lparam.0 >> 16) as u16 as i16),
    )
}

fn push_drag(hwnd: HWND, press: Press, (x, y): (i32, i32), dropped: bool) {
    let mut rect = RECT::default();
    // SAFETY: own window; USERDATA was set on creation.
    let bar = unsafe {
        let _ = GetWindowRect(hwnd, &mut rect);
        GetWindowLongPtrW(hwnd, GWLP_USERDATA)
    } as usize;
    events::push(Event::TaskBarDragged {
        bar,
        from: press.x,
        x: rect.left + x,
        y: rect.top + y,
        dropped,
    });
}

fn push_hover(hwnd: HWND, x: Option<i32>) {
    // SAFETY: own window; USERDATA was set on creation.
    let bar = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as usize;
    events::push(Event::TaskBarHover { bar, x });
}

fn push_click(hwnd: HWND, x: i32, button: MouseButton) {
    // SAFETY: own window; USERDATA was set on creation.
    let bar = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as usize;
    events::push(Event::TaskBarClicked { bar, x, button });
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        // Clicks should not move the focus to the bar.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => {
            let (x, y) = client_point(lparam);
            // The pointer may leave the bar, e.g. for the bar of another
            // monitor. Before the press is noted: taking the capture ends
            // one that is still under way.
            // SAFETY: own window; released on button up.
            unsafe { SetCapture(hwnd) };
            PRESS.set(Some(Press {
                hwnd: hwnd.0 as isize,
                x,
                y,
                dragging: false,
            }));
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Some(mut press) = PRESS.get().filter(|p| p.hwnd == hwnd.0 as isize) {
                let (x, y) = client_point(lparam);
                if !press.dragging {
                    // SAFETY: pure queries.
                    let (dx, dy) =
                        unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
                    press.dragging = (x - press.x).abs() > dx || (y - press.y).abs() > dy;
                    PRESS.set(Some(press));
                }
                if press.dragging {
                    push_drag(hwnd, press, (x, y), false);
                }
            } else {
                // Asked for with every move: the request ends with the
                // message it brings, and also e.g. when a menu was open.
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                // SAFETY: own window; answered with WM_MOUSELEAVE.
                unsafe {
                    let _ = TrackMouseEvent(&mut track);
                }
                let (x, _) = client_point(lparam);
                push_hover(hwnd, Some(x));
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            push_hover(hwnd, None);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = i32::from((wparam.0 >> 16) as u16 as i16);
            let total = WHEEL.get() + delta;
            WHEEL.set(total % WHEEL_NOTCH);
            let steps = total / WHEEL_NOTCH;
            if steps != 0 {
                let mut rect = RECT::default();
                // SAFETY: own window; USERDATA was set on creation.
                let bar = unsafe {
                    let _ = GetWindowRect(hwnd, &mut rect);
                    GetWindowLongPtrW(hwnd, GWLP_USERDATA)
                } as usize;
                // Unlike the other mouse messages this one carries a point
                // on the screen.
                let (x, _) = client_point(lparam);
                events::push(Event::TaskBarWheel {
                    bar,
                    x: x - rect.left,
                    steps,
                });
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            push_click(hwnd, client_point(lparam).0, MouseButton::Right);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            // Something else takes the pointer away: the press is over. Not
            // after a button up, which has taken the press already.
            if lparam.0 != hwnd.0 as isize && PRESS.take().is_some_and(|p| p.dragging) {
                events::push(Event::TaskBarDragCanceled);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            // Taken before the capture is released: that sends
            // WM_CAPTURECHANGED right away.
            let press = PRESS.take().filter(|p| p.hwnd == hwnd.0 as isize);
            // SAFETY: gives up the capture taken on button down, also one
            // whose press is gone.
            unsafe {
                if GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
            }
            let point = client_point(lparam);
            match press {
                Some(press) if press.dragging => push_drag(hwnd, press, point, true),
                Some(_) => push_click(hwnd, point.0, MouseButton::Left),
                // The button went down elsewhere, or the drag was canceled.
                None => {}
            }
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            push_click(hwnd, client_point(lparam).0, MouseButton::Middle);
            LRESULT(0)
        }
        WM_APPBAR => {
            if wparam.0 as u32 == ABN_POSCHANGED {
                events::push(Event::TaskBarsDisplaced { restarted: false });
            }
            LRESULT(0)
        }
        _ => {
            if msg == taskbar_created() {
                events::push(Event::TaskBarsDisplaced { restarted: true });
            }
            // SAFETY: forwarding to the default procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: u64) -> Window {
        Window::from_id(id)
    }

    fn task(id: u64, stacked: bool) -> Task {
        Task {
            window: window(id),
            title: String::new(),
            state: TaskState::Visible,
            stacked,
            attention: false,
        }
    }

    /// A monitor at x = 1000, 1200 px wide, with 96 dpi.
    fn bar(desktops: usize, segments: Vec<Segment>) -> Bar {
        Bar {
            rect: Rect::new(1000, 0, 1200, 30),
            dpi: 96,
            desktops: (0..desktops).collect(),
            current_desktop: Some(0),
            attention_desktops: Vec::new(),
            private_desktop: None,
            spare_desktop: None,
            desktop_label: None,
            spaces: Vec::new(),
            segments,
            zone_buttons: Vec::new(),
            clock: "12:00".into(),
            status: Vec::new(),
            power_button: BarPosition::Off,
            percentages: true,
            background: Color::rgb(0, 0, 0),
            highlight: Color::rgb(0, 0, 0),
            attention: Color::rgb(0, 0, 0),
            close_buttons: false,
            drag: None,
        }
    }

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

    #[test]
    fn tasks_sit_above_their_zone() {
        let b = bar(
            3,
            vec![
                segment(1008, 1600, vec![task(1, false), task(2, false)]),
                segment(1608, 2192, vec![task(3, false)]),
            ],
        );
        let r = b.regions(60, &[], 0, &[]);
        assert_eq!(r.desktops.len(), 3);
        assert_eq!(r.desktops[0], Rect::new(1004, 3, 24, 24));
        assert_eq!(r.desktops[2].x, 1056);
        let clock = r.clock.unwrap();
        assert_eq!((clock.x, clock.right()), (2116, 2196));
        // The first zone starts below the desktop buttons: its room begins
        // after them. Plain windows keep their width and line up.
        assert_eq!(r.tasks[0], Rect::new(1086, 3, 220, 24));
        assert_eq!(r.tasks[1].x, 1308);
        // The second zone starts at its own left edge.
        assert_eq!(r.tasks[2], Rect::new(1608, 3, 220, 24));
    }

    #[test]
    fn a_stack_is_stretched_over_its_zone() {
        let stack = vec![task(1, true), task(2, true), task(3, true)];
        let b = bar(
            0,
            vec![segment(1008, 1600, vec![]), segment(1608, 2192, stack)],
        );
        let r = b.regions(60, &[], 0, &[]);
        // The zone reaches under the clock; the stack ends before it.
        let end = r.clock.unwrap().x - 4;
        assert_eq!(r.tasks.len(), 3);
        assert_eq!(r.tasks[0].x, 1608);
        assert_eq!(r.tasks[0].width, (end - 1608 - 4) / 3);
        assert!(r.tasks.iter().all(|t| t.width == r.tasks[0].width));
        assert!((end - 2..=end).contains(&r.tasks[2].right()));
    }

    #[test]
    fn a_stack_gets_what_other_windows_leave() {
        // A stack and a minimized window above the same zone.
        let tasks = vec![task(1, true), task(2, true), task(3, false)];
        let b = bar(0, vec![segment(1008, 2008, tasks)]);
        let r = b.regions(0, &[], 0, &[]);
        assert_eq!(r.tasks[2].width, 220);
        assert_eq!(r.tasks[0].width, (1000 - 4 - 220) / 2);
        assert_eq!(r.tasks[2].right(), 2008);
    }

    #[test]
    fn many_tasks_share_their_zone() {
        let tasks = (1..=10).map(|i| task(i, false)).collect();
        let b = bar(0, vec![segment(1008, 1600, tasks)]);
        let r = b.regions(60, &[], 0, &[]);
        let width = r.tasks[0].width;
        assert!(width < 220 && width > 0);
        assert!(r.tasks.iter().all(|t| t.width == width));
        assert!(r.tasks[9].right() <= 1600);
        assert!(r.tasks.windows(2).all(|w| w[0].right() < w[1].x));
    }

    #[test]
    fn zones_without_room_move_in_with_a_neighbor() {
        // The first zone is hidden by the desktop buttons, the last one by
        // the clock.
        let b = bar(
            3,
            vec![
                segment(1000, 1100, vec![task(1, false)]),
                segment(1100, 2100, vec![task(2, false)]),
                segment(2100, 2200, vec![task(3, false)]),
            ],
        );
        let r = b.regions(60, &[], 0, &[]);
        assert_eq!(r.tasks.len(), 3);
        assert_eq!(r.tasks[0].x, 1100);
        assert!(r.tasks.windows(2).all(|w| w[0].right() < w[1].x));
        assert!(r.tasks[2].right() <= r.clock.unwrap().x);

        // No zone has room: everything shares the bar.
        let b = bar(
            0,
            vec![segment(1000, 1020, vec![task(1, false), task(2, false)])],
        );
        let r = b.regions(0, &[], 0, &[]);
        assert_eq!(r.tasks[0].x, 1004);
        assert_eq!(r.tasks[1].width, 220);
    }

    #[test]
    fn a_clock_that_does_not_fit_is_left_out() {
        let mut b = bar(4, vec![segment(1000, 1150, vec![task(1, false)])]);
        b.rect.width = 150;
        let r = b.regions(60, &[], 0, &[]);
        assert!(r.clock.is_none());
        assert!(r.tasks[0].width >= 0 && r.tasks[0].right() <= b.rect.right());
    }

    #[test]
    fn spots_for_a_dragged_window() {
        let b = bar(
            2,
            vec![
                segment(1008, 1600, vec![task(1, false)]),
                segment(1608, 2192, vec![task(2, true), task(3, true)]),
            ],
        );
        let r = b.regions(60, &[], 0, &[]);
        assert_eq!(r.spot(&b, 1040), Some(Spot::Desktop(1)));
        // Along an entry, from its left edge to its right one.
        let first = r.tasks[0];
        let at = |x| match r.spot(&b, x) {
            Some(Spot::Task { window, permille }) => (window, permille),
            other => panic!("{other:?}"),
        };
        assert_eq!(at(first.x), (window(1), 0));
        assert_eq!(at(first.x + first.width / 2), (window(1), 500));
        assert_eq!(at(first.right() - 1).0, window(1));
        assert!(at(first.right() - 1).1 > 990);
        // The gap before an entry belongs to it.
        assert_eq!(at(r.tasks[2].x - 1), (window(3), 0));
        assert_eq!(at(r.tasks[2].x - 3).0, window(2));
        // Room without a window, also above the zone of the first one.
        assert_eq!(r.spot(&b, first.right() + 50), Some(Spot::Free));
        // Nothing to drop on: the edge of the bar and the clock.
        assert_eq!(r.spot(&b, 1001), None);
        assert_eq!(r.spot(&b, r.clock.unwrap().x + 5), None);
        assert_eq!(r.spot(&b, 5000), None);
    }

    #[test]
    fn workspace_buttons_follow_the_desktops_and_fit_their_labels() {
        let mut b = bar(2, vec![segment(1000, 2200, vec![task(1, false)])]);
        b.spaces = vec![
            SpaceButton {
                number: 1,
                label: "1".into(),
                state: SpaceState::Shown,
                anchor: None,
            },
            SpaceButton {
                number: 4,
                label: "4: Mail".into(),
                state: SpaceState::Hidden,
                anchor: None,
            },
        ];
        let r = b.regions(60, &[], 0, &[7, 50]);
        assert_eq!(r.spaces.len(), 2);
        // After the desktops, at least square, the named one wider.
        assert!(r.spaces[0].x > r.desktops[1].right());
        assert_eq!(r.spaces[0].width, r.desktops[0].width);
        assert_eq!(r.spaces[1].width, 50 + 16);
        assert!(r.tasks[0].x > r.spaces[1].right());
        let x = r.spaces[1].x + 3;
        assert_eq!(r.hit(&b, x), Some(BarHit::Space(4)));
        assert_eq!(r.spot(&b, x), Some(Spot::Space(4)));
    }

    #[test]
    fn group_buttons_sit_at_the_start_of_their_zones() {
        let mut b = bar(
            2,
            vec![
                segment(1000, 1600, vec![task(1, false)]),
                segment(1600, 2200, vec![task(2, false)]),
            ],
        );
        let button = |number: u32, state, anchor| SpaceButton {
            number,
            label: number.to_string(),
            state,
            anchor,
        };
        b.spaces = vec![
            button(1, SpaceState::Shown, Some(1000)),
            button(3, SpaceState::Hidden, Some(1000)),
            button(2, SpaceState::Shown, Some(1600)),
            button(9, SpaceState::Hidden, None),
        ];
        let r = b.regions(60, &[], 0, &[7, 7, 7, 7]);
        // The one without a zone after the desktops, the others at their
        // zones, before the windows there.
        assert!(r.spaces[3].x > r.desktops[1].right());
        assert!(r.spaces[0].x > r.spaces[3].right());
        assert!(r.spaces[1].x > r.spaces[0].right());
        assert!(r.tasks[0].x > r.spaces[1].right());
        assert_eq!(r.spaces[2].x, 1600);
        assert!(r.tasks[1].x > r.spaces[2].right());
        assert!(r.tasks[0].right() < 1600);
        assert_eq!(r.hit(&b, r.spaces[2].x + 2), Some(BarHit::Space(2)));
        assert_eq!(r.spot(&b, r.spaces[1].x + 2), Some(Spot::Space(3)));
    }

    #[test]
    fn zone_buttons_end_their_zones() {
        let mut b = bar(
            2,
            vec![
                segment(1000, 1600, vec![task(1, false)]),
                segment(1600, 2200, vec![task(2, false)]),
            ],
        );
        let button = |zone, mode, right| ZoneButton { zone, mode, right };
        // Two zones above each other share the second segment.
        b.zone_buttons = vec![
            button(0, ZoneMode::Auto, 1600),
            button(1, ZoneMode::Stack, 2200),
            button(2, ZoneMode::Rows, 2200),
        ];
        let r = b.regions(60, &[], 0, &[]);
        // Square, at the right end of the first segment, after its windows.
        assert_eq!(r.zone_buttons[0].right(), 1600);
        assert_eq!(r.zone_buttons[0].width, r.zone_buttons[0].height);
        assert!(r.tasks[0].right() < r.zone_buttons[0].x);
        // The last segment ends at the clock: the buttons before it, side
        // by side in the order given.
        let clock = r.clock.unwrap();
        assert!(r.zone_buttons[2].right() <= clock.x);
        assert!(r.zone_buttons[1].right() < r.zone_buttons[2].x);
        assert!(r.tasks[1].right() < r.zone_buttons[1].x);
        assert_eq!(
            r.hit(&b, r.zone_buttons[1].x + 2),
            Some(BarHit::ZoneMode(1))
        );
    }

    #[test]
    fn with_workspaces_the_desktop_is_a_label_only() {
        let mut b = bar(0, vec![segment(1000, 2200, vec![task(1, false)])]);
        b.desktop_label = Some("D2".into());
        b.spaces = vec![SpaceButton {
            number: 3,
            label: "3".into(),
            state: SpaceState::Shown,
            anchor: None,
        }];
        let r = b.regions(60, &[], 40, &[7]);
        let label = r.desktop_label.expect("label");
        assert!(r.desktops.is_empty());
        assert_eq!(label.width, 40 + 12);
        assert!(r.spaces[0].x > label.right());
        // Nothing to click or to drop on.
        let x = label.x + 3;
        assert_eq!(r.hit(&b, x), None);
        assert_eq!(r.spot(&b, x), None);
        // Without it, the workspaces follow the desktop buttons.
        b.desktop_label = None;
        assert!(b.regions(60, &[], 40, &[7]).desktop_label.is_none());
    }

    #[test]
    fn hit_test_ignores_the_height() {
        let b = bar(
            2,
            vec![
                segment(1008, 1600, vec![task(1, false)]),
                segment(1608, 2192, vec![task(2, false)]),
            ],
        );
        let r = b.regions(60, &[], 0, &[]);
        assert_eq!(r.hit(&b, 1004), Some(BarHit::Desktop(0)));
        assert_eq!(r.hit(&b, 1040), Some(BarHit::Desktop(1)));
        assert_eq!(r.hit(&b, r.tasks[0].x), Some(BarHit::Task(window(1))));
        assert_eq!(r.hit(&b, 1608), Some(BarHit::Task(window(2))));
        assert_eq!(r.hit(&b, r.clock.unwrap().x + 5), Some(BarHit::Clock));
        // Gaps and the free room hit nothing.
        assert_eq!(r.hit(&b, 1000), None);
        assert_eq!(r.hit(&b, r.tasks[0].right() + 50), None);
    }

    /// Battery, processor, memory and the power button, all at `side`.
    fn with_status(mut b: Bar, side: BarPosition) -> Bar {
        let battery = Indicator::Battery(Battery {
            percent: 50,
            plugged: false,
        });
        b.status = vec![
            (battery, side),
            (Indicator::Cpu(5), side),
            (Indicator::Memory(40), side),
        ];
        b.power_button = side;
        b
    }

    fn set_sides(b: &mut Bar, sides: [BarPosition; 3]) {
        for ((_, at), side) in b.status.iter_mut().zip(sides) {
            *at = side;
        }
    }

    #[test]
    fn indicators_and_power_button_sit_right_of_the_clock_side() {
        let b = with_status(
            bar(2, vec![segment(1008, 2192, vec![task(1, false)])]),
            BarPosition::Right,
        );
        let r = b.regions(60, &[50, 60, 60], 0, &[]);
        // The power button in the corner, the clock before it, the
        // indicators before the clock, each with 6 px on both sides.
        let power = r.power.unwrap();
        assert_eq!(power, Rect::new(2172, 3, 24, 24));
        let clock = r.clock.unwrap();
        assert_eq!(clock.right(), power.x - 4);
        let at: Vec<Rect> = r.indicators.iter().map(|i| i.unwrap()).collect();
        assert_eq!(at[2].right(), clock.x - 4);
        assert_eq!(at[2].width, 72);
        assert_eq!(at[1].right(), at[2].x);
        assert_eq!(at[0].width, 62);
        // The tasks end before them.
        assert_eq!(r.room.right(), at[0].x - 4);
        assert!(r.tasks[0].right() <= r.room.right());
        // The desktops stay where they were.
        assert_eq!(r.desktops[0], Rect::new(1004, 3, 24, 24));

        assert_eq!(r.hit(&b, power.x + 2), Some(BarHit::Power));
        assert_eq!(
            r.hit(&b, at[1].x + 2),
            Some(BarHit::Indicator(IndicatorKind::Cpu))
        );
        assert_eq!(
            r.hit(&b, at[0].x),
            Some(BarHit::Indicator(IndicatorKind::Battery))
        );
        // Nothing to drop a window on.
        assert_eq!(r.spot(&b, at[1].x + 2), None);
        assert_eq!(r.spot(&b, power.x + 2), None);
    }

    #[test]
    fn indicators_and_power_button_can_sit_at_the_left_edge() {
        let b = with_status(
            bar(2, vec![segment(1008, 2192, vec![task(1, false)])]),
            BarPosition::Left,
        );
        let r = b.regions(60, &[50, 60, 60], 0, &[]);
        let power = r.power.unwrap();
        assert_eq!(power, Rect::new(1004, 3, 24, 24));
        let at: Vec<Rect> = r.indicators.iter().map(|i| i.unwrap()).collect();
        assert_eq!(at[0].x, power.right() + 4);
        assert_eq!(at[1].x, at[0].right());
        // The desktops follow, then the tasks; the clock keeps the corner.
        assert_eq!(r.desktops[0].x, at[2].right() + 4);
        assert_eq!(r.clock.unwrap().right(), 2196);
        assert!(r.tasks[0].x >= r.desktops[1].right());
        assert_eq!(r.hit(&b, 1005), Some(BarHit::Power));
        assert_eq!(
            r.hit(&b, at[2].x + 1),
            Some(BarHit::Indicator(IndicatorKind::Memory))
        );
    }

    #[test]
    fn indicators_that_do_not_fit_are_left_out() {
        // Right: the leftmost ones go first; the clock stays.
        let mut b = with_status(bar(0, vec![]), BarPosition::Right);
        b.rect.width = 260;
        let r = b.regions(60, &[50, 60, 60], 0, &[]);
        assert!(r.power.is_some() && r.clock.is_some());
        assert_eq!(r.indicators[0], None);
        assert!(r.indicators[2].is_some());
        assert!(r.indicators[2].unwrap().x >= b.rect.x);
        // Left: the last ones go first.
        set_sides(&mut b, [BarPosition::Left; 3]);
        b.power_button = BarPosition::Left;
        b.rect.width = 200;
        let r = b.regions(0, &[50, 60, 60], 0, &[]);
        assert!(r.indicators[0].is_some());
        assert_eq!(r.indicators[2], None);
        assert!(r.indicators[1].unwrap().right() <= b.rect.right());
    }

    #[test]
    fn each_indicator_has_its_own_place_or_none() {
        let mut b = with_status(
            bar(2, vec![segment(1008, 2192, vec![task(1, false)])]),
            BarPosition::Right,
        );
        // Battery left, processor off, memory right; no power button.
        set_sides(
            &mut b,
            [BarPosition::Left, BarPosition::Off, BarPosition::Right],
        );
        b.power_button = BarPosition::Off;
        let r = b.regions(60, &[50, 60, 60], 0, &[]);
        assert_eq!(r.power, None);
        let battery = r.indicators[0].unwrap();
        assert_eq!(battery, Rect::new(1004, 3, 62, 24));
        assert_eq!(r.desktops[0].x, battery.right() + 4);
        assert_eq!(r.indicators[1], None);
        let memory = r.indicators[2].unwrap();
        let clock = r.clock.unwrap();
        // Without a power button the clock keeps the corner.
        assert_eq!(clock.right(), 2196);
        assert_eq!(memory.right(), clock.x - 4);
        assert_eq!(r.room.right(), memory.x - 4);

        // The power button alone at the left, everything else off.
        set_sides(&mut b, [BarPosition::Off; 3]);
        b.power_button = BarPosition::Left;
        let r = b.regions(60, &[50, 60, 60], 0, &[]);
        assert!(r.indicators.iter().all(Option::is_none));
        assert_eq!(r.power, Some(Rect::new(1004, 3, 24, 24)));
        assert_eq!(r.desktops[0].x, 1032);
        assert_eq!(r.clock.unwrap().right(), 2196);
    }

    #[test]
    fn readings_are_labeled_and_marked_when_high() {
        assert_eq!(Indicator::Cpu(7).text(), ("CPU ", "7%".into()));
        assert_eq!(Indicator::Memory(90).text(), ("RAM ", "90%".into()));
        let battery = |percent, plugged| Indicator::Battery(Battery { percent, plugged });
        assert_eq!(battery(100, true).text(), ("", "100%".into()));
        // In words for the tooltip.
        assert_eq!(battery(76, false).describe(), "Battery 76%");
        assert_eq!(battery(76, true).describe(), "Battery 76%, plugged in");
        assert_eq!(Indicator::Cpu(7).describe(), "Processor 7%");
        assert_eq!(Indicator::Memory(54).describe(), "Memory 54% in use");
        assert!(Indicator::Cpu(95).alarming());
        assert!(!Indicator::Memory(89).alarming());
        assert!(battery(15, false).alarming());
        assert!(!battery(15, true).alarming());
        assert!(!battery(16, false).alarming());
    }

    #[test]
    fn module_readings_and_their_words() {
        let volume = |percent, muted| Indicator::Volume(Volume { percent, muted });
        assert_eq!(volume(40, false).text(), ("VOL ", "40%".into()));
        assert_eq!(volume(40, true).text(), ("VOL ", "Mute".into()));
        assert_eq!(volume(40, true).describe(), "Volume 40%, muted");

        let network = |link, internet| Indicator::Network(Network { link, internet });
        assert_eq!(network(Link::Wireless, true).text().1, "Wi-Fi");
        assert_eq!(network(Link::Wired, false).describe(), "Wired, no internet");
        assert_eq!(network(Link::None, false).describe(), "Not connected");
        assert!(network(Link::Wired, false).alarming());
        assert!(!network(Link::Wired, true).alarming());
        for link in [
            Link::None,
            Link::Wired,
            Link::Wireless,
            Link::Mobile,
            Link::Other,
        ] {
            assert!(NETWORK_READINGS.contains(&network(link, true).text().1.as_str()));
        }

        let media = |artist: &str, playing| Indicator::Media {
            media: Media {
                title: "Song".into(),
                artist: artist.into(),
                playing,
                app: String::new(),
            },
            max_width: 240,
        };
        assert_eq!(media("Band", true).text().1, "\u{23F8} Band \u{2013} Song");
        assert_eq!(media("", false).text().1, "\u{25B6} Song");
        assert_eq!(media("", false).describe(), "Paused: Song");
        assert_eq!(media("", false).max_width(), Some(240));
        assert_eq!(volume(1, false).max_width(), None);

        let custom = Indicator::Custom {
            index: 2,
            text: "12 °C".into(),
            max_width: 100,
        };
        assert_eq!(custom.kind(), IndicatorKind::Custom(2));
        assert_eq!(custom.text(), ("", "12 °C".into()));
    }

    #[test]
    fn close_buttons_sit_at_the_right_end_of_wide_entries() {
        let mut b = bar(0, vec![segment(1008, 2192, vec![task(1, false)])]);
        b.close_buttons = true;
        let r = b.regions(60, &[], 0, &[]);
        let entry = r.tasks[0];
        assert_eq!(r.hit(&b, entry.right() - 2), Some(BarHit::Close(window(1))));
        assert_eq!(
            r.hit(&b, entry.right() - entry.height - 1),
            Some(BarHit::Task(window(1)))
        );
        // Switched off: the whole entry is the window.
        b.close_buttons = false;
        assert_eq!(r.hit(&b, entry.right() - 2), Some(BarHit::Task(window(1))));
        // Too narrow for one.
        assert_eq!(close_rect(Rect::new(0, 0, 60, 24)), None);
        assert_eq!(
            close_rect(Rect::new(0, 0, 72, 24)),
            Some(Rect::new(48, 0, 24, 24))
        );
    }
}
