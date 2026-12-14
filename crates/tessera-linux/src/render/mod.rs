//! Software renderer for Tessera's own surfaces on Linux: the zone overlay,
//! the window-hint badges, the tab bars above stacks, the launcher, and the
//! task bar with its menus and tooltips.
//!
//! Under river these are shell surfaces and window decorations whose pixels
//! Tessera supplies itself in `wl_shm` buffers; there is no Direct2D or
//! DirectWrite to draw them. This module produces those pixels on the CPU and
//! knows nothing about Wayland: every scene renderer is a pure function from
//! the platform's public data types (`overlay::Scene`, `hints::Hint`,
//! `tabbar::Tabs`, `launcher::View`) to a [`Pixmap`] in physical pixels, plus
//! whatever geometry the caller needs to map pointer input back onto the
//! scene. The surface code copies the pixmap into its buffer with
//! [`copy_argb8888`].
//!
//! The look is that of the Windows displays (`tessera-win`'s `layered`,
//! `overlay`, `hints`, `tabbar` and `launcher`): the same sizes, radii,
//! colors and opacities, so both platforms feel the same. [`Canvas`] mirrors
//! the Windows `Painter` (rectangles in screen coordinates, colors as
//! [`Color`] plus an opacity) so the scene code can be ported line by line.
//!
//! Shapes are drawn with `tiny-skia` (anti-aliased paths into a premultiplied
//! RGBA pixmap) and text with `cosmic-text`, see [`text`]. Both are pure Rust:
//! building needs no system libraries.

pub mod hints;
pub mod launcher;
pub mod menu;
pub mod overlay;
pub mod tabbar;
pub mod taskbar;
pub mod text;

pub use text::{TextFormat, Weight, text_width};
pub use tiny_skia::Pixmap;

use tessera_core::config::Color;
use tessera_core::geometry::Rect;
use tiny_skia::{
    FillRule, FilterQuality, LineCap, Paint, Path, PathBuilder, PixmapPaint, Stroke, Transform,
};

use crate::icon::Icon;

/// White, the color of all text and of the close buttons, as on Windows.
pub const WHITE: Color = Color::rgb(255, 255, 255);

/// Distance of the Bézier control points from the corner of a quarter
/// circle, as a fraction of the radius, that best approximates the circle.
const KAPPA: f32 = 0.552_284_8;

/// A pixmap to draw a scene into, addressed in screen coordinates.
///
/// Like the Windows `Painter`, every method takes rectangles and points in
/// the coordinates of the whole screen (the coordinates the scenes come in)
/// and subtracts the origin of the area the pixmap covers. Anything outside
/// that area is clipped, which the launcher uses while it slides out.
pub struct Canvas {
    pixmap: Pixmap,
    origin: (i32, i32),
}

impl Canvas {
    /// A fully transparent canvas covering `area` (screen coordinates).
    ///
    /// An empty area still gets a 1×1 pixmap, so that callers always have a
    /// buffer; they should hide their surface instead of showing such a
    /// scene (Windows hides the window when its size is not positive).
    pub fn new(area: Rect) -> Self {
        let width = area.width.max(1) as u32;
        let height = area.height.max(1) as u32;
        Self {
            pixmap: Pixmap::new(width, height).expect("size is positive and bounded by i32"),
            origin: (area.x, area.y),
        }
    }

    /// Width of the pixmap in pixels.
    pub fn width(&self) -> u32 {
        self.pixmap.width()
    }

    /// Height of the pixmap in pixels.
    pub fn height(&self) -> u32 {
        self.pixmap.height()
    }

    /// The pixels drawn so far.
    pub fn pixmap(&self) -> &Pixmap {
        &self.pixmap
    }

    /// Ends drawing and hands out the pixels.
    pub fn finish(self) -> Pixmap {
        self.pixmap
    }

    /// `r` relative to the pixmap, shrunk by `inset` on every side.
    fn local(&self, r: Rect, inset: f32) -> (f32, f32, f32, f32) {
        let (ox, oy) = self.origin;
        (
            (r.x - ox) as f32 + inset,
            (r.y - oy) as f32 + inset,
            (r.right() - ox) as f32 - inset,
            (r.bottom() - oy) as f32 - inset,
        )
    }

