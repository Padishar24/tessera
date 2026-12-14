//! The tray icon with Tessera's menu: on Windows from `tray-icon`, on Linux
//! a StatusNotifierItem over D-Bus (`ksni`), shown by waybar's tray or any
//! other StatusNotifierHost. The daemon learns the chosen entries by their
//! ids below.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::{Tray, create, set_handler};
#[cfg(windows)]
pub use windows::{Tray, create, set_handler};

pub const OPEN_CONFIG: &str = "open-config";
pub const RELOAD_CONFIG: &str = "reload-config";
pub const OPEN_EDITOR: &str = "open-editor";
pub const OPEN_SHORTCUTS: &str = "open-shortcuts";
pub const OPEN_SETTINGS: &str = "open-settings";
pub const OPEN_LOGS: &str = "open-logs";
pub const AUTOSTART: &str = "autostart";
pub const SAVE_SCENE: &str = "save-scene";
/// Prefix of the menu items that apply a scene, followed by its name.
pub const SCENE_PREFIX: &str = "scene:";
pub const QUIT: &str = "quit";

/// Tessera's icon, drawn at runtime in RGBA (straight alpha, row by row):
/// one tall tile on the left, two on the right. Laid out on a grid of 32
/// pixels and scaled to `size`, so every size gets sharp edges (the tray
/// hosts on Linux pick the size closest to theirs).
pub(crate) fn icon_rgba(size: u32) -> Vec<u8> {
    const GRID: u32 = 32;
    const ACCENT: [u8; 4] = [0x62, 0xa0, 0xea, 0xff];
    const LIGHT: [u8; 4] = [0xc8, 0xdc, 0xf5, 0xff];
    /// A tile: its columns and rows on the grid (end exclusive), its color.
    struct Tile {
        x: (u32, u32),
        y: (u32, u32),
        color: [u8; 4],
    }
    const TILES: [Tile; 3] = [
        Tile {
            x: (2, 15),
            y: (2, 30),
            color: ACCENT,
        },
        Tile {
            x: (17, 30),
            y: (2, 15),
            color: LIGHT,
        },
        Tile {
            x: (17, 30),
            y: (17, 30),
            color: LIGHT,
        },
    ];
    let scale = |c: u32| (c * size + GRID / 2) / GRID;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let pixel = TILES
                .iter()
                .find(|t| {
                    (scale(t.x.0)..scale(t.x.1)).contains(&x)
                        && (scale(t.y.0)..scale(t.y.1)).contains(&y)
                })
                .map_or([0; 4], |t| t.color);
            rgba.extend_from_slice(&pixel);
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(rgba: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * size + x) * 4) as usize;
        rgba[at..at + 4].try_into().unwrap()
    }

    /// At 32 pixels the tiles sit exactly where the grid says.
    #[test]
    fn icon_at_its_grid_size() {
        let rgba = icon_rgba(32);
        assert_eq!(rgba.len(), 32 * 32 * 4);
        assert_eq!(pixel(&rgba, 32, 0, 0), [0; 4]);
        assert_eq!(pixel(&rgba, 32, 2, 2), [0x62, 0xa0, 0xea, 0xff]);
        assert_eq!(pixel(&rgba, 32, 14, 29), [0x62, 0xa0, 0xea, 0xff]);
        assert_eq!(pixel(&rgba, 32, 15, 29), [0; 4]);
        assert_eq!(pixel(&rgba, 32, 17, 2), [0xc8, 0xdc, 0xf5, 0xff]);
        assert_eq!(pixel(&rgba, 32, 20, 15), [0; 4]);
        assert_eq!(pixel(&rgba, 32, 29, 29), [0xc8, 0xdc, 0xf5, 0xff]);
        assert_eq!(pixel(&rgba, 32, 30, 30), [0; 4]);
    }

    /// Scaled down, the gaps between the tiles stay open.
    #[test]
    fn small_icons_keep_their_gaps() {
        for size in [16, 22, 24] {
            let rgba = icon_rgba(size);
            assert_eq!(rgba.len(), (size * size * 4) as usize);
            let middle = size / 2;
            let empty = |x: u32, y: u32| pixel(&rgba, size, x, y)[3] == 0;
            // A column between the left and the right tiles is empty...
            assert!((1..size - 1).any(|x| (0..size).all(|y| empty(x, y))));
            // ...and a row between the two right tiles.
            assert!((1..size - 1).any(|y| empty(size - 3, y) && !empty(size - 3, y - 1)));
            assert_ne!(pixel(&rgba, size, 2, middle)[3], 0);
        }
    }
}
