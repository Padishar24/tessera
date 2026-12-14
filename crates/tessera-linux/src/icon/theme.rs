//! Finding an icon file by name in the freedesktop icon themes: the user's
//! theme, the themes it inherits from (`Inherits=` of its `index.theme`),
//! Pop and Adwaita, and `hicolor`, where apps install their icons; at last
//! the unthemed `pixmaps` folders.
//!
//! The spec's lookup asks the file system for every folder of every theme
//! for each icon, thousands of checks per icon. Here the folders of each
//! theme are listed once (a few hundred reads) into a map from icon name to
//! the files that have it, so finding the icons of all apps costs little.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::apps::keyfile;

/// Themes tried after the user's, before `hicolor`.
const FALLBACK_THEMES: &[&str] = &["Pop", "Adwaita"];

/// The themes to look icons up in, best first, with their files.
#[derive(Debug, Default)]
pub(crate) struct Themes {
    /// The folders with themes in them (`~/.icons`, `…/share/icons`).
    bases: Vec<PathBuf>,
    chain: Vec<Theme>,
    /// Folders of images that belong to no theme (`/usr/share/pixmaps`).
    pixmaps: Vec<PathBuf>,
}

#[derive(Debug)]
struct Theme {
    name: String,
    dirs: Vec<Dir>,
    /// Icon name → the files with that name.
    icons: HashMap<String, Vec<File>>,
}

/// An icon file of a theme: below `bases[base]/<theme>/dirs[dir].path`.
#[derive(Debug, Clone, Copy)]
struct File {
    base: usize,
    dir: usize,
    svg: bool,
}

/// A folder of a theme and the sizes of its icons, from `index.theme`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Dir {
    path: String,
    kind: Kind,
    /// The smallest and largest size in pixels its icons are meant for
    /// (`Size` times `Scale`; a range for scalable icons and thresholds).
    min: u32,
    max: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Fixed,
    Threshold,
    Scalable,
}

impl Themes {
    /// The user's themes as configured now (see [`configured_theme`]).
    pub fn current() -> Self {
        let home = dirs::home_dir();
        let data = crate::apps::data_dirs();
        let bases: Vec<PathBuf> = home
            .iter()
            .map(|h| h.join(".icons"))
            .chain(data.iter().map(|d| d.join("icons")))
            .collect();
        let mut pixmaps: Vec<PathBuf> = data.iter().map(|d| d.join("pixmaps")).collect();
        let usr = PathBuf::from("/usr/share/pixmaps");
        if !pixmaps.contains(&usr) {
            pixmaps.push(usr);
        }
        let configured = dirs::config_dir().and_then(|c| configured_theme(&c));
        let preferred: Vec<&str> = configured
            .as_deref()
            .into_iter()
            .chain(FALLBACK_THEMES.iter().copied())
            .collect();
        Self::load(bases, &preferred, pixmaps)
    }

    /// The themes named `preferred` (best first) and those they inherit
    /// from, then `hicolor`, from the theme folders `bases`.
    fn load(bases: Vec<PathBuf>, preferred: &[&str], pixmaps: Vec<PathBuf>) -> Self {
        let mut themes = Self {
            bases,
            chain: Vec::new(),
            pixmaps,
        };
        let mut visited = HashSet::new();
        for name in preferred {
            themes.visit(name, &mut visited);
        }
        // `hicolor` is always last, even if a theme names it earlier.
        if let Some(theme) = themes.read_theme("hicolor") {
            themes.chain.push(theme.0);
        }
        themes
    }

    /// Adds the theme `name` and then, depth first, those it inherits from.
    fn visit(&mut self, name: &str, visited: &mut HashSet<String>) {
        if name == "hicolor" || !visited.insert(name.to_owned()) {
            return;
        }
        let Some((theme, inherits)) = self.read_theme(name) else {
            return;
        };
        self.chain.push(theme);
        for parent in inherits {
            self.visit(&parent, visited);
        }
    }

