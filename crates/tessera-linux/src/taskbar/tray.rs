//! The tray area of the task bar (Linux only): the icons of the tray items
//! (`systray`) in a row left of the indicators and the clock, where the
//! notification area sits on Windows.
//!
//! The tray is the bar's own business: the daemon never hears of it. The
//! bar reserves its room in the shared layout (`Bar::regions_with_tray`,
//! which leaves the daemon's hit tests alone: the tray is nobody's target
//! there), draws the icons, and takes the pointer input over them itself
//! ([`TrayView::on_input`]): hover highlight and tooltip, clicks and the
//! wheel, which become calls to the item (`systray::click`) or open the
//! item's menu.
//!
//! Input arrives while river's events are dispatched, where neither a
//! redraw nor a modal menu belongs. So the handler only notes what
//! happened ([`take_actions`], [`take_dirty`]) and interrupts the message
//! loop, which calls `taskbar::tray_step` before the daemon, the way the
//! daemon handles the bar's other clicks after the dispatch. The tooltip
//! waits [`TOOLTIP_DELAY`] with a deadline that the loop's timeout
//! includes (`taskbar::tray_timeout`).

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tessera_core::geometry::{Rect, scale_px};

use crate::river::surface::{Button, SurfaceEvent};
use crate::systray::TrayItem;
use crate::tooltip::Tooltip;

/// The pointer resting this long on an icon shows its tooltip (as long as
/// the daemon waits for the readings of the indicators).
const TOOLTIP_DELAY: Duration = Duration::from_millis(450);

/// The tray keeps running this long after the last bar went: bars are
/// made anew when monitors change, and the items should not have to look
/// for a new watcher every time.
const LINGER: Duration = Duration::from_secs(2);

/// Width of an icon's slot at 96 dpi: as wide as the bar's buttons are
/// high, like the desktop buttons.
const SLOT: u32 = 24;
/// Gap between two slots at 96 dpi, as between the desktop buttons.
const SPACING: u32 = 2;

/// Room the tray of `count` icons takes at `dpi` (0 without icons).
pub(crate) fn width(count: usize, dpi: u32) -> i32 {
    let count = i32::try_from(count).unwrap_or(i32::MAX / 64);
    if count == 0 {
        0
    } else {
        count * scale_px(SLOT, dpi) + (count - 1) * scale_px(SPACING, dpi)
    }
}

/// The slots of `count` icons in the tray's `area`, left to right.
pub(crate) fn slots(area: Rect, count: usize, dpi: u32) -> Vec<Rect> {
    let (slot, spacing) = (scale_px(SLOT, dpi), scale_px(SPACING, dpi));
    (0..count as i32)
        .map(|i| Rect::new(area.x + i * (slot + spacing), area.y, slot, area.height))
        .take_while(|r| r.right() <= area.right())
        .collect()
}

/// What a click on an icon asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Press {
    Left,
    Middle,
    Right,
    /// The wheel, in notches (positive away from the user).
    Wheel(i32),
}

/// A click on an icon, to be handled by `taskbar::tray_step`.
#[derive(Debug, Clone)]
pub(crate) struct Action {
    /// The bar's number.
    pub(crate) bar: usize,
    pub(crate) press: Press,
    pub(crate) item: Arc<TrayItem>,
    /// The icon's slot on the screen.
    pub(crate) slot: Rect,
    /// Where on the screen.
    pub(crate) x: i32,
    pub(crate) y: i32,
}

/// What [`TrayView::on_input`] did with an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayInput {
    /// Not the tray's: the bar handles it as before.
    Ignored,
    /// The tray's.
    Consumed,
    /// The pointer came over the tray from the rest of the bar: the
    /// daemon must forget its hover (as if it had left the bar).
    Entered,
}

/// The tray of one bar: where its icons were drawn last (shared between
/// the bar and its input handler) and what the pointer does there.
#[derive(Debug, Default)]
pub(crate) struct TrayView {
    /// Each icon's slot on the screen (logical pixels) and its item, left
    /// to right.
    slots: RefCell<Vec<(Rect, Arc<TrayItem>)>>,
    hovered: Cell<Option<usize>>,
    /// The icon the left button went down on.
    pressed: Cell<Option<usize>>,
}

