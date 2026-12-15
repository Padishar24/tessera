//! Translation between Tessera's keys and xkb keysyms.
//!
//! Tessera stores keys as Windows virtual-key codes ([`Key::Vk`]) or as a
//! layout-dependent character ([`Key::Char`]), see [`tessera_core::keys`].
//! river's `river_xkb_binding_v1` binds an xkb *keysym* with a set of
//! modifiers instead, and reports nothing else. This module translates
//! between the two, without any Wayland or xkbcommon dependency, so it can
//! be tested anywhere.
//!
//! # How river matches a binding
//!
//! river (`XkbBinding.match`) first compares the binding's keysym with the
//! keysyms of the pressed key's *base level* in the active layout, and the
//! binding's modifiers with all modifiers held or latched, exactly; locked
//! modifiers (Caps Lock, NumLock) are left out by wlroots'
//! `wlr_keyboard_get_modifiers`, which river uses. Only if no binding
//! matches that way does it translate the key with xkb (shift, NumLock,
//! AltGr ...) and compare without the modifiers the translation consumed.
//! So a binding must use the keysym of the unshifted key:
//!
//! - letters bind their lowercase keysym (`h`, not `H`): `win+shift+h` is
//!   keysym `h` with Super and Shift;
//! - digits bind `1`, not `exclam`, whatever Shift does to them;
//! - punctuation keys (`oem1` ... `oem102`) bind the keysym the key has on
//!   a US layout (`semicolon`, `slash`, `grave`, ...), which is what the
//!   virtual-key code means on Windows with a US layout. A character on
//!   another layout is written as such in `config.toml` (`win+alt+^`) and
//!   binds its own keysym (and its dead-key keysym, see [`keysyms_for`]).
//!
//! Some keys need more than one keysym to work like on Windows: the Enter
//! of the number pad is `KP_Enter`, the arrows of the number pad without
//! NumLock are `KP_Left` and so on, and the key Windows calls `plus` is
//! `equal` on a US layout but `plus` on a German one. [`keysyms_for`]
//! returns all of them, and the backend binds each.
//!
//! # Modifiers
//!
//! River's modifier mask is `river_seat_v1.modifiers`
//! (river-window-management-v1.xml): shift = 1, ctrl = 4, mod1 (Alt) = 8,
//! mod3 = 32, mod4 (Super, the Windows key) = 64, mod5 = 128. Caps Lock (2)
//! and NumLock (16, mod2) are used internally and are no modifiers of a
//! binding. See [`river_modifiers`] and [`modifiers_from_river`].
//!
//! # Characters
//!
//! The keysym of a character follows the X11 rules (as
//! `xkb_utf32_to_keysym` does): Latin-1 characters are their own code
//! point, characters with a legacy keysym use it (`ő` is `odoubleacute`,
//! `€` is `EuroSign`), and all others are `0x01000000 + code point`. Since
//! a keymap may also write a character with a legacy keysym as `U<hex>`,
//! [`keysyms_for`] returns both.

use tessera_core::keys::{Key, Modifiers};

/// River's modifier bits (`river_seat_v1.modifiers` in
/// river-window-management-v1.xml).
pub mod modifier {
    pub const SHIFT: u32 = 1;
    /// Caps Lock: used by river and wlroots internally, never part of a
    /// binding.
    pub const CAPS_LOCK: u32 = 2;
    pub const CTRL: u32 = 4;
    /// Commonly Alt.
    pub const MOD1: u32 = 8;
    /// NumLock: used by river and wlroots internally, never part of a
    /// binding.
    pub const MOD2: u32 = 16;
    pub const MOD3: u32 = 32;
    /// Super (the logo or Windows key).
    pub const MOD4: u32 = 64;
    /// Commonly AltGr (ISO_Level3_Shift).
    pub const MOD5: u32 = 128;
}

/// Windows virtual-key codes that have a keysym here, by their Windows
/// names (`WinUser.h`). Letters (`0x41`–`0x5A`), digits (`0x30`–`0x39`),
/// the number pad digits and F1–F24 are ranges.
pub mod vk {
    pub const CANCEL: u16 = 0x03;
    pub const BACK: u16 = 0x08;
    pub const TAB: u16 = 0x09;
    pub const CLEAR: u16 = 0x0C;
    pub const RETURN: u16 = 0x0D;
    pub const PAUSE: u16 = 0x13;
    pub const CAPITAL: u16 = 0x14;
    pub const ESCAPE: u16 = 0x1B;
    pub const SPACE: u16 = 0x20;
    pub const PRIOR: u16 = 0x21;
    pub const NEXT: u16 = 0x22;
    pub const END: u16 = 0x23;
    pub const HOME: u16 = 0x24;
    pub const LEFT: u16 = 0x25;
    pub const UP: u16 = 0x26;
    pub const RIGHT: u16 = 0x27;
    pub const DOWN: u16 = 0x28;
    pub const SELECT: u16 = 0x29;
    pub const EXECUTE: u16 = 0x2B;
    pub const SNAPSHOT: u16 = 0x2C;
    pub const INSERT: u16 = 0x2D;
    pub const DELETE: u16 = 0x2E;
    pub const HELP: u16 = 0x2F;
    pub const KEY_0: u16 = 0x30;
    pub const KEY_A: u16 = 0x41;
    pub const LWIN: u16 = 0x5B;
    pub const RWIN: u16 = 0x5C;
    pub const APPS: u16 = 0x5D;
    pub const SLEEP: u16 = 0x5F;
    pub const NUMPAD0: u16 = 0x60;
    pub const MULTIPLY: u16 = 0x6A;
    pub const ADD: u16 = 0x6B;
    pub const SEPARATOR: u16 = 0x6C;
    pub const SUBTRACT: u16 = 0x6D;
    pub const DECIMAL: u16 = 0x6E;
    pub const DIVIDE: u16 = 0x6F;
    pub const F1: u16 = 0x70;
    pub const NUMLOCK: u16 = 0x90;
    pub const SCROLL: u16 = 0x91;
    pub const LSHIFT: u16 = 0xA0;
    pub const RSHIFT: u16 = 0xA1;
    pub const LCONTROL: u16 = 0xA2;
    pub const RCONTROL: u16 = 0xA3;
    pub const LMENU: u16 = 0xA4;
    pub const RMENU: u16 = 0xA5;
    pub const BROWSER_BACK: u16 = 0xA6;
    pub const BROWSER_FORWARD: u16 = 0xA7;
    pub const BROWSER_REFRESH: u16 = 0xA8;
    pub const BROWSER_STOP: u16 = 0xA9;
    pub const BROWSER_SEARCH: u16 = 0xAA;
    pub const BROWSER_FAVORITES: u16 = 0xAB;
    pub const BROWSER_HOME: u16 = 0xAC;
    pub const VOLUME_MUTE: u16 = 0xAD;
    pub const VOLUME_DOWN: u16 = 0xAE;
    pub const VOLUME_UP: u16 = 0xAF;
    pub const MEDIA_NEXT_TRACK: u16 = 0xB0;
    pub const MEDIA_PREV_TRACK: u16 = 0xB1;
    pub const MEDIA_STOP: u16 = 0xB2;
    pub const MEDIA_PLAY_PAUSE: u16 = 0xB3;
    pub const LAUNCH_MAIL: u16 = 0xB4;
    pub const LAUNCH_MEDIA_SELECT: u16 = 0xB5;
    pub const LAUNCH_APP1: u16 = 0xB6;
    pub const LAUNCH_APP2: u16 = 0xB7;
    /// Tessera's own codes, unassigned in Windows (see `tessera_core::keys`).
    pub const BRIGHTNESS_DOWN: u16 = tessera_core::keys::VK_BRIGHTNESS_DOWN;
    pub const BRIGHTNESS_UP: u16 = tessera_core::keys::VK_BRIGHTNESS_UP;
    pub const MIC_MUTE: u16 = tessera_core::keys::VK_MIC_MUTE;
    /// `;:` on a US keyboard.
    pub const OEM_1: u16 = 0xBA;
    /// The key Windows calls `+` (`=+` on a US keyboard).
    pub const OEM_PLUS: u16 = 0xBB;
    pub const OEM_COMMA: u16 = 0xBC;
    pub const OEM_MINUS: u16 = 0xBD;
    pub const OEM_PERIOD: u16 = 0xBE;
    /// `/?` on a US keyboard.
    pub const OEM_2: u16 = 0xBF;
    /// `` `~ `` on a US keyboard.
    pub const OEM_3: u16 = 0xC0;
    /// `[{` on a US keyboard.
    pub const OEM_4: u16 = 0xDB;
    /// `\|` on a US keyboard.
    pub const OEM_5: u16 = 0xDC;
    /// `]}` on a US keyboard.
    pub const OEM_6: u16 = 0xDD;
    /// `'"` on a US keyboard.
    pub const OEM_7: u16 = 0xDE;
    /// Varies by keyboard; no key of a US keyboard, so no keysym here.
    pub const OEM_8: u16 = 0xDF;
    /// The extra key of ISO keyboards next to the left Shift (`<>|`).
    pub const OEM_102: u16 = 0xE2;
}

