//! Key combinations like `"win+alt+h"`.
//!
//! Keys are stored as Windows virtual-key codes (plain numbers, hence
//! platform-independent here). Single special characters like `^` depend on the
//! keyboard layout and are only resolved by the platform layer (on Linux the
//! keysym table of `tessera-linux` translates both into xkb keysyms).
//!
//! The Windows key is written `win`. Parsing also accepts `super` and `meta`,
//! the names Linux uses for the same key (`Mod4`), case-insensitively like
//! everything else. Writing ([`fmt::Display`]) always says `win`, so a
//! `config.toml` stays the same on both systems and `"super+alt+h"` and
//! `"win+alt+h"` are one binding, not two.
//!
//! The keys that type nothing and stand on their own on a keyboard (Print,
//! the volume, media and brightness keys, see [`STANDALONE_KEYS`]) need no
//! modifier. Windows has no virtual-key codes for the brightness keys and
//! the microphone key (its firmware handles them); they get codes Windows
//! leaves unassigned and only exist on Linux.

use std::fmt;
use std::str::FromStr;

use thiserror::Error;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Modifiers(u8);

impl Modifiers {
    pub const NONE: Self = Self(0);
    pub const WIN: Self = Self(1);
    pub const CTRL: Self = Self(2);
    pub const ALT: Self = Self(4);
    pub const SHIFT: Self = Self(8);

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Has any of the modifiers of `other`.
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for Modifiers {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    /// Windows virtual-key code.
    Vk(u16),
    /// Layout-dependent character, e.g. `^` on a German keyboard.
    Char(char),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyCombo {
    pub mods: Modifiers,
    pub key: Key,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum KeyParseError {
    #[error("no key specified")]
    MissingKey,
    #[error("more than one key specified (`{0}` and `{1}`)")]
    MultipleKeys(String, String),
    #[error("unknown key `{0}`")]
    UnknownKey(String),
    #[error("modifier `{0}` specified twice")]
    DuplicateModifier(String),
    #[error("at least one modifier (win, ctrl, alt, shift) is required")]
    NoModifier,
    #[error("`{0}` is reserved by Windows and cannot be bound")]
    Reserved(String),
}

const VK_BACK: u16 = 0x08;
const VK_TAB: u16 = 0x09;
const VK_RETURN: u16 = 0x0D;
const VK_ESCAPE: u16 = 0x1B;
const VK_SPACE: u16 = 0x20;
const VK_PRIOR: u16 = 0x21;
const VK_NEXT: u16 = 0x22;
const VK_END: u16 = 0x23;
const VK_HOME: u16 = 0x24;
const VK_LEFT: u16 = 0x25;
const VK_UP: u16 = 0x26;
const VK_RIGHT: u16 = 0x27;
const VK_DOWN: u16 = 0x28;
const VK_INSERT: u16 = 0x2D;
const VK_SNAPSHOT: u16 = 0x2C;
const VK_DELETE: u16 = 0x2E;
const VK_NUMPAD0: u16 = 0x60;
const VK_F1: u16 = 0x70;
/// Unassigned in Windows (`0x97`–`0x9F`): Tessera's codes for keys that
/// Windows has none for.
pub const VK_BRIGHTNESS_DOWN: u16 = 0x97;
pub const VK_BRIGHTNESS_UP: u16 = 0x98;
pub const VK_MIC_MUTE: u16 = 0x99;
const VK_VOLUME_MUTE: u16 = 0xAD;
const VK_VOLUME_DOWN: u16 = 0xAE;
const VK_VOLUME_UP: u16 = 0xAF;
const VK_MEDIA_NEXT_TRACK: u16 = 0xB0;
const VK_MEDIA_PREV_TRACK: u16 = 0xB1;
const VK_MEDIA_STOP: u16 = 0xB2;
const VK_MEDIA_PLAY_PAUSE: u16 = 0xB3;
const VK_OEM_1: u16 = 0xBA;
const VK_OEM_PLUS: u16 = 0xBB;
const VK_OEM_COMMA: u16 = 0xBC;
const VK_OEM_MINUS: u16 = 0xBD;
const VK_OEM_PERIOD: u16 = 0xBE;
const VK_OEM_2: u16 = 0xBF;
const VK_OEM_3: u16 = 0xC0;
const VK_OEM_4: u16 = 0xDB;
const VK_OEM_5: u16 = 0xDC;
const VK_OEM_6: u16 = 0xDD;
const VK_OEM_7: u16 = 0xDE;
const VK_OEM_8: u16 = 0xDF;
const VK_OEM_102: u16 = 0xE2;

const NAMED_KEYS: &[(&str, u16)] = &[
    ("backspace", VK_BACK),
    ("tab", VK_TAB),
    ("enter", VK_RETURN),
    ("escape", VK_ESCAPE),
    ("space", VK_SPACE),
    ("pageup", VK_PRIOR),
    ("pagedown", VK_NEXT),
    ("end", VK_END),
    ("home", VK_HOME),
    ("left", VK_LEFT),
    ("up", VK_UP),
    ("right", VK_RIGHT),
    ("down", VK_DOWN),
    ("insert", VK_INSERT),
    ("delete", VK_DELETE),
    ("plus", VK_OEM_PLUS),
    ("comma", VK_OEM_COMMA),
    ("minus", VK_OEM_MINUS),
    ("period", VK_OEM_PERIOD),
    ("oem1", VK_OEM_1),
    ("oem2", VK_OEM_2),
    ("oem3", VK_OEM_3),
    ("oem4", VK_OEM_4),
    ("oem5", VK_OEM_5),
    ("oem6", VK_OEM_6),
    ("oem7", VK_OEM_7),
    ("oem8", VK_OEM_8),
    ("oem102", VK_OEM_102),
    ("print", VK_SNAPSHOT),
    ("volumemute", VK_VOLUME_MUTE),
    ("volumedown", VK_VOLUME_DOWN),
    ("volumeup", VK_VOLUME_UP),
    ("micmute", VK_MIC_MUTE),
    ("mediaplay", VK_MEDIA_PLAY_PAUSE),
    ("mediastop", VK_MEDIA_STOP),
    ("medianext", VK_MEDIA_NEXT_TRACK),
    ("mediaprev", VK_MEDIA_PREV_TRACK),
    ("brightnessdown", VK_BRIGHTNESS_DOWN),
    ("brightnessup", VK_BRIGHTNESS_UP),
];

/// Keys that may be bound without a modifier: they type nothing, and a
/// keyboard has them for exactly what they are bound to.
pub const STANDALONE_KEYS: [u16; 11] = [
    VK_SNAPSHOT,
    VK_VOLUME_MUTE,
    VK_VOLUME_DOWN,
    VK_VOLUME_UP,
    VK_MIC_MUTE,
    VK_MEDIA_PLAY_PAUSE,
    VK_MEDIA_STOP,
    VK_MEDIA_NEXT_TRACK,
    VK_MEDIA_PREV_TRACK,
    VK_BRIGHTNESS_DOWN,
    VK_BRIGHTNESS_UP,
];

const ALIASES: &[(&str, &str)] = &[
    ("return", "enter"),
    ("esc", "escape"),
    ("pgup", "pageup"),
    ("pgdn", "pagedown"),
    ("ins", "insert"),
    ("del", "delete"),
    ("printscreen", "print"),
    ("prtsc", "print"),
    ("playpause", "mediaplay"),
];

fn parse_key(name: &str) -> Result<Key, KeyParseError> {
    let name = ALIASES
        .iter()
        .find(|(alias, _)| *alias == name)
        .map_or(name, |(_, target)| target);

    if let Some((_, vk)) = NAMED_KEYS.iter().find(|(n, _)| *n == name) {
        return Ok(Key::Vk(*vk));
    }

    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Ok(match c {
            'a'..='z' => Key::Vk(c.to_ascii_uppercase() as u16),
            '0'..='9' => Key::Vk(c as u16),
            '+' => Key::Vk(VK_OEM_PLUS),
            c => Key::Char(c),
        });
    }

    let numbered = |prefix: &str, max: u16| {
        name.strip_prefix(prefix)
            .and_then(|n| n.parse::<u16>().ok())
            .filter(|n| (1..=max).contains(n) || (prefix == "numpad" && *n == 0))
    };
    if let Some(n) = numbered("numpad", 9) {
        return Ok(Key::Vk(VK_NUMPAD0 + n));
    }
    if let Some(n) = numbered("f", 24) {
        return Ok(Key::Vk(VK_F1 + n - 1));
    }

    Err(KeyParseError::UnknownKey(name.to_owned()))
}

impl FromStr for KeyCombo {
    type Err = KeyParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse_combo(s, true)
    }
}

impl KeyCombo {
    /// A key of a key mode (`[key_modes.<name>]`): there a key without a
    /// modifier is fine, e.g. `h` or `shift+h`.
    pub fn parse_in_mode(s: &str) -> Result<Self, KeyParseError> {
        parse_combo(s, false)
    }
}

fn parse_combo(s: &str, needs_modifier: bool) -> Result<KeyCombo, KeyParseError> {
    let mut mods = Modifiers::NONE;
    let mut key: Option<(String, Key)> = None;

    // `+` separates parts; a `+` at the end (`win+alt++`) is the plus key.
    let lower = s.trim().to_lowercase();
    let (body, trailing_plus) = match lower.strip_suffix("++") {
        Some(rest) => (rest, true),
        None => (lower.as_str(), false),
    };
    let mut parts: Vec<&str> = body.split('+').map(str::trim).collect();
    if trailing_plus {
        parts.push("+");
    }

    for part in parts.into_iter().filter(|p| !p.is_empty()) {
        let modifier = match part {
            // `super` and `meta`: the Linux names of the Windows key.
            "win" | "super" | "meta" => Some(Modifiers::WIN),
            "ctrl" | "control" => Some(Modifiers::CTRL),
            "alt" => Some(Modifiers::ALT),
            "shift" => Some(Modifiers::SHIFT),
            _ => None,
        };
        match modifier {
            Some(m) if mods.contains(m) => {
                return Err(KeyParseError::DuplicateModifier(part.to_owned()));
            }
            Some(m) => mods = mods | m,
            None => {
                if let Some((first, _)) = key {
                    return Err(KeyParseError::MultipleKeys(first, part.to_owned()));
                }
                key = Some((part.to_owned(), parse_key(part)?));
            }
        }
    }

    let (_, key) = key.ok_or(KeyParseError::MissingKey)?;
    let standalone = matches!(key, Key::Vk(vk) if STANDALONE_KEYS.contains(&vk));
    if needs_modifier && mods.is_empty() && !standalone {
        return Err(KeyParseError::NoModifier);
    }
    let combo = KeyCombo { mods, key };
    if is_reserved(combo) {
        return Err(KeyParseError::Reserved(combo.to_string()));
    }
    Ok(combo)
}

/// Win+L and Ctrl+Alt+Del: Windows handles them before any keyboard hook
/// sees them. Under river nothing does, so there they are free.
fn is_reserved(combo: KeyCombo) -> bool {
    cfg!(windows) && (combo == RESERVED_WIN_L || combo == RESERVED_CTRL_ALT_DEL)
}

const RESERVED_WIN_L: KeyCombo = KeyCombo {
    mods: Modifiers::WIN,
    key: Key::Vk(b'L' as u16),
};
const RESERVED_CTRL_ALT_DEL: KeyCombo = KeyCombo {
    mods: Modifiers::CTRL.union(Modifiers::ALT),
    key: Key::Vk(VK_DELETE),
};

/// Windows functions that a binding takes over (the keyboard hook sees keys
/// before Windows does). Numbered entries stand for 1 to 9.
const WINDOWS_FUNCTIONS: &[(&str, &str)] = &[
    ("win+alt+k", "Mute microphone (Teams)"),
    ("win+alt+up", "Snap the window to the top half"),
    ("win+alt+down", "Snap the window to the bottom half"),
    ("win+alt+#", "Jump list of the n-th taskbar app"),
    ("win+alt+b", "Turn HDR on or off"),
    ("win+alt+d", "Show date and time"),
    ("win+alt+g", "Record the last 30 seconds (Game Bar)"),
    ("win+alt+r", "Start or stop recording (Game Bar)"),
    ("win+#", "Start or switch to the n-th taskbar app"),
    ("win+shift+#", "New instance of the n-th taskbar app"),
    ("win+ctrl+#", "Last window of the n-th taskbar app"),
    ("win+left", "Snap the window left"),
    ("win+right", "Snap the window right"),
    ("win+up", "Maximize the window"),
    ("win+down", "Restore or minimize the window"),
    (
        "win+shift+left",
        "Move the window to the monitor on the left",
    ),
    (
        "win+shift+right",
        "Move the window to the monitor on the right",
    ),
    ("win+shift+up", "Stretch the window vertically"),
    ("win+ctrl+left", "Previous virtual desktop"),
    ("win+ctrl+right", "Next virtual desktop"),
    ("win+ctrl+d", "New virtual desktop"),
    ("win+ctrl+f4", "Close the virtual desktop"),
    ("win+ctrl+enter", "Narrator"),
    ("win+ctrl+q", "Quick Assist"),
    ("win+ctrl+shift+b", "Restart the graphics driver"),
    ("win+tab", "Task view"),
    ("win+a", "Quick settings"),
    ("win+b", "Focus the notification area"),
    ("win+d", "Show the desktop"),
    ("win+e", "Open File Explorer"),
    ("win+g", "Xbox Game Bar"),
    ("win+h", "Voice typing"),
    ("win+i", "Settings"),
    ("win+k", "Cast to a display"),
    ("win+m", "Minimize all windows"),
    ("win+shift+m", "Restore minimized windows"),
    ("win+n", "Notifications"),
    ("win+p", "Project to a display"),
    ("win+r", "Run"),
    ("win+s", "Search"),
    ("win+shift+s", "Snipping Tool"),
    ("win+t", "Cycle through taskbar apps"),
    ("win+u", "Accessibility settings"),
    ("win+v", "Clipboard history"),
    ("win+w", "Widgets"),
    ("win+x", "Quick Link menu"),
    ("win+z", "Snap layouts"),
    ("win+home", "Minimize all but the active window"),
    ("win+comma", "Peek at the desktop"),
    ("win+period", "Emoji panel"),
    ("win+space", "Switch input language"),
    ("win+plus", "Magnifier: zoom in"),
    ("win+minus", "Magnifier: zoom out"),
    ("win+escape", "Close Magnifier"),
    ("alt+tab", "Switch windows"),
    ("alt+escape", "Cycle through windows"),
    ("alt+f4", "Close the window"),
    ("alt+space", "Window menu"),
    ("ctrl+escape", "Start menu"),
    ("ctrl+shift+escape", "Task Manager"),
];

/// The Windows function a binding of `combo` takes over, if any. Always
/// `None` on other systems: there a binding takes nothing over.
pub fn windows_function(combo: KeyCombo) -> Option<&'static str> {
    if !cfg!(windows) {
        return None;
    }
    windows_function_of(combo)
}

