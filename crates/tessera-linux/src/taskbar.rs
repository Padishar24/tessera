//! Tessera's task bar at the top of a monitor: the desktops and workspaces,
//! the windows on the monitor above the zones they are in, indicators,
//! date and time, the power button. Clicks, drags, the wheel and the
//! pointer resting on it reach the daemon as the same events as on Windows
//! ([`Event::TaskBarClicked`] and friends).
//!
//! What a bar shows, how it is laid out and what a click hits is
//! `tessera-win`'s `taskbar/model.rs`, compiled here as well, so both
//! platforms build, lay out and hit-test bars with the same code; the
//! drawing is `render::taskbar`, a port of the Windows one.
//!
//! # Docking
//!
//! Each bar is a `zwlr_layer_surface_v1` ([`LayerSurface`]) anchored to the
//! top edge of its output with an exclusive zone of its height, in the
//! bottom layer, the way waybar docks. river then keeps that strip free of
//! windows by itself: it reports the rest of the output as the output's
//! `non_exclusive_area`, which `monitor::enumerate` hands out as the work
//! area. That is the counterpart of the Windows app bar registration
//! (`SHAppBarMessage`): other bars at the same edge are stacked by the
//! compositor, maximized windows leave the strip free, and the bottom layer
//! keeps the bar below the windows like the Windows bar, which is not
//! topmost (a full-screen window covers it). A plain river shell surface
//! with Tessera shrinking the work area itself would also keep tiled
//! windows off the strip, but not other programs' layer surfaces nor
//! anything river places on its own.
//!
//! [`TaskBar::dock`] returns the plain top strip of the monitor; the daemon
//! takes it off the work area right away (`reserve_strips`), so nothing is
//! arranged for the old work area while river has not reported the new one
//! yet. If the compositor closes the surface (its output went away) the
//! bar reports [`Event::TaskBarsDisplaced`], and the next dock makes it
//! anew.
//!
//! # Input
//!
//! A press with the left button that moves more than a few pixels drags
//! the entry under it: Wayland keeps the pointer with the bar while the
//! button is held, also beyond its edges, so the drag can end anywhere on
//! the screen (like the capture on Windows). Positions are logical pixels,
//! the coordinates of the daemon.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use tessera_core::geometry::Rect;
use tiny_skia::Pixmap;

use crate::events::{self, Event, MouseButton};
use crate::icon;
use crate::menu;
use crate::render::icon_pixmap;
use crate::render::taskbar::{draw_bar, icon_size, layout, scaled};
use crate::river;
use crate::river::surface::{
    Button, LayerSurface, Surface as RiverSurface, SurfaceEvent, scaled_dpi,
};
use crate::window::{Surface, Window};

#[path = "../../tessera-win/src/taskbar/model.rs"]
mod model;
pub use model::*;

/// How far the pointer must move with the button held for a drag (the
/// Windows default of `SM_CXDRAG`), in logical pixels.
const DRAG_DISTANCE: f64 = 4.0;

/// The namespace of the layer surfaces, for the compositor's rules.
const NAMESPACE: &str = "tessera-taskbar";

/// The left button is held down on the bar.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Press {
    /// Where it went down, relative to the bar.
    x: f64,
    y: f64,
    /// The pointer has moved far enough since for this to be a drag.
    dragging: bool,
}

/// What the input handler of a bar needs.
struct InputState {
    /// The bar's number for the events.
    bar: usize,
    /// Where the bar is on the screen.
    strip: Cell<Rect>,
    press: Cell<Option<Press>>,
}