/// The xkb keysyms used here, by their names in `xkbcommon-keysyms.h`
/// (`XKB_KEY_<name>`) and X11's `keysymdef.h` / `XF86keysym.h`.
pub mod sym {
    pub const SPACE: u32 = 0x0020;
    pub const APOSTROPHE: u32 = 0x0027;
    pub const PLUS: u32 = 0x002b;
    pub const COMMA: u32 = 0x002c;
    pub const MINUS: u32 = 0x002d;
    pub const PERIOD: u32 = 0x002e;
    pub const SLASH: u32 = 0x002f;
    /// `0`; `1` to `9` follow.
    pub const KEY_0: u32 = 0x0030;
    pub const SEMICOLON: u32 = 0x003b;
    pub const LESS: u32 = 0x003c;
    pub const EQUAL: u32 = 0x003d;
    /// `A`; `B` to `Z` follow.
    pub const UPPER_A: u32 = 0x0041;
    pub const BRACKETLEFT: u32 = 0x005b;
    pub const BACKSLASH: u32 = 0x005c;
    pub const BRACKETRIGHT: u32 = 0x005d;
    pub const GRAVE: u32 = 0x0060;
    /// `a`; `b` to `z` follow.
    pub const LOWER_A: u32 = 0x0061;

    pub const ISO_LEVEL3_SHIFT: u32 = 0xfe03;
    /// Shift+Tab.
    pub const ISO_LEFT_TAB: u32 = 0xfe20;
    pub const DEAD_GRAVE: u32 = 0xfe50;
    pub const DEAD_ACUTE: u32 = 0xfe51;
    pub const DEAD_CIRCUMFLEX: u32 = 0xfe52;
    pub const DEAD_TILDE: u32 = 0xfe53;
    pub const DEAD_MACRON: u32 = 0xfe54;
    pub const DEAD_BREVE: u32 = 0xfe55;
    pub const DEAD_ABOVEDOT: u32 = 0xfe56;
    pub const DEAD_DIAERESIS: u32 = 0xfe57;
    pub const DEAD_ABOVERING: u32 = 0xfe58;
    pub const DEAD_DOUBLEACUTE: u32 = 0xfe59;
    pub const DEAD_CARON: u32 = 0xfe5a;
    pub const DEAD_CEDILLA: u32 = 0xfe5b;
    pub const DEAD_OGONEK: u32 = 0xfe5c;

    pub const BACKSPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const CLEAR: u32 = 0xff0b;
    pub const RETURN: u32 = 0xff0d;
    pub const PAUSE: u32 = 0xff13;
    pub const SCROLL_LOCK: u32 = 0xff14;
    /// Alt+Print.
    pub const SYS_REQ: u32 = 0xff15;
    pub const ESCAPE: u32 = 0xff1b;
    pub const HOME: u32 = 0xff50;
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    /// Page Up.
    pub const PRIOR: u32 = 0xff55;
    /// Page Down.
    pub const NEXT: u32 = 0xff56;
    pub const END: u32 = 0xff57;
    pub const SELECT: u32 = 0xff60;
    /// Print Screen.
    pub const PRINT: u32 = 0xff61;
    pub const EXECUTE: u32 = 0xff62;
    pub const INSERT: u32 = 0xff63;
    /// The context menu key.
    pub const MENU: u32 = 0xff67;
    pub const HELP: u32 = 0xff6a;
    /// Ctrl+Pause.
    pub const BREAK: u32 = 0xff6b;
    pub const NUM_LOCK: u32 = 0xff7f;
    pub const KP_ENTER: u32 = 0xff8d;
    pub const KP_HOME: u32 = 0xff95;
    pub const KP_LEFT: u32 = 0xff96;
    pub const KP_UP: u32 = 0xff97;
    pub const KP_RIGHT: u32 = 0xff98;
    pub const KP_DOWN: u32 = 0xff99;
    pub const KP_PRIOR: u32 = 0xff9a;
    pub const KP_NEXT: u32 = 0xff9b;
    pub const KP_END: u32 = 0xff9c;
    /// Number pad 5 without NumLock.
    pub const KP_BEGIN: u32 = 0xff9d;
    pub const KP_INSERT: u32 = 0xff9e;
    pub const KP_DELETE: u32 = 0xff9f;
    pub const KP_MULTIPLY: u32 = 0xffaa;
    pub const KP_ADD: u32 = 0xffab;
    pub const KP_SEPARATOR: u32 = 0xffac;
    pub const KP_SUBTRACT: u32 = 0xffad;
    pub const KP_DECIMAL: u32 = 0xffae;
    pub const KP_DIVIDE: u32 = 0xffaf;
    /// `KP_0`; `KP_1` to `KP_9` follow.
    pub const KP_0: u32 = 0xffb0;
    /// `F1`; `F2` to `F35` follow.
    pub const F1: u32 = 0xffbe;
    pub const SHIFT_L: u32 = 0xffe1;
    pub const SHIFT_R: u32 = 0xffe2;
    pub const CONTROL_L: u32 = 0xffe3;
    pub const CONTROL_R: u32 = 0xffe4;
    pub const CAPS_LOCK: u32 = 0xffe5;
    pub const ALT_L: u32 = 0xffe9;
    pub const ALT_R: u32 = 0xffea;
    pub const SUPER_L: u32 = 0xffeb;
    pub const SUPER_R: u32 = 0xffec;
    pub const DELETE: u32 = 0xffff;

    pub const XF86_MON_BRIGHTNESS_UP: u32 = 0x1008_ff02;
    pub const XF86_MON_BRIGHTNESS_DOWN: u32 = 0x1008_ff03;
    pub const XF86_AUDIO_LOWER_VOLUME: u32 = 0x1008_ff11;
    pub const XF86_AUDIO_MUTE: u32 = 0x1008_ff12;
    pub const XF86_AUDIO_RAISE_VOLUME: u32 = 0x1008_ff13;
    pub const XF86_AUDIO_PLAY: u32 = 0x1008_ff14;
    pub const XF86_AUDIO_STOP: u32 = 0x1008_ff15;
    pub const XF86_AUDIO_PREV: u32 = 0x1008_ff16;
    pub const XF86_AUDIO_NEXT: u32 = 0x1008_ff17;
    pub const XF86_HOME_PAGE: u32 = 0x1008_ff18;
    pub const XF86_MAIL: u32 = 0x1008_ff19;
    pub const XF86_SEARCH: u32 = 0x1008_ff1b;
    pub const XF86_CALCULATOR: u32 = 0x1008_ff1d;
    pub const XF86_BACK: u32 = 0x1008_ff26;
    pub const XF86_FORWARD: u32 = 0x1008_ff27;
    pub const XF86_STOP: u32 = 0x1008_ff28;
    pub const XF86_REFRESH: u32 = 0x1008_ff29;
    pub const XF86_SLEEP: u32 = 0x1008_ff2f;
    pub const XF86_FAVORITES: u32 = 0x1008_ff30;
    pub const XF86_AUDIO_PAUSE: u32 = 0x1008_ff31;
    pub const XF86_AUDIO_MEDIA: u32 = 0x1008_ff32;
    pub const XF86_MY_COMPUTER: u32 = 0x1008_ff33;
    pub const XF86_RELOAD: u32 = 0x1008_ff73;
    pub const XF86_AUDIO_MIC_MUTE: u32 = 0x1008_ffb2;

    /// Offset of the keysyms of Unicode characters without a legacy keysym.
    pub const UNICODE_OFFSET: u32 = 0x0100_0000;
}