impl TrayView {
    /// Takes the slots of a new drawing. The highlight stays on the icon
    /// under the pointer if that item is still there.
    pub(crate) fn set_slots(&self, slots: Vec<(Rect, Arc<TrayItem>)>) {
        let mut current = self.slots.borrow_mut();
        let same = |i: usize| {
            current.get(i).map(|(r, item)| (r, &item.key))
                == slots.get(i).map(|(r, item)| (r, &item.key))
        };
        if let Some(i) = self.hovered.get()
            && !same(i)
        {
            self.hovered.set(None);
            hide_tooltip();
        }
        if let Some(i) = self.pressed.get()
            && !same(i)
        {
            self.pressed.set(None);
        }
        *current = slots;
    }

    /// The icon under the pointer.
    pub(crate) fn hovered(&self) -> Option<usize> {
        self.hovered.get()
    }

    /// The slot and item of the icon with the item `key`.
    pub(crate) fn find(&self, key: &str) -> Option<(Rect, Arc<TrayItem>)> {
        self.slots
            .borrow()
            .iter()
            .find(|(_, item)| item.key == key)
            .cloned()
    }

    fn slot_at(&self, x: i32) -> Option<usize> {
        self.slots
            .borrow()
            .iter()
            .position(|(r, _)| (r.x..r.right()).contains(&x))
    }

    fn set_hovered(&self, bar: usize, hovered: Option<usize>) {
        if self.hovered.get() == hovered {
            return;
        }
        self.hovered.set(hovered);
        DIRTY.set(true);
        let key = hovered.and_then(|i| self.slots.borrow().get(i).map(|(_, it)| it.key.clone()));
        TIP.with_borrow_mut(|tip| match key {
            // Moving from one icon to the next while a tooltip shows: the
            // next one's at once.
            Some(key) if tip.tooltip.is_visible() => tip.due = Some((Instant::now(), bar, key)),
            Some(key) => tip.due = Some((Instant::now() + TOOLTIP_DELAY, bar, key)),
            None => {
                tip.due = None;
                tip.tooltip.hide();
            }
        });
        crate::msgloop::interrupt();
    }

    /// Handles pointer input of the bar `bar` (whose strip on the screen
    /// is `strip`) as far as it concerns the tray. Called only while no
    /// press of the bar's own is going on (a drag stays a drag).
    pub(crate) fn on_input(&self, bar: usize, event: &SurfaceEvent, strip: Rect) -> TrayInput {
        let screen = |x: f64| strip.x + x.floor() as i32;
        let point = |x: f64, y: f64| (strip.x + x.floor() as i32, strip.y + y.floor() as i32);
        let queue = |press: Press, index: usize, x: f64, y: f64| {
            let Some((slot, item)) = self.slots.borrow().get(index).cloned() else {
                return;
            };
            let (x, y) = point(x, y);
            ACTIONS.with_borrow_mut(|a| {
                a.push(Action {
                    bar,
                    press,
                    item,
                    slot,
                    x,
                    y,
                });
            });
            // A click ends the tooltip until the pointer moves on.
            hide_tooltip();
            crate::msgloop::interrupt();
        };
        match *event {
            SurfaceEvent::Motion { x, .. } => {
                let was = self.hovered.get();
                match self.slot_at(screen(x)) {
                    Some(i) => {
                        self.set_hovered(bar, Some(i));
                        if was.is_none() {
                            TrayInput::Entered
                        } else {
                            TrayInput::Consumed
                        }
                    }
                    None => {
                        self.set_hovered(bar, None);
                        TrayInput::Ignored
                    }
                }
            }
            SurfaceEvent::Pressed {
                x,
                button: Button::Left,
                ..
            } => match self.slot_at(screen(x)) {
                Some(i) => {
                    self.pressed.set(Some(i));
                    TrayInput::Consumed
                }
                None => TrayInput::Ignored,
            },
            SurfaceEvent::Click {
                x,
                y,
                button: Button::Left,
            } => match self.pressed.take() {
                // Released where it went down: a click.
                Some(i) => {
                    if self.slot_at(screen(x)) == Some(i) {
                        queue(Press::Left, i, x, y);
                    }
                    TrayInput::Consumed
                }
                None => TrayInput::Ignored,
            },
            SurfaceEvent::Click { x, y, button } => match self.slot_at(screen(x)) {
                Some(i) => {
                    let press = if button == Button::Middle {
                        Press::Middle
                    } else {
                        Press::Right
                    };
                    queue(press, i, x, y);
                    TrayInput::Consumed
                }
                None => TrayInput::Ignored,
            },
            SurfaceEvent::Scroll { x, y, steps } => match self.slot_at(screen(x)) {
                Some(i) => {
                    queue(Press::Wheel(steps), i, x, y);
                    TrayInput::Consumed
                }
                None => TrayInput::Ignored,
            },
            SurfaceEvent::Left => {
                self.pressed.set(None);
                self.set_hovered(bar, None);
                TrayInput::Ignored
            }
            _ => TrayInput::Ignored,
        }
    }
}

