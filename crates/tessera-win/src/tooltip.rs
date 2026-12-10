//! A short text in a small popup, e.g. the reading of an indicator of the
//! task bar while the pointer rests on it. Drawn in the colours of the
//! task bar; never takes the focus or a click.

use tessera_core::config::Color;
use tessera_core::geometry::{Rect, scale_px};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT_NORMAL;
use windows::Win32::UI::WindowsAndMessaging::DefWindowProcW;
use windows::core::w;

use crate::layered::{LayeredWindow, Options};
use crate::preview::place;

const WHITE: Color = Color::rgb(255, 255, 255);

#[derive(Default)]
pub struct Tooltip {
    /// Made when first shown.
    window: Option<LayeredWindow>,
}

impl Tooltip {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_visible(&self) -> bool {
        self.window.as_ref().is_some_and(LayeredWindow::is_visible)
    }

    /// Shows `text` below `anchor` (above it where the monitor `bounds`
    /// ends), on `background`.
    pub fn show(
        &mut self,
        text: &str,
        anchor: Rect,
        bounds: Rect,
        dpi: u32,
        background: Color,
    ) -> anyhow::Result<()> {
        if self.window.is_none() {
            self.window = Some(LayeredWindow::new(Options {
                class: w!("Tessera.Tooltip"),
                title: w!("Tessera tooltip"),
                click_through: true,
                topmost: true,
                activatable: false,
                wndproc: Some(wndproc),
                user_data: 0,
            })?);
        }
        let window = self.window.as_mut().expect("just made");
        let px = |v: u32| scale_px(v, dpi);
        let format =
            window.text_format(12.5 * dpi as f32 / 96.0, DWRITE_FONT_WEIGHT_NORMAL, true)?;
        let width = window.text_width(text, &format)?.ceil() as i32 + 2 * px(10);
        let rect = place(anchor, (width, px(26)), px(4), bounds);
        let radius = 6.0 * dpi as f32 / 96.0;
        window.present(rect, |p| {
            p.fill(rect, background, 1.0, radius)?;
            p.stroke(rect, WHITE, 0.16, 1.0, radius)?;
            p.text(text, rect, &format, WHITE, 1.0)
        })
    }

    pub fn hide(&mut self) {
        if let Some(window) = &mut self.window {
            window.hide();
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: forwarding to the default procedure.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