impl InputState {
    /// Turns input to the bar into the daemon's events, as the Windows
    /// window procedure does.
    fn on_input(&self, event: SurfaceEvent) {
        tracing::trace!(bar = self.bar, ?event, "Task bar input");
        let bar = self.bar;
        let strip = self.strip.get();
        let screen = |x: f64, y: f64| (strip.x + x.floor() as i32, strip.y + y.floor() as i32);
        match event {
            SurfaceEvent::Pressed {
                x,
                y,
                button: Button::Left,
            } => self.press.set(Some(Press {
                x,
                y,
                dragging: false,
            })),
            SurfaceEvent::Motion { x, y } => match self.press.get() {
                Some(mut press) => {
                    if !press.dragging {
                        press.dragging = (x - press.x).abs() > DRAG_DISTANCE
                            || (y - press.y).abs() > DRAG_DISTANCE;
                        self.press.set(Some(press));
                    }
                    if press.dragging {
                        let (sx, sy) = screen(x, y);
                        events::push(Event::TaskBarDragged {
                            bar,
                            from: press.x.floor() as i32,
                            x: sx,
                            y: sy,
                            dropped: false,
                        });
                    }
                }
                None => events::push(Event::TaskBarHover {
                    bar,
                    x: Some(x.floor() as i32),
                }),
            },
            SurfaceEvent::Click {
                x,
                y,
                button: Button::Left,
            } => match self.press.take() {
                Some(press) if press.dragging => {
                    let (sx, sy) = screen(x, y);
                    events::push(Event::TaskBarDragged {
                        bar,
                        from: press.x.floor() as i32,
                        x: sx,
                        y: sy,
                        dropped: true,
                    });
                }
                Some(_) => push_click(bar, x, MouseButton::Left),
                // The button went down elsewhere.
                None => {}
            },
            SurfaceEvent::Click { x, button, .. } => {
                let button = if button == Button::Middle {
                    MouseButton::Middle
                } else {
                    MouseButton::Right
                };
                push_click(bar, x, button);
            }
            SurfaceEvent::Left => {
                // Only while no button is held, unless the compositor took
                // the pointer away in the middle of a drag.
                if self.press.take().is_some_and(|p| p.dragging) {
                    events::push(Event::TaskBarDragCanceled);
                }
                events::push(Event::TaskBarHover { bar, x: None });
            }
            SurfaceEvent::Scroll { x, steps, .. } => events::push(Event::TaskBarWheel {
                bar,
                x: x.floor() as i32,
                steps,
            }),
            SurfaceEvent::Closed => events::push(Event::TaskBarsDisplaced { restarted: true }),
            _ => {}
        }
    }
}

fn push_click(bar: usize, x: f64, button: MouseButton) {
    events::push(Event::TaskBarClicked {
        bar,
        x: x.floor() as i32,
        button,
    });
}

pub struct TaskBar {
    input: Rc<InputState>,
    /// The layer surface and the monitor rectangle and height it was made
    /// for.
    surface: Option<(LayerSurface, Rect, i32)>,
    shown: Option<(Bar, Regions)>,
    /// Icons per window and size in physical pixels, fetched once (`None`:
    /// the window has none).
    icons: HashMap<(Window, i32), Option<Pixmap>>,
    /// Strip the bar occupies.
    strip: Option<Rect>,
}

impl TaskBar {
    /// `id` comes back in [`Event::TaskBarClicked`].
    pub fn new(id: usize) -> anyhow::Result<Self> {
        Ok(Self {
            input: Rc::new(InputState {
                bar: id,
                strip: Cell::new(Rect::default()),
                press: Cell::new(None),
            }),
            surface: None,
            shown: None,
            icons: HashMap::new(),
            strip: None,
        })
    }

    /// Reserves a strip of `height` pixels at the top of `monitor` (its full
    /// rect) and returns where it is, see the module documentation. The
    /// layer surface is only made anew when the monitor or the height
    /// changed, or the compositor closed it.
    pub fn dock(&mut self, monitor: Rect, height: i32) -> Rect {
        let plain = Rect::new(monitor.x, monitor.y, monitor.width, height);
        self.strip = Some(plain);
        let current = self
            .surface
            .as_ref()
            .is_some_and(|(s, m, h)| *m == monitor && *h == height && !s.is_closed());
        if current || !river::is_connected() {
            return plain;
        }
        // The old one goes first: its exclusive zone must not add to the
        // new one's.
        self.surface = None;
        self.shown = None;
        let input = self.input.clone();
        match LayerSurface::top_bar(
            monitor,
            height,
            NAMESPACE,
            Box::new(move |event| input.on_input(event)),
        ) {
            Ok(surface) => self.surface = Some((surface, monitor, height)),
            Err(e) => tracing::warn!("Task bar could not be docked: {e:#}"),
        }
        plain
    }

