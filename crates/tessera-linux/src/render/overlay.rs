//! The zone overlay: every zone of the monitor as a translucent rounded
//! panel with its number, the zone under the pointer in the highlight color
//! and, while a window is dragged, where it would land.
//!
//! Same drawing as `tessera-win`'s `overlay.rs`.

use tiny_skia::Pixmap;

use super::{Canvas, TextFormat, WHITE, Weight};
use crate::overlay::Scene;

/// Draws `scene` over its whole monitor: the pixmap covers
/// `scene.monitor` in physical pixels, transparent where there is no zone.
pub fn draw_overlay(scene: &Scene) -> Pixmap {
    let scale = scene.dpi as f32 / 96.0;
    let numbers = TextFormat::new(48.0 * scale, Weight::SemiBold, true);
    let radius = 8.0 * scale;
    let style = scene.style;
    let mut canvas = Canvas::new(scene.monitor);
    for (i, zone) in scene.zones.iter().enumerate() {
        let fill = if scene.highlight == Some(i) {
            style.highlight
        } else {
            style.zone
        };
        canvas.fill(*zone, fill, style.opacity, radius);
        canvas.stroke(*zone, style.highlight, 0.8, 2.0 * scale, radius);
    }
    if let Some(preview) = scene.preview {
        canvas.fill(
            preview,
            style.highlight,
            (style.opacity + 0.3).min(0.9),
            radius,
        );
        canvas.stroke(preview, WHITE, 0.9, 3.0 * scale, radius);
    }
    // Numbers last, so the preview does not cover them.
    for (i, zone) in scene.zones.iter().enumerate() {
        canvas.text(&(i + 1).to_string(), *zone, &numbers, WHITE, 0.9);
    }
    canvas.finish()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::overlay::Style;
    use crate::render::{alpha_at, color_at, near};
    use tessera_core::config::Color;
    use tessera_core::geometry::Rect;

    pub(crate) fn scene() -> Scene {
        Scene {
            monitor: Rect::new(1920, 0, 1280, 720),
            dpi: 96,
            zones: vec![
                Rect::new(1930, 10, 620, 700),
                Rect::new(2560, 10, 630, 345),
                Rect::new(2560, 365, 630, 345),
            ],
            highlight: Some(1),
            preview: None,
            style: Style {
                zone: Color::rgb(0x20, 0x20, 0x28),
                highlight: Color::rgb(0x3d, 0x8b, 0xfd),
                opacity: 0.45,
            },
        }
    }

    #[test]
    fn covers_the_monitor() {
        let pixmap = draw_overlay(&scene());
        assert_eq!((pixmap.width(), pixmap.height()), (1280, 720));
        // Between the zones it stays transparent.
        assert_eq!(alpha_at(&pixmap, 5, 360), 0);
        assert_eq!(alpha_at(&pixmap, 635, 360), 0);
    }

    #[test]
    fn highlighted_zone_has_the_highlight_color() {
        let s = scene();
        let pixmap = draw_overlay(&s);
        // Inside zone 2 (highlighted), away from its number and border.
        let (color, alpha) = color_at(&pixmap, 700, 60).unwrap();
        assert!(near(color, s.style.highlight, 2), "{color:?}");
        assert_eq!(alpha, 115); // 0.45 * 255
        // Zone 1 has the zone color.
        let (color, _) = color_at(&pixmap, 100, 100).unwrap();
        assert!(near(color, s.style.zone, 2), "{color:?}");
    }

    #[test]
    fn zone_numbers_are_drawn_in_the_middle() {
        let pixmap = draw_overlay(&scene());
        // Zone 1 spans x 10..630, y 10..710 in the pixmap; its "1" sits
        // around the center and is nearly opaque white over the panel.
        let bright = (300..340)
            .flat_map(|x| (340..380).map(move |y| (x, y)))
            .filter_map(|(x, y)| color_at(&pixmap, x, y))
            .any(|(c, _)| c.r > 200 && c.g > 200 && c.b > 200);
        assert!(bright);
    }

    #[test]
    fn preview_is_outlined_in_white() {
        let mut s = scene();
        s.preview = Some(Rect::new(2000, 100, 300, 200));
        let pixmap = draw_overlay(&s);
        // Left edge of the preview, 1 px in: the 3 px white border.
        let (color, _) = color_at(&pixmap, 81, 200).unwrap();
        assert!(color.r > 200 && color.g > 200 && color.b > 200, "{color:?}");
    }
}