/// The tooltip of the tray icons and when it is to show.
#[derive(Default)]
struct Tip {
    tooltip: Tooltip,
    /// When to show the tooltip of the item (key) on the bar (number).
    due: Option<(Instant, usize, String)>,
}

thread_local! {
    /// Clicks waiting for `taskbar::tray_step`.
    static ACTIONS: RefCell<Vec<Action>> = const { RefCell::new(Vec::new()) };
    /// The highlight moved: the bars draw anew.
    static DIRTY: Cell<bool> = const { Cell::new(false) };
    static TIP: RefCell<Tip> = RefCell::new(Tip::default());
    /// When the tray stops after the last bar went.
    static STOP_AT: Cell<Option<Instant>> = const { Cell::new(None) };
}

pub(crate) fn take_actions() -> Vec<Action> {
    ACTIONS.take()
}

pub(crate) fn has_actions() -> bool {
    ACTIONS.with_borrow(|a| !a.is_empty())
}

/// Whether the highlight moved since the last call.
pub(crate) fn take_dirty() -> bool {
    DIRTY.replace(false)
}

pub(crate) fn is_dirty() -> bool {
    DIRTY.get()
}

pub(crate) fn hide_tooltip() {
    TIP.with_borrow_mut(|tip| {
        tip.due = None;
        tip.tooltip.hide();
    });
}

/// The bar and item whose tooltip is due now; its time is over then.
pub(crate) fn take_due_tooltip() -> Option<(usize, String)> {
    TIP.with_borrow_mut(|tip| {
        let (at, ..) = tip.due.as_ref()?;
        if *at > Instant::now() {
            return None;
        }
        tip.due.take().map(|(_, bar, key)| (bar, key))
    })
}

/// Shows `text` below the icon at `anchor` (see `Tooltip::show`).
pub(crate) fn show_tooltip(
    text: &str,
    anchor: Rect,
    bounds: Rect,
    dpi: u32,
    background: tessera_core::config::Color,
) {
    TIP.with_borrow_mut(|tip| {
        if let Err(e) = tip.tooltip.show(text, anchor, bounds, dpi, background) {
            tracing::debug!("Tray tooltip not shown: {e:#}");
        }
    });
}

/// The last bar went: the tray stops in a moment unless a bar comes back
/// ([`keep_running`]).
pub(crate) fn linger() {
    STOP_AT.set(Some(Instant::now() + LINGER));
    hide_tooltip();
}

pub(crate) fn keep_running() {
    STOP_AT.set(None);
}

/// Whether the time after the last bar is over (once).
pub(crate) fn take_stop() -> bool {
    match STOP_AT.get() {
        Some(at) if at <= Instant::now() => {
            STOP_AT.set(None);
            true
        }
        _ => false,
    }
}

