//! The launcher: a dark rounded panel with a search field (placeholder or
//! query, with a caret) and up to nine result rows (icon, title, optional
//! detail line, `Ctrl+n` shortcut), the selected row in the highlight
//! color. It hangs from the top edge of the work area over a zone and
//! slides out of that edge while it opens.
//!
//! Same layout constants and drawing as `tessera-win`'s `launcher.rs`.

use tessera_core::geometry::Rect;
use tiny_skia::Pixmap;

use super::{Canvas, TextFormat, WHITE, Weight, text_width};
use crate::launcher::View;

/// A drawn launcher and what the caller needs to place it and map clicks.
pub struct LauncherFrame {
    /// The part of the launcher that has slid out already, in screen
    /// coordinates (physical pixels): where the surface goes. The pixmap
    /// has this size; while sliding, its top shows the bottom of the panel.
    pub rect: Rect,
    pub pixmap: Pixmap,
    /// Top of the first result row relative to `rect` (negative while the
    /// launcher is still sliding out).
    pub rows_top: i32,
    /// Height of a result row.
    pub row_height: i32,
    /// Number of result rows.
    pub rows: usize,
}

impl LauncherFrame {
    /// Row under a click at `y` relative to the top of [`LauncherFrame::rect`]
    /// (`LauncherInput::Pick` with it), as on Windows.
    pub fn row_at(&self, y: i32) -> Option<usize> {
        (self.row_height > 0 && y >= self.rows_top)
            .then(|| ((y - self.rows_top) / self.row_height) as usize)
            .filter(|&i| i < self.rows)
    }
}

/// Draws `view`.
pub fn draw_launcher(view: &View) -> LauncherFrame {
    let layout = Layout::new(view);
    let scale = layout.scale;
    let query_format = TextFormat::new(20.0 * scale, Weight::Normal, false);
    let title_format = TextFormat::new(15.0 * scale, Weight::SemiBold, false);
    let detail_format = TextFormat::new(11.5 * scale, Weight::Normal, false);
    let shortcut_format = TextFormat::new(12.0 * scale, Weight::Normal, false);
    let query_width = text_width(view.query, &query_format);
    let shortcut_width = text_width("Ctrl+9", &shortcut_format);

    let mut canvas = Canvas::new(layout.shown);
    let r = layout.rect;
    canvas.fill(r, view.background, 1.0, layout.radius);

    // The search field with a caret after the text.
    let field = layout.field;
    if view.query.is_empty() {
        canvas.text(view.placeholder, field, &query_format, WHITE, 0.45);
    } else {
        canvas.text(view.query, field, &query_format, WHITE, 1.0);
    }
    let caret_x = (field.x as f32 + query_width + 1.0).min(field.right() as f32);
    let caret_half = layout.px(13.0) as f32;
    let (_, cy) = field.center();
    canvas.line(
        (caret_x, cy as f32 - caret_half),
        (caret_x, cy as f32 + caret_half),
        view.highlight,
        1.0,
        layout.px(2.0) as f32,
    );

    if view.rows.is_empty() {
        if !view.empty.is_empty() {
            let line = layout.row(0);
            let text = Rect::new(
                line.x + layout.text_left,
                line.y,
                line.width - layout.text_left,
                line.height,
            );
            canvas.text(view.empty, text, &title_format, WHITE, 0.6);
        }
    } else {
        let separator_y = (layout.rows_top - layout.gap / 2) as f32;
        canvas.line(
            (r.x as f32 + layout.padding as f32, separator_y),
            ((r.right() - layout.padding) as f32, separator_y),
            WHITE,
            0.15,
            1.0,
        );
    }
    for (i, row) in view.rows.iter().enumerate() {
        let line = layout.row(i);
        if i == view.selected {
            canvas.fill(line, view.highlight, 0.55, layout.px(6.0) as f32);
        }
        if let Some(icon) = row.icon {
            let size = layout.icon;
            let icon_rect = Rect::new(
                line.x + layout.px(10.0),
                line.y + (line.height - size) / 2,
                size,
                size,
            );
            canvas.icon(icon, icon_rect, 1.0);
        }
        let shortcut_left = line.right() - layout.px(10.0) - shortcut_width.ceil() as i32;
        let text_width = shortcut_left - layout.px(8.0) - line.x - layout.text_left;
        let text_x = line.x + layout.text_left;
        if row.detail.is_empty() {
            let title = Rect::new(text_x, line.y, text_width, line.height);
            canvas.text(row.title, title, &title_format, WHITE, 1.0);
        } else {
            let half = line.height / 2;
            let title = Rect::new(text_x, line.y + layout.px(3.0), text_width, half);
            let detail = Rect::new(text_x, line.y + half, text_width, half - layout.px(3.0));
            canvas.text(row.title, title, &title_format, WHITE, 1.0);
            canvas.text(row.detail, detail, &detail_format, WHITE, 0.6);
        }
        if view.numbered && i < 9 {
            let shortcut = Rect::new(
                shortcut_left,
                line.y,
                line.right() - shortcut_left,
                line.height,
            );
            let label = format!("Ctrl+{}", i + 1);
            canvas.text(&label, shortcut, &shortcut_format, WHITE, 0.45);
        }
    }

    LauncherFrame {
        rect: layout.shown,
        pixmap: canvas.finish(),
        rows_top: layout.rows_top - layout.shown.y,
        row_height: layout.row_height,
        rows: view.rows.len(),
    }
}

