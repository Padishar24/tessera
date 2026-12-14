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
//!
//! # Tray
//!
//! Left of the indicators and the clock the bar shows the tray icons of
//! other programs (StatusNotifierItems, see `systray`), which the Windows
//! task bar's notification area shows on Windows. The bar handles them on
//! its own, without the daemon: see [`tray`]. Their hosting starts with the
//! first bar docked and stops when the last bar is gone.

mod tray;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Instant;

use tessera_core::geometry::Rect;
use tiny_skia::Pixmap;

use crate::events::{self, Event, MouseButton};
use crate::render::icon_pixmap;
use crate::render::taskbar::{TrayIcon, draw_bar, icon_size, layout_with_tray, scaled};
use crate::river::surface::{
    Button, LayerSurface, Surface as RiverSurface, SurfaceEvent, scale_rect, scaled_dpi,
};
use crate::systray::{self, Click, TrayItem};
use crate::window::{Surface, Window};
use crate::{icon, menu, position, river};
use tray::{TrayInput, TrayView};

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
    /// The tray icons, which take the input over them themselves.
    tray: Rc<TrayView>,
}

impl InputState {
    /// Turns input to the bar into the daemon's events, as the Windows
    /// window procedure does; input over the tray goes to the tray.
    fn on_input(&self, event: SurfaceEvent) {
        tracing::trace!(bar = self.bar, ?event, "Task bar input");
        let bar = self.bar;
        let strip = self.strip.get();
        if self.press.get().is_none() {
            match self.tray.on_input(bar, &event, strip) {
                TrayInput::Consumed => return,
                TrayInput::Entered => {
                    events::push(Event::TaskBarHover { bar, x: None });
                    return;
                }
                TrayInput::Ignored => {}
            }
        }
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
    /// Shared with the tray's step (`tray_step`), which draws the bar anew
    /// when the tray changes.
    inner: Rc<RefCell<Inner>>,
}

/// The drawing side of a bar.
struct Inner {
    input: Rc<InputState>,
    /// The layer surface and the monitor rectangle and height it was made
    /// for.
    surface: Option<(LayerSurface, Rect, i32)>,
    shown: Option<Shown>,
    /// Icons per window and size in physical pixels, fetched once (`None`:
    /// the window has none).
    icons: HashMap<(Window, i32), Option<Pixmap>>,
    /// Icons of tray items per item revision and size in physical pixels.
    tray_icons: HashMap<(u64, i32), Option<Pixmap>>,
    /// Strip the bar occupies.
    strip: Option<Rect>,
}

/// What a bar shows now.
struct Shown {
    bar: Bar,
    regions: Regions,
    /// The tray's state it was drawn with: the items' revision
    /// (`systray::revision`) and the icon under the pointer.
    tray: (u64, Option<usize>),
}

thread_local! {
    /// The bars, for the tray's step.
    static BARS: RefCell<Vec<Weak<RefCell<Inner>>>> = const { RefCell::new(Vec::new()) };
    /// The revision of the tray items the bars last saw.
    static SEEN: Cell<u64> = const { Cell::new(0) };
}

/// The bars that exist.
fn bars() -> Vec<Rc<RefCell<Inner>>> {
    BARS.with_borrow_mut(|bars| {
        bars.retain(|b| b.strong_count() > 0);
        bars.iter().filter_map(Weak::upgrade).collect()
    })
}

impl TaskBar {
    /// `id` comes back in [`Event::TaskBarClicked`].
    pub fn new(id: usize) -> anyhow::Result<Self> {
        let input = Rc::new(InputState {
            bar: id,
            strip: Cell::new(Rect::default()),
            press: Cell::new(None),
            tray: Rc::default(),
        });
        let inner = Rc::new(RefCell::new(Inner {
            input: input.clone(),
            surface: None,
            shown: None,
            icons: HashMap::new(),
            tray_icons: HashMap::new(),
            strip: None,
        }));
        BARS.with_borrow_mut(|bars| bars.push(Rc::downgrade(&inner)));
        Ok(Self { input, inner })
    }