/// Keysyms of the keys that are no ranges, by virtual-key code. The first
/// keysym is the key's own; the others are the same key in another state
/// (the number pad without NumLock, a modifier held) or on another common
/// layout, which Windows reports as the same virtual-key code. No keysym
/// appears twice, so the table also translates back.
const TABLE: &[(u16, &[u32])] = &[
    (vk::CANCEL, &[sym::BREAK]),
    (vk::BACK, &[sym::BACKSPACE]),
    (vk::TAB, &[sym::TAB, sym::ISO_LEFT_TAB]),
    (vk::CLEAR, &[sym::CLEAR, sym::KP_BEGIN]),
    (vk::RETURN, &[sym::RETURN, sym::KP_ENTER]),
    (vk::PAUSE, &[sym::PAUSE]),
    (vk::CAPITAL, &[sym::CAPS_LOCK]),
    (vk::ESCAPE, &[sym::ESCAPE]),
    (vk::SPACE, &[sym::SPACE]),
    (vk::PRIOR, &[sym::PRIOR, sym::KP_PRIOR]),
    (vk::NEXT, &[sym::NEXT, sym::KP_NEXT]),
    (vk::END, &[sym::END, sym::KP_END]),
    (vk::HOME, &[sym::HOME, sym::KP_HOME]),
    (vk::LEFT, &[sym::LEFT, sym::KP_LEFT]),
    (vk::UP, &[sym::UP, sym::KP_UP]),
    (vk::RIGHT, &[sym::RIGHT, sym::KP_RIGHT]),
    (vk::DOWN, &[sym::DOWN, sym::KP_DOWN]),
    (vk::SELECT, &[sym::SELECT]),
    (vk::EXECUTE, &[sym::EXECUTE]),
    (vk::SNAPSHOT, &[sym::PRINT, sym::SYS_REQ]),
    (vk::INSERT, &[sym::INSERT, sym::KP_INSERT]),
    (vk::DELETE, &[sym::DELETE, sym::KP_DELETE]),
    (vk::HELP, &[sym::HELP]),
    (vk::LWIN, &[sym::SUPER_L]),
    (vk::RWIN, &[sym::SUPER_R]),
    (vk::APPS, &[sym::MENU]),
    (vk::SLEEP, &[sym::XF86_SLEEP]),
    (vk::MULTIPLY, &[sym::KP_MULTIPLY]),
    (vk::ADD, &[sym::KP_ADD]),
    (vk::SEPARATOR, &[sym::KP_SEPARATOR]),
    (vk::SUBTRACT, &[sym::KP_SUBTRACT]),
    (vk::DECIMAL, &[sym::KP_DECIMAL]),
    (vk::DIVIDE, &[sym::KP_DIVIDE]),
    (vk::NUMLOCK, &[sym::NUM_LOCK]),
    (vk::SCROLL, &[sym::SCROLL_LOCK]),
    (vk::LSHIFT, &[sym::SHIFT_L]),
    (vk::RSHIFT, &[sym::SHIFT_R]),
    (vk::LCONTROL, &[sym::CONTROL_L]),
    (vk::RCONTROL, &[sym::CONTROL_R]),
    (vk::LMENU, &[sym::ALT_L]),
    // AltGr, which Windows reports as the right Alt.
    (vk::RMENU, &[sym::ALT_R, sym::ISO_LEVEL3_SHIFT]),
    (vk::BROWSER_BACK, &[sym::XF86_BACK]),
    (vk::BROWSER_FORWARD, &[sym::XF86_FORWARD]),
    // The refresh key is `XF86Reload` in xkeyboard-config.
    (vk::BROWSER_REFRESH, &[sym::XF86_RELOAD, sym::XF86_REFRESH]),
    (vk::BROWSER_STOP, &[sym::XF86_STOP]),
    (vk::BROWSER_SEARCH, &[sym::XF86_SEARCH]),
    (vk::BROWSER_FAVORITES, &[sym::XF86_FAVORITES]),
    (vk::BROWSER_HOME, &[sym::XF86_HOME_PAGE]),
    (vk::VOLUME_MUTE, &[sym::XF86_AUDIO_MUTE]),
    (vk::VOLUME_DOWN, &[sym::XF86_AUDIO_LOWER_VOLUME]),
    (vk::VOLUME_UP, &[sym::XF86_AUDIO_RAISE_VOLUME]),
    (vk::MEDIA_NEXT_TRACK, &[sym::XF86_AUDIO_NEXT]),
    (vk::MEDIA_PREV_TRACK, &[sym::XF86_AUDIO_PREV]),
    (vk::MEDIA_STOP, &[sym::XF86_AUDIO_STOP]),
    (
        vk::MEDIA_PLAY_PAUSE,
        &[sym::XF86_AUDIO_PLAY, sym::XF86_AUDIO_PAUSE],
    ),
    (vk::LAUNCH_MAIL, &[sym::XF86_MAIL]),
    (vk::LAUNCH_MEDIA_SELECT, &[sym::XF86_AUDIO_MEDIA]),
    (vk::LAUNCH_APP1, &[sym::XF86_MY_COMPUTER]),
    (vk::LAUNCH_APP2, &[sym::XF86_CALCULATOR]),
    (vk::BRIGHTNESS_DOWN, &[sym::XF86_MON_BRIGHTNESS_DOWN]),
    (vk::BRIGHTNESS_UP, &[sym::XF86_MON_BRIGHTNESS_UP]),
    (vk::MIC_MUTE, &[sym::XF86_AUDIO_MIC_MUTE]),
    (vk::OEM_1, &[sym::SEMICOLON]),
    // `=` is the unshifted key on a US layout, `+` on a German one.
    (vk::OEM_PLUS, &[sym::EQUAL, sym::PLUS]),
    (vk::OEM_COMMA, &[sym::COMMA]),
    (vk::OEM_MINUS, &[sym::MINUS]),
    (vk::OEM_PERIOD, &[sym::PERIOD]),
    (vk::OEM_2, &[sym::SLASH]),
    (vk::OEM_3, &[sym::GRAVE]),
    (vk::OEM_4, &[sym::BRACKETLEFT]),
    (vk::OEM_5, &[sym::BACKSLASH]),
    (vk::OEM_6, &[sym::BRACKETRIGHT]),
    (vk::OEM_7, &[sym::APOSTROPHE]),
    (vk::OEM_102, &[sym::LESS]),
];

/// Characters that a dead key of some common layout types, with its
/// keysym: on a German keyboard the `^` key is `dead_circumflex`, so a
/// binding of `win+alt+^` must bind that, too.
const DEAD_KEYS: &[(char, u32)] = &[
    ('`', sym::DEAD_GRAVE),
    ('´', sym::DEAD_ACUTE),
    // US international: the apostrophe and quote keys are dead keys.
    ('\'', sym::DEAD_ACUTE),
    ('^', sym::DEAD_CIRCUMFLEX),
    ('~', sym::DEAD_TILDE),
    ('¯', sym::DEAD_MACRON),
    ('˘', sym::DEAD_BREVE),
    ('˙', sym::DEAD_ABOVEDOT),
    ('¨', sym::DEAD_DIAERESIS),
    ('"', sym::DEAD_DIAERESIS),
    ('˚', sym::DEAD_ABOVERING),
    ('˝', sym::DEAD_DOUBLEACUTE),
    ('ˇ', sym::DEAD_CARON),
    ('¸', sym::DEAD_CEDILLA),
    ('˛', sym::DEAD_OGONEK),
];

/// All keysyms a binding of `key` needs, its own first (see the module
/// documentation); empty if the key has none (`oem8`, unknown codes,
/// control characters). The backend creates one `river_xkb_binding_v1`
/// per keysym, all with the same modifiers.
pub fn keysyms_for(key: Key) -> Vec<u32> {
    match key {
        Key::Vk(code) => vk_keysyms(code),
        Key::Char(c) => char_keysyms(c),
    }
}

/// The keysym of `key` (the first of [`keysyms_for`]).
pub fn keysym_for(key: Key) -> Option<u32> {
    keysyms_for(key).first().copied()
}

