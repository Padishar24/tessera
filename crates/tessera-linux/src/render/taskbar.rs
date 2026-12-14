//! The task bar: the desktops and workspaces at the left, the windows above
//! the zones they are in, indicators, date and time and the power button,
//! on a nearly opaque strip in the bar's background colour; and the
//! tooltip that goes with it.
//!
//! Port of the drawing of `tessera-win`'s `taskbar.rs` (and `tooltip.rs`):
//! the same sizes, radii, colours and opacities. Where the parts go is not
//! decided here but by the layout both platforms share
//! (`taskbar::model`, [`Bar::regions`]), given the widths of the texts
//! measured here ([`layout`]).
//!
//! The layout is made in logical pixels, which is what the pointer reports
//! and what hit tests use. Drawing happens at the output's scale: the bar
//! and its regions are scaled ([`scaled`]) and the texts measured anew at
//! the scaled DPI, so text and icons stay sharp.

use std::collections::HashMap;

use tessera_core::config::Color;
use tessera_core::geometry::{Rect, scale_px};
use tessera_core::tree::ZoneMode;
use tiny_skia::Pixmap;

use super::{Canvas, TextFormat, WHITE, Weight, text_width};
use crate::health::Battery;
use crate::river::surface::scale_rect;
use crate::taskbar::{
    BATTERY_BODY, BATTERY_TERMINAL, BOLT_WIDTH, Bar, DropMark, GAUGE, Indicator, NETWORK_READINGS,
    PRIVATE_SYMBOL, Regions, SpaceState, TaskState, WIDEST_READING, battery_width, close_rect,
    status_padding,
};
use crate::window::Window;

/// The fonts of the bar at a DPI.
struct Formats {
    normal: TextFormat,
    bold: TextFormat,
    centered: TextFormat,
    centered_bold: TextFormat,
}

impl Formats {
    fn new(dpi: u32) -> Self {
        let size = 12.5 * dpi as f32 / 96.0;
        Self {
            normal: TextFormat::new(size, Weight::Normal, false),
            bold: TextFormat::new(size, Weight::SemiBold, false),
            centered: TextFormat::new(size, Weight::Normal, true),
            centered_bold: TextFormat::new(size, Weight::SemiBold, true),
        }
    }
}

/// Width of `text` in `format`, whole pixels.
fn width(text: &str, format: &TextFormat) -> i32 {
    if text.is_empty() {
        0
    } else {
        text_width(text, format).ceil() as i32
    }
}

/// The widths of the bar's texts at its DPI that the layout needs, and
/// those of the indicators' labels for drawing.
struct Widths {
    status: Vec<i32>,
    labels: HashMap<&'static str, i32>,
    spaces: Vec<i32>,
    desktop_label: i32,
    clock: i32,
}

fn measure(bar: &Bar) -> Widths {
    let normal = Formats::new(bar.dpi).normal;
    let width = |text: &str| width(text, &normal);
    // Without percentages a gauge takes the place of the reading; the
    // battery has its fill.
    let reading_width = if bar.percentages {
        width(WIDEST_READING)
    } else {
        scale_px(GAUGE.0, bar.dpi)
    };
    let mut labels = HashMap::new();
    let mut status = Vec::with_capacity(bar.status.len());
    for (indicator, _) in &bar.status {
        let (label, reading) = indicator.text();
        if let Some(max) = indicator.max_width() {
            let max = scale_px(max, bar.dpi);
            status.push(match indicator {
                // Always as wide: a new track does not move the others.
                Indicator::Media { .. } => max,
                // As wide as the text, up to its limit.
                _ => width(&reading).min(max),
            });
            // The rest is cut off.
            continue;
        }
        let symbol = match indicator {
            Indicator::Battery(_) if !bar.percentages => {
                status.push(battery_width(bar.dpi, false));
                continue;
            }
            Indicator::Battery(_) => battery_width(bar.dpi, true),
            _ => 0,
        };
        let label_width = width(label);
        if !label.is_empty() {
            labels.insert(label, label_width);
        }
        // The widest of its readings, so that the bar does not shift.
        let reading_width = match indicator {
            Indicator::Network(_) => NETWORK_READINGS.iter().map(|r| width(r)).max().unwrap_or(0),
            Indicator::Volume(_) if bar.percentages => reading_width.max(width("Mute")),
            _ => reading_width,
        };
        status.push(symbol + label_width + reading_width);
    }
    Widths {
        status,
        labels,
        spaces: bar.spaces.iter().map(|s| width(&s.label)).collect(),
        desktop_label: bar.desktop_label.as_deref().map_or(0, width),
        clock: width(&bar.clock),
    }
}

