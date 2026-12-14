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

use tessera_core::config::Color;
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

mod model;
pub use model::*;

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
