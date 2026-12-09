//! The apps of the Start menu (`shell:AppsFolder`): desktop programs from
//! both Start menu folders, Store apps and installed web apps, with their
//! icons. Read on a thread of its own, since it takes a moment.

use std::collections::HashSet;
use std::path::Path;

use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, PROPERTYKEY, SIZE};
use windows::Win32::Storage::EnhancedStorage::{PKEY_AppUserModel_ID, PKEY_Link_TargetParsingPath};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2,
    IShellItemImageFactory, KF_FLAG_DEFAULT, SHGetKnownFolderItem, SIGDN, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING, SIIGBF_ICONONLY,
};
use windows::core::{Interface, PWSTR};

use crate::icon::{self, Icon};
use crate::window::Window;

/// An app as the Start menu lists it.
#[derive(Debug, Clone)]
pub struct App {
    /// Started with `shell:AppsFolder\<id>`: an AppUserModelID like
    /// `Microsoft.WindowsCalculator_8wekyb3d8bbwe!App`, or the path of a
    /// program relative to a known folder.
    pub id: String,
    pub name: String,
    /// The program a desktop app's shortcut starts; `None` for Store apps.
    pub target: Option<String>,
    /// `None` if it could not be read, or was not asked for.
    pub icon: Option<Icon>,
}

impl App {
    /// File name of the program without `.exe`, e.g. `code`.
    pub fn program(&self) -> Option<String> {
        let path = Path::new(self.target.as_deref()?);
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            .then(|| path.file_stem())
            .flatten()
            .map(|s| s.to_string_lossy().into_owned())
    }

    /// What the shell starts it with.
    pub fn launch_target(&self) -> String {
        format!(r"shell:AppsFolder\{}", self.id)
    }
}

/// Reads the apps on a thread of its own and hands them to `deliver`
/// there: first without icons, which is quick, then once more with the
/// icons (at `icon_size` pixels) of the apps that are not in `known_icons`,
/// if there are any. Reading icons takes seconds. The second argument of
/// `deliver` tells that this was the last delivery.
pub fn read_in_background(
    icon_size: u32,
    known_icons: HashSet<String>,
    deliver: impl Fn(anyhow::Result<Vec<App>>, bool) + Send + 'static,
) {
    let spawned = std::thread::Builder::new()
        .name("apps".into())
        .spawn(move || {
            // SAFETY: COM for this thread, ended below.
            let com =
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            match read(icon_size, |_| false) {
                Ok(apps) => {
                    let missing = apps.iter().any(|a| !known_icons.contains(&a.id));
                    deliver(Ok(apps), !missing);
                    if missing {
                        deliver(read(icon_size, |id| !known_icons.contains(id)), true);
                    }
                }
                Err(e) => deliver(Err(e), true),
            }
            if com.is_ok() {
                // SAFETY: paired with the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("Could not start reading the apps: {e}");
    }
}

fn read(icon_size: u32, want_icon: impl Fn(&str) -> bool) -> anyhow::Result<Vec<App>> {
    let mut apps = Vec::new();
    // SAFETY: COM calls on a thread with COM initialized; strings from the
    // shell are freed by `take_string`.
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut batch: [Option<IShellItem>; 1] = [None];
            let mut fetched = 0;
            items.Next(&mut batch, Some(&mut fetched))?;
            let Some(item) = batch[0].take().filter(|_| fetched == 1) else {
                break;
            };
            let (Some(name), Some(id)) = (
                display_name(&item, SIGDN_NORMALDISPLAY),
                display_name(&item, SIGDN_PARENTRELATIVEPARSING),
            ) else {
                continue;
            };
            let item2 = item.cast::<IShellItem2>().ok();
            let property = |key: &PROPERTYKEY| {
                item2
                    .as_ref()
                    .and_then(|i| i.GetString(key).ok())
                    .and_then(|s| take_string(s))
                    .filter(|s| !s.is_empty())
            };
            // `::{GUID}` for shell folders like Explorer: no program.
            let target = property(&PKEY_Link_TargetParsingPath).filter(|t| !t.starts_with("::"));
            let icon = if !want_icon(&id) {
                None
            } else {
                item.cast::<IShellItemImageFactory>()
                    .ok()
                    .and_then(|f| {
                        let size = SIZE {
                            cx: icon_size as i32,
                            cy: icon_size as i32,
                        };
                        f.GetImage(size, SIIGBF_ICONONLY).ok()
                    })
                    .and_then(icon::from_shell_bitmap)
            };
            apps.push(App {
                id,
                name,
                target,
                icon,
            });
        }
    }
    Ok(apps)
}

/// # Safety
/// COM must be initialized on this thread.
unsafe fn display_name(item: &IShellItem, kind: SIGDN) -> Option<String> {
    // SAFETY: per the caller; the string is freed by `take_string`.
    unsafe { item.GetDisplayName(kind).ok().and_then(|s| take_string(s)) }
}

/// Copies a string the shell allocated and frees it.
///
/// # Safety
/// `s` must come from `CoTaskMemAlloc` (or be null).
unsafe fn take_string(s: PWSTR) -> Option<String> {
    if s.is_null() {
        return None;
    }
    // SAFETY: per the caller, a valid null-terminated string, freed once.
    unsafe {
        let text = s.to_string().ok();
        CoTaskMemFree(Some(s.0 as *const _));
        text
    }
}

/// The AppUserModelID of a window: the one it was given (a Store app's
/// frame, a browser and its web apps), otherwise that of its process if it
/// belongs to a package (Store apps, the new Teams and Outlook). `None` for
/// most windows of desktop programs.
pub fn window_app_id(window: Window) -> Option<String> {
    given_app_id(window).or_else(|| process_app_id(window.process_id()))
}

fn given_app_id(window: Window) -> Option<String> {
    // SAFETY: COM is initialized on the main thread (desktop API); the
    // property value is converted into a string that is freed by
    // `take_string`.
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(window.0).ok()?;
        let value = store.GetValue(&PKEY_AppUserModel_ID).ok()?;
        let text = PropVariantToStringAlloc(&value).ok()?;
        take_string(text).filter(|s| !s.is_empty())
    }
}

fn process_app_id(pid: u32) -> Option<String> {
    // SAFETY: the handle is closed after the query; the buffer holds `len`
    // characters as the second call expects.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut len = 0u32;
        let _ = GetApplicationUserModelId(process, &mut len, None);
        let mut buf = vec![0u16; len as usize];
        let status = (len > 0)
            .then(|| GetApplicationUserModelId(process, &mut len, Some(PWSTR(buf.as_mut_ptr()))));
        let _ = CloseHandle(process);
        if status != Some(ERROR_SUCCESS) {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end])).filter(|s| !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(target: Option<&str>) -> App {
        App {
            id: "x".into(),
            name: "X".into(),
            target: target.map(Into::into),
            icon: None,
        }
    }

    #[test]
    fn program_is_the_file_stem_of_an_exe_target() {
        assert_eq!(
            app(Some(
                r"C:\Users\x\AppData\Local\Programs\Microsoft VS Code\Code.exe"
            ))
            .program(),
            Some("Code".into())
        );
        assert_eq!(app(Some(r"C:\docs\readme.txt")).program(), None);
        assert_eq!(app(None).program(), None);
    }
}