/// Where the parts of `bar` go (in its coordinates), with its texts
/// measured at its DPI.
#[cfg(test)]
pub(crate) fn layout(bar: &Bar) -> Regions {
    layout_with_tray(bar, 0).0
}

/// [`layout`] with room for a tray of `tray_width` pixels, and where the
/// tray goes (`None`: no tray, or no room for it).
pub(crate) fn layout_with_tray(bar: &Bar, tray_width: i32) -> (Regions, Option<Rect>) {
    let w = measure(bar);
    if tray_width <= 0 {
        // The layout of Windows, where the bar has no tray.
        return (
            bar.regions(w.clock, &w.status, w.desktop_label, &w.spaces),
            None,
        );
    }
    bar.regions_with_tray(w.clock, &w.status, w.desktop_label, &w.spaces, tray_width)
}

/// An icon of the tray (see `taskbar::tray`) as [`draw_bar`] draws it.
pub(crate) struct TrayIcon {
    /// Its slot, in the coordinates of the bar being drawn.
    pub(crate) rect: Rect,
    /// Its picture at [`icon_size`]; `None` draws a placeholder, so the
    /// item can still be clicked.
    pub(crate) icon: Option<Pixmap>,
    /// Under the pointer.
    pub(crate) hovered: bool,
}

/// `bar` and its `regions` at `scale`, drawn with `dpi`: what
/// [`draw_bar`] takes to draw in physical pixels.
pub(crate) fn scaled(bar: &Bar, regions: &Regions, scale: f64, dpi: u32) -> (Bar, Regions) {
    let s = |r: Rect| scale_rect(r, scale);
    let x = |x: i32| (f64::from(x) * scale).round() as i32;
    let mut bar = Bar {
        rect: s(bar.rect),
        dpi,
        ..bar.clone()
    };
    // The only screen positions the drawing uses besides the regions.
    if let Some(drag) = &mut bar.drag
        && let Some(DropMark::Span { left, right }) = &mut drag.target
    {
        (*left, *right) = (x(*left), x(*right));
    }
    let regions = Regions {
        desktops: regions.desktops.iter().copied().map(s).collect(),
        desktop_label: regions.desktop_label.map(s),
        spaces: regions.spaces.iter().copied().map(s).collect(),
        zone_buttons: regions.zone_buttons.iter().copied().map(s).collect(),
        tasks: regions.tasks.iter().copied().map(s).collect(),
        clock: regions.clock.map(s),
        indicators: regions.indicators.iter().map(|r| r.map(s)).collect(),
        power: regions.power.map(s),
        room: s(regions.room),
    };
    (bar, regions)
}