    /// Reserves a strip of `height` pixels at the top of `monitor` (its full
    /// rect) and returns where it is, see the module documentation. The
    /// layer surface is only made anew when the monitor or the height
    /// changed, or the compositor closed it.
    pub fn dock(&mut self, monitor: Rect, height: i32) -> Rect {
        let plain = Rect::new(monitor.x, monitor.y, monitor.width, height);
        let mut inner = self.inner.borrow_mut();
        inner.strip = Some(plain);
        let current = inner
            .surface
            .as_ref()
            .is_some_and(|(s, m, h)| *m == monitor && *h == height && !s.is_closed());
        if current || !river::is_connected() {
            return plain;
        }
        // The old one goes first: its exclusive zone must not add to the
        // new one's.
        inner.surface = None;
        inner.shown = None;
        let input = self.input.clone();
        match LayerSurface::top_bar(
            monitor,
            height,
            NAMESPACE,
            Box::new(move |event| input.on_input(event)),
        ) {
            Ok(surface) => {
                inner.surface = Some((surface, monitor, height));
                // A bar on the screen hosts the tray icons.
                tray::keep_running();
                systray::start();
            }
            Err(e) => tracing::warn!("Task bar could not be docked: {e:#}"),
        }
        plain
    }

    /// Gives the strip back and hides the bar.
    pub fn undock(&mut self) {
        let mut inner = self.inner.borrow_mut();
        inner.surface = None;
        inner.strip = None;
        inner.shown = None;
    }

    /// The compositor closed a bar (see [`Event::TaskBarsDisplaced`]): the
    /// next [`TaskBar::dock`] makes this one anew if it is affected.
    pub fn forget_registration(&mut self) {
        let mut inner = self.inner.borrow_mut();
        if inner.surface.as_ref().is_some_and(|(s, ..)| s.is_closed()) {
            inner.surface = None;
            inner.shown = None;
        }
    }

    /// The strip the bar occupies while docked.
    pub fn strip(&self) -> Option<Rect> {
        self.inner.borrow().strip
    }

    /// Draws the bar (only on changes).
    pub fn show(&mut self, bar: Bar) -> anyhow::Result<()> {
        self.inner.borrow_mut().draw(bar)
    }

    /// Runs `f` with what the bar shows.
    fn with_shown<T>(&self, f: impl FnOnce(&Bar, &Regions) -> Option<T>) -> Option<T> {
        let inner = self.inner.borrow();
        let shown = inner.shown.as_ref()?;
        f(&shown.bar, &shown.regions)
    }

    /// What is at the x position relative to the bar.
    pub fn hit_at(&self, x: i32) -> Option<BarHit> {
        self.with_shown(|bar, regions| regions.hit(bar, bar.rect.x + x))
    }

    /// What a dragged window is over at the screen position `x`.
    pub fn spot_at(&self, x: i32) -> Option<Spot> {
        self.with_shown(|bar, regions| regions.spot(bar, x))
    }

    /// Where the entry of a window is on the screen.
    pub fn task_rect(&self, window: Window) -> Option<Rect> {
        self.with_shown(|bar, regions| {
            let index = bar.tasks().position(|t| t.window == window)?;
            regions.tasks.get(index).copied().filter(|r| r.width > 0)
        })
    }

    /// Where the mode button of zone `zone` is on the screen.
    pub fn zone_button_rect(&self, zone: usize) -> Option<Rect> {
        self.with_shown(|bar, regions| {
            let index = bar.zone_buttons.iter().position(|b| b.zone == zone)?;
            regions
                .zone_buttons
                .get(index)
                .copied()
                .filter(|r| r.width > 0)
        })
    }

    /// Where the indicator of `kind` is on the screen.
    pub fn indicator_rect(&self, kind: IndicatorKind) -> Option<Rect> {
        self.with_shown(|bar, regions| {
            let index = bar.status.iter().position(|(s, _)| s.kind() == kind)?;
            regions.indicators.get(index).copied().flatten()
        })
    }

    /// Where the power button is on the screen.
    pub fn power_rect(&self) -> Option<Rect> {
        self.with_shown(|_, regions| regions.power)
    }

    /// On Windows the bar's window, which owns the power actions' dialogs;
    /// nothing of the kind under river.
    pub fn hwnd(&self) -> Surface {
        Surface::default()
    }

