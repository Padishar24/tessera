//! Win32 message loop of the main thread and waking it from other threads.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{
    HPOWERNOTIFY, POWERBROADCAST_SETTING, RegisterPowerSettingNotification,
    RegisterSuspendResumeNotification, UnregisterPowerSettingNotification,
    UnregisterSuspendResumeNotification,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DeregisterShellHookWindow,
    DestroyWindow, DispatchMessageW, GetMessageW, HSHELL_REDRAW, KillTimer, MSG,
    PBT_APMRESUMEAUTOMATIC, PBT_POWERSETTINGCHANGE, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterShellHookWindow, RegisterWindowMessageW, SPI_SETWORKAREA, SetTimer, TranslateMessage,
    WM_APP, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_POWERBROADCAST, WM_SETTINGCHANGE, WM_TIMER,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{GUID, w};

use crate::events::{self, Event, Wake};
use crate::window::Window;

const WM_APP_WAKE: u32 = WM_APP + 1;

/// Shell notification for a window whose taskbar button flashes
/// (`HSHELL_REDRAW | HSHELL_HIGHBIT` in the headers).
const HSHELL_FLASH: u32 = HSHELL_REDRAW | 0x8000;

/// Message the shell notifications arrive with, once
/// [`MessageWindow::watch_shell`] has asked for them.
static SHELL_HOOK: OnceLock<u32> = OnceLock::new();

/// `GUID_CONSOLE_DISPLAY_STATE`: the display is off (0), on (1) or dimmed
/// (2).
const DISPLAY_STATE: GUID = GUID::from_u128(0x6fe69556_704a_47a0_8f24_c28d936fda47);
/// `GUID_LIDSWITCH_STATE_CHANGE`: the lid is closed (0) or open (1).
const LID_STATE: GUID = GUID::from_u128(0xba3e0f4d_b817_4094_a2d1_d56379e6a0f3);

/// Last reported state of the display and of the lid, to tell switching on
/// from the state Windows reports right after registering.
const UNKNOWN: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;
static DISPLAY: AtomicU8 = AtomicU8::new(UNKNOWN);
static LID: AtomicU8 = AtomicU8::new(UNKNOWN);

/// Invisible top-level window of the daemon.
///
/// - Target for [`Waker`]: a window instead of `PostThreadMessageW`, because
///   thread messages get lost in modal loops (e.g. an open tray menu).
/// - Receives broadcasts such as `WM_DISPLAYCHANGE` and `WM_SETTINGCHANGE` and
///   passes them on as [`Event`]. Hence not a message-only window: those
///   receive no broadcasts.
pub struct MessageWindow {
    hwnd: HWND,
    /// Registrations of [`MessageWindow::watch_power`].
    suspend: Option<HPOWERNOTIFY>,
    settings: Vec<HPOWERNOTIFY>,
}

impl MessageWindow {
    pub fn new() -> anyhow::Result<Self> {
        let class = w!("Tessera.MessageWindow");
        // SAFETY: standard window class/creation; the window lives until Drop.
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            };
            // Fails if the class is already registered - harmless.
            RegisterClassW(&wc);
            // Never shown; WS_EX_TOOLWINDOW keeps it out of Alt+Tab.
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class,
                w!("Tessera"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            Ok(Self {
                hwnd,
                suspend: None,
                settings: Vec::new(),
            })
        }
    }

    /// Has Windows report that the computer is awake again, as
    /// [`Event::Awake`]: resumed from sleep, and - all that Modern Standby
    /// tells - the display switched on again and the lid opened. Without
    /// registering, a window learns of none of it with Modern Standby.
    /// `false` if nothing could be registered.
    pub fn watch_power(&mut self) -> bool {
        let recipient = HANDLE(self.hwnd.0);
        // SAFETY: own top-level window; unregistered in Drop.
        unsafe {
            self.suspend =
                RegisterSuspendResumeNotification(recipient, DEVICE_NOTIFY_WINDOW_HANDLE).ok();
            for setting in [DISPLAY_STATE, LID_STATE] {
                if let Ok(handle) = RegisterPowerSettingNotification(
                    recipient,
                    &setting,
                    DEVICE_NOTIFY_WINDOW_HANDLE,
                ) {
                    self.settings.push(handle);
                }
            }
        }
        self.suspend.is_some() || !self.settings.is_empty()
    }

    /// Has the shell report windows that ask for attention, as
    /// [`Event::Attention`]: the notifications the Windows taskbar flashes
    /// its buttons on. `false` if the shell refuses.
    pub fn watch_shell(&self) -> bool {
        // SAFETY: valid, null-terminated string.
        let message = unsafe { RegisterWindowMessageW(w!("SHELLHOOK")) };
        if message == 0 {
            return false;
        }
        SHELL_HOOK.get_or_init(|| message);
        // SAFETY: own top-level window; deregistered in Drop.
        unsafe { RegisterShellHookWindow(self.hwnd) }.as_bool()
    }

    pub fn waker(&self) -> Waker {
        Waker(self.hwnd.0 as usize)
    }

    pub fn timers(&self) -> Timers {
        Timers(self.hwnd.0 as usize)
    }
}