/// Draws the bar with the icons of its `tray`; the pixmap covers
/// `bar.rect`. `icons` gives the icon of a window at the size asked for
/// ([`icon_size`]), or `None`.
pub(crate) fn draw_bar(
    bar: &Bar,
    regions: &Regions,
    tray: &[TrayIcon],
    mut icons: impl FnMut(Window) -> Option<Pixmap>,
) -> Pixmap {
    let scale = bar.dpi as f32 / 96.0;
    let f = Formats::new(bar.dpi);
    let label_widths = measure(bar).labels;
    let padding = scale_px(8, bar.dpi);
    let radius = 5.0 * scale;
    let icon_size = icon_size(bar.dpi);
    let icon_gap = scale_px(6, bar.dpi);
    let mut p = Canvas::new(bar.rect);

    // Nearly opaque, as on Windows (where fully transparent pixels would be
    // click-through).
    p.fill(bar.rect, bar.background, 0.94, 0.0);

    for (&i, rect) in bar.desktops.iter().zip(&regions.desktops) {
        let current = bar.current_desktop == Some(i);
        let (format, alpha) = if current {
            p.fill(*rect, bar.highlight, 0.95, radius);
            (&f.centered_bold, 1.0)
        } else if bar.spare_desktop == Some(i) {
            p.fill(*rect, WHITE, 0.03, radius);
            (&f.centered, 0.35)
        } else {
            p.fill(*rect, WHITE, 0.08, radius);
            (&f.centered, 0.7)
        };
        let label = if bar.private_desktop == Some(i) {
            PRIVATE_SYMBOL.to_owned()
        } else {
            (i + 1).to_string()
        };
        p.text(&label, *rect, format, WHITE, alpha);
        if bar.attention_desktops.contains(&i) {
            let size = scale_px(7, bar.dpi);
            let dot = Rect::new(rect.right() - size, rect.y, size, size);
            p.fill(dot, bar.attention, 1.0, size as f32 / 2.0);
        }
    }

    // Only a label: no button to click or to drop on.
    if let (Some(label), Some(rect)) = (&bar.desktop_label, regions.desktop_label) {
        p.text(label, rect, &f.centered_bold, WHITE, 0.6);
    }

    for (space, rect) in bar.spaces.iter().zip(&regions.spaces) {
        // No room for it.
        if rect.width <= 0 {
            continue;
        }
        let (format, alpha) = match space.state {
            SpaceState::Shown => {
                p.fill(*rect, WHITE, 0.22, radius);
                p.stroke(*rect, bar.highlight, 0.95, 1.5 * scale.max(1.0), radius);
                (&f.centered_bold, 1.0)
            }
            SpaceState::Hidden => {
                p.fill(*rect, WHITE, 0.08, radius);
                (&f.centered, 0.7)
            }
        };
        p.text(&space.label, *rect, format, WHITE, alpha);
    }

    for (zone, rect) in bar.zone_buttons.iter().zip(&regions.zone_buttons) {
        if rect.width <= 0 {
            continue;
        }
        p.fill(*rect, WHITE, 0.08, radius);
        draw_zone_mode(&mut p, *rect, zone.mode, scale, WHITE);
    }

    // A window looks the same in a stack as elsewhere; only its state
    // counts.
    for (task, rect) in bar.tasks().zip(regions.tasks.iter().copied()) {
        if rect.width <= 0 {
            continue;
        }
        let (format, alpha) = match task.state {
            TaskState::Focused => {
                p.fill(rect, bar.highlight, 0.95, radius);
                (&f.bold, 1.0)
            }
            _ if task.attention => {
                p.fill(rect, bar.attention, 0.9, radius);
                (&f.bold, 1.0)
            }
            TaskState::Visible => {
                p.fill(rect, WHITE, 0.1, radius);
                (&f.normal, 0.9)
            }
            TaskState::Hidden => {
                p.fill(rect, WHITE, 0.1, radius);
                (&f.normal, 0.65)
            }
            TaskState::Minimized => (&f.normal, 0.45),
        };
        let close = close_rect(rect).filter(|_| bar.close_buttons);
        let mut text_left = rect.x + padding;
        let text_right = close.map_or(rect.right() - padding, |c| c.x);
        if let Some(icon) = icons(task.window) {
            // Too narrow for a title: just the icon, centered.
            let x = if rect.width < icon_size + 2 * padding + 3 * icon_gap {
                rect.x + (rect.width - icon_size) / 2
            } else {
                text_left
            };
            let y = rect.y + (rect.height - icon_size) / 2;
            if x >= rect.x {
                p.image(&icon, Rect::new(x, y, icon_size, icon_size), alpha);
            }
            text_left = x + icon_size + icon_gap;
        }
        if text_right > text_left {
            let text = Rect::new(text_left, rect.y, text_right - text_left, rect.height);
            p.text(&task.title, text, format, WHITE, alpha);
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
                WHITE,
                alpha,
                width,
            );
            p.line(
                (cx - arm, cy + arm),
                (cx + arm, cy - arm),
                WHITE,
                alpha,
                width,
            );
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
            p.fill(r, bar.background, 0.6, radius);
        }
        let line = scale_px(3, bar.dpi);
        let frame = 2.0 * scale.max(1.0);
        match drag.target {
            Some(DropMark::Desktop(i)) => {
                let button = bar.desktops.iter().position(|d| *d == i);
                if let Some(r) = button.and_then(|b| regions.desktops.get(b)) {
                    p.stroke(*r, WHITE, 0.95, frame, radius);
                }
            }
            Some(DropMark::Space(number)) => {
                let button = bar.spaces.iter().position(|s| s.number == number);
                if let Some(r) = button.and_then(|b| regions.spaces.get(b)) {
                    p.stroke(*r, WHITE, 0.95, frame, radius);
                }
            }
            Some(DropMark::Before(window)) => {
                if let Some(r) = rect_of(window) {
                    p.fill(Rect::new(r.x - line, r.y, line, r.height), WHITE, 0.95, 0.0);
                }
            }
            Some(DropMark::After(window)) => {
                if let Some(r) = rect_of(window) {
                    p.fill(Rect::new(r.right(), r.y, line, r.height), WHITE, 0.95, 0.0);
                }
            }
            Some(DropMark::Onto(window)) => {
                if let Some(r) = rect_of(window) {
                    p.stroke(r, WHITE, 0.95, frame, radius);
                }
            }
            Some(DropMark::Span { left, right }) => {
                let room = regions.room;
                let (from, to) = (left.max(room.x), right.min(room.right()));
                if to > from {
                    let area = Rect::new(from, room.y, to - from, room.height);
                    p.fill(area, WHITE, 0.1, radius);
                    p.stroke(area, WHITE, 0.8, frame, radius);
                }
            }
            None => {}
        }
    }

    if let Some(rect) = regions.clock {
        p.text(&bar.clock, rect, &f.centered, WHITE, 0.95);
    }

    for icon in tray {
        draw_tray_icon(&mut p, icon, icon_size, radius, scale);
    }

    let status_padding = status_padding(bar.dpi);
    for ((indicator, _), rect) in bar.status.iter().zip(&regions.indicators) {
        let Some(rect) = *rect else {
            continue;
        };
        // A key mode stands out: the keys do something else now.
        if let Indicator::KeyMode(name) = indicator {
            p.fill(rect, bar.attention, 0.9, radius);
            p.text(name, rect, &f.centered_bold, WHITE, 1.0);
            continue;
        }
        let color = if indicator.alarming() {
            bar.attention
        } else {
            WHITE
        };
        let mut x = rect.x + status_padding;
        if let Indicator::Battery(battery) = *indicator {
            draw_battery(&mut p, battery, x, rect, color, bar);
            if !bar.percentages {
                continue;
            }
            x += battery_width(bar.dpi, true);
        }
        // A label a little dimmer than the reading.
        let (label, reading) = indicator.text();
        let end = rect.right() - status_padding;
        if let Some(&label_width) = label_widths.get(label) {
            let text = Rect::new(x, rect.y, end - x, rect.height);
            p.text(label, text, &f.normal, WHITE, 0.6);
            x += label_width;
        }
        // Gauges without percentages; text that is a reading of its own
        // (network, media, modules) always as text.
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
                draw_gauge(&mut p, gauge, level, color);
            }
            _ => {
                let text = Rect::new(x, rect.y, (end - x).max(0), rect.height);
                p.text(&reading, text, &f.normal, color, 0.95);
            }
        }
    }

    if let Some(rect) = regions.power {
        p.fill(rect, WHITE, 0.08, radius);
        let (cx, cy) = rect.center();
        let (cx, cy) = (cx as f32, cy as f32);
        let r = 5.5 * scale;
        let stroke = (1.6 * scale).max(1.0);
        // A circle open at the top with a stroke into the gap.
        p.arc((cx, cy), r, 40.0, 280.0, WHITE, 0.9, stroke);
        p.line(
            (cx, cy - r - 1.5 * scale),
            (cx, cy - 0.5 * scale),
            WHITE,
            0.9,
            stroke,
        );
    }
    p.finish()
}