fn windows_function_of(combo: KeyCombo) -> Option<&'static str> {
    let text = combo.to_string();
    let numbered = match text.rsplit_once('+') {
        Some((mods, key)) if key.len() == 1 && key.as_bytes()[0].is_ascii_digit() && key != "0" => {
            Some(format!("{mods}+#"))
        }
        _ => None,
    };
    WINDOWS_FUNCTIONS
        .iter()
        .find(|(entry, _)| *entry == text || numbered.as_deref() == Some(*entry))
        .map(|(_, function)| *function)
}

impl KeyCombo {
    /// For people, e.g. `Win+Alt+Shift+H`, `Win+Alt+PageUp`, `Win+Alt+^`.
    pub fn display_name(&self) -> String {
        self.to_string()
            .split('+')
            .map(|part| match part {
                "pageup" => "PageUp".to_owned(),
                "pagedown" => "PageDown".to_owned(),
                "volumemute" => "VolumeMute".to_owned(),
                "volumedown" => "VolumeDown".to_owned(),
                "volumeup" => "VolumeUp".to_owned(),
                "micmute" => "MicMute".to_owned(),
                "mediaplay" => "MediaPlay".to_owned(),
                "mediastop" => "MediaStop".to_owned(),
                "medianext" => "MediaNext".to_owned(),
                "mediaprev" => "MediaPrev".to_owned(),
                "brightnessdown" => "BrightnessDown".to_owned(),
                "brightnessup" => "BrightnessUp".to_owned(),
                _ => {
                    let mut chars = part.chars();
                    match chars.next() {
                        Some(first) => first.to_uppercase().chain(chars).collect(),
                        None => String::new(),
                    }
                }
            })
            .collect::<Vec<_>>()
            .join("+")
    }
}

