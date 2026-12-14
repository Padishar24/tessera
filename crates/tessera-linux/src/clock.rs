//! Date and time for the task bar: the local time, formatted after the
//! Windows format pictures of the configuration (`HH:mm`, `ddd d.M.`, see
//! `taskbar.time_format`/`date_format`), so that one configuration shows
//! the same on both platforms.
//!
//! The time zone is the system's (`TZ`, else `/etc/localtime`), read by
//! `jiff` together with the zoneinfo database, so daylight saving time
//! switches on time. Names of weekdays and months and the AM/PM markers
//! come from the user's `LC_TIME` locale through the C library
//! (`newlocale` + `nl_langinfo_l`, which leaves the process's locale
//! alone), as Windows takes them from the user's locale; without one (the
//! `C` locale, or one that is not installed) they are English.
//!
//! The pictures follow `GetTimeFormatEx` and `GetDateFormatEx`: `h hh H HH
//! m mm s ss t tt` in a time, `d dd ddd dddd M MM MMM MMMM y yy yyyy` in a
//! date, text in single quotes (`''` for a quote) and every other character
//! as it is. Letters of the other kind are copied, as Windows does.

use std::ffi::CStr;
use std::sync::OnceLock;

/// The parts of a moment the pictures need, in local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Moment {
    year: i32,
    /// 1 – 12.
    month: u32,
    day: u32,
    /// 0 = Sunday.
    weekday: u32,
    hour: u32,
    minute: u32,
    second: u32,
    millisecond: u32,
}

fn now() -> Moment {
    let now = jiff::ZonedDateTime::now();
    let n = |v: i8| u32::from(v.max(0).cast_unsigned());
    Moment {
        year: i32::from(now.year()),
        month: n(now.month()),
        day: n(now.day()),
        weekday: n(now.weekday().to_sunday_zero_offset()),
        hour: n(now.hour()),
        minute: n(now.minute()),
        second: n(now.second()),
        millisecond: u32::from(now.millisecond().max(0).cast_unsigned()),
    }
}

/// Names of a locale.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Names {
    /// Sunday first.
    short_days: [String; 7],
    days: [String; 7],
    short_months: [String; 12],
    months: [String; 12],
    am: String,
    pm: String,
}

impl Names {
    fn english() -> Self {
        let owned = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let days = [
            "Sunday",
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
        ];
        let months = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ];
        let short = |v: &[&str]| v.iter().map(|s| s[..3].to_owned()).collect::<Vec<_>>();
        Self {
            short_days: short(&days).try_into().expect("seven"),
            days: owned(&days).try_into().expect("seven"),
            short_months: short(&months).try_into().expect("twelve"),
            months: owned(&months).try_into().expect("twelve"),
            am: "AM".into(),
            pm: "PM".into(),
        }
    }

    /// The names of the user's `LC_TIME` locale, read once.
    fn get() -> &'static Self {
        static NAMES: OnceLock<Names> = OnceLock::new();
        NAMES.get_or_init(|| locale_names().unwrap_or_else(Self::english))
    }
}

/// The names of the locale that `LC_ALL`, `LC_TIME` or `LANG` select;
/// `None` for the `C` locale or one that is not installed.
fn locale_names() -> Option<Names> {
    // SAFETY: `newlocale` with a valid mask, a null-terminated name and no
    // base locale creates a new locale object or returns null; it is freed
    // below and only used in between.
    let locale = unsafe { libc::newlocale(libc::LC_TIME_MASK, c"".as_ptr(), std::ptr::null_mut()) };
    if locale.is_null() {
        return None;
    }
    let item = |item: libc::nl_item| -> String {
        // SAFETY: `locale` is a valid locale object; `nl_langinfo_l` returns
        // a pointer to a null-terminated string owned by it (never null),
        // which is copied before the locale is freed.
        unsafe {
            let text = libc::nl_langinfo_l(item, locale);
            if text.is_null() {
                String::new()
            } else {
                CStr::from_ptr(text).to_string_lossy().into_owned()
            }
        }
    };
    let list = |first: libc::nl_item, count: libc::nl_item| -> Vec<String> {
        (0..count).map(|i| item(first + i)).collect()
    };
    let mut names = Names {
        short_days: list(libc::ABDAY_1, 7).try_into().ok()?,
        days: list(libc::DAY_1, 7).try_into().ok()?,
        short_months: list(libc::ABMON_1, 12).try_into().ok()?,
        months: list(libc::MON_1, 12).try_into().ok()?,
        am: item(libc::AM_STR),
        pm: item(libc::PM_STR),
    };
    // Locales that write 24 hours (de_DE, fr_FR, ...) have no AM/PM
    // markers; a 12-hour picture would then not tell morning from
    // evening. Windows shows "AM"/"PM" for them, so does Tessera.
    if names.am.is_empty() || names.pm.is_empty() {
        names.am = "AM".into();
        names.pm = "PM".into();
    }
    // SAFETY: created above, not used afterwards.
    unsafe { libc::freelocale(locale) };
    (!names.days[0].is_empty()).then_some(names)
}

/// The current time in a Windows format picture, e.g. `HH:mm` or
/// `h:mm:ss tt`. Empty for an empty picture.
pub fn time(picture: &str) -> String {
    format(picture, &now(), Names::get(), Kind::Time)
}

/// Today's date in a Windows format picture, e.g. `ddd d MMM` or
/// `yyyy-MM-dd`. Empty for an empty picture.
pub fn date(picture: &str) -> String {
    format(picture, &now(), Names::get(), Kind::Date)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Time,
    Date,
}