fn vk_keysyms(code: u16) -> Vec<u32> {
    let offset = |base: u16| u32::from(code - base);
    match code {
        0x30..=0x39 => vec![sym::KEY_0 + offset(vk::KEY_0)],
        0x41..=0x5A => vec![sym::LOWER_A + offset(vk::KEY_A)],
        0x60..=0x69 => vec![sym::KP_0 + offset(vk::NUMPAD0)],
        0x70..=0x87 => vec![sym::F1 + offset(vk::F1)],
        _ => TABLE
            .iter()
            .find(|(c, _)| *c == code)
            .map(|(_, syms)| syms.to_vec())
            .unwrap_or_default(),
    }
}

fn char_keysyms(c: char) -> Vec<u32> {
    let Some(own) = keysym_for_char(c) else {
        return Vec::new();
    };
    let mut syms = vec![own];
    let unicode = sym::UNICODE_OFFSET + u32::from(c);
    if own != unicode && u32::from(c) > 0xff {
        syms.push(unicode);
    }
    syms.extend(DEAD_KEYS.iter().filter(|(d, _)| *d == c).map(|(_, s)| *s));
    syms
}

/// The keysym of a character, as `xkb_utf32_to_keysym` gives it: Latin-1
/// characters are their code point, others their legacy keysym if they
/// have one, else `0x01000000 + code point`. `None` for control
/// characters, which name no key here.
pub fn keysym_for_char(c: char) -> Option<u32> {
    let code = u32::from(c);
    match code {
        0x00..=0x1f | 0x7f..=0x9f => None,
        0x20..=0xff => Some(code),
        _ => Some(
            LEGACY
                .binary_search_by_key(&code, |&(unicode, _)| unicode)
                .map_or(sym::UNICODE_OFFSET + code, |i| LEGACY[i].1),
        ),
    }
}

/// The character a keysym types, the reverse of [`keysym_for_char`]; dead
/// keys give their spacing character (`dead_circumflex` → `^`). `None` for
/// keys that type no character (Escape, F1, Shift ...).
pub fn char_for_keysym(keysym: u32) -> Option<char> {
    let code = match keysym {
        0x20..=0x7e | 0xa0..=0xff => keysym,
        0x0100_0100..=0x0110_ffff => keysym - sym::UNICODE_OFFSET,
        _ => DEAD_KEYS
            .iter()
            .find(|(_, s)| *s == keysym)
            .map(|(c, _)| u32::from(*c))
            .or_else(|| {
                LEGACY
                    .iter()
                    .find(|(_, s)| *s == keysym)
                    .map(|(unicode, _)| *unicode)
            })?,
    };
    char::from_u32(code).filter(|c| !c.is_control())
}

/// The virtual-key code of a keysym, the reverse of [`keysyms_for`] for
/// [`Key::Vk`]: every keysym of the table, letters in either case (a key
/// pressed with Shift may arrive translated, `H` rather than `h`). `None`
/// for keysyms that only characters have (`asciicircum`, `adiaeresis`).
pub fn vk_for_keysym(keysym: u32) -> Option<u16> {
    let in_range = |first: u32, count: u32, base: u16| {
        (first..first + count)
            .contains(&keysym)
            .then(|| base + (keysym - first) as u16)
    };
    in_range(sym::KEY_0, 10, vk::KEY_0)
        .or_else(|| in_range(sym::LOWER_A, 26, vk::KEY_A))
        .or_else(|| in_range(sym::UPPER_A, 26, vk::KEY_A))
        .or_else(|| in_range(sym::KP_0, 10, vk::NUMPAD0))
        .or_else(|| in_range(sym::F1, 24, vk::F1))
        .or_else(|| {
            TABLE
                .iter()
                .find(|(_, syms)| syms.contains(&keysym))
                .map(|(code, _)| *code)
        })
}

/// River's modifier mask for a binding with `mods`: Win is Super (mod4),
/// Alt is mod1.
pub fn river_modifiers(mods: Modifiers) -> u32 {
    [
        (Modifiers::WIN, modifier::MOD4),
        (Modifiers::CTRL, modifier::CTRL),
        (Modifiers::ALT, modifier::MOD1),
        (Modifiers::SHIFT, modifier::SHIFT),
    ]
    .into_iter()
    .filter(|(m, _)| mods.contains(*m))
    .fold(0, |mask, (_, bit)| mask | bit)
}

/// Tessera's modifiers in a river modifier mask (e.g. of
/// `river_xkb_bindings_seat_v1.modifiers_update`). Caps Lock and NumLock
/// are states, not modifiers; mod3 and mod5 (AltGr on most layouts) have
/// no counterpart and are left out, too: on Windows AltGr counts as
/// Ctrl+Alt, which would make it trigger bindings it never meant.
pub fn modifiers_from_river(mask: u32) -> Modifiers {
    [
        (modifier::MOD4, Modifiers::WIN),
        (modifier::CTRL, Modifiers::CTRL),
        (modifier::MOD1, Modifiers::ALT),
        (modifier::SHIFT, Modifiers::SHIFT),
    ]
    .into_iter()
    .filter(|(bit, _)| mask & bit != 0)
    .fold(Modifiers::NONE, |mods, (_, m)| mods | m)
}

/// A key pressed while capturing for the window hints, as the hook on
/// Windows reports it (`HookEvent::Key { vk, mods }`): virtual-key code and
/// modifiers from river's keysym and modifier mask. `None` for a keysym
/// without a virtual-key code.
pub fn capture_key(keysym: u32, mask: u32) -> Option<(u16, Modifiers)> {
    Some((vk_for_keysym(keysym)?, modifiers_from_river(mask)))
}

