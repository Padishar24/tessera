//! State of the computer for the indicators of the task bar: battery,
//! processor load and memory in use. Read from the kernel's text files
//! (`/sys/class/power_supply`, `/proc/meminfo`, `/proc/stat`), cheap
//! enough to be read every few seconds. The parsing is kept apart from the
//! reading so it can be tested with sample contents.

use std::fs;
use std::path::Path;

/// Where the kernel lists batteries, mains adapters and USB power supplies.
const POWER_SUPPLIES: &str = "/sys/class/power_supply";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    /// 0 – 100.
    pub percent: u8,
    /// Runs on mains power (and charges, unless full).
    pub plugged: bool,
}

/// The battery, if the computer has one whose charge is known. Several
/// batteries (some laptops have two) count as one.
pub fn battery() -> Option<Battery> {
    let entries = fs::read_dir(POWER_SUPPLIES).ok()?;
    let supplies: Vec<Supply> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let dir = entry.path();
            supply_of(|name| read_attribute(&dir, name))
        })
        .collect();
    battery_of(&supplies)
}

fn read_attribute(dir: &Path, name: &str) -> Option<String> {
    let text = fs::read_to_string(dir.join(name)).ok()?;
    Some(text.trim().to_owned())
}

/// What one entry of `/sys/class/power_supply` tells about the power.
#[derive(Debug, Clone, PartialEq)]
enum Supply {
    /// A battery that powers the computer (not that of a mouse or a
    /// headset).
    Battery {
        /// `capacity`, 0 – 100.
        percent: u8,
        /// Charge now and when full (energy or charge, the driver decides),
        /// to weigh several batteries by their size.
        charge: Option<(u64, u64)>,
        /// `status`: Charging, Discharging, Full, Not charging, Unknown.
        status: String,
    },
    /// A mains adapter or a USB port that can power the computer.
    External { online: bool },
}

/// The supply described by the attribute files `read` returns (trimmed
/// contents by file name), or `None` if it does not matter here.
fn supply_of(read: impl Fn(&str) -> Option<String>) -> Option<Supply> {
    match read("type")?.as_str() {
        "Battery" => {
            // `Device` scope: the battery of a peripheral, e.g. a mouse.
            if read("scope").as_deref() == Some("Device") || read("present").as_deref() == Some("0")
            {
                return None;
            }
            let number = |name: &str| read(name)?.parse::<u64>().ok();
            let charge = number("energy_now")
                .zip(number("energy_full"))
                .or_else(|| number("charge_now").zip(number("charge_full")));
            Some(Supply::Battery {
                percent: u8::try_from(number("capacity")?.min(100)).ok()?,
                charge,
                status: read("status").unwrap_or_default(),
            })
        }
        "Mains" | "USB" => Some(Supply::External {
            online: read("online").as_deref() == Some("1"),
        }),
        _ => None,
    }
}

/// The batteries among `supplies` as one, and whether the computer is
/// plugged in: an external supply is online, or a battery charges (or
/// does not, though plugged in: full, or held below a charge limit).
fn battery_of(supplies: &[Supply]) -> Option<Battery> {
    let mut percents = Vec::new();
    let mut charges = Vec::new();
    let mut plugged = false;
    for supply in supplies {
        match supply {
            Supply::Battery {
                percent,
                charge,
                status,
            } => {
                percents.push(u64::from(*percent));
                charges.push(*charge);
                plugged |= matches!(status.as_str(), "Charging" | "Full" | "Not charging");
            }
            Supply::External { online } => plugged |= online,
        }
    }
    let count = u64::try_from(percents.len()).ok().filter(|n| *n > 0)?;
    let weighed = charges
        .iter()
        .copied()
        .collect::<Option<Vec<_>>>()
        .and_then(|charges| {
            let (now, full) = charges
                .iter()
                .fold((0, 0), |(n, f), (now, full)| (n + now, f + full));
            (full > 0).then(|| (now * 100 + full / 2) / full)
        });
    // One battery: its own figure, which the driver may have calibrated.
    let percent = match weighed {
        Some(weighed) if count > 1 => weighed,
        _ => (percents.iter().sum::<u64>() + count / 2) / count,
    };
    Some(Battery {
        percent: u8::try_from(percent.min(100)).ok()?,
        plugged,
    })
}