/// An icon of the tray, centered in its slot at `size` pixels and keeping
/// its proportions; highlighted like a window's entry while the pointer is
/// on it.
fn draw_tray_icon(p: &mut Canvas, icon: &TrayIcon, size: i32, radius: f32, scale: f32) {
    let r = icon.rect;
    if icon.hovered {
        p.fill(r, WHITE, 0.12, radius);
    }
    let (cx, cy) = r.center();
    match &icon.icon {
        Some(image) => {
            let (w, h) = (image.width() as f32, image.height() as f32);
            let fit = size as f32 / w.max(h);
            let (w, h) = (
                ((w * fit).round() as i32).max(1),
                ((h * fit).round() as i32).max(1),
            );
            p.image(image, Rect::new(cx - w / 2, cy - h / 2, w, h), 1.0);
        }
        // A dim square where the picture would be.
        None => {
            let square = Rect::new(cx - size / 2, cy - size / 2, size, size);
            p.stroke(square, WHITE, 0.5, (1.2 * scale).max(1.0), 3.0 * scale);
        }
    }
}

/// Size in pixels the window icons are drawn at, for a DPI.
pub fn icon_size(dpi: u32) -> i32 {
    scale_px(16, dpi)
}

/// The picture of a zone mode, centered in `rect`: how the windows of the
/// zone are arranged.
fn draw_zone_mode(p: &mut Canvas, rect: Rect, mode: ZoneMode, scale: f32, color: Color) {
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
        p.stroke(b, color, alpha, line, radius);
    }
}

