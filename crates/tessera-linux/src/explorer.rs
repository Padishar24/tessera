//! File Explorer tabs exist only on Windows.

pub fn open_tab_or_window() -> anyhow::Result<()> {
    anyhow::bail!(crate::unsupported("Opening File Explorer tabs"))
}