    /// The theme `name` with the files of its folders, and the themes it
    /// inherits from. Its `index.theme` is the first one found; its folders
    /// are looked for in every base (Flatpak's exports have `hicolor`
    /// folders without an `index.theme`).
    fn read_theme(&self, name: &str) -> Option<(Theme, Vec<String>)> {
        let text = self
            .bases
            .iter()
            .find_map(|base| std::fs::read_to_string(base.join(name).join("index.theme")).ok())?;
        let (dirs, inherits) = parse_index(&text);
        let mut icons: HashMap<String, Vec<File>> = HashMap::new();
        for (base_index, base) in self.bases.iter().enumerate() {
            let root = base.join(name);
            if !root.is_dir() {
                continue;
            }
            for (dir_index, dir) in dirs.iter().enumerate() {
                let Ok(entries) = std::fs::read_dir(root.join(&dir.path)) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let file_name = entry.file_name();
                    let Some((stem, svg)) = file_name.to_str().and_then(icon_file) else {
                        continue;
                    };
                    icons.entry(stem.to_owned()).or_default().push(File {
                        base: base_index,
                        dir: dir_index,
                        svg,
                    });
                }
            }
        }
        let theme = Theme {
            name: name.to_owned(),
            dirs,
            icons,
        };
        Some((theme, inherits))
    }

    /// The file of the icon `name` (or the path of an image) that suits
    /// `size` pixels best: the first theme that has the icon decides, and
    /// of its files the one whose size fits, else the smallest larger one,
    /// else the largest.
    pub fn find(&self, name: &str, size: u32) -> Option<PathBuf> {
        if name.starts_with('/') {
            return Path::new(name).is_file().then(|| PathBuf::from(name));
        }
        // Some entries name the file (`app.png`) instead of the icon.
        let name = name
            .strip_suffix(".png")
            .or_else(|| name.strip_suffix(".svg"))
            .or_else(|| name.strip_suffix(".xpm"))
            .unwrap_or(name);
        for theme in &self.chain {
            let Some(files) = theme.icons.get(name) else {
                continue;
            };
            let best = files
                .iter()
                .min_by_key(|f| {
                    let dir = &theme.dirs[f.dir];
                    (distance(dir, size), dir.kind)
                })
                .copied();
            if let Some(file) = best {
                let ext = if file.svg { "svg" } else { "png" };
                return Some(
                    self.bases[file.base]
                        .join(&theme.name)
                        .join(&theme.dirs[file.dir].path)
                        .join(format!("{name}.{ext}")),
                );
            }
        }
        self.pixmaps.iter().find_map(|dir| {
            ["png", "svg"]
                .iter()
                .map(|ext| dir.join(format!("{name}.{ext}")))
                .find(|file| file.is_file())
        })
    }
}

/// Name and kind of an icon file that can be read: `name.png` or
/// `name.svg` (`true`).
fn icon_file(file_name: &str) -> Option<(&str, bool)> {
    if let Some(stem) = file_name.strip_suffix(".png") {
        Some((stem, false))
    } else {
        file_name.strip_suffix(".svg").map(|stem| (stem, true))
    }
}

/// How badly the icons of `dir` fit `size`: `(0, 0)` if they are meant for
/// it, `(1, n)` if they are `n` pixels larger (they are scaled down, which
/// looks good), `(2, n)` if `n` smaller.
fn distance(dir: &Dir, size: u32) -> (u8, u32) {
    if size < dir.min {
        (1, dir.min - size)
    } else if size > dir.max {
        (2, size - dir.max)
    } else {
        (0, 0)
    }
}