/// `picture` filled in with `moment`, see the module documentation.
fn format(picture: &str, moment: &Moment, names: &Names, kind: Kind) -> String {
    let mut out = String::new();
    let chars: Vec<char> = picture.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            // Quoted text up to the next single quote; two of them stand
            // for one.
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        out.push('\'');
                        i += 2;
                        continue;
                    }
                    break;
                }
                out.push(chars[i]);
                i += 1;
            }
            i += 1;
            continue;
        }
        let run = chars[i..].iter().take_while(|&&x| x == c).count();
        i += run;
        let field = match (kind, c) {
            (Kind::Time, 'h') => {
                let hour = match moment.hour % 12 {
                    0 => 12,
                    h => h,
                };
                Some(number(hour, run))
            }
            (Kind::Time, 'H') => Some(number(moment.hour, run)),
            (Kind::Time, 'm') => Some(number(moment.minute, run)),
            (Kind::Time, 's') => Some(number(moment.second, run)),
            (Kind::Time, 't') => {
                let marker = if moment.hour < 12 {
                    &names.am
                } else {
                    &names.pm
                };
                Some(if run == 1 {
                    marker.chars().take(1).collect()
                } else {
                    marker.clone()
                })
            }
            (Kind::Date, 'd') => {
                let weekday = moment.weekday as usize % 7;
                Some(match run {
                    1 | 2 => number(moment.day, run),
                    3 => names.short_days[weekday].clone(),
                    _ => names.days[weekday].clone(),
                })
            }
            (Kind::Date, 'M') => {
                let month = (moment.month as usize).clamp(1, 12) - 1;
                Some(match run {
                    1 | 2 => number(moment.month, run),
                    3 => names.short_months[month].clone(),
                    _ => names.months[month].clone(),
                })
            }
            (Kind::Date, 'y') => {
                let year = moment.year.unsigned_abs();
                Some(match run {
                    1 => (year % 100).to_string(),
                    2 => format!("{:02}", year % 100),
                    _ => year.to_string(),
                })
            }
            // The era: the Gregorian calendar only has one worth naming.
            (Kind::Date, 'g') => Some(String::new()),
            _ => None,
        };
        match field {
            Some(text) => out.push_str(&text),
            None => out.extend(std::iter::repeat_n(c, run)),
        }
    }
    out
}

/// `value` with a leading zero for a doubled letter (`HH`, `dd`, …).
fn number(value: u32, run: usize) -> String {
    if run >= 2 {
        format!("{value:02}")
    } else {
        value.to_string()
    }
}

/// Milliseconds until the displayed time changes: to the next full second
/// if it shows `seconds`, otherwise to the next full minute.
pub fn ms_until_change(seconds: bool) -> u32 {
    let now = now();
    until_change(now.second, now.millisecond, seconds)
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

    /// Monday, 7 March 2022, 09:05:03.
    fn morning() -> Moment {
        Moment {
            year: 2022,
            month: 3,
            day: 7,
            weekday: 1,
            hour: 9,
            minute: 5,
            second: 3,
            millisecond: 0,
        }
    }

    fn time_of(picture: &str, moment: &Moment) -> String {
        format(picture, moment, &Names::english(), Kind::Time)
    }

    fn date_of(picture: &str, moment: &Moment) -> String {
        format(picture, moment, &Names::english(), Kind::Date)
    }

    #[test]
    fn times_follow_the_windows_pictures() {
        let m = morning();
        assert_eq!(time_of("HH:mm", &m), "09:05");
        assert_eq!(time_of("H:mm:ss", &m), "9:05:03");
        assert_eq!(time_of("h:mm tt", &m), "9:05 AM");
        assert_eq!(time_of("hh:mm t", &m), "09:05 A");
        let evening = Moment { hour: 21, ..m };
        assert_eq!(time_of("h:mm tt", &evening), "9:05 PM");
        let midnight = Moment { hour: 0, ..m };
        assert_eq!(time_of("h tt", &midnight), "12 AM");
        // Quoted text and characters without meaning stay as they are;
        // date letters in a time too.
        assert_eq!(time_of("'it''s' HH 'Uhr'", &m), "it's 09 Uhr");
        assert_eq!(time_of("HH.mm d", &m), "09.05 d");
        assert_eq!(time_of("", &m), "");
    }

    #[test]
    fn dates_follow_the_windows_pictures() {
        let m = morning();
        assert_eq!(date_of("ddd d.M.", &m), "Mon 7.3.");
        assert_eq!(date_of("dddd, d MMMM yyyy", &m), "Monday, 7 March 2022");
        assert_eq!(date_of("yyyy-MM-dd", &m), "2022-03-07");
        assert_eq!(date_of("dd MMM yy", &m), "07 Mar 22");
        assert_eq!(date_of("d/M/y", &m), "7/3/22");
        assert_eq!(date_of("'today' HH", &m), "today HH");
    }

    #[test]
    fn the_real_clock_runs() {
        assert_eq!(time("HH:mm").len(), 5);
        assert_eq!(date("yyyy-MM-dd").len(), 10);
        assert_eq!(time("'now'"), "now");
        assert_eq!(date(""), "");
        assert!(ms_until_change(true) <= 1020);
    }

    #[test]
    fn waits_until_the_next_minute_or_second() {
        assert_eq!(until_change(0, 0, false), 60_020);
        assert_eq!(until_change(59, 500, false), 520);
        assert_eq!(until_change(60, 999, false), 21);
        assert_eq!(until_change(30, 250, true), 770);
    }
}
