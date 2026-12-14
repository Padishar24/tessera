//! The tabs above a stack of windows.
//!
//! A decoration of the stack's visible window (`get_decoration_above`, see
//! `river::surface`): river draws it with the window and moves it with the
//! window in the same frame, and it is stacked directly above that window
//! like the Windows tab bar. A decoration belongs to one window for good, so
//! when another window of the stack comes to the front the bar gets a new
//! surface on that window.
//!
//! Drawn by `render::tabbar` at the monitor's scale, only when the tabs
//! change. Clicks (left or middle button, on release, as on Windows) reach
//! the daemon as [`Event::TabClicked`] with `x` relative to the bar, and
//! [`TabBar::hit_at`] tells what is there. Without a river connection
//! (tests) the bar only remembers its tabs.

use std::collections::HashMap;

use tessera_core::config::Color;
use tessera_core::geometry::Rect;

use crate::events::{self, Event};
use crate::icon::{self, Icon};
use crate::render::tabbar::{draw_tabs, hit};
use crate::river;
use crate::river::surface::{Button, Surface, SurfaceEvent, scale_rect, scaled_dpi};
use crate::window::Window;

#[derive(Debug, Clone, PartialEq)]
pub struct Tabs {
    pub rect: Rect,
    pub dpi: u32,
    pub titles: Vec<String>,
    pub windows: Vec<Window>,
    pub active: usize,
    pub background: Color,
    pub highlight: Color,
    pub close_buttons: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabHit {
    Tab(usize),
    Close(usize),
}

pub struct TabBar {
    /// Comes back in [`Event::TabClicked`].
    id: usize,
    shown: Option<Tabs>,
    /// The decoration and the window it belongs to.
    surface: Option<(Window, Surface)>,
    /// Icons per window and DPI, fetched once (`None`: the window has none).
    icons: HashMap<(Window, u32), Option<Icon>>,
}

impl TabBar {
    /// `id` comes back in [`Event::TabClicked`].
    pub fn new(id: usize) -> anyhow::Result<Self> {
        Ok(Self {
            id,
            shown: None,
            surface: None,
            icons: HashMap::new(),
        })
    }

    /// Draws (only on changes) and shows the bar at `tabs.rect`, directly
    /// above `above`.
    pub fn show(&mut self, tabs: Tabs, above: Window) -> anyhow::Result<()> {
        if !river::is_connected() {
            self.shown = Some(tabs);
            return Ok(());
        }
        if self.surface.as_ref().is_none_or(|(w, _)| *w != above) {
            // The old decoration goes with its surface.
            self.surface = None;
            let bar = self.id;
            let surface = Surface::decoration(
                above,
                Some(Box::new(move |event| {
                    if let SurfaceEvent::Click { x, button, .. } = event
                        && matches!(button, Button::Left | Button::Middle)
                    {
                        events::push(Event::TabClicked {
                            bar,
                            x: x.floor() as i32,
                            middle: button == Button::Middle,
                        });
                    }
                })),
            )?;
            self.surface = Some((above, surface));
            self.shown = None;
        }
        let (_, surface) = self.surface.as_mut().expect("created above");
        if tabs.rect.is_empty() {
            surface.hide();
        } else if self.shown.as_ref() == Some(&tabs) && surface.is_visible() {
            // Same pixels; the window may have moved under the bar.
            surface.move_to(tabs.rect);
        } else {
            let scale = Surface::scale_at(tabs.rect);
            let physical = Tabs {
                rect: scale_rect(tabs.rect, scale),
                dpi: scaled_dpi(f64::from(tabs.dpi) / 96.0 * scale),
                ..tabs.clone()
            };
            let icons = &mut self.icons;
            let pixmap = draw_tabs(&physical, |window| {
                icons
                    .entry((window, physical.dpi))
                    .or_insert_with(|| icon::load(window, 16, physical.dpi))
                    .clone()
            });
            surface.present(tabs.rect, &pixmap)?;
        }
        // Icons of windows that left the stack are not needed any more.
        self.icons.retain(|(w, _), _| tabs.windows.contains(w));
        self.shown = Some(tabs);
        Ok(())
    }

    pub fn hide(&mut self) {
        self.shown = None;
        if let Some((_, surface)) = &mut self.surface {
            surface.hide();
        }
    }

    /// Tab or close button at `x` relative to the bar.
    pub fn hit_at(&self, x: i32) -> Option<TabHit> {
        hit(self.shown.as_ref()?, x)
    }
}
