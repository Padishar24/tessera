//! The tab bar above a stack: a dark rounded bar split evenly into one tab
//! per window, each with icon, title and (when there is room) a close
//! button; the active tab is filled with the highlight color.
//!
//! Same drawing and geometry as `tessera-win`'s `tabbar.rs`; the hit test
//! [`hit`] is the Windows `Tabs::hit`, so clicks behave identically.

use tessera_core::geometry::{Rect, scale_px};
use tiny_skia::Pixmap;

use super::{Canvas, TextFormat, WHITE, Weight};
use crate::icon::Icon;
use crate::tabbar::{TabHit, Tabs};
use crate::window::Window;

/// Area of tab `index` in screen coordinates: the bar split evenly, the
/// rounding spread over the tabs.
pub fn tab_rect(tabs: &Tabs, index: usize) -> Rect {
    let n = tabs.titles.len().max(1) as i32;
    let i = index as i32;
    let left = tabs.rect.x + tabs.rect.width * i / n;
    let right = tabs.rect.x + tabs.rect.width * (i + 1) / n;
    Rect::new(left, tabs.rect.y, right - left, tabs.rect.height)
}

/// Square close button at the right end of tab `index` (screen
/// coordinates). Tabs too narrow to keep some room for the title next to it
/// get none (middle-click still closes them).
pub fn close_rect(tabs: &Tabs, index: usize) -> Option<Rect> {
    let tab = tab_rect(tabs, index);
    let size = tab.height;
    (tabs.close_buttons && tab.width >= 3 * size)
        .then(|| Rect::new(tab.right() - size, tab.y, size, size))
}

/// What a click at `x` (relative to the left edge of the bar) hits. Clicks
/// left or right of the bar count as the first or last tab.
pub fn hit(tabs: &Tabs, x: i32) -> Option<TabHit> {
    let n = tabs.titles.len();
    if n == 0 || tabs.rect.width <= 0 {
        return None;
    }
    let index = ((x.max(0) as usize) * n / tabs.rect.width as usize).min(n - 1);
    let on_close = close_rect(tabs, index)
        .is_some_and(|r| (r.x - tabs.rect.x..r.right() - tabs.rect.x).contains(&x));
    Some(if on_close {
        TabHit::Close(index)
    } else {
        TabHit::Tab(index)
    })
}

/// Size in physical pixels the tab icons are drawn at: ask the icon lookup
/// for this size (`icon::load(window, icon_size(tabs), tabs.dpi)`).
pub fn icon_size(tabs: &Tabs) -> u32 {
    scale_px(16, tabs.dpi).max(1) as u32
}