/// Sizes and positions in physical pixels, screen coordinates.
struct Layout {
    scale: f32,
    /// The whole launcher; above the work area while it slides out.
    rect: Rect,
    /// The part of it that is out already: the surface.
    shown: Rect,
    field: Rect,
    padding: i32,
    gap: i32,
    rows_top: i32,
    row_height: i32,
    icon: i32,
    text_left: i32,
    radius: f32,
}

impl Layout {
    fn new(view: &View) -> Self {
        let scale = view.dpi as f32 / 96.0;
        let px = |v: f32| (v * scale).round() as i32;
        let area = view.work_area;
        let width = px(680.0).min(area.width - px(40.0)).max(px(200.0));
        let padding = px(10.0);
        let gap = px(10.0);
        let field_height = px(48.0);
        let row_height = px(46.0);
        let lines = if view.rows.is_empty() {
            usize::from(!view.empty.is_empty())
        } else {
            view.rows.len()
        };
        let rows_height = if lines == 0 {
            0
        } else {
            gap + lines as i32 * row_height
        };
        let height = padding * 2 + field_height + rows_height;
        let (anchor_x, _) = view.anchor.center();
        let x = (anchor_x - width / 2).clamp(area.x, (area.right() - width).max(area.x));
        // It comes out of the edge of the work area (the task bar) and stops
        // a little below it; the gap stays transparent.
        let travel = height + px(6.0);
        let out = ((travel as f32 * view.progress.clamp(0.0, 1.0)).round() as i32).clamp(1, travel);
        let y = area.y + out - height;
        let rect = Rect::new(x, y, width, height);
        let shown = Rect::new(x, area.y, width, out);
        let field = Rect::new(
            x + padding + px(10.0),
            y + padding,
            width - 2 * padding - px(20.0),
            field_height,
        );
        Self {
            scale,
            rect,
            shown,
            field,
            padding,
            gap,
            rows_top: y + padding + field_height + gap,
            row_height,
            icon: px(32.0),
            text_left: px(54.0),
            radius: 10.0 * scale,
        }
    }

    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    fn row(&self, index: usize) -> Rect {
        Rect::new(
            self.rect.x + self.padding,
            self.rows_top + index as i32 * self.row_height,
            self.rect.width - 2 * self.padding,
            self.row_height,
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::icon::Icon;
    use crate::launcher::Row;
    use crate::render::{alpha_at, color_at, mix, near};
    use tessera_core::config::Color;

    pub(crate) const BACKGROUND: Color = Color::rgb(0x1e, 0x1e, 0x24);
    pub(crate) const HIGHLIGHT: Color = Color::rgb(0x3d, 0x8b, 0xfd);

    pub(crate) fn view<'a>(rows: &'a [Row<'a>], query: &'a str, progress: f32) -> View<'a> {
        View {
            work_area: Rect::new(0, 40, 1920, 1040),
            anchor: Rect::new(0, 40, 960, 1040),
            progress,
            dpi: 96,
            query,
            placeholder: "Search apps and windows",
            rows,
            empty: "No app found",
            selected: 1,
            numbered: true,
            background: BACKGROUND,
            highlight: HIGHLIGHT,
        }
    }

    pub(crate) fn rows(icon: &Icon) -> [Row<'_>; 3] {
        [
            Row {
                title: "Firefox",
                detail: "Web Browser",
                icon: Some(icon),
            },
            Row {
                title: "Files",
                detail: "",
                icon: Some(icon),
            },
            Row {
                title: "Terminal — a long title that will need to be trimmed with an ellipsis at the end",
                detail: "/usr/bin/cosmic-term --working-directory ~/workspace/_Coding/tessera",
                icon: None,
            },
        ]
    }

    #[test]
    fn fully_out_it_hangs_below_the_work_area_edge() {
        let icon = crate::render::tabbar::tests::icon();
        let rows = rows(&icon);
        let frame = draw_launcher(&view(&rows, "fi", 1.0));
        // 20 padding + 48 field + 10 gap + 3 * 46 rows = 216 px tall,
        // centered on the anchor (x 480), 6 px below the work area top.
        assert_eq!(frame.rect, Rect::new(140, 40, 680, 222));
        assert_eq!((frame.pixmap.width(), frame.pixmap.height()), (680, 222));
        assert_eq!(frame.rows_top, 6 + 10 + 48 + 10);
        assert_eq!(frame.row_height, 46);
        // The 6 px gap above stays transparent; the panel is opaque.
        assert_eq!(alpha_at(&frame.pixmap, 340, 2), 0);
        assert_eq!(alpha_at(&frame.pixmap, 340, 10), 255);
    }

    #[test]
    fn clicks_map_to_rows() {
        let icon = crate::render::tabbar::tests::icon();
        let rows = rows(&icon);
        let frame = draw_launcher(&view(&rows, "", 1.0));
        let top = frame.rows_top;
        assert_eq!(frame.row_at(top - 1), None);
        assert_eq!(frame.row_at(top), Some(0));
        assert_eq!(frame.row_at(top + 46), Some(1));
        assert_eq!(frame.row_at(top + 3 * 46 - 1), Some(2));
        assert_eq!(frame.row_at(top + 3 * 46), None);
    }

    #[test]
    fn selected_row_is_highlighted() {
        let icon = crate::render::tabbar::tests::icon();
        let rows = rows(&icon);
        let frame = draw_launcher(&view(&rows, "", 1.0));
        // Row 1, between title and shortcut, low in the row.
        let y = (frame.rows_top + 46 + 40) as u32;
        let (color, alpha) = color_at(&frame.pixmap, 400, y).unwrap();
        assert_eq!(alpha, 255);
        // 55 % highlight over the background.
        assert!(
            near(color, mix(HIGHLIGHT, 0.55, BACKGROUND), 2),
            "{color:?}"
        );
        // Row 0 has the plain background there.
        let (color, _) = color_at(&frame.pixmap, 400, y - 46).unwrap();
        assert_eq!(color, BACKGROUND);
    }

    #[test]
    fn while_sliding_only_the_bottom_is_shown() {
        let icon = crate::render::tabbar::tests::icon();
        let rows = rows(&icon);
        let frame = draw_launcher(&view(&rows, "", 0.5));
        assert_eq!(frame.rect, Rect::new(140, 40, 680, 111));
        assert!(frame.rows_top < 0);
        // Rows still map: the last row is in the shown part.
        assert_eq!(frame.row_at(100), Some(2));
    }

    #[test]
    fn empty_text_takes_one_row() {
        let frame = draw_launcher(&view(&[], "xyz", 1.0));
        assert_eq!(frame.rect.height, 20 + 48 + 10 + 46 + 6);
        assert_eq!(frame.rows, 0);
        assert_eq!(frame.row_at(frame.rows_top + 10), None);
    }
}
