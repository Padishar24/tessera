//! Key presses of egui as Tessera key combinations, for recording a
//! shortcut on Linux.
//!
//! There the shortcuts window records from its own key events (see
//! `tessera_linux::recorder`), and those come from egui, which is made for
//! text editing rather than for shortcuts:
//!
//! - egui forgets the Super key on Linux (its `Modifiers` only know Ctrl,
//!   Alt and Shift there), but it reports presses and releases of the Super
//!   keys themselves; [`KeyTracker`] follows those.
//! - It turns Ctrl+X/C/V into [`egui::Event::Cut`], `Copy` and `Paste`
//!   without the key; they are turned back. A paste with an empty clipboard
//!   reports nothing at all, so `ctrl+v` cannot be recorded then.
//! - Its key is the key on the current layout (`logical`), falling back to
//!   the key's position on a US keyboard (`physical`). Tessera writes
//!   letters and named keys by name and other punctuation as the unshifted
//!   character of the layout, like the Windows recorder. With Shift held the
//!   logical key is the shifted character (`!` for `shift+1`), so then the
//!   physical key counts for keys other than letters.

use eframe::egui::{self, Key as EguiKey};
use tessera_core::keys::{Key, KeyCombo, Modifiers};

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
const VK_DELETE: u16 = 0x2E;
const VK_F1: u16 = 0x70;
const VK_BROWSER_BACK: u16 = 0xA6;
const VK_OEM_PLUS: u16 = 0xBB;
const VK_OEM_COMMA: u16 = 0xBC;
const VK_OEM_MINUS: u16 = 0xBD;
const VK_OEM_PERIOD: u16 = 0xBE;
const VK_OEM_102: u16 = 0xE2;

/// Follows the key events of a window and reports the combinations pressed.
#[derive(Debug, Default)]
pub struct KeyTracker {
    /// A Super key is held: egui keeps no record of it on Linux.
    super_held: bool,
}

impl KeyTracker {
    /// Looks at one input event of the window; `modifiers` are those egui
    /// reports for the frame (used for Cut/Copy/Paste, which carry none).
    /// Returns the combination if the event is the press of a key that is
    /// not a modifier.
    pub fn on_event(
        &mut self,
        event: &egui::Event,
        modifiers: egui::Modifiers,
    ) -> Option<KeyCombo> {
        match event {
            egui::Event::Key {
                key: EguiKey::SuperLeft | EguiKey::SuperRight,
                pressed,
                ..
            } => {
                self.super_held = *pressed;
                None
            }
            egui::Event::Key {
                key,
                physical_key,
                pressed: true,
                repeat: false,
                modifiers,
            } => {
                let mods = self.modifiers(*modifiers);
                let key = combo_key(*key, *physical_key, modifiers.shift)?;
                Some(KeyCombo { mods, key })
            }
            egui::Event::Cut | egui::Event::Copy | egui::Event::Paste(_) if modifiers.ctrl => {
                let letter = match event {
                    egui::Event::Cut => b'X',
                    egui::Event::Copy => b'C',
                    _ => b'V',
                };
                Some(KeyCombo {
                    mods: self.modifiers(modifiers),
                    key: Key::Vk(u16::from(letter)),
                })
            }
            // Keys released while the window had no focus are never
            // reported.
            egui::Event::WindowFocused(false) => {
                self.super_held = false;
                None
            }
            _ => None,
        }
    }

    fn modifiers(&self, m: egui::Modifiers) -> Modifiers {
        let mut mods = Modifiers::NONE;
        for (held, modifier) in [
            (self.super_held, Modifiers::WIN),
            (m.ctrl, Modifiers::CTRL),
            (m.alt, Modifiers::ALT),
            (m.shift, Modifiers::SHIFT),
        ] {
            if held {
                mods = mods | modifier;
            }
        }
        mods
    }
}

/// The Tessera key for egui's `logical` key (and `physical`, its position
/// on a US layout); `None` for modifier keys and keys Tessera cannot name.
fn combo_key(logical: EguiKey, physical: Option<EguiKey>, shift: bool) -> Option<Key> {
    if let Some(letter) = letter(logical) {
        return Some(letter);
    }
    let physical = physical.and_then(key_for);
    if shift && physical.is_some() {
        return physical;
    }
    key_for(logical).or(physical)
}

