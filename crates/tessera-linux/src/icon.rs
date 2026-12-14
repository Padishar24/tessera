//! Icons of windows and apps: the `Icon=` of an app's desktop entry, found
//! in the freedesktop icon themes (see [`theme`]) and decoded from PNG or
//! rendered from SVG, as premultiplied BGRA pixels like on Windows.
//!
//! Wayland does not hand out a window's icon; a window shows the icon of
//! its app, found by its app_id (see
//! [`apps::window_app_id`](crate::apps::window_app_id)).

mod theme;

use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use resvg::{tiny_skia, usvg};

use crate::apps;
use crate::window::Window;

pub(crate) use theme::Themes;

/// Icons are never made larger than this (a broken `size` or DPI must not
/// cost gigabytes).
const MAX_SIZE: u32 = 1024;
/// Icons loaded for the main thread are remembered up to this many; then
/// the memory starts over.
const CACHE_LIMIT: usize = 256;

/// Icon pixels: premultiplied BGRA, top-down, 4 bytes per pixel.
#[derive(Debug, Clone)]
pub struct Icon {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Icon of `window` for drawing at `size` px on a monitor with `dpi`: that
/// of its app, at `size` scaled to the DPI. `None` if the window's app is
/// not known or has no icon.
pub fn load(window: Window, size: u32, dpi: u32) -> Option<Icon> {
    let id = apps::window_app_id(window)?;
    let name = apps::icon_name(&id)?;
    load_named(&name, scaled(size, dpi))
}

/// `size` at 96 DPI scaled to `dpi`.
fn scaled(size: u32, dpi: u32) -> u32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    (u64::from(size) * u64::from(dpi))
        .div_ceil(96)
        .clamp(1, u64::from(MAX_SIZE)) as u32
}

/// The themes as the apps were last read with, for the main thread.
static THEMES: Mutex<Option<Arc<Themes>>> = Mutex::new(None);
/// Icons loaded for the main thread, by name and size.
static LOADED: LazyLock<Mutex<Loaded>> = LazyLock::new(Default::default);

/// Icons by name and size; `None` for those that could not be loaded.
type Loaded = HashMap<(String, u32), Option<Icon>>;

/// Reads the icon themes afresh (icons of apps installed since are found)
/// and keeps them for [`load_named`].
pub(crate) fn refresh_themes() -> Arc<Themes> {
    let themes = Arc::new(Themes::current());
    *THEMES.lock().unwrap_or_else(PoisonError::into_inner) = Some(themes.clone());
    LOADED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    themes
}

/// The icon `name` (an `Icon=` value: a theme icon or the path of an image)
/// at `size` pixels, remembered for the next call. Reads the themes if the
/// apps have not been read yet.
pub(crate) fn load_named(name: &str, size: u32) -> Option<Icon> {
    let key = (name.to_owned(), size);
    if let Some(icon) = LOADED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
    {
        return icon.clone();
    }
    let themes = THEMES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let themes = themes.unwrap_or_else(refresh_themes);
    let icon = load_with(&themes, name, size);
    let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
    if loaded.len() >= CACHE_LIMIT {
        loaded.clear();
    }
    loaded.insert(key, icon.clone());
    icon
}

/// The icon `name` at `size` pixels from `themes`, not remembered.
pub(crate) fn load_with(themes: &Themes, name: &str, size: u32) -> Option<Icon> {
    let size = size.clamp(1, MAX_SIZE);
    let file = themes.find(name, size)?;
    let icon = decode(&file, size);
    if icon.is_none() {
        tracing::debug!("Icon {} could not be read", file.display());
    }
    icon
}

/// The image in `file` (PNG or SVG) at most `size` pixels wide and high,
/// for icons that come as files instead of theme names: those in the icon
/// folder of a tray item (`IconThemePath`, see `systray`).
pub(crate) fn load_file(file: &Path, size: u32) -> Option<Icon> {
    decode(file, size.clamp(1, MAX_SIZE))
}

/// `icon` made to fit `size` × `size` pixels (see [`downscale`]), for the
/// pictures tray items send themselves.
pub(crate) fn fit(icon: Icon, size: u32) -> Icon {
    downscale(icon, size.clamp(1, MAX_SIZE))
}

/// The image in `file` at most `size` pixels wide and high: an SVG is
/// rendered at that size, a larger PNG scaled down to it (a smaller one is
/// left as it is: the drawing scales it up).
fn decode(file: &Path, size: u32) -> Option<Icon> {
    let data = std::fs::read(file).ok()?;
    let extension = file.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "png" => decode_png(&data).map(|icon| downscale(icon, size)),
        "svg" | "svgz" => render_svg(&data, size),
        _ => None,
    }
}

/// A PNG of any color type and depth as premultiplied BGRA.
fn decode_png(data: &[u8]) -> Option<Icon> {
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buffer).ok()?;
    let bytes = buffer.get(..info.buffer_size())?;
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => bytes.to_vec(),
        png::ColorType::Rgb => bytes
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => bytes
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|&[g, a]| [g, g, g, a])
            .collect(),
        png::ColorType::Grayscale => bytes.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        // Expanded to RGB(A) by the transformation.
        png::ColorType::Indexed => return None,
    };
    let pixels = premultiplied_bgra(&rgba);
    (pixels.len() == info.width as usize * info.height as usize * 4).then_some(Icon {
        width: info.width,
        height: info.height,
        pixels,
    })
}

/// Straight RGBA as premultiplied BGRA.
fn premultiplied_bgra(rgba: &[u8]) -> Vec<u8> {
    let multiply = |c: u8, a: u8| ((u16::from(c) * u16::from(a) + 127) / 255) as u8;
    rgba.as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[r, g, b, a]| [multiply(b, a), multiply(g, a), multiply(r, a), a])
        .collect()
}

