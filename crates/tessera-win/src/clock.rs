//! Local date and time as text, formatted by Windows in the user's locale.

use windows::Win32::Globalization::{
    ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx, GetTimeFormatEx, TIME_FORMAT_FLAGS,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::core::{HSTRING, PCWSTR};

/// The current time in a Windows format picture, e.g. `HH:mm` or
/// `h:mm:ss tt`. Empty for an empty or invalid picture.
pub fn time(picture: &str) -> String {
    if picture.is_empty() {
        return String::new();
    }
    let picture = HSTRING::from(picture);
    let mut buf = [0u16; 128];
    // SAFETY: null selects the user's locale and the current time; the
    // picture is null-terminated and `buf` is passed with its length.
    let len = unsafe {
        GetTimeFormatEx(
            PCWSTR::null(),
            TIME_FORMAT_FLAGS(0),
            None,
            &picture,
            Some(&mut buf),
        )
    };
    text(&buf, len)
}

/// Today's date in a Windows format picture, e.g. `ddd d MMM` or
/// `yyyy-MM-dd`. Empty for an empty or invalid picture.
pub fn date(picture: &str) -> String {
    if picture.is_empty() {
        return String::new();
    }
    let picture = HSTRING::from(picture);
    let mut buf = [0u16; 128];
    // SAFETY: null selects the user's locale, today and the default
    // calendar; the picture is null-terminated and `buf` is passed with its
    // length.
    let len = unsafe {
        GetDateFormatEx(
            PCWSTR::null(),
            ENUM_DATE_FORMATS_FLAGS(0),
            None,
            &picture,
            Some(&mut buf),
            PCWSTR::null(),
        )
    };
    text(&buf, len)
}

/// `len` counts the terminating null; 0 means the call failed.
fn text(buf: &[u16], len: i32) -> String {
    let len = usize::try_from(len).unwrap_or(0).saturating_sub(1);
    String::from_utf16_lossy(&buf[..len.min(buf.len())])
}

/// Milliseconds until the displayed time changes: to the next full second
/// if it shows `seconds`, otherwise to the next full minute.
pub fn ms_until_change(seconds: bool) -> u32 {
    // SAFETY: pure query.
    let now = unsafe { GetLocalTime() };
    until_change(
        u32::from(now.wSecond),
        u32::from(now.wMilliseconds),
        seconds,
    )
}

fn until_change(second: u32, millisecond: u32, seconds: bool) -> u32 {
    let into_second = millisecond.min(999);
    let into_period = if seconds {
        into_second
    } else {
        // A leap second (60) counts as the last second of the minute.
        second.min(59) * 1000 + into_second
    };
    let period = if seconds { 1000 } else { 60_000 };
    // A little past the boundary, so the new value is certain to be there.
    period - into_period + 20
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_follow_the_picture() {
        assert_eq!(time("'now'"), "now");
        assert_eq!(date("'today'"), "today");
        assert_eq!(time("HH:mm").len(), 5);
        assert_eq!(date("yyyy-MM-dd").len(), 10);
        assert_eq!(time(""), "");
        assert_eq!(date(""), "");
    }

    #[test]
    fn waits_until_the_next_minute_or_second() {
        assert_eq!(until_change(0, 0, false), 60_020);
        assert_eq!(until_change(59, 500, false), 520);
        assert_eq!(until_change(60, 999, false), 21);
        assert_eq!(until_change(30, 250, true), 770);
    }
}