/// The next deadline of the tray: a tooltip, the stop.
pub(crate) fn deadline() -> Option<Instant> {
    let tip = TIP.with_borrow(|tip| tip.due.as_ref().map(|(at, ..)| *at));
    tip.into_iter().chain(STOP_AT.get()).min()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::systray::Props;

    fn item(key: &str) -> Arc<TrayItem> {
        Arc::new(TrayItem {
            key: key.into(),
            bus: ":1.1".into(),
            owner: ":1.1".into(),
            path: "/StatusNotifierItem".into(),
            revision: 1,
            props: Props::default(),
        })
    }

    #[test]
    fn slots_line_up_in_the_tray() {
        assert_eq!(width(0, 96), 0);
        assert_eq!(width(1, 96), 24);
        assert_eq!(width(3, 96), 3 * 24 + 2 * 2);
        assert_eq!(width(2, 192), 2 * 48 + 4);
        let area = Rect::new(500, 3, width(3, 96), 24);
        assert_eq!(
            slots(area, 3, 96),
            [
                Rect::new(500, 3, 24, 24),
                Rect::new(526, 3, 24, 24),
                Rect::new(552, 3, 24, 24)
            ]
        );
        // Never beyond the area.
        assert_eq!(slots(Rect::new(0, 0, 30, 24), 3, 96).len(), 1);
    }

    fn view() -> TrayView {
        let view = TrayView::default();
        view.set_slots(vec![
            (Rect::new(1500, 3, 24, 24), item("a")),
            (Rect::new(1526, 3, 24, 24), item("b")),
        ]);
        view
    }

    #[test]
    fn the_pointer_over_the_tray_is_the_trays() {
        let _ = take_actions();
        let v = view();
        // The bar starts at 1000 on the screen.
        let strip = Rect::new(1000, 0, 1920, 30);
        let motion = |x| SurfaceEvent::Motion { x, y: 10.0 };
        assert_eq!(v.on_input(0, &motion(100.0), strip), TrayInput::Ignored);
        assert_eq!(v.on_input(0, &motion(505.0), strip), TrayInput::Entered);
        assert_eq!(v.hovered(), Some(0));
        assert!(take_dirty());
        assert_eq!(v.on_input(0, &motion(530.0), strip), TrayInput::Consumed);
        assert_eq!(v.hovered(), Some(1));
        // Back over the rest of the bar: the daemon's again.
        assert_eq!(v.on_input(0, &motion(400.0), strip), TrayInput::Ignored);
        assert_eq!(v.hovered(), None);
        assert!(take_due_tooltip().is_none());

        let left = |pressed, x| {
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
        };
        assert_eq!(
            v.on_input(0, &left(true, 505.0), strip),
            TrayInput::Consumed
        );
        assert_eq!(
            v.on_input(0, &left(false, 506.0), strip),
            TrayInput::Consumed
        );
        // Pressed on one icon, released on the other: nothing.
        v.on_input(0, &left(true, 505.0), strip);
        v.on_input(0, &left(false, 530.0), strip);
        let right = SurfaceEvent::Click {
            x: 531.0,
            y: 20.0,
            button: Button::Right,
        };
        assert_eq!(v.on_input(7, &right, strip), TrayInput::Consumed);
        let wheel = SurfaceEvent::Scroll {
            x: 531.0,
            y: 20.0,
            steps: -2,
        };
        assert_eq!(v.on_input(7, &wheel, strip), TrayInput::Consumed);
        // Elsewhere the bar's.
        assert_eq!(v.on_input(7, &left(true, 10.0), strip), TrayInput::Ignored);
        let actions: Vec<(usize, Press, String, i32, i32)> = take_actions()
            .into_iter()
            .map(|a| (a.bar, a.press, a.item.key.clone(), a.x, a.y))
            .collect();
        assert_eq!(
            actions,
            [
                (0, Press::Left, "a".into(), 1506, 10),
                (7, Press::Right, "b".into(), 1531, 20),
                (7, Press::Wheel(-2), "b".into(), 1531, 20),
            ]
        );
    }

    #[test]
    fn the_highlight_stays_with_its_item() {
        let v = view();
        let strip = Rect::new(1000, 0, 1920, 30);
        v.on_input(0, &SurfaceEvent::Motion { x: 530.0, y: 1.0 }, strip);
        assert_eq!(v.hovered(), Some(1));
        // Drawn again with the same icons: still highlighted.
        v.set_slots(vec![
            (Rect::new(1500, 3, 24, 24), item("a")),
            (Rect::new(1526, 3, 24, 24), item("b")),
        ]);
        assert_eq!(v.hovered(), Some(1));
        // Another item there now: not.
        v.set_slots(vec![(Rect::new(1526, 3, 24, 24), item("c"))]);
        assert_eq!(v.hovered(), None);
        assert_eq!(v.find("c").map(|(r, _)| r.x), Some(1526));
        assert!(v.find("a").is_none());
    }
}
