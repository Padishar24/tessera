//! The panels of a popup menu: each open level a rounded panel in the
//! bar's background colour with a faint white frame, its entries in white
//! (disabled ones faint), the selected one on the highlight colour, a check
//! mark before checked entries and an arrow after submenus; separators are
//! faint lines.
//!
//! The same drawing as `tessera-win`'s `menu.rs`. The menu's geometry
//! (`menu::model::MenuState`) is in logical pixels; it is drawn at `scale`
//! with the metrics of the scaled DPI, so text stays sharp.

use tessera_core::geometry::Rect;
use tiny_skia::Pixmap;

use super::{Canvas, WHITE};
use crate::menu::label_format;
use crate::menu::model::{Item, MenuState, Metrics, Style, row_rects};
use crate::river::surface::scale_rect;

/// Draws the open levels of `state`, which cover `area` (logical pixels),
/// at `scale` (physical pixels per logical one) with fonts and sizes for
/// `dpi` (the scaled DPI).
pub(crate) fn draw_menu(
    state: &MenuState,
    style: &Style,
    area: Rect,
    scale: f64,
    dpi: u32,
) -> Pixmap {
    let metrics = Metrics::new(dpi);
    let format = label_format(dpi);
    let s = metrics.scale;
    let mut canvas = Canvas::new(scale_rect(area, scale));
    for level in &state.levels {
        let rect = scale_rect(level.rect, scale);
        canvas.fill(rect, style.background, 1.0, metrics.radius);
        canvas.stroke(rect, WHITE, 0.16, 1.0, metrics.radius);
        let rows = row_rects(&level.items, rect, &metrics);
        for (i, (item, row)) in level.items.iter().zip(&rows).enumerate() {
            let (_, cy) = row.center();
            let cy = cy as f32;
            if let Item::Separator = item {
                canvas.line(
                    ((row.x + metrics.padding) as f32, cy),
                    ((row.right() - metrics.padding) as f32, cy),
                    WHITE,
                    0.15,
                    1.0,
                );
                continue;
            }
            if level.selected == Some(i) {
                canvas.fill(*row, style.highlight, 0.55, metrics.radius / 2.0);
            }
            let alpha = if item.selectable() { 1.0 } else { 0.4 };
            let text = Rect::new(
                row.x + metrics.text_left,
                row.y,
                row.width - metrics.text_left - metrics.text_right,
                row.height,
            );
            canvas.text(item.label(), text, &format, WHITE, alpha);
            if let Item::Entry { checked: true, .. } = item {
                let cx = (row.x + metrics.text_left / 2) as f32;
                canvas.line(
                    (cx - 4.5 * s, cy),
                    (cx - 1.5 * s, cy + 3.0 * s),
                    WHITE,
                    alpha,
                    1.6 * s,
                );
                canvas.line(
                    (cx - 1.5 * s, cy + 3.0 * s),
                    (cx + 4.5 * s, cy - 4.0 * s),
                    WHITE,
                    alpha,
                    1.6 * s,
                );
            }
            if let Item::Submenu { .. } = item {
                let ax = (row.right() - metrics.text_right / 2) as f32;
                canvas.line(
                    (ax - 2.0 * s, cy - 4.0 * s),
                    (ax + 2.0 * s, cy),
                    WHITE,
                    alpha,
                    1.4 * s,
                );
                canvas.line(
                    (ax + 2.0 * s, cy),
                    (ax - 2.0 * s, cy + 4.0 * s),
                    WHITE,
                    alpha,
                    1.4 * s,
                );
            }
        }
    }
    canvas.finish()
}

#[cfg(test)]
mod tests {
    use tessera_core::config::Color;

    use super::*;
    use crate::render::color_at;

    #[test]
    fn panels_show_the_selection_in_the_highlight_colour() {
        let items = vec![
            Item::entry(1, "Float"),
            Item::Separator,
            Item::entry(2, "Close"),
        ];
        let bounds = Rect::new(0, 0, 1000, 800);
        let mut state = MenuState::open(&items, (10, 20), bounds, 96, |_| 40);
        let style = Style {
            background: Color::rgb(20, 20, 20),
            highlight: Color::rgb(0, 0, 255),
            dpi: 96,
        };
        let area = state.area().unwrap();
        // The pointer on the first entry selects it.
        state.on_move(area.x + 20, area.y + 10);
        assert_eq!(state.levels[0].selected, Some(0));
        let pixmap = draw_menu(&state, &style, area, 1.0, 96);
        assert_eq!(
            (pixmap.width() as i32, pixmap.height() as i32),
            (area.width, area.height)
        );
        // Inside the selected row, left of its text: the highlight over the
        // background, blue.
        let (color, alpha) = color_at(&pixmap, 8, 12).unwrap();
        assert!(color.b > color.r + 60 && alpha == 255, "{color:?}");
        // The last row is not selected: the background.
        let (color, _) = color_at(&pixmap, 8, area.height as u32 - 10).unwrap();
        assert!(color.b < 60, "{color:?}");
        // Twice the scale: twice the size.
        let large = draw_menu(&state, &style, area, 2.0, 192);
        assert_eq!(large.width() as i32, 2 * area.width);
    }
}
