//! File Explorer tabs exist only on Windows; here `open-explorer` (Win+E)
//! opens the home folder in the file manager.

/// Opens the home folder with the default program for folders.
pub fn open_tab_or_window() -> anyhow::Result<()> {
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("no home folder"))?;
    crate::shell::open_path(&home)
}