fn letter(key: EguiKey) -> Option<Key> {
    let name = key.name();
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(c @ 'A'..='Z'), None) => Some(Key::Vk(c as u16)),
        _ => None,
    }
}

/// Tessera's key for one egui key, as `config.toml` writes it.
fn key_for(key: EguiKey) -> Option<Key> {
    use EguiKey as K;
    let vk = |code: u16| Some(Key::Vk(code));
    let char = |c: char| Some(Key::Char(c));
    match key {
        K::ArrowDown => vk(VK_DOWN),
        K::ArrowLeft => vk(VK_LEFT),
        K::ArrowRight => vk(VK_RIGHT),
        K::ArrowUp => vk(VK_UP),
        K::Escape => vk(VK_ESCAPE),
        K::Tab => vk(VK_TAB),
        K::Backspace => vk(VK_BACK),
        K::Enter => vk(VK_RETURN),
        K::Space => vk(VK_SPACE),
        K::Insert => vk(VK_INSERT),
        K::Delete => vk(VK_DELETE),
        K::Home => vk(VK_HOME),
        K::End => vk(VK_END),
        K::PageUp => vk(VK_PRIOR),
        K::PageDown => vk(VK_NEXT),
        K::BrowserBack => vk(VK_BROWSER_BACK),
        // Named keys, as the Windows recorder writes them.
        K::Comma => vk(VK_OEM_COMMA),
        K::Period => vk(VK_OEM_PERIOD),
        K::Minus => vk(VK_OEM_MINUS),
        // `=` is the key Windows calls VK_OEM_PLUS on a US layout.
        K::Plus | K::Equals => vk(VK_OEM_PLUS),
        K::IntlBackslash => vk(VK_OEM_102),
        // Punctuation: the character, like `^` on a German layout.
        K::Colon => char(':'),
        K::Backslash => char('\\'),
        K::Slash => char('/'),
        K::Pipe => char('|'),
        K::Questionmark => char('?'),
        K::Exclamationmark => char('!'),
        K::OpenBracket => char('['),
        K::CloseBracket => char(']'),
        K::OpenCurlyBracket => char('{'),
        K::CloseCurlyBracket => char('}'),
        K::Backtick => char('`'),
        K::Semicolon => char(';'),
        K::Quote => char('\''),
        K::Num0 | K::Num1 | K::Num2 | K::Num3 | K::Num4 => digit(key),
        K::Num5 | K::Num6 | K::Num7 | K::Num8 | K::Num9 => digit(key),
        _ => function_key(key).or_else(|| letter(key)),
    }
}

/// `Num0`…`Num9` as the digit keys.
fn digit(key: EguiKey) -> Option<Key> {
    let name = key.name();
    let c = name.chars().last()?;
    c.is_ascii_digit().then_some(Key::Vk(c as u16))
}