impl fmt::Display for KeyCombo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (m, name) in [
            (Modifiers::WIN, "win"),
            (Modifiers::CTRL, "ctrl"),
            (Modifiers::ALT, "alt"),
            (Modifiers::SHIFT, "shift"),
        ] {
            if self.mods.contains(m) {
                write!(f, "{name}+")?;
            }
        }
        match self.key {
            Key::Char(c) => write!(f, "{c}"),
            Key::Vk(vk) => match vk {
                0x41..=0x5A => write!(f, "{}", (vk as u8 as char).to_ascii_lowercase()),
                0x30..=0x39 => write!(f, "{}", vk as u8 as char),
                _ if (VK_NUMPAD0..=VK_NUMPAD0 + 9).contains(&vk) => {
                    write!(f, "numpad{}", vk - VK_NUMPAD0)
                }
                _ if (VK_F1..VK_F1 + 24).contains(&vk) => write!(f, "f{}", vk - VK_F1 + 1),
                _ => match NAMED_KEYS.iter().find(|(_, v)| *v == vk) {
                    Some((name, _)) => f.write_str(name),
                    None => write!(f, "vk{vk:#04x}"),
                },
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn combo(s: &str) -> KeyCombo {
        s.parse().unwrap()
    }

    /// Keys of a key mode need no modifier; shortcuts of `[keybindings]` do.
    #[test]
    fn keys_of_a_key_mode_need_no_modifier() {
        let h = KeyCombo::parse_in_mode("h").unwrap();
        assert_eq!(h.mods, Modifiers::NONE);
        assert_eq!(
            KeyCombo::parse_in_mode("shift+h").unwrap().mods,
            Modifiers::SHIFT
        );
        assert_eq!("h".parse::<KeyCombo>(), Err(KeyParseError::NoModifier));
        assert_eq!(KeyCombo::parse_in_mode("win+l").is_err(), cfg!(windows));
        assert!(
            Modifiers::SHIFT
                .union(Modifiers::ALT)
                .intersects(Modifiers::ALT)
        );
        assert!(!Modifiers::SHIFT.intersects(Modifiers::WIN | Modifiers::ALT));
    }

    #[test]
    fn parses_modifiers_in_any_order() {
        assert_eq!(combo("alt+win+h"), combo("WIN + ALT + H"));
        assert_eq!(combo("super+alt+h").to_string(), "win+alt+h");
    }

    /// `super` (and `meta`) name the Windows key, as on Linux; written back
    /// it is always `win`, so config files read the same on both systems.
    #[test]
    fn super_is_an_alias_of_win() {
        assert_eq!(combo("super+alt+h"), combo("win+alt+h"));
        assert_eq!(combo("SUPER+Alt+H"), combo("win+alt+h"));
        assert_eq!(combo("Super + Shift + 1").to_string(), "win+shift+1");
        assert_eq!(combo("meta+ctrl+left").to_string(), "win+ctrl+left");
        assert_eq!(combo("super+alt+h").display_name(), "Win+Alt+H");
        assert_eq!(
            KeyCombo::parse_in_mode("super+h").unwrap().mods,
            Modifiers::WIN
        );
        // One key under two names is still one modifier given twice.
        assert_eq!(
            "win+super+h".parse::<KeyCombo>(),
            Err(KeyParseError::DuplicateModifier("super".into()))
        );
        // The combinations Windows reserves stay reserved under the alias.
        assert_eq!(
            matches!(
                "super+l".parse::<KeyCombo>(),
                Err(KeyParseError::Reserved(_))
            ),
            cfg!(windows)
        );
    }

    #[test]
    fn parses_named_and_special_keys() {
        assert_eq!(combo("win+alt+left").key, Key::Vk(VK_LEFT));
        assert_eq!(combo("win+alt+plus").key, Key::Vk(VK_OEM_PLUS));
        assert_eq!(combo("win+alt++").key, Key::Vk(VK_OEM_PLUS));
        assert_eq!(combo("win+alt+minus").key, Key::Vk(VK_OEM_MINUS));
        assert_eq!(combo("win+alt+3").key, Key::Vk(0x33));
        assert_eq!(combo("win+alt+f12").key, Key::Vk(0x7B));
        assert_eq!(combo("win+alt+numpad0").key, Key::Vk(0x60));
        assert_eq!(combo("win+alt+^").key, Key::Char('^'));
        assert_eq!(combo("win+alt+esc").key, Key::Vk(VK_ESCAPE));
    }

    #[test]
    fn display_roundtrips() {
        for s in [
            "win+ctrl+alt+shift+1",
            "win+alt+space",
            "win+alt+^",
            "ctrl+shift+f24",
            "alt+numpad7",
        ] {
            assert_eq!(combo(s).to_string(), s);
            assert_eq!(combo(&combo(s).to_string()), combo(s));
        }
    }

    #[test]
    fn knows_the_windows_functions_a_binding_takes_over() {
        assert_eq!(
            windows_function_of(combo("alt+win+k")),
            Some("Mute microphone (Teams)")
        );
        assert_eq!(
            windows_function_of(combo("win+alt+7")),
            Some("Jump list of the n-th taskbar app")
        );
        assert_eq!(windows_function_of(combo("win+alt+0")), None);
        assert_eq!(windows_function_of(combo("win+alt+h")), None);
        for (entry, _) in WINDOWS_FUNCTIONS {
            let entry = entry.replace('#', "1");
            assert!(entry.parse::<KeyCombo>().is_ok(), "{entry}");
        }
        // Elsewhere a binding takes nothing over.
        assert_eq!(windows_function(combo("alt+tab")).is_some(), cfg!(windows));
    }

    #[test]
    fn display_names_are_capitalized() {
        assert_eq!(combo("alt+win+h").display_name(), "Win+Alt+H");
        assert_eq!(
            combo("win+ctrl+alt+shift+pageup").display_name(),
            "Win+Ctrl+Alt+Shift+PageUp"
        );
        assert_eq!(combo("win+alt+^").display_name(), "Win+Alt+^");
        assert_eq!(combo("win+alt++").display_name(), "Win+Alt+Plus");
    }

    #[test]
    fn rejects_invalid_combos() {
        use KeyParseError::*;
        assert_eq!("win+alt".parse::<KeyCombo>(), Err(MissingKey));
        assert_eq!("h".parse::<KeyCombo>(), Err(NoModifier));
        assert_eq!(
            "win+win+h".parse::<KeyCombo>(),
            Err(DuplicateModifier("win".into()))
        );
        assert!(matches!(
            "win+h+j".parse::<KeyCombo>(),
            Err(MultipleKeys(..))
        ));
        assert!(matches!("win+foo".parse::<KeyCombo>(), Err(UnknownKey(_))));
        assert!(matches!("win+f25".parse::<KeyCombo>(), Err(UnknownKey(_))));
        // With an additional modifier, L is allowed again.
        assert!("win+alt+l".parse::<KeyCombo>().is_ok());
    }

    /// Windows keeps Win+L and Ctrl+Alt+Del to itself; under river they
    /// are keys like any other (lock the screen, the power menu).
    #[test]
    fn win_l_and_ctrl_alt_del_are_reserved_only_on_windows() {
        for text in ["win+l", "super+l", "ctrl+alt+del", "alt+ctrl+delete"] {
            let parsed = text.parse::<KeyCombo>();
            if cfg!(windows) {
                assert!(matches!(parsed, Err(KeyParseError::Reserved(_))), "{text}");
            } else {
                assert!(parsed.is_ok(), "{text}");
            }
        }
    }

    /// Print and the volume, media and brightness keys stand on their own;
    /// other keys still need a modifier.
    #[test]
    fn standalone_keys_need_no_modifier() {
        for (text, vk) in [
            ("print", VK_SNAPSHOT),
            ("PrintScreen", VK_SNAPSHOT),
            ("volumeup", VK_VOLUME_UP),
            ("volumedown", VK_VOLUME_DOWN),
            ("volumemute", VK_VOLUME_MUTE),
            ("micmute", VK_MIC_MUTE),
            ("mediaplay", VK_MEDIA_PLAY_PAUSE),
            ("playpause", VK_MEDIA_PLAY_PAUSE),
            ("mediastop", VK_MEDIA_STOP),
            ("medianext", VK_MEDIA_NEXT_TRACK),
            ("mediaprev", VK_MEDIA_PREV_TRACK),
            ("brightnessup", VK_BRIGHTNESS_UP),
            ("brightnessdown", VK_BRIGHTNESS_DOWN),
        ] {
            let parsed = combo(text);
            assert_eq!(
                parsed,
                KeyCombo {
                    mods: Modifiers::NONE,
                    key: Key::Vk(vk)
                },
                "{text}"
            );
            assert_eq!(combo(&parsed.to_string()), parsed);
        }
        assert_eq!(combo("shift+print").to_string(), "shift+print");
        assert_eq!(combo("alt+print").display_name(), "Alt+Print");
        assert_eq!(combo("volumeup").display_name(), "VolumeUp");
        assert_eq!(combo("brightnessdown").display_name(), "BrightnessDown");
        assert_eq!("f5".parse::<KeyCombo>(), Err(KeyParseError::NoModifier));
        assert_eq!("tab".parse::<KeyCombo>(), Err(KeyParseError::NoModifier));
    }
}
