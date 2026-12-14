//! Text for the software renderer, with `cosmic-text`.
//!
//! # Why cosmic-text
//!
//! The texts drawn are window titles, app names and whatever the user types
//! into the launcher: any script, emoji included. `cosmic-text` shapes them
//! properly (HarfRust: ligatures, combining marks, right-to-left), falls back
//! to another installed font per character when the main one lacks a glyph,
//! finds the system fonts itself (fontdb, reading fontconfig's configuration
//! without linking libfontconfig) and rasterizes glyphs with swash, color
//! emoji included. It is the text stack of the COSMIC desktop, so it is
//! maintained for exactly the fonts Pop!_OS ships. `fontdue` + `fontdb`
//! would be smaller but has no shaping and no fallback, so titles in Arabic,
//! Hindi or with emoji would come out wrong or as boxes. Everything is pure
//! Rust, so building needs no system packages.
//!
//! # Matching DirectWrite
//!
//! The Windows displays use Segoe UI with two kinds of text format (see
//! `LayeredWindow::text_format` in `tessera-win`): centered, or left-aligned
//! on a single line trimmed with an ellipsis "…" at character granularity;
//! both centered vertically in their rectangle and clipped to it.
//! [`TextFormat`] offers the same. The font is the first installed one of
//! [`FONT_FAMILIES`], which on Pop!_OS is COSMIC's own interface font.
//!
//! # The font system
//!
//! Scanning and indexing the system fonts takes a noticeable moment (up to a
//! second in release builds, several in debug builds), so it happens once per
//! process, on first use, and the result lives in a global behind a mutex
//! together with the glyph cache. Drawing happens on the main thread, so the
//! lock is uncontended; a global (rather than one per thread) means tests and
//! any helper thread share the one scan.

use std::sync::{LazyLock, Mutex, PoisonError};

use cosmic_text::{
    Attrs, Buffer, Ellipsize, EllipsizeHeightLimit, Family, FontSystem, Metrics, Shaping,
    SwashCache, SwashContent, SwashImage, Wrap,
};
use tessera_core::config::Color;
use tiny_skia::Pixmap;

/// Font families tried in this order for all text; the first installed one
/// is used, the others still serve as fallback for missing characters.
/// Open Sans is COSMIC's interface font (Pop!_OS), Noto Sans the most widely
/// installed alternative and the closest to Windows' Segoe UI.
pub const FONT_FAMILIES: [&str; 6] = [
    "Open Sans",
    "Noto Sans",
    "Fira Sans",
    "Cantarell",
    "DejaVu Sans",
    "Liberation Sans",
];

/// Height of a line relative to the font size. Only matters for vertical
/// centering: the line box is centered in the text's rectangle.
const LINE_HEIGHT: f32 = 1.3;

/// Thickness of the font.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    Normal,
    SemiBold,
    Bold,
}

impl Weight {
    fn font_weight(self) -> cosmic_text::Weight {
        match self {
            Weight::Normal => cosmic_text::Weight::NORMAL,
            Weight::SemiBold => cosmic_text::Weight::SEMIBOLD,
            Weight::Bold => cosmic_text::Weight::BOLD,
        }
    }
}

/// How a text is set, like a DirectWrite text format of the Windows
/// displays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextFormat {
    /// Font size in physical pixels (Windows: DIPs, which are physical
    /// pixels there as drawing happens at 96 DPI with sizes pre-scaled).
    pub size: f32,
    pub weight: Weight,
    /// Centered horizontally in its rectangle and clipped on both sides
    /// when too long. Otherwise left-aligned and, when too long, cut off
    /// after the last character that still fits with an ellipsis "…".
    /// Vertically the text is always centered.
    pub centered: bool,
}

impl TextFormat {
    pub const fn new(size: f32, weight: Weight, centered: bool) -> Self {
        Self {
            size,
            weight,
            centered,
        }
    }
}

/// The process-wide font database and glyph cache.
struct Fonts {
    system: FontSystem,
    glyphs: SwashCache,
}

static FONTS: LazyLock<Mutex<Fonts>> = LazyLock::new(|| {
    let mut system = FontSystem::new();
    let installed = FONT_FAMILIES.into_iter().find(|name| {
        system
            .db()
            .faces()
            .any(|face| face.families.iter().any(|(family, _)| family == name))
    });
    if let Some(name) = installed {
        // `Family::SansSerif` resolves to this from now on.
        system.db_mut().set_sans_serif_family(name);
    } else {
        tracing::warn!(
            "none of the fonts {FONT_FAMILIES:?} is installed, text uses the fallback font"
        );
    }
    Mutex::new(Fonts {
        system,
        glyphs: SwashCache::new(),
    })
});

/// Runs `f` with the font system, loading it on first use.
fn with_fonts<R>(f: impl FnOnce(&mut Fonts) -> R) -> R {
    // A panic while drawing leaves the caches usable: they only ever grow.
    let mut fonts = FONTS.lock().unwrap_or_else(PoisonError::into_inner);
    f(&mut fonts)
}