/// Legacy keysyms of characters beyond Latin-1, as `(code point, keysym)`
/// sorted by code point: the keysyms of X11's `keysymdef.h` that map
/// exactly to a character (`/* U+xxxx ... */`, not in brackets or
/// parentheses), the lowest where several do. Generated from
/// `keysymdef.h`; keymaps use these for e.g. Polish, Czech, Cyrillic or
/// Greek letters.
#[rustfmt::skip]
const LEGACY: &[(u32, u32)] = &[
    (0x0100, 0x03c0), (0x0101, 0x03e0), (0x0102, 0x01c3), (0x0103, 0x01e3), (0x0104, 0x01a1), (0x0105, 0x01b1),
    (0x0106, 0x01c6), (0x0107, 0x01e6), (0x0108, 0x02c6), (0x0109, 0x02e6), (0x010a, 0x02c5), (0x010b, 0x02e5),
    (0x010c, 0x01c8), (0x010d, 0x01e8), (0x010e, 0x01cf), (0x010f, 0x01ef), (0x0110, 0x01d0), (0x0111, 0x01f0),
    (0x0112, 0x03aa), (0x0113, 0x03ba), (0x0116, 0x03cc), (0x0117, 0x03ec), (0x0118, 0x01ca), (0x0119, 0x01ea),
    (0x011a, 0x01cc), (0x011b, 0x01ec), (0x011c, 0x02d8), (0x011d, 0x02f8), (0x011e, 0x02ab), (0x011f, 0x02bb),
    (0x0120, 0x02d5), (0x0121, 0x02f5), (0x0122, 0x03ab), (0x0123, 0x03bb), (0x0124, 0x02a6), (0x0125, 0x02b6),
    (0x0126, 0x02a1), (0x0127, 0x02b1), (0x0128, 0x03a5), (0x0129, 0x03b5), (0x012a, 0x03cf), (0x012b, 0x03ef),
    (0x012e, 0x03c7), (0x012f, 0x03e7), (0x0130, 0x02a9), (0x0131, 0x02b9), (0x0134, 0x02ac), (0x0135, 0x02bc),
    (0x0136, 0x03d3), (0x0137, 0x03f3), (0x0138, 0x03a2), (0x0139, 0x01c5), (0x013a, 0x01e5), (0x013b, 0x03a6),
    (0x013c, 0x03b6), (0x013d, 0x01a5), (0x013e, 0x01b5), (0x0141, 0x01a3), (0x0142, 0x01b3), (0x0143, 0x01d1),
    (0x0144, 0x01f1), (0x0145, 0x03d1), (0x0146, 0x03f1), (0x0147, 0x01d2), (0x0148, 0x01f2), (0x014a, 0x03bd),
    (0x014b, 0x03bf), (0x014c, 0x03d2), (0x014d, 0x03f2), (0x0150, 0x01d5), (0x0151, 0x01f5), (0x0152, 0x13bc),
    (0x0153, 0x13bd), (0x0154, 0x01c0), (0x0155, 0x01e0), (0x0156, 0x03a3), (0x0157, 0x03b3), (0x0158, 0x01d8),
    (0x0159, 0x01f8), (0x015a, 0x01a6), (0x015b, 0x01b6), (0x015c, 0x02de), (0x015d, 0x02fe), (0x015e, 0x01aa),
    (0x015f, 0x01ba), (0x0160, 0x01a9), (0x0161, 0x01b9), (0x0162, 0x01de), (0x0163, 0x01fe), (0x0164, 0x01ab),
    (0x0165, 0x01bb), (0x0166, 0x03ac), (0x0167, 0x03bc), (0x0168, 0x03dd), (0x0169, 0x03fd), (0x016a, 0x03de),
    (0x016b, 0x03fe), (0x016c, 0x02dd), (0x016d, 0x02fd), (0x016e, 0x01d9), (0x016f, 0x01f9), (0x0170, 0x01db),
    (0x0171, 0x01fb), (0x0172, 0x03d9), (0x0173, 0x03f9), (0x0178, 0x13be), (0x0179, 0x01ac), (0x017a, 0x01bc),
    (0x017b, 0x01af), (0x017c, 0x01bf), (0x017d, 0x01ae), (0x017e, 0x01be), (0x0192, 0x08f6), (0x02c7, 0x01b7),
    (0x02d8, 0x01a2), (0x02d9, 0x01ff), (0x02db, 0x01b2), (0x02dd, 0x01bd), (0x0385, 0x07ae), (0x0386, 0x07a1),
    (0x0388, 0x07a2), (0x0389, 0x07a3), (0x038a, 0x07a4), (0x038c, 0x07a7), (0x038e, 0x07a8), (0x038f, 0x07ab),
    (0x0390, 0x07b6), (0x0391, 0x07c1), (0x0392, 0x07c2), (0x0393, 0x07c3), (0x0394, 0x07c4), (0x0395, 0x07c5),
    (0x0396, 0x07c6), (0x0397, 0x07c7), (0x0398, 0x07c8), (0x0399, 0x07c9), (0x039a, 0x07ca), (0x039b, 0x07cb),
    (0x039c, 0x07cc), (0x039d, 0x07cd), (0x039e, 0x07ce), (0x039f, 0x07cf), (0x03a0, 0x07d0), (0x03a1, 0x07d1),
    (0x03a3, 0x07d2), (0x03a4, 0x07d4), (0x03a5, 0x07d5), (0x03a6, 0x07d6), (0x03a7, 0x07d7), (0x03a8, 0x07d8),
    (0x03a9, 0x07d9), (0x03aa, 0x07a5), (0x03ab, 0x07a9), (0x03ac, 0x07b1), (0x03ad, 0x07b2), (0x03ae, 0x07b3),
    (0x03af, 0x07b4), (0x03b0, 0x07ba), (0x03b1, 0x07e1), (0x03b2, 0x07e2), (0x03b3, 0x07e3), (0x03b4, 0x07e4),
    (0x03b5, 0x07e5), (0x03b6, 0x07e6), (0x03b7, 0x07e7), (0x03b8, 0x07e8), (0x03b9, 0x07e9), (0x03ba, 0x07ea),
    (0x03bb, 0x07eb), (0x03bc, 0x07ec), (0x03bd, 0x07ed), (0x03be, 0x07ee), (0x03bf, 0x07ef), (0x03c0, 0x07f0),
    (0x03c1, 0x07f1), (0x03c2, 0x07f3), (0x03c3, 0x07f2), (0x03c4, 0x07f4), (0x03c5, 0x07f5), (0x03c6, 0x07f6),
    (0x03c7, 0x07f7), (0x03c8, 0x07f8), (0x03c9, 0x07f9), (0x03ca, 0x07b5), (0x03cb, 0x07b9), (0x03cc, 0x07b7),
    (0x03cd, 0x07b8), (0x03ce, 0x07bb), (0x0401, 0x06b3), (0x0402, 0x06b1), (0x0403, 0x06b2), (0x0404, 0x06b4),
    (0x0405, 0x06b5), (0x0406, 0x06b6), (0x0407, 0x06b7), (0x0408, 0x06b8), (0x0409, 0x06b9), (0x040a, 0x06ba),
    (0x040b, 0x06bb), (0x040c, 0x06bc), (0x040e, 0x06be), (0x040f, 0x06bf), (0x0410, 0x06e1), (0x0411, 0x06e2),
    (0x0412, 0x06f7), (0x0413, 0x06e7), (0x0414, 0x06e4), (0x0415, 0x06e5), (0x0416, 0x06f6), (0x0417, 0x06fa),
    (0x0418, 0x06e9), (0x0419, 0x06ea), (0x041a, 0x06eb), (0x041b, 0x06ec), (0x041c, 0x06ed), (0x041d, 0x06ee),
    (0x041e, 0x06ef), (0x041f, 0x06f0), (0x0420, 0x06f2), (0x0421, 0x06f3), (0x0422, 0x06f4), (0x0423, 0x06f5),
    (0x0424, 0x06e6), (0x0425, 0x06e8), (0x0426, 0x06e3), (0x0427, 0x06fe), (0x0428, 0x06fb), (0x0429, 0x06fd),
    (0x042a, 0x06ff), (0x042b, 0x06f9), (0x042c, 0x06f8), (0x042d, 0x06fc), (0x042e, 0x06e0), (0x042f, 0x06f1),
    (0x0430, 0x06c1), (0x0431, 0x06c2), (0x0432, 0x06d7), (0x0433, 0x06c7), (0x0434, 0x06c4), (0x0435, 0x06c5),
    (0x0436, 0x06d6), (0x0437, 0x06da), (0x0438, 0x06c9), (0x0439, 0x06ca), (0x043a, 0x06cb), (0x043b, 0x06cc),
    (0x043c, 0x06cd), (0x043d, 0x06ce), (0x043e, 0x06cf), (0x043f, 0x06d0), (0x0440, 0x06d2), (0x0441, 0x06d3),
    (0x0442, 0x06d4), (0x0443, 0x06d5), (0x0444, 0x06c6), (0x0445, 0x06c8), (0x0446, 0x06c3), (0x0447, 0x06de),
    (0x0448, 0x06db), (0x0449, 0x06dd), (0x044a, 0x06df), (0x044b, 0x06d9), (0x044c, 0x06d8), (0x044d, 0x06dc),
    (0x044e, 0x06c0), (0x044f, 0x06d1), (0x0451, 0x06a3), (0x0452, 0x06a1), (0x0453, 0x06a2), (0x0454, 0x06a4),
    (0x0455, 0x06a5), (0x0456, 0x06a6), (0x0457, 0x06a7), (0x0458, 0x06a8), (0x0459, 0x06a9), (0x045a, 0x06aa),
    (0x045b, 0x06ab), (0x045c, 0x06ac), (0x045e, 0x06ae), (0x045f, 0x06af), (0x0490, 0x06bd), (0x0491, 0x06ad),
    (0x05d0, 0x0ce0), (0x05d1, 0x0ce1), (0x05d2, 0x0ce2), (0x05d3, 0x0ce3), (0x05d4, 0x0ce4), (0x05d5, 0x0ce5),
    (0x05d6, 0x0ce6), (0x05d7, 0x0ce7), (0x05d8, 0x0ce8), (0x05d9, 0x0ce9), (0x05da, 0x0cea), (0x05db, 0x0ceb),
    (0x05dc, 0x0cec), (0x05dd, 0x0ced), (0x05de, 0x0cee), (0x05df, 0x0cef), (0x05e0, 0x0cf0), (0x05e1, 0x0cf1),
    (0x05e2, 0x0cf2), (0x05e3, 0x0cf3), (0x05e4, 0x0cf4), (0x05e5, 0x0cf5), (0x05e6, 0x0cf6), (0x05e7, 0x0cf7),
    (0x05e8, 0x0cf8), (0x05e9, 0x0cf9), (0x05ea, 0x0cfa), (0x060c, 0x05ac), (0x061b, 0x05bb), (0x061f, 0x05bf),
    (0x0621, 0x05c1), (0x0622, 0x05c2), (0x0623, 0x05c3), (0x0624, 0x05c4), (0x0625, 0x05c5), (0x0626, 0x05c6),
    (0x0627, 0x05c7), (0x0628, 0x05c8), (0x0629, 0x05c9), (0x062a, 0x05ca), (0x062b, 0x05cb), (0x062c, 0x05cc),
    (0x062d, 0x05cd), (0x062e, 0x05ce), (0x062f, 0x05cf), (0x0630, 0x05d0), (0x0631, 0x05d1), (0x0632, 0x05d2),
    (0x0633, 0x05d3), (0x0634, 0x05d4), (0x0635, 0x05d5), (0x0636, 0x05d6), (0x0637, 0x05d7), (0x0638, 0x05d8),
    (0x0639, 0x05d9), (0x063a, 0x05da), (0x0640, 0x05e0), (0x0641, 0x05e1), (0x0642, 0x05e2), (0x0643, 0x05e3),
    (0x0644, 0x05e4), (0x0645, 0x05e5), (0x0646, 0x05e6), (0x0647, 0x05e7), (0x0648, 0x05e8), (0x0649, 0x05e9),
    (0x064a, 0x05ea), (0x064b, 0x05eb), (0x064c, 0x05ec), (0x064d, 0x05ed), (0x064e, 0x05ee), (0x064f, 0x05ef),
    (0x0650, 0x05f0), (0x0651, 0x05f1), (0x0652, 0x05f2), (0x0e01, 0x0da1), (0x0e02, 0x0da2), (0x0e03, 0x0da3),
    (0x0e04, 0x0da4), (0x0e05, 0x0da5), (0x0e06, 0x0da6), (0x0e07, 0x0da7), (0x0e08, 0x0da8), (0x0e09, 0x0da9),
    (0x0e0a, 0x0daa), (0x0e0b, 0x0dab), (0x0e0c, 0x0dac), (0x0e0d, 0x0dad), (0x0e0e, 0x0dae), (0x0e0f, 0x0daf),
    (0x0e10, 0x0db0), (0x0e11, 0x0db1), (0x0e12, 0x0db2), (0x0e13, 0x0db3), (0x0e14, 0x0db4), (0x0e15, 0x0db5),
    (0x0e16, 0x0db6), (0x0e17, 0x0db7), (0x0e18, 0x0db8), (0x0e19, 0x0db9), (0x0e1a, 0x0dba), (0x0e1b, 0x0dbb),
    (0x0e1c, 0x0dbc), (0x0e1d, 0x0dbd), (0x0e1e, 0x0dbe), (0x0e1f, 0x0dbf), (0x0e20, 0x0dc0), (0x0e21, 0x0dc1),
    (0x0e22, 0x0dc2), (0x0e23, 0x0dc3), (0x0e24, 0x0dc4), (0x0e25, 0x0dc5), (0x0e26, 0x0dc6), (0x0e27, 0x0dc7),
    (0x0e28, 0x0dc8), (0x0e29, 0x0dc9), (0x0e2a, 0x0dca), (0x0e2b, 0x0dcb), (0x0e2c, 0x0dcc), (0x0e2d, 0x0dcd),
    (0x0e2e, 0x0dce), (0x0e2f, 0x0dcf), (0x0e30, 0x0dd0), (0x0e31, 0x0dd1), (0x0e32, 0x0dd2), (0x0e33, 0x0dd3),
    (0x0e34, 0x0dd4), (0x0e35, 0x0dd5), (0x0e36, 0x0dd6), (0x0e37, 0x0dd7), (0x0e38, 0x0dd8), (0x0e39, 0x0dd9),
    (0x0e3a, 0x0dda), (0x0e3f, 0x0ddf), (0x0e40, 0x0de0), (0x0e41, 0x0de1), (0x0e42, 0x0de2), (0x0e43, 0x0de3),
    (0x0e44, 0x0de4), (0x0e45, 0x0de5), (0x0e46, 0x0de6), (0x0e47, 0x0de7), (0x0e48, 0x0de8), (0x0e49, 0x0de9),
    (0x0e4a, 0x0dea), (0x0e4b, 0x0deb), (0x0e4c, 0x0dec), (0x0e4d, 0x0ded), (0x0e50, 0x0df0), (0x0e51, 0x0df1),
    (0x0e52, 0x0df2), (0x0e53, 0x0df3), (0x0e54, 0x0df4), (0x0e55, 0x0df5), (0x0e56, 0x0df6), (0x0e57, 0x0df7),
    (0x0e58, 0x0df8), (0x0e59, 0x0df9), (0x11a8, 0x0ed4), (0x11a9, 0x0ed5), (0x11aa, 0x0ed6), (0x11ab, 0x0ed7),
    (0x11ac, 0x0ed8), (0x11ad, 0x0ed9), (0x11ae, 0x0eda), (0x11af, 0x0edb), (0x11b0, 0x0edc), (0x11b1, 0x0edd),
    (0x11b2, 0x0ede), (0x11b3, 0x0edf), (0x11b4, 0x0ee0), (0x11b5, 0x0ee1), (0x11b6, 0x0ee2), (0x11b7, 0x0ee3),
    (0x11b8, 0x0ee4), (0x11b9, 0x0ee5), (0x11ba, 0x0ee6), (0x11bb, 0x0ee7), (0x11bc, 0x0ee8), (0x11bd, 0x0ee9),
    (0x11be, 0x0eea), (0x11bf, 0x0eeb), (0x11c0, 0x0eec), (0x11c1, 0x0eed), (0x11c2, 0x0eee), (0x11eb, 0x0ef8),
    (0x11f0, 0x0ef9), (0x11f9, 0x0efa), (0x2002, 0x0aa2), (0x2003, 0x0aa1), (0x2004, 0x0aa3), (0x2005, 0x0aa4),
    (0x2007, 0x0aa5), (0x2008, 0x0aa6), (0x2009, 0x0aa7), (0x200a, 0x0aa8), (0x2012, 0x0abb), (0x2013, 0x0aaa),
    (0x2014, 0x0aa9), (0x2015, 0x07af), (0x2017, 0x0cdf), (0x2018, 0x0ad0), (0x2019, 0x0ad1), (0x201a, 0x0afd),
    (0x201c, 0x0ad2), (0x201d, 0x0ad3), (0x201e, 0x0afe), (0x2020, 0x0af1), (0x2021, 0x0af2), (0x2025, 0x0aaf),
    (0x2026, 0x0aae), (0x2030, 0x0ad5), (0x2032, 0x0ad6), (0x2033, 0x0ad7), (0x2038, 0x0afc), (0x203e, 0x047e),
    (0x20ac, 0x20ac), (0x2105, 0x0ab8), (0x2116, 0x06b0), (0x2117, 0x0afb), (0x211e, 0x0ad4), (0x2122, 0x0ac9),
    (0x2153, 0x0ab0), (0x2154, 0x0ab1), (0x2155, 0x0ab2), (0x2156, 0x0ab3), (0x2157, 0x0ab4), (0x2158, 0x0ab5),
    (0x2159, 0x0ab6), (0x215a, 0x0ab7), (0x215b, 0x0ac3), (0x215c, 0x0ac4), (0x215d, 0x0ac5), (0x215e, 0x0ac6),
    (0x2190, 0x08fb), (0x2191, 0x08fc), (0x2192, 0x08fd), (0x2193, 0x08fe), (0x21d2, 0x08ce), (0x21d4, 0x08cd),
    (0x2202, 0x08ef), (0x2207, 0x08c5), (0x2218, 0x0bca), (0x221a, 0x08d6), (0x221d, 0x08c1), (0x221e, 0x08c2),
    (0x2227, 0x08de), (0x2228, 0x08df), (0x2229, 0x08dc), (0x222a, 0x08dd), (0x222b, 0x08bf), (0x2234, 0x08c0),
    (0x223c, 0x08c8), (0x2243, 0x08c9), (0x2260, 0x08bd), (0x2261, 0x08cf), (0x2264, 0x08bc), (0x2265, 0x08be),
    (0x2282, 0x08da), (0x2283, 0x08db), (0x22a2, 0x0bfc), (0x22a3, 0x0bdc), (0x22a4, 0x0bc2), (0x22a5, 0x0bce),
    (0x2308, 0x0bd3), (0x230a, 0x0bc4), (0x2315, 0x0afa), (0x2320, 0x08a4), (0x2321, 0x08a5), (0x2395, 0x0bcc),
    (0x239b, 0x08ab), (0x239d, 0x08ac), (0x239e, 0x08ad), (0x23a0, 0x08ae), (0x23a1, 0x08a7), (0x23a3, 0x08a8),
    (0x23a4, 0x08a9), (0x23a6, 0x08aa), (0x23a8, 0x08af), (0x23ac, 0x08b0), (0x23b7, 0x08a1), (0x23ba, 0x09ef),
    (0x23bb, 0x09f0), (0x23bc, 0x09f2), (0x23bd, 0x09f3), (0x2409, 0x09e2), (0x240a, 0x09e5), (0x240b, 0x09e9),
    (0x240c, 0x09e3), (0x240d, 0x09e4), (0x2424, 0x09e8), (0x2500, 0x09f1), (0x2502, 0x09f8), (0x250c, 0x09ec),
    (0x2510, 0x09eb), (0x2514, 0x09ed), (0x2518, 0x09ea), (0x251c, 0x09f4), (0x2524, 0x09f5), (0x252c, 0x09f7),
    (0x2534, 0x09f6), (0x253c, 0x09ee), (0x2592, 0x09e1), (0x25c6, 0x09e0), (0x25cb, 0x0bcf), (0x260e, 0x0af9),
    (0x2640, 0x0af8), (0x2642, 0x0af7), (0x2663, 0x0aec), (0x2665, 0x0aee), (0x2666, 0x0aed), (0x266d, 0x0af6),
    (0x266f, 0x0af5), (0x2713, 0x0af3), (0x2717, 0x0af4), (0x271d, 0x0ad9), (0x2720, 0x0af0), (0x3001, 0x04a4),
    (0x3002, 0x04a1), (0x300c, 0x04a2), (0x300d, 0x04a3), (0x309b, 0x04de), (0x309c, 0x04df), (0x30a1, 0x04a7),
    (0x30a2, 0x04b1), (0x30a3, 0x04a8), (0x30a4, 0x04b2), (0x30a5, 0x04a9), (0x30a6, 0x04b3), (0x30a7, 0x04aa),
    (0x30a8, 0x04b4), (0x30a9, 0x04ab), (0x30aa, 0x04b5), (0x30ab, 0x04b6), (0x30ad, 0x04b7), (0x30af, 0x04b8),
    (0x30b1, 0x04b9), (0x30b3, 0x04ba), (0x30b5, 0x04bb), (0x30b7, 0x04bc), (0x30b9, 0x04bd), (0x30bb, 0x04be),
    (0x30bd, 0x04bf), (0x30bf, 0x04c0), (0x30c1, 0x04c1), (0x30c3, 0x04af), (0x30c4, 0x04c2), (0x30c6, 0x04c3),
    (0x30c8, 0x04c4), (0x30ca, 0x04c5), (0x30cb, 0x04c6), (0x30cc, 0x04c7), (0x30cd, 0x04c8), (0x30ce, 0x04c9),
    (0x30cf, 0x04ca), (0x30d2, 0x04cb), (0x30d5, 0x04cc), (0x30d8, 0x04cd), (0x30db, 0x04ce), (0x30de, 0x04cf),
    (0x30df, 0x04d0), (0x30e0, 0x04d1), (0x30e1, 0x04d2), (0x30e2, 0x04d3), (0x30e3, 0x04ac), (0x30e4, 0x04d4),
    (0x30e5, 0x04ad), (0x30e6, 0x04d5), (0x30e7, 0x04ae), (0x30e8, 0x04d6), (0x30e9, 0x04d7), (0x30ea, 0x04d8),
    (0x30eb, 0x04d9), (0x30ec, 0x04da), (0x30ed, 0x04db), (0x30ef, 0x04dc), (0x30f2, 0x04a6), (0x30f3, 0x04dd),
    (0x30fb, 0x04a5), (0x30fc, 0x04b0), (0x3131, 0x0ea1), (0x3132, 0x0ea2), (0x3133, 0x0ea3), (0x3134, 0x0ea4),
    (0x3135, 0x0ea5), (0x3136, 0x0ea6), (0x3137, 0x0ea7), (0x3138, 0x0ea8), (0x3139, 0x0ea9), (0x313a, 0x0eaa),
    (0x313b, 0x0eab), (0x313c, 0x0eac), (0x313d, 0x0ead), (0x313e, 0x0eae), (0x313f, 0x0eaf), (0x3140, 0x0eb0),
    (0x3141, 0x0eb1), (0x3142, 0x0eb2), (0x3143, 0x0eb3), (0x3144, 0x0eb4), (0x3145, 0x0eb5), (0x3146, 0x0eb6),
    (0x3147, 0x0eb7), (0x3148, 0x0eb8), (0x3149, 0x0eb9), (0x314a, 0x0eba), (0x314b, 0x0ebb), (0x314c, 0x0ebc),
    (0x314d, 0x0ebd), (0x314e, 0x0ebe), (0x314f, 0x0ebf), (0x3150, 0x0ec0), (0x3151, 0x0ec1), (0x3152, 0x0ec2),
    (0x3153, 0x0ec3), (0x3154, 0x0ec4), (0x3155, 0x0ec5), (0x3156, 0x0ec6), (0x3157, 0x0ec7), (0x3158, 0x0ec8),
    (0x3159, 0x0ec9), (0x315a, 0x0eca), (0x315b, 0x0ecb), (0x315c, 0x0ecc), (0x315d, 0x0ecd), (0x315e, 0x0ece),
    (0x315f, 0x0ecf), (0x3160, 0x0ed0), (0x3161, 0x0ed1), (0x3162, 0x0ed2), (0x3163, 0x0ed3), (0x316d, 0x0eef),
    (0x3171, 0x0ef0), (0x3178, 0x0ef1), (0x317f, 0x0ef2), (0x3181, 0x0ef3), (0x3184, 0x0ef4), (0x3186, 0x0ef5),
    (0x318d, 0x0ef6), (0x318e, 0x0ef7),
];

