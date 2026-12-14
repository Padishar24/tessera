//! Date and time for the task bar.
//!
//! TODO: local time formatted after the Windows-style picture (`HH:mm`,
//! `ddd d.M.`), when the task bar is ported.

use std::time::{SystemTime, UNIX_EPOCH};

pub fn time(_picture: &str) -> String {
    String::new()
}

pub fn date(_picture: &str) -> String {
    String::new()
}

/// Milliseconds until the next full second or minute.
pub fn ms_until_change(seconds: bool) -> u32 {
    let period = if seconds { 1_000 } else { 60_000 };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    (period - (now % period)) as u32
}