/// A horizontal gauge filled from the left by `percent`.
fn draw_gauge(p: &mut Canvas, gauge: Rect, percent: u8, color: Color) {
    let radius = gauge.height as f32 / 2.0;
    p.fill(gauge, WHITE, 0.18, radius);
    // At least a dot, so that an idle processor still shows its gauge.
    let level = (gauge.width * i32::from(percent.min(100)) + 50) / 100;
    let level = level.max(gauge.height);
    let fill = Rect::new(gauge.x, gauge.y, level, gauge.height);
    p.fill(fill, color, 0.9, radius);
}

/// The battery symbol at `x`, vertically centered in `rect`: a body filled
/// as far as it is charged, the terminal at its right end and a lightning
/// bolt after it while plugged in.
fn draw_battery(p: &mut Canvas, battery: Battery, x: i32, rect: Rect, color: Color, bar: &Bar) {
    let px = |v: u32| scale_px(v, bar.dpi);
    let scale = bar.dpi as f32 / 96.0;
    let (width, height) = (px(BATTERY_BODY.0), px(BATTERY_BODY.1));
    let body = Rect::new(x, rect.y + (rect.height - height) / 2, width, height);
    let frame = (1.2 * scale).max(1.0);
    p.stroke(body, color, 0.85, frame, 2.0 * scale);
    let (tw, th) = (px(BATTERY_TERMINAL.0), px(BATTERY_TERMINAL.1));
    let terminal = Rect::new(body.right(), body.y + (height - th) / 2, tw, th);
    p.fill(terminal, color, 0.85, 0.0);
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
        p.fill(fill, fill_color, 0.95, scale);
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
            p.line(pair[0], pair[1], WHITE, 0.9, stroke);
        }
    }
}

/// The tooltip's font at `dpi`, centered.
pub fn tooltip_format(dpi: u32) -> TextFormat {
    TextFormat::new(12.5 * dpi as f32 / 96.0, Weight::Normal, true)
}

/// Size of a tooltip showing `text` at `dpi`.
pub fn tooltip_size(text: &str, dpi: u32) -> (i32, i32) {
    let w = width(text, &tooltip_format(dpi)) + 2 * scale_px(10, dpi);
    (w, scale_px(26, dpi))
}

/// A tooltip: `text` centered on a rounded panel of `background` with a
/// faint white frame, as on Windows. The pixmap covers `rect`.
pub fn draw_tooltip(text: &str, rect: Rect, dpi: u32, background: Color) -> Pixmap {
    let radius = 6.0 * dpi as f32 / 96.0;
    let mut p = Canvas::new(rect);
    p.fill(rect, background, 1.0, radius);
    p.stroke(rect, WHITE, 0.16, 1.0, radius);
    p.text(text, rect, &tooltip_format(dpi), WHITE, 1.0);
    p.finish()
}

#[cfg(test)]
mod tests {
    use tessera_core::config::BarPosition;

    use super::*;
    use crate::render::color_at;
    use crate::taskbar::{Segment, Task};

    fn bar() -> Bar {
        Bar {
            rect: Rect::new(0, 0, 800, 30),
            dpi: 96,
            desktops: vec![0, 1],
            current_desktop: Some(0),
            attention_desktops: Vec::new(),
            private_desktop: None,
            spare_desktop: Some(1),
            desktop_label: None,
            spaces: Vec::new(),
            segments: vec![Segment {
                left: 0,
                right: 800,
                tasks: vec![Task {
                    window: Window::from_id(1),
                    title: "Terminal".into(),
                    state: TaskState::Focused,
                    stacked: false,
                    attention: false,
                }],
            }],
            zone_buttons: Vec::new(),
            clock: "12:00".into(),
            status: vec![(Indicator::Cpu(50), BarPosition::Right)],
            power_button: BarPosition::Right,
            percentages: true,
            background: Color::rgb(30, 30, 30),
            highlight: Color::rgb(200, 0, 0),
            attention: Color::rgb(0, 200, 0),
            close_buttons: true,
            drag: None,
        }
    }

