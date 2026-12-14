//! Battery, memory and processor load for the task bar.
//!
//! TODO: `/sys/class/power_supply`, `/proc/meminfo`, `/proc/stat`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub plugged: bool,
}

pub fn battery() -> Option<Battery> {
    None
}

pub fn memory() -> Option<u8> {
    None
}

#[derive(Debug, Default)]
pub struct CpuMeter(());

impl CpuMeter {
    pub fn sample(&mut self) -> Option<u8> {
        None
    }

    pub fn reset(&mut self) {}
}