    fn point(&self, (x, y): (f32, f32)) -> (f32, f32) {
        (x - self.origin.0 as f32, y - self.origin.1 as f32)
    }

    /// Fills `r` with a rounded rectangle of `color` at opacity `alpha`
    /// (0.0 – 1.0); `radius` 0 gives sharp corners.
    pub fn fill(&mut self, r: Rect, color: Color, alpha: f32, radius: f32) {
        let (left, top, right, bottom) = self.local(r, 0.0);
        if let Some(path) = rounded_rect(left, top, right, bottom, radius) {
            self.pixmap.fill_path(
                &path,
                &paint(color, alpha),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    /// Outlines `r` with a line of `width` that lies completely inside the
    /// rectangle, as on Windows (the path runs `width / 2` inside the edge).
    pub fn stroke(&mut self, r: Rect, color: Color, alpha: f32, width: f32, radius: f32) {
        let (left, top, right, bottom) = self.local(r, width / 2.0);
        if let Some(path) = rounded_rect(left, top, right, bottom, radius) {
            self.stroke_path(&path, color, alpha, width, LineCap::Butt);
        }
    }

    /// Straight line between two points in screen coordinates, with flat
    /// ends (Direct2D's default).
    pub fn line(&mut self, from: (f32, f32), to: (f32, f32), color: Color, alpha: f32, width: f32) {
        let (from, to) = (self.point(from), self.point(to));
        let mut builder = PathBuilder::new();
        builder.move_to(from.0, from.1);
        builder.line_to(to.0, to.1);
        if let Some(path) = builder.finish() {
            self.stroke_path(&path, color, alpha, width, LineCap::Butt);
        }
    }

    /// Arc of a circle around `center` (screen coordinates) with round
    /// ends, running clockwise from `from` through `sweep` degrees; 0
    /// degrees points up. For gauges such as the battery in the task bar.
    #[allow(clippy::too_many_arguments)]
    pub fn arc(
        &mut self,
        center: (f32, f32),
        radius: f32,
        from: f32,
        sweep: f32,
        color: Color,
        alpha: f32,
        width: f32,
    ) {
        if let Some(path) = arc_path(self.point(center), radius, from, sweep) {
            self.stroke_path(&path, color, alpha, width, LineCap::Round);
        }
    }

    fn stroke_path(&mut self, path: &Path, color: Color, alpha: f32, width: f32, cap: LineCap) {
        let stroke = Stroke {
            width,
            line_cap: cap,
            ..Stroke::default()
        };
        self.pixmap.stroke_path(
            path,
            &paint(color, alpha),
            &stroke,
            Transform::identity(),
            None,
        );
    }

    /// Draws `image` scaled into `r` (bilinear filtering, as on Windows) at
    /// opacity `alpha`. Turn an [`Icon`] into such an image once with
    /// [`icon_pixmap`] to draw it repeatedly, or use [`Canvas::icon`].
    pub fn image(&mut self, image: &Pixmap, r: Rect, alpha: f32) {
        if r.width <= 0 || r.height <= 0 {
            return;
        }
        let (left, top, right, bottom) = self.local(r, 0.0);
        let transform = Transform::from_row(
            (right - left) / image.width() as f32,
            0.0,
            0.0,
            (bottom - top) / image.height() as f32,
            left,
            top,
        );
        let paint = PixmapPaint {
            opacity: alpha.clamp(0.0, 1.0),
            quality: FilterQuality::Bilinear,
            ..PixmapPaint::default()
        };
        self.pixmap
            .draw_pixmap(0, 0, image.as_ref(), &paint, transform, None);
    }

    /// Draws `icon` scaled into `r` at opacity `alpha`; nothing if the icon
    /// is malformed (see [`icon_pixmap`]).
    pub fn icon(&mut self, icon: &Icon, r: Rect, alpha: f32) {
        if let Some(image) = icon_pixmap(icon) {
            self.image(&image, r, alpha);
        }
    }

    /// Text on one line in `r`, clipped to the rectangle; see
    /// [`TextFormat`] for alignment and trimming.
    pub fn text(&mut self, text: &str, r: Rect, format: &TextFormat, color: Color, alpha: f32) {
        let (left, top, right, bottom) = self.local(r, 0.0);
        text::draw(
            &mut self.pixmap,
            text,
            (left, top, right, bottom),
            format,
            color,
            alpha,
        );
    }
}

/// Solid paint of `color` at opacity `alpha`, anti-aliased.
fn paint(color: Color, alpha: f32) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r, color.g, color.b, opacity(alpha));
    paint.anti_alias = true;
    paint
}

/// `alpha` (0.0 – 1.0) as a byte.
fn opacity(alpha: f32) -> u8 {
    (alpha.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Path of a rectangle with corners rounded by `radius` (limited to half the
/// shorter side, as Direct2D does); `None` for an empty rectangle.
fn rounded_rect(left: f32, top: f32, right: f32, bottom: f32, radius: f32) -> Option<Path> {
    if right <= left || bottom <= top {
        return None;
    }
    let r = radius.min((right - left) / 2.0).min((bottom - top) / 2.0);
    if r <= 0.0 {
        return Some(PathBuilder::from_rect(tiny_skia::Rect::from_ltrb(
            left, top, right, bottom,
        )?));
    }
    // Control points sit this far from the corner along each edge.
    let c = r * (1.0 - KAPPA);
    let mut b = PathBuilder::new();
    b.move_to(left + r, top);
    b.line_to(right - r, top);
    b.cubic_to(right - c, top, right, top + c, right, top + r);
    b.line_to(right, bottom - r);
    b.cubic_to(right, bottom - c, right - c, bottom, right - r, bottom);
    b.line_to(left + r, bottom);
    b.cubic_to(left + c, bottom, left, bottom - c, left, bottom - r);
    b.line_to(left, top + r);
    b.cubic_to(left, top + c, left + c, top, left + r, top);
    b.close();
    b.finish()
}

/// Path of a circular arc, made of cubic Bézier segments of at most 90
/// degrees each (tiny-skia has no arc primitive). Angles in degrees,
/// clockwise, 0 pointing up; a negative `sweep` runs counter-clockwise.
fn arc_path(center: (f32, f32), radius: f32, from: f32, sweep: f32) -> Option<Path> {
    if radius <= 0.0 || sweep == 0.0 {
        return None;
    }
    let sweep = sweep.clamp(-360.0, 360.0);
    // On screen (y down), clockwise from "up": point = c + r (sin t, -cos t),
    // whose derivative is r (cos t, sin t).
    let point = |t: f32| (center.0 + radius * t.sin(), center.1 - radius * t.cos());
    let tangent = |t: f32| (radius * t.cos(), radius * t.sin());
    let segments = (sweep.abs() / 90.0).ceil().max(1.0) as usize;
    let step = sweep.to_radians() / segments as f32;
    // Length of the control arms for a segment of `step` radians, relative
    // to the tangent; negative steps flip them along with the direction.
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    let mut b = PathBuilder::new();
    let start = from.to_radians();
    let p = point(start);
    b.move_to(p.0, p.1);
    for i in 0..segments {
        let t0 = start + step * i as f32;
        let t1 = t0 + step;
        let (p0, p1) = (point(t0), point(t1));
        let (d0, d1) = (tangent(t0), tangent(t1));
        b.cubic_to(
            p0.0 + k * d0.0,
            p0.1 + k * d0.1,
            p1.0 - k * d1.0,
            p1.1 - k * d1.1,
            p1.0,
            p1.1,
        );
    }
    b.finish()
}

/// `icon` as a tiny-skia pixmap, for [`Canvas::image`]; `None` if it is
/// empty or its pixel data does not match its size.
///
/// Both formats are premultiplied; the icon's bytes are B, G, R, A
/// (Windows' and Wayland's order) and tiny-skia's are R, G, B, A, so only
/// red and blue swap places.
pub fn icon_pixmap(icon: &Icon) -> Option<Pixmap> {
    let len = (icon.width as usize)
        .checked_mul(icon.height as usize)?
        .checked_mul(4)?;
    if len == 0 || icon.pixels.len() != len {
        return None;
    }
    let mut data = icon.pixels.clone();
    swap_red_blue(&mut data);
    let size = tiny_skia::IntSize::from_wh(icon.width, icon.height)?;
    let mut pixmap = Pixmap::from_vec(data, size)?;
    // tiny-skia relies on valid premultiplied pixels (no channel above
    // alpha); icons from other programs are not guaranteed to be.
    for pixel in pixmap.data_mut().as_chunks_mut::<4>().0 {
        let a = pixel[3];
        for channel in &mut pixel[..3] {
            *channel = (*channel).min(a);
        }
    }
    Some(pixmap)
}

/// Bytes per pixel of [`copy_argb8888`]'s output.
pub const ARGB8888_BYTES_PER_PIXEL: usize = 4;

/// Copies `pixmap` into a `wl_shm` buffer of format `ARGB8888`.
///
/// `WL_SHM_FORMAT_ARGB8888` is a 32-bit value `0xAARRGGBB` per pixel in
/// little-endian byte order, so in memory each pixel is the bytes B, G, R, A
/// — the same layout as Windows' premultiplied BGRA. Wayland expects the
/// color premultiplied by alpha, which tiny-skia's pixels already are, so
/// the copy only swaps red and blue. Rows are packed top-down: give the
/// buffer a stride of `width * 4` bytes ([`ARGB8888_BYTES_PER_PIXEL`]).
///
/// # Panics
///
/// If `buffer` is not exactly `width * height * 4` bytes long.
pub fn copy_argb8888(pixmap: &Pixmap, buffer: &mut [u8]) {
    assert_eq!(
        buffer.len(),
        pixmap.data().len(),
        "wl_shm buffer must hold width * height * 4 bytes"
    );
    buffer.copy_from_slice(pixmap.data());
    swap_red_blue(buffer);
}

/// `pixmap` as the bytes of a `wl_shm` `ARGB8888` buffer, see
/// [`copy_argb8888`].
pub fn argb8888(pixmap: &Pixmap) -> Vec<u8> {
    let mut buffer = vec![0; pixmap.data().len()];
    copy_argb8888(pixmap, &mut buffer);
    buffer
}

/// Turns RGBA into BGRA and back.
fn swap_red_blue(data: &mut [u8]) {
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

/// Opacity of the pixel at `(x, y)` relative to the pixmap; 0 outside it.
/// Mostly for tests and hit tests of non-rectangular shapes.
pub fn alpha_at(pixmap: &Pixmap, x: u32, y: u32) -> u8 {
    pixmap.pixel(x, y).map_or(0, |p| p.alpha())
}

/// Color of the pixel at `(x, y)` relative to the pixmap, with alpha
/// divided out (`None` outside the pixmap or where it is fully transparent).
pub fn color_at(pixmap: &Pixmap, x: u32, y: u32) -> Option<(Color, u8)> {
    let p = pixmap.pixel(x, y)?;
    if p.alpha() == 0 {
        return None;
    }
    let c = p.demultiply();
    Some((Color::rgb(c.red(), c.green(), c.blue()), c.alpha()))
}

/// Whether `actual` is within `tolerance` of `expected` in every channel:
/// premultiplying and dividing out alpha again rounds.
#[cfg(test)]
pub(crate) fn near(actual: Color, expected: Color, tolerance: u8) -> bool {
    let d = |a: u8, b: u8| a.abs_diff(b) <= tolerance;
    d(actual.r, expected.r) && d(actual.g, expected.g) && d(actual.b, expected.b)
}

/// `top` at opacity `alpha` over opaque `bottom`.
#[cfg(test)]
pub(crate) fn mix(top: Color, alpha: f32, bottom: Color) -> Color {
    let m = |t: u8, b: u8| (f32::from(t) * alpha + f32::from(b) * (1.0 - alpha)).round() as u8;
    Color::rgb(m(top.r, bottom.r), m(top.g, bottom.g), m(top.b, bottom.b))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Color = Color::rgb(255, 0, 0);

    #[test]
    fn canvas_uses_screen_coordinates() {
        let mut canvas = Canvas::new(Rect::new(100, 200, 50, 40));
        assert_eq!((canvas.width(), canvas.height()), (50, 40));
        canvas.fill(Rect::new(110, 210, 10, 10), RED, 1.0, 0.0);
        let pixmap = canvas.finish();
        assert_eq!(color_at(&pixmap, 15, 15), Some((RED, 255)));
        assert_eq!(alpha_at(&pixmap, 5, 5), 0);
        assert_eq!(alpha_at(&pixmap, 25, 25), 0);
    }

    #[test]
    fn empty_area_still_gives_a_pixmap() {
        let canvas = Canvas::new(Rect::new(0, 0, 0, -5));
        assert_eq!((canvas.width(), canvas.height()), (1, 1));
    }

    #[test]
    fn rounded_corners_leave_the_corner_pixel_transparent() {
        let mut canvas = Canvas::new(Rect::new(0, 0, 40, 40));
        canvas.fill(Rect::new(0, 0, 40, 40), RED, 1.0, 10.0);
        let pixmap = canvas.finish();
        assert_eq!(alpha_at(&pixmap, 0, 0), 0);
        assert_eq!(alpha_at(&pixmap, 20, 0), 255);
        assert_eq!(alpha_at(&pixmap, 20, 20), 255);
    }

    #[test]
    fn stroke_stays_inside_the_rectangle() {
        let mut canvas = Canvas::new(Rect::new(0, 0, 40, 40));
        canvas.stroke(Rect::new(10, 10, 20, 20), RED, 1.0, 2.0, 0.0);
        let pixmap = canvas.finish();
        assert_eq!(alpha_at(&pixmap, 9, 20), 0);
        assert_eq!(alpha_at(&pixmap, 10, 20), 255);
        assert_eq!(alpha_at(&pixmap, 11, 20), 255);
        assert_eq!(alpha_at(&pixmap, 12, 20), 0);
        assert_eq!(alpha_at(&pixmap, 29, 20), 255);
        assert_eq!(alpha_at(&pixmap, 30, 20), 0);
    }

    #[test]
    fn opacity_is_premultiplied() {
        let mut canvas = Canvas::new(Rect::new(0, 0, 4, 4));
        canvas.fill(Rect::new(0, 0, 4, 4), RED, 0.5, 0.0);
        let p = canvas.finish().pixel(1, 1).unwrap();
        assert_eq!((p.red(), p.green(), p.blue(), p.alpha()), (128, 0, 0, 128));
    }

    #[test]
    fn arc_draws_only_the_swept_part() {
        let mut canvas = Canvas::new(Rect::new(0, 0, 100, 100));
        // A quarter from 12 to 3 o'clock.
        canvas.arc((50.0, 50.0), 40.0, 0.0, 90.0, RED, 1.0, 4.0);
        let pixmap = canvas.finish();
        // 45 degrees: up and to the right.
        let d = 40.0 * std::f32::consts::FRAC_1_SQRT_2;
        assert_eq!(alpha_at(&pixmap, (50.0 + d) as u32, (50.0 - d) as u32), 255);
        // 6 and 9 o'clock stay empty.
        assert_eq!(alpha_at(&pixmap, 50, 90), 0);
        assert_eq!(alpha_at(&pixmap, 10, 50), 0);
    }

    #[test]
    fn argb8888_is_bgra_premultiplied() {
        let mut canvas = Canvas::new(Rect::new(0, 0, 1, 1));
        // Red-orange at half opacity: premultiplied RGBA (128, 64, 0, 128).
        canvas.fill(Rect::new(0, 0, 1, 1), Color::rgb(255, 128, 0), 0.5, 0.0);
        let pixmap = canvas.finish();
        assert_eq!(pixmap.data(), &[128, 64, 0, 128]);
        assert_eq!(argb8888(&pixmap), vec![0, 64, 128, 128]);
        // As a little-endian u32 that is 0xAARRGGBB.
        let value = u32::from_le_bytes(argb8888(&pixmap).try_into().unwrap());
        assert_eq!(value, 0x8080_4000);
    }

    #[test]
    fn icons_turn_from_bgra_into_rgba() {
        let icon = Icon {
            width: 2,
            height: 1,
            // Opaque blue, then half-transparent green (premultiplied).
            pixels: vec![255, 0, 0, 255, 0, 128, 0, 128],
        };
        let pixmap = icon_pixmap(&icon).unwrap();
        assert_eq!(pixmap.data(), &[0, 0, 255, 255, 0, 128, 0, 128]);
        let broken = Icon {
            width: 2,
            height: 2,
            pixels: vec![0; 4],
        };
        assert!(icon_pixmap(&broken).is_none());
    }

    #[test]
    fn icon_is_scaled_into_its_rectangle() {
        let icon = Icon {
            width: 1,
            height: 1,
            pixels: vec![255, 0, 0, 255],
        };
        let mut canvas = Canvas::new(Rect::new(0, 0, 20, 20));
        canvas.icon(&icon, Rect::new(4, 4, 8, 8), 1.0);
        let pixmap = canvas.finish();
        assert_eq!(color_at(&pixmap, 8, 8), Some((Color::rgb(0, 0, 255), 255)));
        assert_eq!(alpha_at(&pixmap, 15, 15), 0);
    }

    /// Writes a PNG of every scene, to look at after changing the drawing:
    /// `TESSERA_SNAPSHOTS=<dir> cargo test -p tessera-linux snapshots -- --ignored`
    /// (default directory: `tessera-render-snapshots` in the temp dir). Each
    /// scene is also composited over a mid-gray "desktop", as the
    /// translucent parts are hard to judge on an image viewer's background.
    #[test]
    #[ignore = "writes PNG files for visual inspection"]
    fn snapshots() {
        use crate::launcher::Row;
        let dir = std::env::var_os("TESSERA_SNAPSHOTS")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("tessera-render-snapshots"));
        std::fs::create_dir_all(&dir).unwrap();
        let save = |name: &str, pixmap: &Pixmap| {
            pixmap.save_png(dir.join(format!("{name}.png"))).unwrap();
            let mut desktop = Pixmap::new(pixmap.width(), pixmap.height()).unwrap();
            desktop.fill(tiny_skia::Color::from_rgba8(0x5a, 0x6a, 0x78, 0xff));
            desktop.draw_pixmap(
                0,
                0,
                pixmap.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
            desktop
                .save_png(dir.join(format!("{name}-on-desktop.png")))
                .unwrap();
        };

        let mut scene = overlay::tests::scene();
        save("overlay", &overlay::draw_overlay(&scene));
        scene.preview = Some(Rect::new(2000, 100, 400, 300));
        scene.dpi = 144;
        save("overlay-preview-144dpi", &overlay::draw_overlay(&scene));

        let hint = hints::tests::hint();
        let style = hints::tests::STYLE;
        save("hint", &hints::draw_hint(&hint, "", style).unwrap().pixmap);
        save(
            "hint-typed",
            &hints::draw_hint(&hint, "a", style).unwrap().pixmap,
        );

        let mut tabs = tabbar::tests::sample();
        let icon = tabbar::tests::icon();
        save("tabs", &tabbar::draw_tabs(&tabs, |_| Some(icon.clone())));
        tabs.dpi = 192;
        tabs.rect = Rect::new(0, 0, 1800, 56);
        tabs.titles.push("Emoji 🎉 and Ελληνικά".into());
        tabs.windows.push(crate::window::Window(4));
        save(
            "tabs-192dpi",
            &tabbar::draw_tabs(&tabs, |_| Some(icon.clone())),
        );

        let rows = launcher::tests::rows(&icon);
        let view = |rows, query, progress| launcher::tests::view(rows, query, progress);
        save(
            "launcher",
            &launcher::draw_launcher(&view(&rows, "fi", 1.0)).pixmap,
        );
        save(
            "launcher-placeholder",
            &launcher::draw_launcher(&view(&rows, "", 1.0)).pixmap,
        );
        save(
            "launcher-sliding",
            &launcher::draw_launcher(&view(&rows, "", 0.5)).pixmap,
        );
        let none: [Row; 0] = [];
        save(
            "launcher-empty",
            &launcher::draw_launcher(&view(&none, "xyz", 1.0)).pixmap,
        );

        let mut canvas = Canvas::new(Rect::new(0, 0, 120, 120));
        canvas.fill(
            Rect::new(0, 0, 120, 120),
            Color::rgb(0x1e, 0x1e, 0x24),
            0.94,
            12.0,
        );
        canvas.arc((60.0, 60.0), 40.0, 0.0, 360.0, WHITE, 0.15, 8.0);
        canvas.arc(
            (60.0, 60.0),
            40.0,
            0.0,
            250.0,
            Color::rgb(0x3d, 0x8b, 0xfd),
            1.0,
            8.0,
        );
        let format = TextFormat::new(22.0, Weight::SemiBold, true);
        canvas.text("69%", Rect::new(0, 0, 120, 120), &format, WHITE, 1.0);
        save("gauge", &canvas.finish());
    }
}
