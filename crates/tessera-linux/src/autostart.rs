//! Starting with the session.
//!
//! TODO: an XDG autostart entry or a line in `~/.config/river/init`.

use std::path::Path;

pub fn is_enabled() -> bool {
    false
}

pub fn set(_enabled: bool, _exe: &Path) -> anyhow::Result<()> {
    anyhow::bail!(crate::unsupported("Autostart"))
}

/// On Windows switches an entry of the former name over; there is none here.
pub fn migrate_legacy(_exe: &Path) -> anyhow::Result<bool> {
    Ok(false)
}