    /// Shows a menu at a point on the screen, in the colours of the bar,
    /// and returns the id of the chosen entry, see [`menu::popup`].
    pub fn menu(&self, x: i32, y: i32, items: &[menu::Item]) -> Option<u32> {
        // Not borrowed while the menu runs: the tray's step may draw.
        let style = self.inner.borrow().style()?;
        menu::popup(x, y, items, &style)
    }
}

/// The last bar going stops the tray (after a moment, see `tray::linger`).
impl Drop for TaskBar {
    fn drop(&mut self) {
        let others = bars().iter().any(|b| !Rc::ptr_eq(b, &self.inner));
        if !others {
            tray::linger();
        }
    }
}

impl Inner {
    /// The colours of the bar for its menus.
    fn style(&self) -> Option<menu::Style> {
        let bar = &self.shown.as_ref()?.bar;
        Some(menu::Style {
            background: bar.background,
            highlight: bar.highlight,
            dpi: bar.dpi,
        })
    }

    /// Draws `bar` with the current tray, unless it shows that already.
    fn draw(&mut self, bar: Bar) -> anyhow::Result<()> {
        let (revision, items) = systray::snapshot();
        let tray = &self.input.tray;
        let unchanged = self
            .shown
            .as_ref()
            .is_some_and(|s| s.bar == bar && s.tray == (revision, tray.hovered()));
        if unchanged {
            return Ok(());
        }
        self.input.strip.set(bar.rect);
        let items: Vec<Arc<TrayItem>> = items.into_iter().filter(|i| i.props.visible()).collect();
        let (regions, area) = layout_with_tray(&bar, tray::width(items.len(), bar.dpi));
        let slots = area.map_or_else(Vec::new, |a| tray::slots(a, items.len(), bar.dpi));
        tray.set_slots(slots.iter().copied().zip(items.iter().cloned()).collect());
        let hovered = tray.hovered();
        if let Some((surface, ..)) = &mut self.surface {
            let scale = RiverSurface::scale_at(bar.rect);
            let dpi = scaled_dpi(f64::from(bar.dpi) / 96.0 * scale);
            let (physical, physical_regions) = scaled(&bar, &regions, scale, dpi);
            let size = icon_size(dpi);
            self.icons
                .retain(|(w, s), _| *s == size && bar.tasks().any(|t| t.window == *w));
            self.tray_icons
                .retain(|(r, s), _| *s == size && items.iter().any(|i| i.revision == *r));
            let tray_icons = &mut self.tray_icons;
            let tray: Vec<TrayIcon> = slots
                .iter()
                .zip(&items)
                .enumerate()
                .map(|(i, (slot, item))| TrayIcon {
                    rect: scale_rect(*slot, scale),
                    icon: tray_icons
                        .entry((item.revision, size))
                        .or_insert_with(|| {
                            item.props
                                .load_icon(size.max(1) as u32)
                                .as_ref()
                                .and_then(icon_pixmap)
                        })
                        .clone(),
                    hovered: hovered == Some(i),
                })
                .collect();
            let icons = &mut self.icons;
            let pixmap = draw_bar(&physical, &physical_regions, &tray, |window| {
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
        self.shown = Some(Shown {
            bar,
            regions,
            tray: (revision, hovered),
        });
        Ok(())
    }

    /// Draws the bar again if the tray changed.
    fn redraw(&mut self) {
        let Some(bar) = self.shown.as_ref().map(|s| s.bar.clone()) else {
            return;
        };
        if let Err(e) = self.draw(bar) {
            tracing::warn!("Task bar could not be drawn: {e:#}");
        }
    }
}

/// Whether the tray needs [`tray_step`]: its items changed, an icon was
/// clicked or hovered, a tooltip or the stop is due, or the tray thread
/// asks for a menu. Cheap enough for every turn of the message loop.
pub(crate) fn tray_due() -> bool {
    tray::has_actions()
        || tray::is_dirty()
        || tray::deadline().is_some_and(|at| at <= Instant::now())
        || systray::revision() != SEEN.get()
        || systray::has_menu_requests()
}

/// Time until the tray's next deadline, for the message loop's timeout.
pub(crate) fn tray_timeout() -> Option<std::time::Duration> {
    tray::deadline().map(|at| at.saturating_duration_since(Instant::now()))
}

/// Does what [`tray_due`] found to do, on the main thread before the
/// daemon (see `msgloop::run`): draws the bars anew, passes clicks on to
/// the items or opens their menus, shows a tooltip, stops the tray after
/// the last bar.
pub(crate) fn tray_step() {
    let bars = bars();
    // Taken in any case: a deadline left due would make the loop spin.
    if tray::take_stop() && bars.is_empty() {
        systray::stop();
    }
    SEEN.set(systray::revision());
    tray::take_dirty();
    for bar in &bars {
        if let Ok(mut inner) = bar.try_borrow_mut() {
            inner.redraw();
        }
    }
    let find = |id: usize| bars.iter().find(|b| b.borrow().input.bar == id).cloned();
    for action in tray::take_actions() {
        let Some(bar) = find(action.bar) else {
            continue;
        };
        on_tray_click(&bar, &action);
    }
    for request in systray::take_menu_requests() {
        let found = bars.iter().find_map(|bar| {
            let (slot, item) = bar.borrow().input.tray.find(&request.key)?;
            Some((bar.clone(), slot, item))
        });
        if let Some((bar, slot, item)) = found {
            open_tray_menu(&bar, &item, slot, (request.x, request.y));
        }
    }
    if let Some((id, key)) = tray::take_due_tooltip()
        && let Some(bar) = find(id)
    {
        let inner = bar.borrow();
        let found = inner.input.tray.find(&key);
        if let (Some(shown), Some((slot, item))) = (&inner.shown, found) {
            let bounds = inner
                .surface
                .as_ref()
                .map_or(shown.bar.rect, |(_, m, _)| *m);
            let text = item.props.tooltip_text();
            if !text.is_empty() {
                tray::show_tooltip(text, slot, bounds, shown.bar.dpi, shown.bar.background);
            }
        }
    }
}

/// What a click on a tray icon does, as KDE's and waybar's trays do: the
/// left button activates the item (or opens its menu if the item is only
/// a menu), the middle one is its secondary action, the right one opens
/// its menu (or asks the app to show its own), the wheel scrolls it.
fn on_tray_click(bar: &Rc<RefCell<Inner>>, action: &tray::Action) {
    let item = &action.item;
    let at = (action.x, action.y);
    let has_menu = item.props.menu.is_some();
    match action.press {
        tray::Press::Left if item.props.item_is_menu && has_menu => {
            open_tray_menu(bar, item, action.slot, at);
        }
        tray::Press::Left => systray::click(item, Click::Activate, at.0, at.1),
        tray::Press::Middle => systray::click(item, Click::SecondaryActivate, at.0, at.1),
        tray::Press::Right if has_menu => open_tray_menu(bar, item, action.slot, at),
        tray::Press::Right => systray::click(item, Click::ContextMenu, at.0, at.1),
        tray::Press::Wheel(steps) => {
            let delta = steps.saturating_mul(120);
            systray::click(item, Click::Scroll { delta }, at.0, at.1);
        }
    }
}

/// Opens the menu of the tray icon `item` below its `slot`, in the colours
/// of the bar, and tells the item what was chosen. Without a menu that can
/// be read the app is asked to show its own (`ContextMenu` at `at`).
fn open_tray_menu(bar: &Rc<RefCell<Inner>>, item: &TrayItem, slot: Rect, at: (i32, i32)) {
    tray::hide_tooltip();
    let Some(menu) = systray::menu(item).filter(|m| !m.items.is_empty()) else {
        systray::click(item, Click::ContextMenu, at.0, at.1);
        return;
    };
    let (style, y) = {
        let inner = bar.borrow();
        let y = inner.strip.map_or(slot.bottom(), |s| s.bottom());
        (inner.style(), y)
    };
    let Some(style) = style else {
        return;
    };
    tracing::debug!(
        key = item.key,
        entries = menu.items.len(),
        "Tray menu opened"
    );
    let previous = position::foreground();
    let chosen = menu::popup(slot.x, y, &menu.items, &style);
    if let Some(id) = chosen.and_then(|c| menu.dbus_id(c)) {
        systray::menu_chosen(item, id);
    }
    // The menu took the keyboard, as the daemon's menus do.
    if let Some(window) = previous.filter(|w| w.exists() && !w.is_minimized()) {
        position::focus(window);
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
            tray: Rc::default(),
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