#[cfg(test)]
mod tests {
    use super::*;
    use tessera_core::keys::KeyCombo;

    fn key(name: &str) -> Key {
        KeyCombo::parse_in_mode(name).unwrap().key
    }

    /// Every key `config.toml` can name has a keysym, except `oem8`, which
    /// a US keyboard does not have (write its character instead).
    #[test]
    fn every_nameable_key_has_a_keysym() {
        let mut names: Vec<String> = [
            "backspace",
            "tab",
            "enter",
            "escape",
            "space",
            "pageup",
            "pagedown",
            "end",
            "home",
            "left",
            "up",
            "right",
            "down",
            "insert",
            "delete",
            "plus",
            "comma",
            "minus",
            "period",
            "oem1",
            "oem2",
            "oem3",
            "oem4",
            "oem5",
            "oem6",
            "oem7",
            "oem102",
            "print",
            "volumemute",
            "volumedown",
            "volumeup",
            "micmute",
            "mediaplay",
            "mediastop",
            "medianext",
            "mediaprev",
            "brightnessdown",
            "brightnessup",
            "^",
            "ä",
            "ß",
            "€",
        ]
        .map(str::to_owned)
        .to_vec();
        names.extend(('a'..='z').chain('0'..='9').map(String::from));
        names.extend((0..=9).map(|n| format!("numpad{n}")));
        names.extend((1..=24).map(|n| format!("f{n}")));
        for name in &names {
            assert!(keysym_for(key(name)).is_some(), "{name}");
        }
        assert_eq!(keysyms_for(key("oem8")), Vec::<u32>::new());
    }