    #[test]
    fn the_bar_is_laid_out_and_drawn_like_on_windows() {
        let bar = bar();
        let regions = layout(&bar);
        assert_eq!(regions.desktops[0], Rect::new(4, 3, 24, 24));
        let clock = regions.clock.unwrap();
        let power = regions.power.unwrap();
        assert_eq!(power.right(), 796);
        assert!(clock.right() <= power.x);
        let cpu = regions.indicators[0].unwrap();
        assert!(cpu.right() <= clock.x);
        let task = regions.tasks[0];
        assert!(task.x > regions.desktops[1].right() && task.right() <= cpu.x);

        let pixmap = draw_bar(&bar, &regions, &[], |_| None);
        assert_eq!((pixmap.width(), pixmap.height()), (800, 30));
        // The current desktop and the focused window on the highlight.
        let (c, _) = color_at(&pixmap, 6, 15).unwrap();
        assert!(c.r > 150 && c.g < 40, "{c:?}");
        let (c, _) = color_at(&pixmap, task.x as u32 + 2, 5).unwrap();
        assert!(c.r > 150 && c.g < 40, "{c:?}");
        // Between the parts: the background, nearly opaque.
        let (c, alpha) = color_at(&pixmap, 1, 15).unwrap();
        assert!(c.r < 40 && alpha >= 235, "{c:?} {alpha}");
    }

    #[test]
    fn a_scaled_bar_keeps_its_layout() {
        let bar = bar();
        let regions = layout(&bar);
        let (big, big_regions) = scaled(&bar, &regions, 2.0, 192);
        assert_eq!(big.rect, Rect::new(0, 0, 1600, 60));
        assert_eq!(big_regions.desktops[0], Rect::new(8, 6, 48, 48));
        let pixmap = draw_bar(&big, &big_regions, &[], |_| None);
        assert_eq!((pixmap.width(), pixmap.height()), (1600, 60));
    }

    #[test]
    fn tray_icons_sit_in_their_slots() {
        let bar = bar();
        let (regions, area) = layout_with_tray(&bar, 50);
        let area = area.unwrap();
        assert!(area.right() <= regions.indicators[0].unwrap().x);
        assert!(regions.tasks[0].right() < area.x);
        let mut red = Pixmap::new(32, 16).unwrap();
        red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let slot = |x| Rect::new(area.x + x, area.y, 24, 24);
        let tray = [
            TrayIcon {
                rect: slot(0),
                icon: Some(red),
                hovered: true,
            },
            TrayIcon {
                rect: slot(26),
                icon: None,
                hovered: false,
            },
        ];
        let pixmap = draw_bar(&bar, &regions, &tray, |_| None);
        let (cx, cy) = slot(0).center();
        // Wider than high: 16 × 8 in the middle of the slot.
        let (c, _) = color_at(&pixmap, cx as u32, cy as u32).unwrap();
        assert!(c.r > 200 && c.g < 40, "{c:?}");
        let (c, _) = color_at(&pixmap, cx as u32, (cy - 6) as u32).unwrap();
        assert!(c.r < 120, "{c:?}");
        // The highlight around it, brighter than the bar.
        let (lit, _) = color_at(&pixmap, (slot(0).x + 2) as u32, (cy - 9) as u32).unwrap();
        let (plain, _) = color_at(&pixmap, (slot(26).x + 1) as u32, (cy - 11) as u32).unwrap();
        assert!(lit.r > plain.r + 10, "{lit:?} {plain:?}");
    }

    #[test]
    fn tooltips_fit_their_text() {
        let (w, h) = tooltip_size("Processor 7%", 96);
        assert!(w > 60 && h == 26);
        let rect = Rect::new(100, 40, w, h);
        let pixmap = draw_tooltip("Processor 7%", rect, 96, Color::rgb(30, 30, 30));
        assert_eq!((pixmap.width() as i32, pixmap.height() as i32), (w, h));
    }
}