/// Loads the system fonts now rather than on the first text drawn, e.g. at
/// startup so that the first overlay appears without delay.
pub fn preload() {
    with_fonts(|_| ());
}

/// Texts are drawn on one line: line breaks and tabs become spaces.
fn single_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// `text` laid out on one line in `format`. With `max_width` (only used for
/// left-aligned formats) it is cut off with an ellipsis to fit.
fn layout(fonts: &mut Fonts, text: &str, format: &TextFormat, max_width: Option<f32>) -> Buffer {
    let metrics = Metrics::new(format.size, format.size * LINE_HEIGHT);
    let mut buffer = Buffer::new(&mut fonts.system, metrics);
    buffer.set_wrap(Wrap::None);
    if max_width.is_some() {
        buffer.set_ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)));
    }
    buffer.set_size(max_width, None);
    let attrs = Attrs::new()
        .family(Family::SansSerif)
        .weight(format.weight.font_weight());
    buffer.set_text(&single_line(text), &attrs, Shaping::Advanced, None);
    buffer.shape_until_scroll(&mut fonts.system, false);
    buffer
}

/// Width of the laid out line.
fn line_width(buffer: &Buffer) -> f32 {
    buffer
        .layout_runs()
        .map(|run| run.line_w)
        .fold(0.0, f32::max)
}

/// Width of `text` on a single line in `format`, in pixels, trailing spaces
/// included (like DirectWrite's `widthIncludingTrailingWhitespace`).
pub fn text_width(text: &str, format: &TextFormat) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    with_fonts(|fonts| line_width(&layout(fonts, text, format, None)))
}

/// Width `text` takes when drawn into a rectangle `width` pixels wide:
/// trimmed with an ellipsis for left-aligned formats, the full width for
/// centered ones (they are clipped instead).
pub fn fitted_width(text: &str, format: &TextFormat, width: f32) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let max_width = (!format.centered).then_some(width.max(0.0));
    with_fonts(|fonts| line_width(&layout(fonts, text, format, max_width)))
}

/// Draws `text` into `pixmap` within `rect` (left, top, right, bottom in
/// pixmap coordinates), see [`TextFormat`]; pixels outside `rect` stay
/// untouched.
pub(super) fn draw(
    pixmap: &mut Pixmap,
    text: &str,
    (left, top, right, bottom): (f32, f32, f32, f32),
    format: &TextFormat,
    color: Color,
    alpha: f32,
) {
    let (width, height) = (right - left, bottom - top);
    if text.is_empty() || width <= 0.0 || height <= 0.0 || alpha <= 0.0 {
        return;
    }
    // Clip to whole pixels: the rectangle's and the pixmap's.
    let clip = Clip {
        left: (left.round().max(0.0) as i32).min(pixmap.width() as i32),
        top: (top.round().max(0.0) as i32).min(pixmap.height() as i32),
        right: (right.round().max(0.0) as i32).min(pixmap.width() as i32),
        bottom: (bottom.round().max(0.0) as i32).min(pixmap.height() as i32),
    };
    if clip.left >= clip.right || clip.top >= clip.bottom {
        return;
    }
    let ink = Ink {
        color,
        alpha: alpha.min(1.0),
    };
    with_fonts(|fonts| {
        let max_width = (!format.centered).then_some(width);
        let buffer = layout(fonts, text, format, max_width);
        let line_height = format.size * LINE_HEIGHT;
        let y = top + (height - line_height) / 2.0;
        for run in buffer.layout_runs() {
            let x = if format.centered {
                left + (width - run.line_w) / 2.0
            } else {
                left
            };
            for glyph in run.glyphs {
                let physical = glyph.physical((x, y + run.line_y), 1.0);
                let Some(image) = fonts
                    .glyphs
                    .get_image(&mut fonts.system, physical.cache_key)
                else {
                    continue;
                };
                let origin = (
                    physical.x + image.placement.left,
                    physical.y - image.placement.top,
                );
                blend_glyph(pixmap, &clip, image, origin, ink);
            }
        }
    });
}