    /// Values cross-checked against `keysymdef.h` / `XF86keysym.h`.
    #[test]
    fn keysyms_of_virtual_key_codes() {
        let one = |name: &str| keysym_for(key(name)).unwrap();
        assert_eq!(one("a"), 0x61);
        assert_eq!(one("z"), 0x7a);
        assert_eq!(one("0"), 0x30);
        assert_eq!(one("9"), 0x39);
        assert_eq!(one("f1"), 0xffbe);
        assert_eq!(one("f12"), 0xffc9);
        assert_eq!(one("f24"), 0xffd5);
        assert_eq!(one("numpad0"), 0xffb0);
        assert_eq!(one("numpad9"), 0xffb9);
        assert_eq!(one("enter"), 0xff0d);
        assert_eq!(one("escape"), 0xff1b);
        assert_eq!(one("backspace"), 0xff08);
        assert_eq!(one("tab"), 0xff09);
        assert_eq!(one("space"), 0x20);
        assert_eq!(one("pageup"), 0xff55);
        assert_eq!(one("pagedown"), 0xff56);
        assert_eq!(one("home"), 0xff50);
        assert_eq!(one("end"), 0xff57);
        assert_eq!(one("insert"), 0xff63);
        assert_eq!(one("delete"), 0xffff);
        assert_eq!(one("left"), 0xff51);
        assert_eq!(one("down"), 0xff54);
        assert_eq!(one("oem1"), 0x3b);
        assert_eq!(one("oem2"), 0x2f);
        assert_eq!(one("oem3"), 0x60);
        assert_eq!(one("oem4"), 0x5b);
        assert_eq!(one("oem5"), 0x5c);
        assert_eq!(one("oem6"), 0x5d);
        assert_eq!(one("oem7"), 0x27);
        assert_eq!(one("oem102"), 0x3c);
        assert_eq!(one("comma"), 0x2c);
        assert_eq!(one("minus"), 0x2d);
        assert_eq!(one("period"), 0x2e);
        assert_eq!(keysyms_for(key("plus")), [0x3d, 0x2b]);
        assert_eq!(keysyms_for(key("enter")), [0xff0d, 0xff8d]);
        assert_eq!(keysyms_for(key("left")), [0xff51, 0xff96]);
        assert_eq!(keysym_for(Key::Vk(vk::SNAPSHOT)), Some(0xff61));
        assert_eq!(keysym_for(Key::Vk(vk::VOLUME_UP)), Some(0x1008_ff13));
        assert_eq!(keysym_for(Key::Vk(vk::VOLUME_DOWN)), Some(0x1008_ff11));
        assert_eq!(keysym_for(Key::Vk(vk::VOLUME_MUTE)), Some(0x1008_ff12));
        assert_eq!(keysym_for(Key::Vk(vk::MEDIA_PLAY_PAUSE)), Some(0x1008_ff14));
        assert_eq!(keysym_for(Key::Vk(vk::LWIN)), Some(0xffeb));
        assert_eq!(keysym_for(Key::Vk(0x88)), None);
        assert_eq!(keysym_for(Key::Vk(0xFF)), None);
    }