/// The folders (`Directories` and `ScaledDirectories`) and the inherited
/// themes of an `index.theme`. Folders without a valid `Size` are left out,
/// as the spec says.
fn parse_index(text: &str) -> (Vec<Dir>, Vec<String>) {
    let groups = keyfile::parse(text);
    let Some(main) = keyfile::group(&groups, "Icon Theme") else {
        return (Vec::new(), Vec::new());
    };
    let inherits = main
        .get("Inherits")
        .map(|v| keyfile::list(v, ','))
        .unwrap_or_default();
    let mut paths: Vec<String> = Vec::new();
    for key in ["Directories", "ScaledDirectories"] {
        for path in main
            .get(key)
            .map(|v| keyfile::list(v, ','))
            .unwrap_or_default()
        {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    let dirs = paths
        .into_iter()
        .filter_map(|path| {
            let group = keyfile::group(&groups, &path)?;
            let number = |key: &str| group.get(key).and_then(|v| v.trim().parse::<u32>().ok());
            let size = number("Size")?;
            let scale = number("Scale").unwrap_or(1).max(1);
            let kind = match group.get("Type").map(str::trim) {
                Some("Fixed") => Kind::Fixed,
                Some("Scalable") => Kind::Scalable,
                _ => Kind::Threshold,
            };
            let (min, max) = match kind {
                Kind::Fixed => (size, size),
                Kind::Scalable => (
                    number("MinSize").unwrap_or(size),
                    number("MaxSize").unwrap_or(size),
                ),
                Kind::Threshold => {
                    let threshold = number("Threshold").unwrap_or(2);
                    (size.saturating_sub(threshold), size + threshold)
                }
            };
            Some(Dir {
                path,
                kind,
                min: min * scale,
                max: max * scale,
            })
        })
        .collect();
    (dirs, inherits)
}

/// The icon theme the user chose: COSMIC's setting
/// (`cosmic/com.system76.CosmicTk/v1/icon_theme`), else GTK's
/// (`gtk-icon-theme-name` in `gtk-3.0/settings.ini` or
/// `gtk-4.0/settings.ini`), else `Cosmic` where COSMIC is set up, as that
/// is its default. `config` is `$XDG_CONFIG_HOME`.
fn configured_theme(config: &Path) -> Option<String> {
    let read = |relative: &str| std::fs::read_to_string(config.join(relative)).ok();
    let cosmic = "cosmic/com.system76.CosmicTk";
    read(&format!("{cosmic}/v1/icon_theme"))
        .and_then(|text| cosmic_theme(&text))
        .or_else(|| read("gtk-3.0/settings.ini").and_then(|text| gtk_theme(&text)))
        .or_else(|| read("gtk-4.0/settings.ini").and_then(|text| gtk_theme(&text)))
        .or_else(|| config.join(cosmic).is_dir().then(|| "Cosmic".to_owned()))
}

/// COSMIC stores the name as a RON string: `"Cosmic"`.
fn cosmic_theme(text: &str) -> Option<String> {
    let text = text.trim();
    let name = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(text);
    (!name.is_empty()).then(|| name.to_owned())
}

fn gtk_theme(text: &str) -> Option<String> {
    let groups = keyfile::parse(text);
    let value = keyfile::group(&groups, "Settings")?.get("gtk-icon-theme-name")?;
    let name = value.trim().trim_matches('"');
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("tessera-theme-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, relative: &str, text: &str) {
            let file = self.0.join(relative);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const HICOLOR: &str = "\
[Icon Theme]
Name=Hicolor
Directories=16x16/apps,48x48/apps,256x256/apps,scalable/apps,24x24@2/apps

[16x16/apps]
Size=16
Type=Threshold

[48x48/apps]
Size=48
Type=Fixed

[256x256/apps]
Size=256
Type=Fixed

[scalable/apps]
Size=16
MinSize=16
MaxSize=512
Type=Scalable

[24x24@2/apps]
Size=24
Scale=2
Type=Fixed
";

    #[test]
    fn parses_folders_and_inherited_themes() {
        let (dirs, inherits) = parse_index(HICOLOR);
        assert!(inherits.is_empty());
        let summary: Vec<(&str, Kind, u32, u32)> = dirs
            .iter()
            .map(|d| (d.path.as_str(), d.kind, d.min, d.max))
            .collect();
        assert_eq!(
            summary,
            [
                ("16x16/apps", Kind::Threshold, 14, 18),
                ("48x48/apps", Kind::Fixed, 48, 48),
                ("256x256/apps", Kind::Fixed, 256, 256),
                ("scalable/apps", Kind::Scalable, 16, 512),
                ("24x24@2/apps", Kind::Fixed, 48, 48),
            ]
        );
        let (_, inherits) = parse_index("[Icon Theme]\nInherits=Pop,hicolor\n");
        assert_eq!(inherits, ["Pop", "hicolor"]);
    }

    #[test]
    fn distance_prefers_fitting_then_larger_icons() {
        let dir = |min, max| Dir {
            path: String::new(),
            kind: Kind::Fixed,
            min,
            max,
        };
        assert_eq!(distance(&dir(48, 48), 48), (0, 0));
        assert_eq!(distance(&dir(16, 512), 48), (0, 0));
        assert_eq!(distance(&dir(64, 64), 48), (1, 16));
        assert_eq!(distance(&dir(32, 32), 48), (2, 16));
        assert!(distance(&dir(256, 256), 48) < distance(&dir(32, 32), 48));
    }

    #[test]
    fn finds_icons_through_the_theme_chain() {
        let system = TempDir::new();
        let flatpak = TempDir::new();
        let pixmaps = TempDir::new();
        system.write("hicolor/index.theme", HICOLOR);
        system.write("hicolor/16x16/apps/app.png", "");
        system.write("hicolor/256x256/apps/app.png", "");
        system.write("hicolor/scalable/apps/vector.svg", "");
        system.write("hicolor/48x48/apps/vector.png", "");
        system.write("hicolor/48x48/apps/shadowed.png", "");
        system.write(
            "Mine/index.theme",
            "[Icon Theme]\nInherits=Parent\nDirectories=apps\n[apps]\nSize=32\nType=Fixed\n",
        );
        system.write("Mine/apps/shadowed.png", "");
        system.write(
            "Parent/index.theme",
            "[Icon Theme]\nDirectories=apps\n[apps]\nSize=64\nType=Fixed\n",
        );
        system.write("Parent/apps/inherited.png", "");
        // Flatpak's exports: hicolor folders without `index.theme`.
        flatpak.write("hicolor/48x48/apps/org.flat.App.png", "");
        pixmaps.write("old.png", "");

        let themes = Themes::load(
            vec![system.0.clone(), flatpak.0.clone()],
            &["Mine", "Missing"],
            vec![pixmaps.0.clone()],
        );
        let names: Vec<&str> = themes.chain.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Mine", "Parent", "hicolor"]);
        let find = |name: &str, size| themes.find(name, size);
        // The smallest larger PNG rather than the smaller one.
        assert_eq!(
            find("app", 48),
            Some(system.0.join("hicolor/256x256/apps/app.png"))
        );
        assert_eq!(
            find("app", 16),
            Some(system.0.join("hicolor/16x16/apps/app.png"))
        );
        // A fixed size that fits before a scalable icon.
        assert_eq!(
            find("vector", 48),
            Some(system.0.join("hicolor/48x48/apps/vector.png"))
        );
        assert_eq!(
            find("vector", 128),
            Some(system.0.join("hicolor/scalable/apps/vector.svg"))
        );
        // The user's theme wins even with a size that fits worse.
        assert_eq!(
            find("shadowed", 48),
            Some(system.0.join("Mine/apps/shadowed.png"))
        );
        assert_eq!(
            find("inherited", 48),
            Some(system.0.join("Parent/apps/inherited.png"))
        );
        assert_eq!(
            find("org.flat.App", 48),
            Some(flatpak.0.join("hicolor/48x48/apps/org.flat.App.png"))
        );
        assert_eq!(find("old", 48), Some(pixmaps.0.join("old.png")));
        assert_eq!(find("old.png", 48), Some(pixmaps.0.join("old.png")));
        let absolute = system.0.join("hicolor/16x16/apps/app.png");
        assert_eq!(find(absolute.to_str().unwrap(), 48), Some(absolute));
        assert_eq!(find("/nonexistent/icon.png", 48), None);
        assert_eq!(find("nothing", 48), None);
    }

    #[test]
    fn reads_the_configured_theme() {
        assert_eq!(cosmic_theme("\"Papirus\"\n"), Some("Papirus".into()));
        assert_eq!(cosmic_theme("  "), None);
        assert_eq!(
            gtk_theme("[Settings]\ngtk-theme-name=Adwaita\ngtk-icon-theme-name = Pop\n"),
            Some("Pop".into())
        );
        assert_eq!(gtk_theme("[Settings]\n"), None);

        let config = TempDir::new();
        assert_eq!(configured_theme(&config.0), None);
        config.write("cosmic/com.system76.CosmicTk/v1/header_size", "");
        assert_eq!(configured_theme(&config.0), Some("Cosmic".into()));
        config.write(
            "gtk-3.0/settings.ini",
            "[Settings]\ngtk-icon-theme-name=Yaru\n",
        );
        assert_eq!(configured_theme(&config.0), Some("Yaru".into()));
        config.write("cosmic/com.system76.CosmicTk/v1/icon_theme", "\"Papirus\"");
        assert_eq!(configured_theme(&config.0), Some("Papirus".into()));
    }
}
