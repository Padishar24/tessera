//! Popup menus of the task bar (the menu of an entry, the power menu, …),
//! drawn by Tessera in the colours of its task bar, as on Windows.
//!
//! What a menu is and how it reacts (sizes, places, the selection,
//! submenus opening after a rest, the keys) is `tessera-win`'s
//! `menu/model.rs`, compiled here as well, so menus behave the same on both
//! platforms. This module shows it under river:
//!
//! - The panels (the menu and its open submenus) are one shell surface in
//!   the top layer of Tessera's surfaces ([`Layer::Menu`]), which takes the
//!   keyboard while the menu is open.
//! - Behind it a fully transparent shell surface covers all monitors and
//!   catches a press beside the menu, which closes it without reaching the
//!   window below, like the capture of the Windows menu. Wayland gives a
//!   client no pointer events outside its own surfaces, so this is the only
//!   way to see such a press.
//! - [`popup`] blocks until an entry is chosen or the menu is closed, like
//!   `TrackPopupMenu`: `river::run_modal` keeps river's sequences answered
//!   meanwhile, and what the daemon would have to handle waits until the
//!   menu is closed.
//!
//! Coordinates are river's logical pixels; the panels are drawn at the
//! scale of the output under them (`render::menu`).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::rc::Rc;
use std::time::{Duration, Instant};

use tessera_core::geometry::Rect;

use crate::keysym::sym;
use crate::monitor;
use crate::render::menu::draw_menu;
use crate::render::{Pixmap, TextFormat, Weight, text_width};
use crate::river;
use crate::river::surface::{Button, Layer, Surface, SurfaceEvent, scaled_dpi};

#[path = "../../tessera-win/src/menu/model.rs"]
pub(crate) mod model;
pub use model::{Item, Style};
use model::{MenuKey, MenuState, SUBMENU_MS};

/// `XKB_KEY_F10`.
const KEY_F10: u32 = sym::F1 + 9;

thread_local! {
    /// A menu is open (menus do not nest).
    static OPEN: Cell<bool> = const { Cell::new(false) };
}

/// Which of the menu's surfaces an input came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Panels,
    Catcher,
}

type Queue = Rc<RefCell<VecDeque<(Source, SurfaceEvent)>>>;

/// The font of the labels at `dpi`, as on Windows.
pub(crate) fn label_format(dpi: u32) -> TextFormat {
    TextFormat::new(12.5 * dpi as f32 / 96.0, Weight::Normal, false)
}

/// Shows a menu at a point on the screen (logical pixels) and returns the
/// id of the chosen entry (`None`: closed without a choice, or not
/// possible). Blocks until the menu is closed, see the module
/// documentation. The menu has the keyboard meanwhile; afterwards it goes
/// back to the focused window, the caller gives it on from there.
pub fn popup(x: i32, y: i32, items: &[Item], style: &Style) -> Option<u32> {
    if items.is_empty() || OPEN.get() || !river::is_connected() {
        return None;
    }
    OPEN.set(true);
    let chosen = run(x, y, items, style)
        .inspect_err(|e| tracing::warn!("Menu not shown: {e:#}"))
        .ok()
        .flatten();
    OPEN.set(false);
    chosen
}