/// Physical memory in use, in percent.
pub fn memory() -> Option<u8> {
    memory_of(&fs::read_to_string("/proc/meminfo").ok()?)
}

/// Memory in use from the contents of `/proc/meminfo`: what is not
/// available for new programs (`MemTotal` − `MemAvailable`), rounded.
fn memory_of(meminfo: &str) -> Option<u8> {
    let field = |name: &str| {
        meminfo.lines().find_map(|line| {
            let rest = line.strip_prefix(name)?.strip_prefix(':')?;
            rest.split_whitespace().next()?.parse::<u64>().ok()
        })
    };
    let total = field("MemTotal").filter(|t| *t > 0)?;
    let available = field("MemAvailable")?.min(total);
    let used = total - available;
    u8::try_from((used * 100 + total / 2) / total).ok()
}

/// Processor load between two calls of [`CpuMeter::sample`].
#[derive(Debug, Default)]
pub struct CpuMeter {
    /// Idle and total time of all processors at the last sample.
    last: Option<(u64, u64)>,
}

impl CpuMeter {
    /// The load in percent since the last call; `None` the first time.
    pub fn sample(&mut self) -> Option<u8> {
        let now = system_times()?;
        let load = self.last.and_then(|before| load(before, now));
        self.last = Some(now);
        load
    }

