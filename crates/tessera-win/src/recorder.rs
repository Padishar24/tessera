//! Recording a key combination for the shortcuts window. A keyboard hook of
//! its own captures the next key press; installed after Tessera's hook, it
//! sees keys first, so combinations that Tessera or Windows use can be
//! recorded too. The hook's capture ends by itself after a few seconds.
//!
//! Windows does not call the keyboard hook of a process that has registered
//! for raw keyboard input while one of its windows has the focus. The window
//! library (winit) registers for it, so [`Recorder::start`] takes that back
//! first.

use std::mem::size_of;
use std::sync::mpsc::{self, Receiver};

use tessera_core::keys::KeyCombo;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_REMOVE, RegisterRawInputDevices};

use crate::hotkeys::{HookEvent, Hotkeys, key_for_vk};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recorded {
    /// The pressed combination; not checked yet (it may lack a modifier).
    Combo(KeyCombo),
    /// Escape without modifiers.
    Cancelled,
}

/// Records while the value lives.
pub struct Recorder {
    _hotkeys: Hotkeys,
    events: Receiver<Recorded>,
}

impl Recorder {
    /// `wake` runs on the hook thread after a key press, e.g. to repaint.
    pub fn start(wake: impl Fn() + Send + 'static) -> anyhow::Result<Self> {
        stop_raw_keyboard_input();
        let (tx, events) = mpsc::channel();
        let hotkeys = Hotkeys::start(move |event| {
            if let HookEvent::Key { vk, mods } = event {
                let recorded = if vk == VK_ESCAPE.0 && mods.is_empty() {
                    Recorded::Cancelled
                } else {
                    Recorded::Combo(KeyCombo {
                        mods,
                        key: key_for_vk(vk),
                    })
                };
                let _ = tx.send(recorded);
                wake();
            }
        })?;
        hotkeys.set_capture(true);
        Ok(Self {
            _hotkeys: hotkeys,
            events,
        })
    }

    /// The first key press since the start, if there was one.
    pub fn poll(&self) -> Option<Recorded> {
        self.events.try_recv().ok()
    }
}

/// Ends the process's registration for raw keyboard input (winit only turns
/// it into device events, which egui does not use), so that the keyboard hook
/// is called while the shortcuts window has the focus. Mouse input stays.
fn stop_raw_keyboard_input() {
    const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
    const HID_USAGE_GENERIC_KEYBOARD: u16 = 0x06;
    let device = RAWINPUTDEVICE {
        usUsagePage: HID_USAGE_PAGE_GENERIC,
        usUsage: HID_USAGE_GENERIC_KEYBOARD,
        dwFlags: RIDEV_REMOVE,
        hwndTarget: Default::default(),
    };
    // SAFETY: one valid RAWINPUTDEVICE with its size. Removing a
    // registration that does not exist fails harmlessly.
    let result = unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) };
    if let Err(e) = result {
        tracing::debug!("Raw keyboard input not removed: {e}");
    }
}