fn run(x: i32, y: i32, items: &[Item], style: &Style) -> anyhow::Result<Option<u32>> {
    let monitors = monitor::enumerate();
    let bounds = monitors
        .iter()
        .find(|m| m.rect.contains_point(x, y))
        .or(monitors.first())
        .map_or(Rect::new(x - 2000, y - 2000, 4000, 4000), |m| m.work_area);
    let everything = monitors
        .iter()
        .map(|m| m.rect)
        .reduce(|a, b| {
            Rect::from_ltrb(
                a.x.min(b.x),
                a.y.min(b.y),
                a.right().max(b.right()),
                a.bottom().max(b.bottom()),
            )
        })
        .unwrap_or(bounds);
    let format = label_format(style.dpi);
    let mut state = MenuState::open(items, (x, y), bounds, style.dpi, |label| {
        text_width(label, &format).ceil() as i32
    });

    let queue: Queue = Rc::default();
    let handler = |source: Source| {
        let queue = queue.clone();
        Box::new(move |event| queue.borrow_mut().push_back((source, event)))
    };
    // The catcher first: of two surfaces in one layer the one shown later
    // is on top.
    let mut catcher = Surface::shell(Layer::Menu, Some(handler(Source::Catcher)))?;
    catcher.present(everything, &transparent(everything))?;
    let mut panels = Surface::shell(Layer::Menu, Some(handler(Source::Panels)))?;

    let mut area = Rect::default();
    let mut drawn = None;
    // The entry the submenu timer runs for, and when it fires.
    let mut timer: Option<((usize, usize), Instant)> = None;
    let mut focused = false;
    tracing::debug!(x, y, entries = items.len(), "Menu opened");
    river::run_modal(|| {
        let events: Vec<_> = queue.borrow_mut().drain(..).collect();
        for (source, event) in events {
            tracing::debug!(?source, ?event, "Menu input");
            let point = |x: f64, y: f64| (area.x + x.floor() as i32, area.y + y.floor() as i32);
            match (source, event) {
                (Source::Panels, SurfaceEvent::Motion { x, y }) => {
                    let (x, y) = point(x, y);
                    state.on_move(x, y);
                }
                (Source::Panels, SurfaceEvent::Pressed { x, y, .. }) => {
                    let (x, y) = point(x, y);
                    state.on_press(x, y);
                }
                (
                    Source::Panels,
                    SurfaceEvent::Click {
                        x,
                        y,
                        button: Button::Left | Button::Right,
                    },
                ) => {
                    let (x, y) = point(x, y);
                    state.on_release(x, y);
                }
                (Source::Panels, SurfaceEvent::Key(key)) => {
                    if let Some(key) = menu_key(key.keysym) {
                        state.on_key(key);
                    }
                }
                (Source::Panels, SurfaceEvent::Focused) => focused = true,
                // Another window took the keyboard (a new one, say).
                (Source::Panels, SurfaceEvent::Unfocused) if focused => state.done = Some(None),
                (Source::Catcher, SurfaceEvent::Pressed { .. }) => state.done = Some(None),
                _ => {}
            }
        }
        // The submenu timer: restarted whenever the entry changes.
        let now = Instant::now();
        let sync = |timer: &mut Option<((usize, usize), Instant)>, pending| {
            if timer.map(|(entry, _)| entry) != pending {
                *timer = pending
                    .map(|entry| (entry, now + Duration::from_millis(u64::from(SUBMENU_MS))));
            }
        };
        sync(&mut timer, state.pending);
        if timer.is_some_and(|(_, at)| at <= now) {
            state.on_timer();
        }
        sync(&mut timer, state.pending);
        if state.done.is_some() {
            return ControlFlow::Break(());
        }
        let look = state.look();
        if drawn.as_ref() != Some(&look) {
            match show(&mut panels, &state, style) {
                Ok(at) => {
                    area = at;
                    if drawn.is_none() && !panels.focus() {
                        tracing::debug!("The menu did not get the keyboard");
                    }
                    drawn = Some(look);
                }
                Err(e) => {
                    tracing::warn!("Menu not drawn: {e:#}");
                    state.done = Some(None);
                    return ControlFlow::Break(());
                }
            }
        }
        ControlFlow::Continue(timer.map(|(_, at)| at))
    })?;
    // The surfaces go with the next frame; the keyboard returns to the
    // focused window.
    drop(panels);
    drop(catcher);
    river::commit()?;
    tracing::debug!(chosen = ?state.done.flatten(), "Menu closed");
    Ok(state.done.flatten())
}

/// Draws the open panels and shows them; returns where (logical pixels).
fn show(panels: &mut Surface, state: &MenuState, style: &Style) -> anyhow::Result<Rect> {
    let area = state
        .area()
        .ok_or_else(|| anyhow::anyhow!("the menu is empty"))?;
    let scale = Surface::scale_at(area);
    let dpi = scaled_dpi(f64::from(style.dpi) / 96.0 * scale);
    let pixmap = draw_menu(state, style, area, scale, dpi);
    panels.present(area, &pixmap)?;
    Ok(area)
}

/// A fully transparent picture for the catcher: a single pixel stretched
/// over `rect` where the compositor can scale buffers, else one of the
/// full size.
fn transparent(rect: Rect) -> Pixmap {
    let (width, height) = if Surface::can_scale() {
        (1, 1)
    } else {
        (rect.width.max(1) as u32, rect.height.max(1) as u32)
    };
    Pixmap::new(width, height).expect("a positive size")
}

/// What a key does in a menu, as on Windows.
fn menu_key(keysym: u32) -> Option<MenuKey> {
    Some(match keysym {
        sym::UP => MenuKey::Up,
        sym::DOWN => MenuKey::Down,
        sym::RIGHT => MenuKey::Right,
        sym::LEFT => MenuKey::Left,
        sym::ESCAPE => MenuKey::Escape,
        sym::RETURN | sym::KP_ENTER | sym::SPACE => MenuKey::Choose,
        sym::ALT_L | sym::ALT_R | KEY_F10 => MenuKey::Close,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_do_what_they_do_on_windows() {
        assert_eq!(menu_key(sym::DOWN), Some(MenuKey::Down));
        assert_eq!(menu_key(sym::KP_ENTER), Some(MenuKey::Choose));
        assert_eq!(menu_key(0xffc7), Some(MenuKey::Close));
        assert_eq!(menu_key(sym::UPPER_A), None);
    }
}