    /// Gives the strip back and hides the bar.
    pub fn undock(&mut self) {
        self.surface = None;
        self.strip = None;
        self.shown = None;
    }

    /// The compositor closed a bar (see [`Event::TaskBarsDisplaced`]): the
    /// next [`TaskBar::dock`] makes this one anew if it is affected.
    pub fn forget_registration(&mut self) {
        if self.surface.as_ref().is_some_and(|(s, ..)| s.is_closed()) {
            self.surface = None;
            self.shown = None;
        }
    }

    /// The strip the bar occupies while docked.
    pub fn strip(&self) -> Option<Rect> {
        self.strip
    }

    /// Draws the bar (only on changes).
    pub fn show(&mut self, bar: Bar) -> anyhow::Result<()> {
        if self.shown.as_ref().is_some_and(|(shown, _)| *shown == bar) {
            return Ok(());
        }
        self.input.strip.set(bar.rect);
        let regions = layout(&bar);
        if let Some((surface, ..)) = &mut self.surface {
            let scale = RiverSurface::scale_at(bar.rect);
            let dpi = scaled_dpi(f64::from(bar.dpi) / 96.0 * scale);
            let (physical, physical_regions) = scaled(&bar, &regions, scale, dpi);
            let size = icon_size(dpi);
            self.icons
                .retain(|(w, s), _| *s == size && bar.tasks().any(|t| t.window == *w));
            let icons = &mut self.icons;
            let pixmap = draw_bar(&physical, &physical_regions, |window| {
                icons
                    .entry((window, size))
                    .or_insert_with(|| {
                        icon::load(window, size.max(1) as u32, dpi)
                            .as_ref()
                            .and_then(icon_pixmap)
                    })
                    .clone()
            });
            surface.present(bar.rect.width, bar.rect.height, &pixmap)?;
        }
        self.shown = Some((bar, regions));
        Ok(())
    }

    /// What is at the x position relative to the bar.
    pub fn hit_at(&self, x: i32) -> Option<BarHit> {
        let (bar, regions) = self.shown.as_ref()?;
        regions.hit(bar, bar.rect.x + x)
    }

    /// What a dragged window is over at the screen position `x`.
    pub fn spot_at(&self, x: i32) -> Option<Spot> {
        let (bar, regions) = self.shown.as_ref()?;
        regions.spot(bar, x)
    }

    /// Where the entry of a window is on the screen.
    pub fn task_rect(&self, window: Window) -> Option<Rect> {
        let (bar, regions) = self.shown.as_ref()?;
        let index = bar.tasks().position(|t| t.window == window)?;
        regions.tasks.get(index).copied().filter(|r| r.width > 0)
    }

    /// Where the mode button of zone `zone` is on the screen.
    pub fn zone_button_rect(&self, zone: usize) -> Option<Rect> {
        let (bar, regions) = self.shown.as_ref()?;
        let index = bar.zone_buttons.iter().position(|b| b.zone == zone)?;
        regions
            .zone_buttons
            .get(index)
            .copied()
            .filter(|r| r.width > 0)
    }

    /// Where the indicator of `kind` is on the screen.
    pub fn indicator_rect(&self, kind: IndicatorKind) -> Option<Rect> {
        let (bar, regions) = self.shown.as_ref()?;
        let index = bar.status.iter().position(|(s, _)| s.kind() == kind)?;
        regions.indicators.get(index).copied().flatten()
    }

    /// Where the power button is on the screen.
    pub fn power_rect(&self) -> Option<Rect> {
        self.shown.as_ref()?.1.power
    }

    /// On Windows the bar's window, which owns the power actions' dialogs;
    /// nothing of the kind under river.
    pub fn hwnd(&self) -> Surface {
        Surface::default()
    }

