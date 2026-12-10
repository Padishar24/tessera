//! Live picture of a window in a small popup, e.g. below its entry in the
//! task bar. The desktop window manager draws it (a DWM thumbnail), so it
//! also shows windows that are covered or minimized.

use tessera_core::config::Color;
use tessera_core::geometry::{Rect, scale_px};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
    DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmSetWindowAttribute,
    DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, HDC, InvalidateRect,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect,
    GetWindowLongPtrW, HWND_TOPMOST, RegisterClassW, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_ERASEBKGND, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::w;

use crate::window::Window;

/// Largest picture in logical pixels.
const MAX_WIDTH: u32 = 320;
const MAX_HEIGHT: u32 = 200;
/// Frame around the picture and distance from the anchor.
const PADDING: u32 = 6;
const DISTANCE: u32 = 4;

/// Size of the picture for a source of `source` pixels: as large as fits
/// into `max`, in the proportions of the source, never enlarged.
fn fit(source: (i32, i32), max: (i32, i32)) -> (i32, i32) {
    let (w, h) = (i64::from(source.0.max(1)), i64::from(source.1.max(1)));
    let (mw, mh) = (i64::from(max.0.max(1)), i64::from(max.1.max(1)));
    // Compare w/h with mw/mh without fractions.
    let (width, height) = if w * mh >= h * mw {
        (mw.min(w), (h * mw.min(w) / w).max(1))
    } else {
        ((w * mh.min(h) / h).max(1), mh.min(h))
    };
    (width as i32, height as i32)
}

/// Where a popup of `size` goes: centered below `anchor`, moved as far as
/// needed to stay within `bounds`; above it where there is no room below.
pub(crate) fn place(anchor: Rect, size: (i32, i32), distance: i32, bounds: Rect) -> Rect {
    let x = anchor.x + (anchor.width - size.0) / 2;
    let x = x.min(bounds.right() - size.0).max(bounds.x);
    let below = anchor.bottom() + distance;
    let y = if below + size.1 > bounds.bottom() {
        (anchor.y - distance - size.1).max(bounds.y)
    } else {
        below
    };
    Rect::new(x, y, size.0, size.1)
}

pub struct Preview {
    hwnd: HWND,
    /// The registered picture and the window it shows.
    shown: Option<(isize, Window)>,
}