/// F1…F24; Tessera has no names for F25 and up.
fn function_key(key: EguiKey) -> Option<Key> {
    let n: u16 = key.name().strip_prefix('F')?.parse().ok()?;
    (1..=24).contains(&n).then(|| Key::Vk(VK_F1 + n - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: EguiKey, physical: Option<EguiKey>, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: physical,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn release(key: EguiKey) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn record(tracker: &mut KeyTracker, event: &egui::Event) -> Option<String> {
        tracker
            .on_event(event, egui::Modifiers::NONE)
            .map(|c| c.to_string())
    }

    #[test]
    fn super_is_followed_from_its_own_key_events() {
        let mut t = KeyTracker::default();
        let left = press(
            EguiKey::ArrowLeft,
            Some(EguiKey::ArrowLeft),
            egui::Modifiers::NONE,
        );
        assert_eq!(record(&mut t, &left).as_deref(), Some("left"));
        let super_down = press(
            EguiKey::SuperLeft,
            Some(EguiKey::SuperLeft),
            egui::Modifiers::NONE,
        );
        assert_eq!(record(&mut t, &super_down), None);
        assert_eq!(record(&mut t, &left).as_deref(), Some("win+left"));
        assert_eq!(record(&mut t, &release(EguiKey::SuperLeft)), None);
        assert_eq!(record(&mut t, &left).as_deref(), Some("left"));
        // Focus lost with Super held: the release never comes.
        record(&mut t, &super_down);
        record(&mut t, &egui::Event::WindowFocused(false));
        assert_eq!(record(&mut t, &left).as_deref(), Some("left"));
    }

    #[test]
    fn modifiers_and_letters() {
        let mut t = KeyTracker::default();
        let mods = egui::Modifiers {
            ctrl: true,
            alt: true,
            shift: true,
            ..Default::default()
        };
        let event = press(EguiKey::H, Some(EguiKey::H), mods);
        assert_eq!(record(&mut t, &event).as_deref(), Some("ctrl+alt+shift+h"));
        // The layout decides for letters: Z on a German keyboard sits where
        // a US keyboard has Y.
        let event = press(EguiKey::Z, Some(EguiKey::Y), egui::Modifiers::NONE);
        assert_eq!(record(&mut t, &event).as_deref(), Some("z"));
    }

    #[test]
    fn modifier_keys_and_repeats_are_not_recorded() {
        let mut t = KeyTracker::default();
        let shift = press(
            EguiKey::ShiftLeft,
            Some(EguiKey::ShiftLeft),
            egui::Modifiers::SHIFT,
        );
        assert_eq!(record(&mut t, &shift), None);
        let repeat = egui::Event::Key {
            key: EguiKey::A,
            physical_key: Some(EguiKey::A),
            pressed: true,
            repeat: true,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(record(&mut t, &repeat), None);
        assert_eq!(record(&mut t, &release(EguiKey::A)), None);
    }

    #[test]
    fn shifted_symbols_count_as_their_key() {
        let mut t = KeyTracker::default();
        let event = press(
            EguiKey::Exclamationmark,
            Some(EguiKey::Num1),
            egui::Modifiers::SHIFT,
        );
        assert_eq!(record(&mut t, &event).as_deref(), Some("shift+1"));
        // Without Shift the layout's character counts (`!` is unshifted on
        // a French keyboard).
        let event = press(
            EguiKey::Exclamationmark,
            Some(EguiKey::Slash),
            egui::Modifiers::NONE,
        );
        assert_eq!(record(&mut t, &event).as_deref(), Some("!"));
    }

    #[test]
    fn named_and_function_keys() {
        let mut t = KeyTracker::default();
        for (key, name) in [
            (EguiKey::Minus, "minus"),
            (EguiKey::Equals, "plus"),
            (EguiKey::Comma, "comma"),
            (EguiKey::PageDown, "pagedown"),
            (EguiKey::F1, "f1"),
            (EguiKey::F24, "f24"),
            (EguiKey::Num0, "0"),
            (EguiKey::Semicolon, ";"),
            (EguiKey::IntlBackslash, "oem102"),
        ] {
            let event = press(key, Some(key), egui::Modifiers::NONE);
            assert_eq!(record(&mut t, &event).as_deref(), Some(name), "{key:?}");
        }
        let event = press(EguiKey::F25, Some(EguiKey::F25), egui::Modifiers::NONE);
        assert_eq!(record(&mut t, &event), None);
    }

    #[test]
    fn clipboard_events_are_ctrl_letters() {
        let mut t = KeyTracker::default();
        let ctrl = egui::Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        };
        let copy = t.on_event(&egui::Event::Copy, ctrl).map(|c| c.to_string());
        assert_eq!(copy.as_deref(), Some("ctrl+c"));
        let paste = t
            .on_event(&egui::Event::Paste("x".into()), ctrl)
            .map(|c| c.to_string());
        assert_eq!(paste.as_deref(), Some("ctrl+v"));
        // The Copy key of some keyboards, without Ctrl.
        assert_eq!(t.on_event(&egui::Event::Copy, egui::Modifiers::NONE), None);
    }

    #[test]
    fn records_combinations_the_parser_reads_back() {
        let mut t = KeyTracker::default();
        let super_down = press(
            EguiKey::SuperLeft,
            Some(EguiKey::SuperLeft),
            egui::Modifiers::NONE,
        );
        t.on_event(&super_down, egui::Modifiers::NONE);
        for key in [
            EguiKey::ArrowUp,
            EguiKey::Num5,
            EguiKey::Backtick,
            EguiKey::Period,
        ] {
            let combo = t
                .on_event(
                    &press(key, Some(key), egui::Modifiers::NONE),
                    egui::Modifiers::NONE,
                )
                .unwrap();
            assert_eq!(combo.to_string().parse::<KeyCombo>(), Ok(combo), "{key:?}");
        }
    }
}