/// Draws the bar; the pixmap covers `tabs.rect`.
///
/// `icons` gives the icon of a tab's window (any size, it is scaled to
/// [`icon_size`]) or `None` for no icon; the caller decides how to cache
/// them. Unlike the Windows version, which keeps only fully transparent
/// pixels click-through, the whole bar is filled, so every pixel of the
/// pixmap within the rounded outline is opaque enough to take clicks.
pub fn draw_tabs(tabs: &Tabs, mut icons: impl FnMut(Window) -> Option<Icon>) -> Pixmap {
    let scale = tabs.dpi as f32 / 96.0;
    let normal = TextFormat::new(12.5 * scale, Weight::Normal, false);
    let bold = TextFormat::new(12.5 * scale, Weight::SemiBold, false);
    let padding = (10.0 * scale) as i32;
    let inset = (2.0 * scale).max(1.0) as i32;
    let radius = 6.0 * scale;
    let icon_size = icon_size(tabs) as i32;
    let icon_gap = scale_px(6, tabs.dpi);

    let mut canvas = Canvas::new(tabs.rect);
    canvas.fill(tabs.rect, tabs.background, 0.92, radius);
    for (i, title) in tabs.titles.iter().enumerate() {
        let tab = tab_rect(tabs, i);
        let active = i == tabs.active;
        if active {
            let r = Rect::new(
                tab.x + inset,
                tab.y + inset,
                tab.width - 2 * inset,
                tab.height - 2 * inset,
            );
            canvas.fill(r, tabs.highlight, 0.95, radius);
        }
        let close = close_rect(tabs, i);
        let text_right = close.map_or(tab.right() - padding, |c| c.x);
        let (format, alpha) = if active {
            (&bold, 1.0)
        } else {
            (&normal, 0.75)
        };
        let mut text_left = tab.x + padding;
        if text_right - text_left >= icon_size
            && let Some(icon) = tabs.windows.get(i).and_then(|w| icons(*w))
        {
            let y = tab.y + (tab.height - icon_size) / 2;
            canvas.icon(&icon, Rect::new(text_left, y, icon_size, icon_size), alpha);
            text_left += icon_size + icon_gap;
        }
        let text = Rect::new(text_left, tab.y, text_right - text_left, tab.height);
        canvas.text(title, text, format, WHITE, alpha);
        if let Some(c) = close {
            // A small "x" in the middle of the button.
            let (cx, cy) = c.center();
            let (cx, cy) = (cx as f32, cy as f32);
            let arm = 4.0 * scale;
            let width = (1.5 * scale).max(1.0);
            let alpha = if active { 0.9 } else { 0.6 };
            canvas.line(
                (cx - arm, cy - arm),
                (cx + arm, cy + arm),
                WHITE,
                alpha,
                width,
            );
            canvas.line(
                (cx - arm, cy + arm),
                (cx + arm, cy - arm),
                WHITE,
                alpha,
                width,
            );
        }
    }
    canvas.finish()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::render::{alpha_at, color_at, mix, near};
    use tessera_core::config::Color;

    fn tabs(width: i32, count: usize, close_buttons: bool) -> Tabs {
        Tabs {
            rect: Rect::new(100, 50, width, 28),
            dpi: 96,
            titles: vec![String::new(); count],
            windows: Vec::new(),
            active: 0,
            background: Color::rgb(0, 0, 0),
            highlight: Color::rgb(0, 0, 0),
            close_buttons,
        }
    }

    // The two tests below are the ones of `tessera-win`'s tab bar.

    #[test]
    fn close_button_sits_at_the_right_end_of_each_tab() {
        let t = tabs(600, 2, true);
        assert_eq!(hit(&t, 10), Some(TabHit::Tab(0)));
        assert_eq!(hit(&t, 299), Some(TabHit::Close(0)));
        assert_eq!(hit(&t, 300), Some(TabHit::Tab(1)));
        assert_eq!(hit(&t, 590), Some(TabHit::Close(1)));
        // Past the right edge still counts as the last tab, not its button.
        assert_eq!(hit(&t, 700), Some(TabHit::Tab(1)));
    }

    #[test]
    fn no_close_button_when_disabled_or_too_narrow() {
        assert_eq!(hit(&tabs(600, 2, false), 299), Some(TabHit::Tab(0)));
        // 8 tabs of 75 px: less than three button widths each.
        assert_eq!(hit(&tabs(600, 8, true), 74), Some(TabHit::Tab(0)));
        assert_eq!(hit(&tabs(600, 0, true), 10), None);
    }

    #[test]
    fn left_of_the_bar_is_the_first_tab() {
        assert_eq!(hit(&tabs(600, 3, true), -5), Some(TabHit::Tab(0)));
    }

    pub(crate) fn sample() -> Tabs {
        Tabs {
            rect: Rect::new(0, 0, 900, 28),
            dpi: 96,
            titles: vec![
                "Terminal".into(),
                "Firefox — Tessera on GitHub".into(),
                "A very long editor window title that needs trimming".into(),
            ],
            windows: vec![Window(1), Window(2), Window(3)],
            active: 1,
            background: Color::rgb(0x1e, 0x1e, 0x24),
            highlight: Color::rgb(0x3d, 0x8b, 0xfd),
            close_buttons: true,
        }
    }

    /// A 16 px icon: an orange square with a transparent margin.
    pub(crate) fn icon() -> Icon {
        let mut pixels = Vec::new();
        for y in 0..16 {
            for x in 0..16 {
                let inside = (2..14).contains(&x) && (2..14).contains(&y);
                pixels.extend_from_slice(if inside {
                    &[0x20, 0x90, 0xff, 0xff]
                } else {
                    &[0, 0, 0, 0]
                });
            }
        }
        Icon {
            width: 16,
            height: 16,
            pixels,
        }
    }

    #[test]
    fn active_tab_is_highlighted() {
        let t = sample();
        let pixmap = draw_tabs(&t, |_| None);
        assert_eq!((pixmap.width(), pixmap.height()), (900, 28));
        // Tab 1 spans x 300..600; low in the tab, below the text.
        // 95 % highlight over the 92 % background.
        let (color, _) = color_at(&pixmap, 450, 24).unwrap();
        assert!(
            near(color, mix(t.highlight, 0.95, t.background), 2),
            "{color:?}"
        );
        let (color, _) = color_at(&pixmap, 150, 24).unwrap();
        assert!(near(color, t.background, 2), "{color:?}");
        // Rounded outer corners.
        assert_eq!(alpha_at(&pixmap, 0, 0), 0);
    }

    #[test]
    fn icons_are_drawn_left_of_the_title() {
        let t = sample();
        let pixmap = draw_tabs(&t, |w| (w == Window(1)).then(icon));
        // Icon of tab 0 at x 10..26, y 6..22 (opaque orange in the middle).
        let (color, _) = color_at(&pixmap, 18, 14).unwrap();
        assert!(color.r > 200 && color.b < 100, "{color:?}");
        let without = draw_tabs(&t, |_| None);
        assert_ne!(color_at(&without, 18, 14).map(|c| c.0), Some(color));
    }

    #[test]
    fn close_buttons_show_a_cross() {
        let t = sample();
        let pixmap = draw_tabs(&t, |_| None);
        // Close button of tab 0: x 272..300, center (286, 14).
        let (color, _) = color_at(&pixmap, 286, 14).unwrap();
        assert!(color.r > 120 && color.g > 120, "{color:?}");
    }
}
