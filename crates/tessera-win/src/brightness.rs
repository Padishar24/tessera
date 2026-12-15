//! The brightness of the built-in screen. Windows handles the brightness
//! keys itself (in the firmware or its own drivers), so the action
//! `brightness` only exists for river; here it reports that.

/// Would change the brightness by `percent` points.
pub fn change(percent: i32) {
    tracing::info!(percent, "Windows changes the screen brightness itself");
}