    /// Forgets the last sample, e.g. while the load is not shown.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

fn system_times() -> Option<(u64, u64)> {
    times_of(&fs::read_to_string("/proc/stat").ok()?)
}

/// Idle and total time of all processors in clock ticks, from the `cpu`
/// line of `/proc/stat`: user, nice, system, idle, iowait, irq, softirq,
/// steal, then guest and guest_nice, which are part of user and nice
/// already and so not added. Waiting for input/output counts as idle.
fn times_of(stat: &str) -> Option<(u64, u64)> {
    let line = stat.lines().find(|line| line.starts_with("cpu "))?;
    let values: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .take(8)
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    // Kernels before 2.6 had only the first four.
    let idle = values.get(3)? + values.get(4).unwrap_or(&0);
    Some((idle, values.iter().sum()))
}

/// Busy share of the time between two samples of (idle, total), rounded.
fn load((idle0, total0): (u64, u64), (idle1, total1): (u64, u64)) -> Option<u8> {
    let total = total1.checked_sub(total0).filter(|t| *t > 0)?;
    let idle = idle1.saturating_sub(idle0).min(total);
    let busy = total - idle;
    u8::try_from((busy * 100 + total / 2) / total).ok()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn load_is_the_busy_share_between_samples() {
        assert_eq!(load((0, 0), (750, 1000)), Some(25));
        assert_eq!(load((100, 1000), (100, 2000)), Some(100));
        assert_eq!(load((100, 1000), (1100, 2000)), Some(0));
        assert_eq!(load((0, 0), (2, 3)), Some(33));
        // No time passed, or the counters went back.
        assert_eq!(load((5, 10), (5, 10)), None);
        assert_eq!(load((5, 10), (1, 2)), None);
        // More idle than total time (rounding of the counters).
        assert_eq!(load((0, 0), (1200, 1000)), Some(0));
    }

    #[test]
    fn stat_gives_idle_and_total_ticks() {
        let stat = "cpu  100 5 50 800 20 3 2 1 40 0\n\
                    cpu0 50 2 25 400 10 1 1 0 20 0\n\
                    intr 12345 0 0\n";
        // Idle 800 + iowait 20; total of the first eight, without guest.
        assert_eq!(times_of(stat), Some((820, 981)));
        assert_eq!(times_of("cpu  1 2 3 4\n"), Some((4, 10)));
        assert_eq!(times_of("cpu0 1 2 3 4\n"), None);
        assert_eq!(times_of("cpu  1 2 x 4\n"), None);
        assert_eq!(times_of("cpu  1 2 3\n"), None);
    }

    #[test]
    fn memory_in_use_is_total_minus_available() {
        let meminfo = "MemTotal:       16000000 kB\n\
                       MemFree:         1000000 kB\n\
                       MemAvailable:    4000000 kB\n\
                       Buffers:          500000 kB\n";
        assert_eq!(memory_of(meminfo), Some(75));
        assert_eq!(memory_of("MemTotal: 3 kB\nMemAvailable: 1 kB\n"), Some(67));
        assert_eq!(memory_of("MemTotal: 0 kB\nMemAvailable: 0 kB\n"), None);
        assert_eq!(memory_of("MemTotal: 100 kB\n"), None);
        // `MemTotalX` is another field.
        assert_eq!(memory_of("MemTotalX: 100 kB\nMemAvailable: 1 kB\n"), None);
    }

    fn supply(files: &[(&str, &str)]) -> Option<Supply> {
        let files: HashMap<&str, &str> = files.iter().copied().collect();
        supply_of(|name| files.get(name).map(|v| (*v).to_owned()))
    }

    fn battery_supply(percent: u8, charge: Option<(u64, u64)>, status: &str) -> Supply {
        Supply::Battery {
            percent,
            charge,
            status: status.to_owned(),
        }
    }

    #[test]
    fn supplies_are_read_from_their_attributes() {
        assert_eq!(
            supply(&[
                ("type", "Battery"),
                ("present", "1"),
                ("capacity", "81"),
                ("status", "Discharging"),
                ("energy_now", "40000000"),
                ("energy_full", "50000000"),
            ]),
            Some(battery_supply(
                81,
                Some((40_000_000, 50_000_000)),
                "Discharging"
            ))
        );
        // Charge instead of energy; no status.
        assert_eq!(
            supply(&[
                ("type", "Battery"),
                ("capacity", "5"),
                ("charge_now", "100"),
                ("charge_full", "2000"),
            ]),
            Some(battery_supply(5, Some((100, 2000)), ""))
        );
        // The battery of a mouse, a missing one, one without a charge.
        assert_eq!(
            supply(&[("type", "Battery"), ("scope", "Device"), ("capacity", "50")]),
            None
        );
        assert_eq!(
            supply(&[("type", "Battery"), ("present", "0"), ("capacity", "0")]),
            None
        );
        assert_eq!(supply(&[("type", "Battery")]), None);
        assert_eq!(
            supply(&[("type", "Mains"), ("online", "1")]),
            Some(Supply::External { online: true })
        );
        assert_eq!(
            supply(&[("type", "USB"), ("online", "0")]),
            Some(Supply::External { online: false })
        );
        assert_eq!(supply(&[("type", "UPS"), ("online", "1")]), None);
        assert_eq!(supply(&[]), None);
    }

    #[test]
    fn batteries_and_adapters_make_one_battery() {
        let on_mains = Supply::External { online: true };
        let off_mains = Supply::External { online: false };
        // A desktop: no battery.
        assert_eq!(battery_of(std::slice::from_ref(&on_mains)), None);
        assert_eq!(
            battery_of(&[battery_supply(80, None, "Discharging"), off_mains.clone()]),
            Some(Battery {
                percent: 80,
                plugged: false
            })
        );
        assert_eq!(
            battery_of(&[battery_supply(80, None, "Discharging"), on_mains]),
            Some(Battery {
                percent: 80,
                plugged: true
            })
        );
        // The status alone tells it, too.
        for status in ["Charging", "Full", "Not charging"] {
            let battery = battery_of(&[battery_supply(100, None, status), off_mains.clone()]);
            assert!(battery.is_some_and(|b| b.plugged), "{status}");
        }
        // Two batteries, weighed by their size: 10 of 20 and 30 of 30.
        let two = [
            battery_supply(50, Some((10, 20)), "Discharging"),
            battery_supply(100, Some((30, 30)), "Discharging"),
        ];
        assert_eq!(battery_of(&two).map(|b| b.percent), Some(80));
        // Without sizes, the mean.
        let two = [
            battery_supply(50, None, "Discharging"),
            battery_supply(100, Some((30, 30)), "Discharging"),
        ];
        assert_eq!(battery_of(&two).map(|b| b.percent), Some(75));
    }

    #[test]
    fn readings_are_percentages() {
        assert!(memory().is_some_and(|m| m <= 100));
        assert!(battery().is_none_or(|b| b.percent <= 100));
        let mut meter = CpuMeter::default();
        assert_eq!(meter.sample(), None);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(meter.sample().is_none_or(|l| l <= 100));
    }
}
