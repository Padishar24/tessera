//! State of the computer for the indicators of the task bar: battery,
//! processor load and memory in use. Plain queries, cheap enough to be made
//! every few seconds.

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

/// `BatteryFlag`: the system has no battery.
const NO_BATTERY: u8 = 128;
/// `BatteryFlag` and `BatteryLifePercent`: unknown.
const UNKNOWN: u8 = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    /// 0 – 100.
    pub percent: u8,
    /// Runs on mains power (and charges, unless full).
    pub plugged: bool,
}

/// The battery, if the computer has one whose charge is known.
pub fn battery() -> Option<Battery> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is a local output buffer.
    unsafe { GetSystemPowerStatus(&mut status) }.ok()?;
    battery_of(&status)
}

fn battery_of(status: &SYSTEM_POWER_STATUS) -> Option<Battery> {
    let present = status.BatteryFlag != UNKNOWN && status.BatteryFlag & NO_BATTERY == 0;
    (present && status.BatteryLifePercent <= 100).then_some(Battery {
        percent: status.BatteryLifePercent,
        plugged: status.ACLineStatus == 1,
    })
}

/// Physical memory in use, in percent.
pub fn memory() -> Option<u8> {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` is a local output buffer with its size set.
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    u8::try_from(status.dwMemoryLoad.min(100)).ok()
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

/// Idle and total (kernel + user, the kernel time includes the idle time)
/// time of all processors in 100 ns units.
fn system_times() -> Option<(u64, u64)> {
    let (mut idle, mut kernel, mut user) = Default::default();
    // SAFETY: local output buffers.
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    Some((ticks(idle), ticks(kernel) + ticks(user)))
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
    fn battery_only_if_there_is_one_with_a_known_charge() {
        let status = |flag, percent, ac| SYSTEM_POWER_STATUS {
            ACLineStatus: ac,
            BatteryFlag: flag,
            BatteryLifePercent: percent,
            ..Default::default()
        };
        assert_eq!(
            battery_of(&status(8, 80, 1)),
            Some(Battery {
                percent: 80,
                plugged: true
            })
        );
        assert_eq!(
            battery_of(&status(0, 15, 0)),
            Some(Battery {
                percent: 15,
                plugged: false
            })
        );
        assert_eq!(battery_of(&status(NO_BATTERY, 255, 1)), None);
        assert_eq!(battery_of(&status(UNKNOWN, 50, 1)), None);
        assert_eq!(battery_of(&status(1, UNKNOWN, 1)), None);
    }

    #[test]
    fn readings_are_percentages() {
        assert!(memory().is_some_and(|m| m <= 100));
        let mut meter = CpuMeter::default();
        assert_eq!(meter.sample(), None);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(meter.sample().is_none_or(|l| l <= 100));
    }
}
