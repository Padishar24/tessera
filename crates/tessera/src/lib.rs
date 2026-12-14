//! Code shared by `tessera.exe` (daemon) and `tesserac.exe` (CLI).

// The platform layer: `tessera-win` on Windows, `tessera-linux` on Linux. Both
// have the same module API, so the code uses either one as `platform`.
#[cfg(target_os = "linux")]
extern crate tessera_linux as platform;
#[cfg(windows)]
extern crate tessera_win as platform;

pub mod daemon;
pub mod logging;
pub mod paths;
mod tray;
mod watch;
mod wm;