    /// Every keysym of a virtual-key code translates back to it, and no
    /// keysym belongs to two codes.
    #[test]
    fn keysyms_translate_back() {
        let mut seen = std::collections::HashMap::new();
        for code in 0..=0xFFu16 {
            for keysym in keysyms_for(Key::Vk(code)) {
                assert_eq!(vk_for_keysym(keysym), Some(code), "{code:#04x} {keysym:#x}");
                if let Some(other) = seen.insert(keysym, code) {
                    panic!("{keysym:#x} for {other:#04x} and {code:#04x}");
                }
            }
        }
        assert!(seen.len() > 150);
        // Translated keysyms arrive, too.
        assert_eq!(vk_for_keysym(0x48), Some(0x48)); // `H`
        assert_eq!(vk_for_keysym(sym::ISO_LEFT_TAB), Some(vk::TAB));
        assert_eq!(vk_for_keysym(sym::KP_ENTER), Some(vk::RETURN));
        assert_eq!(vk_for_keysym(sym::PLUS), Some(vk::OEM_PLUS));
        // Keysyms of characters only.
        assert_eq!(vk_for_keysym(0x5e), None); // asciicircum
        assert_eq!(vk_for_keysym(0xe4), None); // adiaeresis
        assert_eq!(vk_for_keysym(sym::F1 + 24), None); // F25
    }

    #[test]
    fn keysyms_of_characters() {
        assert_eq!(keysym_for_char('ä'), Some(0xe4));
        assert_eq!(keysym_for_char('ß'), Some(0xdf));
        assert_eq!(keysym_for_char('§'), Some(0xa7));
        assert_eq!(keysym_for_char('ő'), Some(0x1f5)); // odoubleacute
        assert_eq!(keysym_for_char('ą'), Some(0x1b1)); // aogonek
        assert_eq!(keysym_for_char('ф'), Some(0x6c6)); // Cyrillic_ef
        assert_eq!(keysym_for_char('α'), Some(0x7e1)); // Greek_alpha
        assert_eq!(keysym_for_char('→'), Some(0x8fd)); // rightarrow
        assert_eq!(keysym_for_char('€'), Some(0x20ac)); // EuroSign
        assert_eq!(keysym_for_char('☃'), Some(0x0100_2603));
        assert_eq!(keysym_for_char('\n'), None);
        assert_eq!(keysym_for_char('\u{85}'), None);

        assert_eq!(keysyms_for(Key::Char('^')), [0x5e, sym::DEAD_CIRCUMFLEX]);
        assert_eq!(keysyms_for(Key::Char('´')), [0xb4, sym::DEAD_ACUTE]);
        assert_eq!(keysyms_for(Key::Char('ő')), [0x1f5, 0x0100_0151]);
        assert_eq!(keysyms_for(Key::Char('ä')), [0xe4]);
        assert_eq!(keysyms_for(Key::Char('☃')), [0x0100_2603]);
        assert_eq!(keysyms_for(Key::Char('\t')), Vec::<u32>::new());
    }

    #[test]
    fn characters_of_keysyms() {
        for c in ['ä', '^', '§', 'ő', 'ф', '€', '☃', '→', 'a', '1', ' '] {
            assert_eq!(char_for_keysym(keysym_for_char(c).unwrap()), Some(c), "{c}");
        }
        assert_eq!(char_for_keysym(0x0100_0151), Some('ő'));
        assert_eq!(char_for_keysym(sym::DEAD_CIRCUMFLEX), Some('^'));
        assert_eq!(char_for_keysym(sym::DEAD_ACUTE), Some('´'));
        assert_eq!(char_for_keysym(sym::ESCAPE), None);
        assert_eq!(char_for_keysym(sym::F1), None);
        assert_eq!(char_for_keysym(0x7f), None);
    }

    #[test]
    fn legacy_table_is_sorted_and_beyond_latin1() {
        assert!(LEGACY.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(
            LEGACY
                .iter()
                .all(|&(unicode, keysym)| unicode > 0xff && keysym > 0xff && keysym < 0xfe00)
        );
    }

    #[test]
    fn modifiers_to_river_and_back() {
        assert_eq!(river_modifiers(Modifiers::NONE), 0);
        assert_eq!(river_modifiers(Modifiers::WIN), 64);
        assert_eq!(river_modifiers(Modifiers::CTRL), 4);
        assert_eq!(river_modifiers(Modifiers::ALT), 8);
        assert_eq!(river_modifiers(Modifiers::SHIFT), 1);
        let all = Modifiers::WIN | Modifiers::CTRL | Modifiers::ALT | Modifiers::SHIFT;
        assert_eq!(river_modifiers(all), 64 | 4 | 8 | 1);
        for mods in [Modifiers::NONE, Modifiers::WIN | Modifiers::ALT, all] {
            assert_eq!(modifiers_from_river(river_modifiers(mods)), mods);
        }
        // Lock states, mod3 and AltGr (mod5) are left out.
        let locks = modifier::CAPS_LOCK | modifier::MOD2 | modifier::MOD3 | modifier::MOD5;
        assert_eq!(modifiers_from_river(locks), Modifiers::NONE);
        assert_eq!(
            modifiers_from_river(locks | modifier::MOD4 | modifier::SHIFT),
            Modifiers::WIN | Modifiers::SHIFT
        );
    }

    #[test]
    fn captured_keys_as_the_hook_reports_them() {
        assert_eq!(capture_key(0x66, 0), Some((0x46, Modifiers::NONE))); // f
        assert_eq!(
            capture_key(0x46, modifier::SHIFT), // F
            Some((0x46, Modifiers::SHIFT))
        );
        assert_eq!(
            capture_key(sym::BACKSPACE, modifier::MOD2),
            Some((vk::BACK, Modifiers::NONE))
        );
        assert_eq!(
            capture_key(sym::ESCAPE, modifier::CTRL),
            Some((vk::ESCAPE, Modifiers::CTRL))
        );
        assert_eq!(capture_key(0xe4, 0), None);
    }
}
