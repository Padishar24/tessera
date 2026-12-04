//! Popup menus, e.g. for an entry of the task bar.

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, HMENU, MF_CHECKED, MF_GRAYED, MF_POPUP,
    MF_SEPARATOR, MF_STRING, PostMessageW, SetForegroundWindow, TPM_LEFTALIGN, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN, TrackPopupMenu, WM_NULL,
};
use windows::core::PCWSTR;

/// A line of a menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Entry {
        /// What [`popup`] returns when it is chosen; not 0.
        id: u32,
        label: String,
        checked: bool,
        enabled: bool,
    },
    Separator,
    Submenu {
        label: String,
        items: Vec<Item>,
    },
}

impl Item {
    pub fn entry(id: u32, label: impl Into<String>) -> Self {
        Self::Entry {
            id,
            label: label.into(),
            checked: false,
            enabled: true,
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Builds a menu; submenus belong to it and are destroyed with it.
fn build(items: &[Item]) -> windows::core::Result<HMENU> {
    // SAFETY: the menu is destroyed by the caller, or here on errors.
    let menu = unsafe { CreatePopupMenu()? };
    let fill = || -> windows::core::Result<()> {
        for item in items {
            match item {
                Item::Entry {
                    id,
                    label,
                    checked,
                    enabled,
                } => {
                    let mut flags = MF_STRING;
                    if *checked {
                        flags |= MF_CHECKED;
                    }
                    if !*enabled {
                        flags |= MF_GRAYED;
                    }
                    let label = wide(label);
                    // SAFETY: the text is copied by the call.
                    unsafe { AppendMenuW(menu, flags, *id as usize, PCWSTR(label.as_ptr()))? };
                }
                Item::Separator => {
                    // SAFETY: valid menu.
                    unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())? };
                }
                Item::Submenu { label, items } => {
                    let sub = build(items)?;
                    let label = wide(label);
                    // SAFETY: valid menus; on success `sub` belongs to `menu`.
                    let appended = unsafe {
                        AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(label.as_ptr()))
                    };
                    if let Err(e) = appended {
                        // SAFETY: not attached, so still ours.
                        unsafe {
                            let _ = DestroyMenu(sub);
                        }
                        return Err(e);
                    }
                }
            }
        }
        Ok(())
    };
    if let Err(e) = fill() {
        // SAFETY: created above.
        unsafe {
            let _ = DestroyMenu(menu);
        }
        return Err(e);
    }
    Ok(menu)
}

/// Shows a menu at a point on the screen and returns the id of the chosen
/// entry (`None`: closed without a choice).
///
/// Blocks until the menu is closed; messages are still dispatched
/// meanwhile. `owner` gets the focus for that time, which a menu needs to
/// close on a click beside it; the caller gives the focus back.
pub fn popup(owner: HWND, x: i32, y: i32, items: &[Item]) -> Option<u32> {
    let menu = build(items).ok()?;
    // SAFETY: own window and menu; the menu is destroyed below.
    let chosen = unsafe {
        let _ = SetForegroundWindow(owner);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_TOPALIGN,
            x,
            y,
            None,
            owner,
            None,
        );
        // Lets the menu loop of the owner end for good (see the remarks on
        // TrackPopupMenu).
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        chosen.0
    };
    u32::try_from(chosen).ok().filter(|id| *id != 0)
}