/// An SVG rendered to fit `size` × `size` pixels, keeping its proportions.
fn render_svg(data: &[u8], size: u32) -> Option<Icon> {
    let tree =
        usvg::Tree::from_data(data, &usvg::Options::default(), &usvg::Resolvers::default()).ok()?;
    let (width, height) = (tree.size().width(), tree.size().height());
    let scale = size as f32 / width.max(height);
    let pixel_size = |length: f32| ((length * scale).round() as u32).clamp(1, size);
    let mut pixmap = tiny_skia::Pixmap::new(pixel_size(width), pixel_size(height))?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    // tiny-skia's pixels are premultiplied RGBA already.
    let mut pixels = pixmap.data().to_vec();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(Icon {
        width: pixmap.width(),
        height: pixmap.height(),
        pixels,
    })
}

/// `icon` made to fit `size` × `size` pixels, keeping its proportions, by
/// averaging the pixels each new one covers (right for premultiplied
/// colors). Smaller icons stay as they are.
fn downscale(icon: Icon, size: u32) -> Icon {
    let (width, height) = (u64::from(icon.width), u64::from(icon.height));
    let size = u64::from(size.max(1));
    if width <= size && height <= size {
        return icon;
    }
    let longest = width.max(height);
    let new_width = (width * size / longest).max(1);
    let new_height = (height * size / longest).max(1);
    let mut pixels = Vec::with_capacity((new_width * new_height * 4) as usize);
    for y in 0..new_height {
        let y0 = y * height / new_height;
        let y1 = ((y + 1) * height / new_height).max(y0 + 1);
        for x in 0..new_width {
            let x0 = x * width / new_width;
            let x1 = ((x + 1) * width / new_width).max(x0 + 1);
            let mut sum = [0u64; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let at = ((sy * width + sx) * 4) as usize;
                    for (s, &c) in sum.iter_mut().zip(&icon.pixels[at..at + 4]) {
                        *s += u64::from(c);
                    }
                }
            }
            let count = (y1 - y0) * (x1 - x0);
            pixels.extend(sum.map(|s| ((s + count / 2) / count) as u8));
        }
    }
    Icon {
        width: new_width as u32,
        height: new_height as u32,
        pixels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PNG of `width` × `height` pixels of `color_type`, every pixel
    /// `pixel`.
    fn png_file(width: u32, height: u32, color_type: png::ColorType, pixel: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(color_type);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            let data: Vec<u8> = (0..width * height).flat_map(|_| pixel.to_vec()).collect();
            writer.write_image_data(&data).unwrap();
        }
        out
    }

    #[test]
    fn png_becomes_premultiplied_bgra() {
        let data = png_file(2, 1, png::ColorType::Rgba, &[200, 100, 50, 128]);
        let icon = decode_png(&data).unwrap();
        assert_eq!((icon.width, icon.height), (2, 1));
        assert_eq!(&icon.pixels[..4], &[25, 50, 100, 128]);

        let data = png_file(1, 1, png::ColorType::Rgb, &[10, 20, 30]);
        assert_eq!(decode_png(&data).unwrap().pixels, [30, 20, 10, 255]);
        let data = png_file(1, 1, png::ColorType::GrayscaleAlpha, &[255, 0]);
        assert_eq!(decode_png(&data).unwrap().pixels, [0, 0, 0, 0]);
        assert!(decode_png(b"not a png").is_none());
    }

    #[test]
    fn svg_is_rendered_at_the_size_asked_for() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8">
            <rect width="16" height="8" fill="#ff0000"/></svg>"##;
        let icon = render_svg(svg, 48).unwrap();
        assert_eq!((icon.width, icon.height), (48, 24));
        assert_eq!(icon.pixels.len(), 48 * 24 * 4);
        // Red, opaque, as BGRA.
        assert_eq!(&icon.pixels[..4], &[0, 0, 255, 255]);
        assert!(render_svg(b"<nonsense", 48).is_none());
    }

    #[test]
    fn downscale_averages_and_keeps_proportions() {
        // 4 × 2: left half white, right half transparent.
        let mut pixels = Vec::new();
        for _ in 0..2 {
            for x in 0..4 {
                pixels.extend(if x < 2 { [255; 4] } else { [0; 4] });
            }
        }
        let icon = Icon {
            width: 4,
            height: 2,
            pixels,
        };
        let small = downscale(icon.clone(), 2);
        assert_eq!((small.width, small.height), (2, 1));
        assert_eq!(small.pixels, [255, 255, 255, 255, 0, 0, 0, 0]);
        let half = downscale(icon.clone(), 1);
        assert_eq!((half.width, half.height), (1, 1));
        assert_eq!(half.pixels, [128; 4]);
        // Small enough already.
        assert_eq!(downscale(icon, 8).width, 4);
    }

    #[test]
    fn size_is_scaled_to_the_dpi() {
        assert_eq!(scaled(48, 96), 48);
        assert_eq!(scaled(48, 144), 72);
        assert_eq!(scaled(48, 0), 48);
        assert_eq!(scaled(48, u32::MAX), MAX_SIZE);
    }

    #[test]
    fn decode_picks_the_format_by_extension() {
        let dir = std::env::temp_dir().join(format!("tessera-icon-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("big.png");
        std::fs::write(
            &file,
            png_file(96, 96, png::ColorType::Rgba, &[0, 0, 0, 255]),
        )
        .unwrap();
        let icon = decode(&file, 48).unwrap();
        assert_eq!((icon.width, icon.height), (48, 48));
        let xpm = dir.join("old.xpm");
        std::fs::write(&xpm, "/* XPM */").unwrap();
        assert!(decode(&xpm, 48).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
