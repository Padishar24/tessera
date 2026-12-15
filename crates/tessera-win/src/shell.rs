//! Helpers for Explorer/shell and simple message boxes.

use std::path::Path;

use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MessageBoxW,
    SW_SHOWNORMAL,
};
use windows::core::{HSTRING, w};

/// Opens a file or folder with the associated application. Files without
/// an association (e.g. `.toml`) are opened in Notepad.
pub fn open_path(path: &Path) -> anyhow::Result<()> {
    let target = HSTRING::from(path.as_os_str());
    // SAFETY: valid, null-terminated strings.
    let result = unsafe { ShellExecuteW(None, w!("open"), &target, None, None, SW_SHOWNORMAL) };
    // Per the docs, values <= 32 indicate an error.
    if result.0 as usize > 32 {
        return Ok(());
    }
    std::process::Command::new("notepad.exe")
        .arg(path)
        .spawn()?;
    Ok(())
}

/// Opens the Task Manager (Ctrl+Shift+Escape).
pub fn open_task_manager() -> anyhow::Result<()> {
    open("taskmgr.exe")
}

/// Opens a program, file, folder or link (also `shell:AppsFolder\<AppID>`
/// for Store apps) as the Run dialog would.
pub fn open(target: &str) -> anyhow::Result<()> {
    let target = HSTRING::from(target);
    // SAFETY: valid, null-terminated strings.
    let result = unsafe { ShellExecuteW(None, w!("open"), &target, None, None, SW_SHOWNORMAL) };
    // Per the docs, values <= 32 indicate an error.
    anyhow::ensure!(
        result.0 as usize > 32,
        "cannot be opened (error {})",
        result.0 as usize
    );
    Ok(())
}

/// Starts `program` (a program, file, folder or link, as in [`open`]) with
/// `parameters`, as the Run dialog would.
pub fn run(program: &str, parameters: &str) -> anyhow::Result<()> {
    let program = HSTRING::from(program);
    let parameters = HSTRING::from(parameters);
    // SAFETY: valid, null-terminated strings.
    let result =
        unsafe { ShellExecuteW(None, w!("open"), &program, &parameters, None, SW_SHOWNORMAL) };
    // Per the docs, values <= 32 indicate an error.
    anyhow::ensure!(
        result.0 as usize > 32,
        "cannot be started (error {})",
        result.0 as usize
    );
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub enum MessageKind {
    Info,
    Warning,
    Error,
}

/// Modal message box without a parent window.
pub fn message_box(title: &str, text: &str, kind: MessageKind) {
    let icon = match kind {
        MessageKind::Info => MB_ICONINFORMATION,
        MessageKind::Warning => MB_ICONWARNING,
        MessageKind::Error => MB_ICONERROR,
    };
    // SAFETY: valid, null-terminated strings.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(title),
            MB_OK | MB_SETFOREGROUND | icon,
        );
    }
}

/// Like [`message_box`], but does not block the calling thread.
pub fn message_box_async(title: &str, text: &str, kind: MessageKind) {
    let (title, text) = (title.to_owned(), text.to_owned());
    std::thread::spawn(move || message_box(&title, &text, kind));
}