/// Timers on the main thread; expiry arrives as [`Event::Timer`].
/// Only use on the thread of the [`MessageWindow`].
#[derive(Debug, Clone, Copy)]
pub struct Timers(usize);

impl Timers {
    /// Starts (or replaces) timer `id` with interval `ms`.
    pub fn set(&self, id: usize, ms: u32) {
        // SAFETY: own window; without a callback, WM_TIMER goes to the window procedure.
        unsafe { SetTimer(Some(self.hwnd()), id, ms, None) };
    }

    pub fn kill(&self, id: usize) {
        // SAFETY: own window; unknown timers are ignored.
        unsafe {
            let _ = KillTimer(Some(self.hwnd()), id);
        }
    }

    fn hwnd(&self) -> HWND {
        HWND(self.0 as *mut c_void)
    }
}

impl Drop for MessageWindow {
    fn drop(&mut self) {
        // SAFETY: own window, only destroyed here; deregistering a window
        // that was never registered just fails.
        unsafe {
            if let Some(handle) = self.suspend.take() {
                let _ = UnregisterSuspendResumeNotification(handle);
            }
            for handle in self.settings.drain(..) {
                let _ = UnregisterPowerSettingNotification(handle);
            }
            let _ = DeregisterShellHookWindow(self.hwnd);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if SHELL_HOOK.get() == Some(&msg) {
        // Flashing alternates with HSHELL_REDRAW, which also reports title
        // changes and the end of the flashing: only the flash itself tells
        // something.
        if wparam.0 as u32 == HSHELL_FLASH {
            let window = Window(HWND(lparam.0 as *mut c_void));
            events::push(Event::Attention(window));
        }
        return LRESULT(0);
    }
    // WM_APP_WAKE needs no handling: the message loop calls its callback
    // after every message.
    match msg {
        WM_DISPLAYCHANGE | WM_DPICHANGED => events::push(Event::DisplayChanged),
        WM_SETTINGCHANGE if wparam.0 as u32 == SPI_SETWORKAREA.0 => {
            events::push(Event::WorkAreaChanged)
        }
        WM_POWERBROADCAST => {
            if let Some(wake) = wake_of(wparam.0 as u32, lparam) {
                events::push(Event::Awake(wake));
            }
        }
        WM_TIMER => {
            events::push(Event::Timer(wparam.0));
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: forwarding to the default procedure.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Does a `WM_POWERBROADCAST` tell that the computer is awake again?
fn wake_of(kind: u32, lparam: LPARAM) -> Option<Wake> {
    match kind {
        PBT_APMRESUMEAUTOMATIC => Some(Wake::Resumed),
        PBT_POWERSETTINGCHANGE => {
            let setting = lparam.0 as *const POWERBROADCAST_SETTING;
            if setting.is_null() {
                return None;
            }
            // SAFETY: with PBT_POWERSETTINGCHANGE, lparam points to the
            // setting, followed by `DataLength` bytes of data; both settings
            // watched here carry a DWORD.
            let (guid, value) = unsafe {
                if (*setting).DataLength < 4 {
                    return None;
                }
                let data = std::ptr::addr_of!((*setting).Data).cast::<u32>();
                ((*setting).PowerSetting, data.read_unaligned())
            };
            let (state, wake) = if guid == DISPLAY_STATE {
                (&DISPLAY, Wake::DisplayOn)
            } else if guid == LID_STATE {
                (&LID, Wake::LidOpened)
            } else {
                return None;
            };
            // Dimmed counts as on.
            let on = value != 0;
            let before = state.swap(if on { ON } else { OFF }, Ordering::Relaxed);
            switched_on(before, on).then_some(wake)
        }
        _ => None,
    }
}

/// Only a change from off to on: Windows also reports the state right after
/// registering, and a dimmed display that brightens again is no waking up.
fn switched_on(before: u8, on: bool) -> bool {
    on && before == OFF
}

/// Wakes the main thread's message loop from any thread.
#[derive(Debug, Clone, Copy)]
pub struct Waker(usize);

impl Waker {
    pub fn wake(&self) {
        // SAFETY: PostMessageW is thread-safe; if the window is already gone,
        // the call just fails.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.0 as *mut c_void)),
                WM_APP_WAKE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// Processes messages until [`quit`] is called. `after_message`
/// runs after every message (including wake-ups via [`Waker`]).
pub fn run(mut after_message: impl FnMut()) -> i32 {
    let mut msg = MSG::default();
    loop {
        // SAFETY: standard message loop on the thread that owns the windows.
        unsafe {
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                return msg.wParam.0 as i32;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        after_message();
    }
}

/// Ends [`run`] on the current thread.
pub fn quit(exit_code: i32) {
    // SAFETY: only puts WM_QUIT into the current thread's queue.
    unsafe { PostQuitMessage(exit_code) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_switching_on_wakes_up() {
        // The state reported on registering.
        assert!(!switched_on(UNKNOWN, true));
        assert!(!switched_on(UNKNOWN, false));
        assert!(switched_on(OFF, true));
        assert!(!switched_on(ON, true));
        assert!(!switched_on(ON, false));
        assert!(!switched_on(OFF, false));
    }
}