/// Pixel rectangle that drawing stays within, right and bottom exclusive.
struct Clip {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

/// Color and opacity of text.
#[derive(Clone, Copy)]
struct Ink {
    color: Color,
    alpha: f32,
}

/// Composites one rasterized glyph onto `pixmap` with its top left corner at
/// `origin` ("source over", premultiplied). Done by hand rather than through
/// a tiny-skia mask, as glyphs are small and many.
fn blend_glyph(pixmap: &mut Pixmap, clip: &Clip, image: &SwashImage, origin: (i32, i32), ink: Ink) {
    let width = image.placement.width as i32;
    let height = image.placement.height as i32;
    let stride = pixmap.width() as usize * 4;
    let data = pixmap.data_mut();
    let (r, g, b) = (
        f32::from(ink.color.r),
        f32::from(ink.color.g),
        f32::from(ink.color.b),
    );
    for gy in 0..height {
        let y = origin.1 + gy;
        if y < clip.top || y >= clip.bottom {
            continue;
        }
        for gx in 0..width {
            let x = origin.0 + gx;
            if x < clip.left || x >= clip.right {
                continue;
            }
            let i = (gy * width + gx) as usize;
            // Source color, premultiplied, 0.0 – 255.0 per channel.
            let source = match image.content {
                SwashContent::Mask => {
                    let coverage = f32::from(image.data[i]) / 255.0 * ink.alpha;
                    [r * coverage, g * coverage, b * coverage, 255.0 * coverage]
                }
                // Color emoji: their own colors, straight alpha.
                SwashContent::Color => {
                    let p = &image.data[i * 4..i * 4 + 4];
                    let a = f32::from(p[3]) / 255.0 * ink.alpha;
                    [
                        f32::from(p[0]) * a,
                        f32::from(p[1]) * a,
                        f32::from(p[2]) * a,
                        255.0 * a,
                    ]
                }
                // Only produced on request, which this renderer never makes.
                SwashContent::SubpixelMask => continue,
            };
            if source[3] <= 0.0 {
                continue;
            }
            let keep = 1.0 - source[3] / 255.0;
            let at = y as usize * stride + x as usize * 4;
            let pixel = &mut data[at..at + 4];
            // Every channel stays at most alpha: rounding is monotonic and
            // the unrounded sums keep that order.
            for (channel, s) in pixel.iter_mut().zip(source) {
                *channel = (s + f32::from(*channel) * keep).round().min(255.0) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{Canvas, WHITE, alpha_at};
    use tessera_core::geometry::Rect;

    const LEFT: TextFormat = TextFormat::new(14.0, Weight::Normal, false);

    #[test]
    fn width_grows_with_the_text() {
        let short = text_width("Tessera", &LEFT);
        let long = text_width("Tessera tiling window manager", &LEFT);
        assert!(short > 20.0, "{short}");
        assert!(long > short * 2.0, "{long} vs {short}");
        assert_eq!(text_width("", &LEFT), 0.0);
        let bold = TextFormat::new(14.0, Weight::Bold, false);
        assert!(text_width("Tessera", &bold) > short);
        let bigger = TextFormat::new(28.0, Weight::Normal, false);
        assert!(text_width("Tessera", &bigger) > short * 1.8);
    }

    #[test]
    fn trailing_spaces_count() {
        assert!(text_width("ab  ", &LEFT) > text_width("ab", &LEFT));
    }

    #[test]
    fn ellipsis_keeps_the_text_within_its_width() {
        let text = "A rather long window title that cannot possibly fit";
        let full = text_width(text, &LEFT);
        let fitted = fitted_width(text, &LEFT, 120.0);
        assert!(fitted <= 120.0, "{fitted}");
        assert!(fitted > 60.0, "uses the room it has: {fitted}");
        assert!(fitted < full);
        // Short texts are not touched.
        assert_eq!(fitted_width("Tab", &LEFT, 120.0), text_width("Tab", &LEFT));
    }

    #[test]
    fn text_is_drawn_inside_its_rectangle_only() {
        let mut canvas = Canvas::new(Rect::new(0, 0, 200, 40));
        let rect = Rect::new(20, 10, 60, 20);
        canvas.text("Wide wide wide wide text", rect, &LEFT, WHITE, 1.0);
        let pixmap = canvas.finish();
        let inked = |x0: u32, x1: u32, y0: u32, y1: u32| {
            (x0..x1).any(|x| (y0..y1).any(|y| alpha_at(&pixmap, x, y) > 0))
        };
        assert!(inked(20, 80, 10, 30));
        assert!(!inked(0, 20, 0, 40));
        assert!(!inked(80, 200, 0, 40));
        assert!(!inked(0, 200, 0, 10));
        assert!(!inked(0, 200, 30, 40));
    }

    #[test]
    fn centered_text_is_centered() {
        let format = TextFormat::new(20.0, Weight::Bold, true);
        let mut canvas = Canvas::new(Rect::new(0, 0, 200, 40));
        canvas.text("III", Rect::new(0, 0, 200, 40), &format, WHITE, 1.0);
        let pixmap = canvas.finish();
        let columns: Vec<u32> = (0..200)
            .filter(|&x| (0..40).any(|y| alpha_at(&pixmap, x, y) > 0))
            .collect();
        let (first, last) = (columns[0], *columns.last().unwrap());
        let middle = (first + last) / 2;
        assert!((95..=105).contains(&middle), "{first}..{last}");
        let rows: Vec<u32> = (0..40)
            .filter(|&y| (0..200).any(|x| alpha_at(&pixmap, x, y) > 0))
            .collect();
        let middle = (rows[0] + rows.last().unwrap()) / 2;
        assert!((14..=26).contains(&middle), "{rows:?}");
    }
}