    /// Shows a menu at a point on the screen, in the colours of the bar,
    /// and returns the id of the chosen entry, see [`menu::popup`].
    pub fn menu(&self, x: i32, y: i32, items: &[menu::Item]) -> Option<u32> {
        let (bar, _) = self.shown.as_ref()?;
        let style = menu::Style {
            background: bar.background,
            highlight: bar.highlight,
            dpi: bar.dpi,
        };
        menu::popup(x, y, items, &style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> InputState {
        InputState {
            bar: 3,
            strip: Cell::new(Rect::new(1920, 0, 1920, 30)),
            press: Cell::new(None),
        }
    }

    fn left(pressed: bool, x: f64) -> SurfaceEvent {
        if pressed {
            SurfaceEvent::Pressed {
                x,
                y: 10.0,
                button: Button::Left,
            }
        } else {
            SurfaceEvent::Click {
                x,
                y: 10.0,
                button: Button::Left,
            }
        }
    }

    #[test]
    fn clicks_hover_and_the_wheel_become_the_windows_events() {
        let _ = events::drain();
        let i = input();
        i.on_input(SurfaceEvent::Motion { x: 50.5, y: 3.0 });
        i.on_input(left(true, 50.0));
        // Within the drag distance: still a click.
        i.on_input(SurfaceEvent::Motion { x: 52.0, y: 12.0 });
        i.on_input(left(false, 52.0));
        i.on_input(SurfaceEvent::Click {
            x: 7.0,
            y: 1.0,
            button: Button::Right,
        });
        i.on_input(SurfaceEvent::Scroll {
            x: 9.0,
            y: 1.0,
            steps: -1,
        });
        i.on_input(SurfaceEvent::Left);
        assert_eq!(
            events::drain(),
            [
                Event::TaskBarHover {
                    bar: 3,
                    x: Some(50)
                },
                Event::TaskBarClicked {
                    bar: 3,
                    x: 52,
                    button: MouseButton::Left
                },
                Event::TaskBarClicked {
                    bar: 3,
                    x: 7,
                    button: MouseButton::Right
                },
                Event::TaskBarWheel {
                    bar: 3,
                    x: 9,
                    steps: -1
                },
                Event::TaskBarHover { bar: 3, x: None },
            ]
        );
    }

    #[test]
    fn a_press_that_moves_drags_in_screen_coordinates() {
        let _ = events::drain();
        let i = input();
        i.on_input(left(true, 100.0));
        i.on_input(SurfaceEvent::Motion { x: 110.0, y: 10.0 });
        // Below the bar, on the screen.
        i.on_input(SurfaceEvent::Motion { x: 300.0, y: 400.0 });
        i.on_input(SurfaceEvent::Click {
            x: 300.0,
            y: 400.0,
            button: Button::Left,
        });
        let drag = |x, y, dropped| Event::TaskBarDragged {
            bar: 3,
            from: 100,
            x,
            y,
            dropped,
        };
        assert_eq!(
            events::drain(),
            [
                drag(2030, 10, false),
                drag(2220, 400, false),
                drag(2220, 400, true)
            ]
        );
        // The pointer taken away in the middle of a drag cancels it.
        i.on_input(left(true, 100.0));
        i.on_input(SurfaceEvent::Motion { x: 150.0, y: 10.0 });
        let _ = events::drain();
        i.on_input(SurfaceEvent::Left);
        assert_eq!(
            events::drain(),
            [
                Event::TaskBarDragCanceled,
                Event::TaskBarHover { bar: 3, x: None }
            ]
        );
    }

    #[test]
    fn without_river_the_bar_still_answers_hit_tests() {
        let mut bar = TaskBar::new(0).unwrap();
        let strip = bar.dock(Rect::new(0, 0, 1000, 800), 30);
        assert_eq!(strip, Rect::new(0, 0, 1000, 30));
        assert_eq!(bar.strip(), Some(strip));
        assert_eq!(bar.hit_at(5), None);
        bar.undock();
        assert_eq!(bar.strip(), None);
    }
}
