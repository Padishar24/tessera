//! Window-hint badges: a dark rounded badge in the middle of a window with
//! the letters still to type to select it, big, and the window title below.
//!
//! Same layout as `tessera-win`'s `hints.rs`. As there, the badge shows only
//! the letters still to be typed (the typed prefix disappears rather than
//! being highlighted), so the next key to press is always the first letter.

use tessera_core::geometry::Rect;
use tiny_skia::Pixmap;

use super::{Canvas, TextFormat, WHITE, Weight};
use crate::hints::{Hint, HintStyle};

/// A drawn badge and where it goes.
pub struct HintBadge {
    /// Where the badge goes on screen, in physical pixels: centered on the
    /// window. The pixmap has this size.
    pub rect: Rect,
    pub pixmap: Pixmap,
}

/// Where the badge of `hint` goes on screen: centered on the window, 220
/// logical pixels wide at most and never wider than the window (but at least
/// 80).
pub fn hint_rect(hint: &Hint) -> Rect {
    let metrics = Metrics::new(hint.dpi);
    let px = |v: f32| metrics.px(v);
    let width = px(220.0).min(hint.window.width.max(px(80.0)));
    let height = metrics.letters_height + metrics.title_height + metrics.padding;
    let (cx, cy) = hint.window.center();
    Rect::new(cx - width / 2, cy - height / 2, width, height)
}

/// Draws the badge of `hint` after `typed` has been typed; `None` when the
/// label does not start with `typed` (the window is no longer a candidate,
/// Windows shows no badge for it).
pub fn draw_hint(hint: &Hint, typed: &str, style: HintStyle) -> Option<HintBadge> {
    let letters = hint.label.strip_prefix(typed)?;
    let metrics = Metrics::new(hint.dpi);
    let scale = metrics.scale;
    let big = TextFormat::new(36.0 * scale, Weight::Bold, true);
    let small = TextFormat::new(12.0 * scale, Weight::Normal, false);
    let rect = hint_rect(hint);
    let radius = 10.0 * scale;
    let padding = metrics.padding;

    let mut canvas = Canvas::new(rect);
    canvas.fill(rect, style.background, 0.94, radius);
    canvas.stroke(rect, style.highlight, 1.0, 2.0 * scale, radius);
    let letters_rect = Rect::new(
        rect.x,
        rect.y + padding / 2,
        rect.width,
        metrics.letters_height,
    );
    canvas.text(&letters.to_uppercase(), letters_rect, &big, WHITE, 1.0);
    let title_rect = Rect::new(
        rect.x + padding,
        letters_rect.bottom(),
        rect.width - 2 * padding,
        metrics.title_height,
    );
    canvas.text(&hint.title, title_rect, &small, WHITE, 0.8);
    Some(HintBadge {
        rect,
        pixmap: canvas.finish(),
    })
}

/// Sizes of a badge in physical pixels.
struct Metrics {
    scale: f32,
    letters_height: i32,
    title_height: i32,
    padding: i32,
}

impl Metrics {
    fn new(dpi: u32) -> Self {
        let scale = dpi as f32 / 96.0;
        let px = |v: f32| (v * scale).round() as i32;
        Self {
            scale,
            letters_height: px(52.0),
            title_height: px(22.0),
            padding: px(10.0),
        }
    }

    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::render::{alpha_at, color_at, near};
    use tessera_core::config::Color;

    pub(crate) fn hint() -> Hint {
        Hint {
            label: "as".into(),
            title: "Terminal — ~/workspace/tessera".into(),
            window: Rect::new(100, 100, 800, 600),
            dpi: 96,
        }
    }

    pub(crate) const STYLE: HintStyle = HintStyle {
        background: Color::rgb(0x1e, 0x1e, 0x24),
        highlight: Color::rgb(0x3d, 0x8b, 0xfd),
    };

    #[test]
    fn badge_is_centered_on_the_window() {
        let badge = draw_hint(&hint(), "", STYLE).unwrap();
        assert_eq!(badge.rect, Rect::new(390, 358, 220, 84));
        assert_eq!((badge.pixmap.width(), badge.pixmap.height()), (220, 84));
    }

    #[test]
    fn badge_scales_with_dpi_and_fits_narrow_windows() {
        let mut h = hint();
        h.dpi = 192;
        assert_eq!(hint_rect(&h).width, 440);
        assert_eq!(hint_rect(&h).height, 168);
        h.window.width = 300;
        assert_eq!(hint_rect(&h).width, 300);
        h.window.width = 50;
        assert_eq!(hint_rect(&h).width, 160);
    }

    #[test]
    fn badge_has_background_and_highlight_border() {
        let badge = draw_hint(&hint(), "", STYLE).unwrap();
        // Corner: rounded off.
        assert_eq!(alpha_at(&badge.pixmap, 0, 0), 0);
        // Left border in the middle.
        let (border, _) = color_at(&badge.pixmap, 0, 42).unwrap();
        assert!(near(border, STYLE.highlight, 2), "{border:?}");
        // Background just inside, left of the text.
        let (background, alpha) = color_at(&badge.pixmap, 4, 42).unwrap();
        assert!(near(background, STYLE.background, 2), "{background:?}");
        assert_eq!(alpha, 240); // 0.94
    }

    #[test]
    fn typed_letters_disappear() {
        let all = draw_hint(&hint(), "", STYLE).unwrap();
        let rest = draw_hint(&hint(), "a", STYLE).unwrap();
        assert_eq!(all.rect, rest.rect);
        assert_ne!(all.pixmap, rest.pixmap);
        assert!(draw_hint(&hint(), "x", STYLE).is_none());
    }
}
