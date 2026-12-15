//! Locking, signing out, sleeping and shutting down, for the power button of
//! the task bar.

use anyhow::Context;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LUID, WPARAM};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::Power::{
    GetPwrCapabilities, SYSTEM_POWER_CAPABILITIES, SetSuspendState,
};
use windows::Win32::System::Shutdown::{
    EWX_LOGOFF, EWX_POWEROFF, EWX_REBOOT, EXIT_WINDOWS_FLAGS, ExitWindowsEx, LockWorkStation,
    SHTDN_REASON_FLAG_PLANNED, SHTDN_REASON_MAJOR_OTHER, SHTDN_REASON_MINOR_OTHER,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SC_MONITORPOWER, WM_SYSCOMMAND};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Lock,
    SignOut,
    Sleep,
    Hibernate,
    Restart,
    ShutDown,
}

impl PowerAction {
    /// In the order of the menu.
    pub const ALL: [Self; 6] = [
        Self::Lock,
        Self::SignOut,
        Self::Sleep,
        Self::Hibernate,
        Self::Restart,
        Self::ShutDown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Lock => "Lock",
            Self::SignOut => "Sign out",
            Self::Sleep => "Sleep",
            Self::Hibernate => "Hibernate",
            Self::Restart => "Restart",
            Self::ShutDown => "Shut down",
        }
    }

    /// The action at `index` in [`PowerAction::ALL`].
    pub fn at(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    /// Index in [`PowerAction::ALL`].
    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|a| *a == self)
            .expect("every action is listed")
    }

    /// A separator goes before this action in the menu.
    pub fn starts_group(self) -> bool {
        matches!(self, Self::Sleep | Self::Restart)
    }
}

/// How this computer sleeps, if it can.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SleepKind {
    /// Modern standby (S0 low power idle): entered when the display is
    /// switched off.
    Modern,
    /// Classic standby (S1 – S3).
    Classic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Capabilities {
    sleep: Option<SleepKind>,
    hibernate: bool,
}

fn capabilities() -> Capabilities {
    let mut caps = SYSTEM_POWER_CAPABILITIES::default();
    // SAFETY: `caps` is a local output buffer.
    let known = unsafe { GetPwrCapabilities(&mut caps) } != 0;
    if !known {
        return Capabilities {
            sleep: None,
            hibernate: false,
        };
    }
    let sleep = if caps.AoAc != 0 {
        Some(SleepKind::Modern)
    } else if caps.SystemS1 != 0 || caps.SystemS2 != 0 || caps.SystemS3 != 0 {
        Some(SleepKind::Classic)
    } else {
        None
    };
    Capabilities {
        sleep,
        hibernate: caps.SystemS4 != 0 && caps.HiberFilePresent != 0,
    }
}

/// Whether the action can be offered on this computer.
pub fn available(action: PowerAction) -> bool {
    match action {
        PowerAction::Sleep => capabilities().sleep.is_some(),
        PowerAction::Hibernate => capabilities().hibernate,
        _ => true,
    }
}

/// Locks the screen, as Win+L does (bound only if someone binds `lock`).
pub fn lock_screen() -> anyhow::Result<()> {
    // SAFETY: plain call without pointers.
    unsafe { LockWorkStation() }.context("Locking failed")
}

/// Carries the action out. `hwnd` is a window of this thread; switching the
/// display off for modern standby goes through it.
pub fn perform(action: PowerAction, hwnd: HWND) -> anyhow::Result<()> {
    tracing::info!(?action, "Power action from the task bar");
    match action {
        // SAFETY: plain calls without pointers.
        PowerAction::Lock => unsafe { LockWorkStation() }.context("Locking failed"),
        PowerAction::SignOut => exit_windows(EWX_LOGOFF).context("Signing out failed"),
        PowerAction::Sleep => match capabilities().sleep {
            Some(SleepKind::Modern) => {
                // Handled by the default window procedure once the menu is
                // gone: 2 switches the display off.
                // SAFETY: own window.
                unsafe {
                    PostMessageW(
                        Some(hwnd),
                        WM_SYSCOMMAND,
                        WPARAM(SC_MONITORPOWER as usize),
                        LPARAM(2),
                    )
                }
                .context("Sleeping failed")
            }
            Some(SleepKind::Classic) => suspend(false).context("Sleeping failed"),
            None => anyhow::bail!("This computer cannot sleep"),
        },
        PowerAction::Hibernate => suspend(true).context("Hibernating failed"),
        PowerAction::Restart => {
            enable_shutdown_privilege()?;
            exit_windows(EWX_REBOOT).context("Restarting failed")
        }
        PowerAction::ShutDown => {
            enable_shutdown_privilege()?;
            exit_windows(EWX_POWEROFF).context("Shutting down failed")
        }
    }
}

fn exit_windows(flags: EXIT_WINDOWS_FLAGS) -> windows::core::Result<()> {
    let reason = SHTDN_REASON_FLAG_PLANNED | SHTDN_REASON_MAJOR_OTHER | SHTDN_REASON_MINOR_OTHER;
    // SAFETY: plain call; the system asks running applications to close.
    unsafe { ExitWindowsEx(flags, reason) }
}

fn suspend(hibernate: bool) -> anyhow::Result<()> {
    // SAFETY: plain call; returns once the computer is awake again.
    let ok = unsafe { SetSuspendState(u8::from(hibernate), 0, 0) } != 0;
    if ok {
        Ok(())
    } else {
        Err(windows::core::Error::from_thread().into())
    }
}

/// Shutting down and restarting need the shutdown privilege, which every
/// user has but which is disabled by default.
fn enable_shutdown_privilege() -> anyhow::Result<()> {
    let mut token = HANDLE::default();
    // SAFETY: pseudo handle of this process; `token` is closed below.
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
    }
    .context("The process token cannot be opened")?;
    let result = (|| -> anyhow::Result<()> {
        let mut luid = LUID::default();
        // SAFETY: valid name; `luid` is a local output buffer.
        unsafe { LookupPrivilegeValueW(None, SE_SHUTDOWN_NAME, &mut luid) }?;
        let privileges = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        // SAFETY: valid token and structure.
        unsafe { AdjustTokenPrivileges(token, false, Some(&privileges), 0, None, None) }?;
        // Succeeds also when the privilege was not granted.
        let error = windows::core::Error::from_thread();
        anyhow::ensure!(
            error.code().is_ok(),
            "The shutdown privilege cannot be enabled: {error}"
        );
        Ok(())
    })();
    // SAFETY: opened above.
    unsafe {
        let _ = CloseHandle(token);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_map_to_actions() {
        for (i, action) in PowerAction::ALL.iter().enumerate() {
            assert_eq!(PowerAction::at(i), Some(*action));
            assert_eq!(action.index(), i);
        }
        assert_eq!(PowerAction::at(PowerAction::ALL.len()), None);
        assert_eq!(PowerAction::ShutDown.label(), "Shut down");
    }

    #[test]
    fn lock_sign_out_restart_and_shut_down_are_always_offered() {
        for action in [
            PowerAction::Lock,
            PowerAction::SignOut,
            PowerAction::Restart,
            PowerAction::ShutDown,
        ] {
            assert!(available(action));
        }
    }
}