impl Preview {
    pub fn new() -> anyhow::Result<Self> {
        let class = w!("Tessera.Preview");
        // SAFETY: standard window class/creation; the window lives until Drop.
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            };
            // Fails if the class is already registered - harmless.
            RegisterClassW(&wc);
            // Never gets the focus and stays out of Alt+Tab and of the
            // windows Tessera manages.
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                class,
                w!("Tessera preview"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            // Windows 10 knows no rounded corners: ignored there.
            let round = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const round).cast(),
                size_of_val(&round) as u32,
            );
            Ok(Self { hwnd, shown: None })
        }
    }

    /// The window whose picture is shown.
    pub fn source(&self) -> Option<Window> {
        self.shown.map(|(_, window)| window)
    }

    /// Shows the picture of `source` below `anchor` (e.g. its entry in a
    /// task bar) on the monitor `bounds`, on a frame in `background`.
    /// `false` if the window has no picture (e.g. it is gone).
    pub fn show(
        &mut self,
        source: Window,
        anchor: Rect,
        bounds: Rect,
        dpi: u32,
        background: Color,
    ) -> bool {
        if self.source() != Some(source) {
            self.release();
            // SAFETY: own window as the target; released in `release`.
            match unsafe { DwmRegisterThumbnail(self.hwnd, source.0) } {
                Ok(thumbnail) => self.shown = Some((thumbnail, source)),
                Err(_) => {
                    self.hide();
                    return false;
                }
            }
        }
        let (thumbnail, _) = self.shown.expect("registered above");
        // SAFETY: valid thumbnail.
        let Ok(size) = (unsafe { DwmQueryThumbnailSourceSize(thumbnail) }) else {
            self.hide();
            return false;
        };
        let px = |v: u32| scale_px(v, dpi);
        let padding = px(PADDING);
        let (width, height) = fit((size.cx, size.cy), (px(MAX_WIDTH), px(MAX_HEIGHT)));
        let rect = place(
            anchor,
            (width + 2 * padding, height + 2 * padding),
            px(DISTANCE),
            bounds,
        );
        let properties = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION
                | DWM_TNP_VISIBLE
                | DWM_TNP_OPACITY
                | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: RECT {
                left: padding,
                top: padding,
                right: padding + width,
                bottom: padding + height,
            },
            opacity: 255,
            fVisible: true.into(),
            fSourceClientAreaOnly: false.into(),
            ..Default::default()
        };
        // SAFETY: own window and valid thumbnail; the colour is read by the
        // window procedure when the background is erased.
        unsafe {
            if DwmUpdateThumbnailProperties(thumbnail, &properties).is_err() {
                self.hide();
                return false;
            }
            let color = u32::from(background.r)
                | u32::from(background.g) << 8
                | u32::from(background.b) << 16;
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, color as isize);
            // The frame is only painted anew on its own when the size changes.
            let _ = InvalidateRect(Some(self.hwnd), None, true);
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        true
    }

    pub fn hide(&mut self) {
        self.release();
        // SAFETY: own window.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn release(&mut self) {
        if let Some((thumbnail, _)) = self.shown.take() {
            // SAFETY: registered in `show` and only released here.
            unsafe {
                let _ = DwmUnregisterThumbnail(thumbnail);
            }
        }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.release();
        // SAFETY: own window, only destroyed here.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_ERASEBKGND {
        // SAFETY: own window; the device context comes with the message and
        // the brush is released again.
        unsafe {
            let color = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as u32;
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);
            let brush = CreateSolidBrush(COLORREF(color));
            FillRect(HDC(wparam.0 as *mut _), &rect, brush);
            let _ = DeleteObject(brush.into());
        }
        return LRESULT(1);
    }
    // SAFETY: forwarding to the default procedure.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_keeps_the_proportions_of_the_window() {
        // Wide window: limited by the width.
        assert_eq!(fit((1920, 1080), (320, 200)), (320, 180));
        // Tall window: limited by the height.
        assert_eq!(fit((800, 1600), (320, 200)), (100, 200));
        // Small windows are not enlarged.
        assert_eq!(fit((160, 100), (320, 200)), (160, 100));
        assert_eq!(fit((100, 400), (320, 200)), (50, 200));
        // Nonsense sizes give a picture all the same.
        assert_eq!(fit((0, 0), (320, 200)), (1, 1));
    }

    #[test]
    fn popup_sits_below_its_anchor_within_the_monitor() {
        let bounds = Rect::new(0, 0, 1920, 1080);
        let anchor = Rect::new(400, 3, 220, 26);
        assert_eq!(
            place(anchor, (332, 192), 4, bounds),
            Rect::new(344, 33, 332, 192)
        );
        // At the edges it moves in.
        let left = Rect::new(4, 3, 100, 26);
        assert_eq!(place(left, (332, 192), 4, bounds).x, 0);
        let right = Rect::new(1800, 3, 100, 26);
        assert_eq!(place(right, (332, 192), 4, bounds).x, 1920 - 332);
        // Monitors left of the primary one have negative coordinates.
        let other = Rect::new(-1920, 0, 1920, 1200);
        assert_eq!(
            place(Rect::new(-1900, 3, 60, 26), (332, 192), 4, other).x,
            -1920
        );
        // No room below: above the anchor.
        let low = Rect::new(400, 1000, 4, 20);
        assert_eq!(place(low, (332, 192), 4, bounds).y, 1000 - 4 - 192);
    }
}
