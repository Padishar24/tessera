//! Input to Tessera's own surfaces and the clipboard, from the seats'
//! `wl_seat` objects: keys typed into the launcher (`wl_keyboard`), clicks
//! on the launcher and the tab bars (`wl_pointer`), and the clipboard's text
//! for the launcher's Ctrl+V (`zwlr_data_control_v1`). Also the binding
//! objects (key and pointer bindings) and the pointer's shape.
//!
//! river sends keyboard and pointer events of Tessera's surfaces like to
//! any client: the window manager protocol only decides *who* gets the
//! keyboard (`focus_shell_surface`). The events are translated into
//! [`SurfaceInput`]s for the surface they concern; `river::mod` hands them
//! to the surface's handler after the dispatch.
//!
//! # Keys
//!
//! The keymap comes with `wl_keyboard.keymap` and is compiled with `kbvm`,
//! a pure-Rust implementation of XKB, into a lookup table; a key press is
//! looked up with the modifiers and layout group of the last
//! `wl_keyboard.modifiers`. The result is the keysym, the character it
//! types (if any) and Shift/Ctrl/Alt: enough for the launcher, which
//! translates it into its own input (see `launcher::translate_key`). Key
//! repeat is left to `river::mod`, which has the timers; a press tells it
//! the delay and rate of `wl_keyboard.repeat_info`.
//!
//! # Pointer shape
//!
//! A Wayland client sets the pointer's image when the pointer enters one of
//! its surfaces; one that does not keeps the image of the surface before
//! (a text cursor from a terminal over the launcher, say). So Tessera sets
//! the arrow (`wp_cursor_shape_v1`) whenever the pointer enters one of its
//! surfaces, as Windows shows the class cursor (`IDC_ARROW`) there.
//!
//! river (since version 4 of the window management protocol) also shows
//! the window manager's shape while no client has the pointer, during a
//! pointer operation in particular, and lets it set the shape at any time
//! (the serial is ignored). The model uses that for the resize arrows of an
//! interactive resize (`Request::CursorShape`).
//!
//! # Clipboard
//!
//! A regular client may only read the clipboard while it has the keyboard
//! focus and with the serial of a recent input event (`wl_data_device`).
//! The data-control protocol has neither restriction and river offers it to
//! all clients outside a sandbox, so Tessera follows the current selection
//! with it and reads it on demand ([`Conn::receive_clipboard`]).

use std::fs::File;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::time::Duration;

use kbvm::lookup::LookupTable;
use kbvm::xkb::Context as XkbContext;
use kbvm::xkb::diagnostic::Diagnostic;
use kbvm::{Components, GroupIndex, Keycode, ModifierMask};
use rustix::pipe::PipeFlags;
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{
    wl_keyboard::{self, WlKeyboard},
    wl_pointer::{self, WlPointer},
    wl_seat::{self, WlSeat},
    wl_surface::WlSurface,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, event_created_child};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::{self, ZwlrDataControlOfferV1},
};

use super::{Conn, State};
use crate::river::model::{BTN_LEFT, BTN_RIGHT, BindingId, CursorShape, Input, Trigger, edges};
use crate::river::protocols::window_management::river_pointer_binding_v1::{
    self, RiverPointerBindingV1,
};
use crate::river::protocols::window_management::river_seat_v1;
use crate::river::protocols::xkb_bindings::river_xkb_binding_v1::RiverXkbBindingV1;
use crate::river::surface::{Button, Key, SurfaceEvent};

/// `BTN_MIDDLE` of `linux/input-event-codes.h` (left and right are in the
/// model, for its pointer bindings).
const BTN_MIDDLE: u32 = 0x112;

/// Text formats of the clipboard, best first.
const TEXT_TYPES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
    "TEXT",
];

/// Something that happened on one of Tessera's surfaces.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceInput {
    pub surface: u32,
    pub event: SurfaceEvent,
    /// For a key press that repeats while held: the delay before the first
    /// repetition and the interval between them.
    pub repeat: Option<(Duration, Duration)>,
}

/// A `wl_seat` and the input devices Tessera uses of it.
pub(super) struct SeatInput {
    seat: WlSeat,
    keyboard: Option<WlKeyboard>,
    pointer: Option<WlPointer>,
    /// The pointer's `wp_cursor_shape_device_v1`, if river offers shapes.
    cursor_shape: Option<WpCursorShapeDeviceV1>,
    data_device: Option<ZwlrDataControlDeviceV1>,
}

impl SeatInput {
    pub(super) fn release(self) {
        if let Some(keyboard) = self.keyboard {
            keyboard.release();
        }
        if let Some(device) = self.cursor_shape {
            device.destroy();
        }
        if let Some(pointer) = self.pointer {
            pointer.release();
        }
        if let Some(device) = self.data_device {
            device.destroy();
        }
        self.seat.release();
    }
}

/// What a keyboard needs to turn key codes into keys.
#[derive(Default)]
pub(super) struct KeyboardState {
    table: Option<LookupTable>,
    components: Components,
    /// The surface with the keyboard focus, if one of Tessera's.
    focus: Option<u32>,
    /// From `repeat_info`; `None`: keys do not repeat.
    repeat: Option<(Duration, Duration)>,
}

/// Where the pointer is, if over one of Tessera's surfaces.
#[derive(Default)]
pub(super) struct PointerState {
    focus: Option<u32>,
    x: f64,
    y: f64,
    /// Scrolling (touchpads) that has not added up to a notch yet.
    scroll: f64,
    /// The current frame brought the wheel's notches (`axis_discrete`):
    /// its `axis` event is the same movement again.
    discrete: bool,
}

/// Scrolling of this much (`wl_pointer.axis` units, one notch of a wheel
/// in wlroots) is one step, for touchpads that send no notches.
const SCROLL_STEP: f64 = 15.0;

impl Conn {
    /// Asks the owner of the clipboard for its text. Returns the read end
    /// of the pipe it writes into (and closes when done), `None` without a
    /// selection in a text format or without data control.
    pub fn receive_clipboard(&mut self) -> Option<OwnedFd> {
        let id = self.state.selection.clone()?;
        let (offer, types) = self.state.offers.get(&id)?;
        let mime = TEXT_TYPES.iter().find(|t| types.iter().any(|m| m == *t))?;
        let (read, write) = rustix::pipe::pipe_with(PipeFlags::CLOEXEC)
            .inspect_err(|e| tracing::warn!("No pipe for the clipboard: {e}"))
            .ok()?;
        offer.receive((*mime).to_owned(), write.as_fd());
        // The request carries a duplicate of the write end; once sent, ours
        // must be closed so that the end of the text is seen.
        if let Err(e) = self.flush() {
            tracing::warn!("Asking for the clipboard: {e:#}");
            return None;
        }
        drop(write);
        Some(read)
    }

    /// Does river offer data control (reading the clipboard)?
    pub fn has_clipboard(&self) -> bool {
        self.state.data_control.is_some()
    }

    /// The delay before a held key repeats and the time between repeats,
    /// as river told the keyboards (`repeat_info`); `None` if keys do not
    /// repeat or no keyboard has been told yet.
    pub fn key_repeat(&self) -> Option<(Duration, Duration)> {
        self.state.keyboards.values().find_map(|k| k.repeat)
    }
}

impl State {
    /// Binds a `wl_seat` global (all of them: river has one per
    /// `river_seat_v1`, and input goes to whichever has it).
    pub(super) fn bind_seat(
        &mut self,
        registry: &wayland_client::protocol::wl_registry::WlRegistry,
        name: u32,
        version: u32,
        qh: &QueueHandle<Self>,
    ) {
        let seat = registry.bind::<WlSeat, _, _>(name, version.clamp(1, 7), qh, name);
        let data_device = self
            .data_control
            .as_ref()
            .map(|m| m.get_data_device(&seat, qh, name));
        self.wl_seats.insert(
            name,
            SeatInput {
                seat,
                keyboard: None,
                pointer: None,
                cursor_shape: None,
                data_device,
            },
        );
    }

    /// Destroys a data offer that is not the clipboard (any more).
    fn forget_offer(&mut self, id: &ObjectId) {
        if let Some((offer, _)) = self.offers.remove(id) {
            offer.destroy();
        }
    }

    /// Creates a binding's object with river (`get_xkb_binding` or
    /// `get_pointer_binding` on the seat).
    pub(super) fn create_binding(
        &mut self,
        binding: BindingId,
        seat: u32,
        trigger: Trigger,
        modifiers: u32,
        qh: &QueueHandle<Self>,
    ) {
        let Some(seat) = self.seats.get(&seat) else {
            return;
        };
        let modifiers = river_seat_v1::Modifiers::from_bits_truncate(modifiers);
        let object = match trigger {
            Trigger::Key(keysym) => {
                let Some(xkb) = &self.xkb else {
                    return;
                };
                BindingObject::Key(xkb.get_xkb_binding(&seat.seat, keysym, modifiers, qh, binding))
            }
            Trigger::Button(button) => BindingObject::Pointer(
                seat.seat
                    .get_pointer_binding(button, modifiers, qh, binding),
            ),
        };
        if let Some(old) = self.bindings.insert(binding, object) {
            old.destroy();
        }
    }

    /// Sets the shape river shows while no client has the pointer of the
    /// seat with this `wl_seat` global (see the module documentation).
    pub(super) fn set_cursor_shape(&self, wl_seat: u32, shape: CursorShape) {
        if let Some(device) = self
            .wl_seats
            .get(&wl_seat)
            .and_then(|s| s.cursor_shape.as_ref())
        {
            // river ignores the serial of the window manager's requests.
            device.set_shape(0, shape_of(shape));
        }
    }

    fn surface_event(&mut self, surface: u32, event: SurfaceEvent) {
        self.surface_inputs.push(SurfaceInput {
            surface,
            event,
            repeat: None,
        });
    }
}

/// The protocol shape for a model shape.
fn shape_of(shape: CursorShape) -> Shape {
    const TOP_LEFT: u32 = edges::TOP | edges::LEFT;
    const TOP_RIGHT: u32 = edges::TOP | edges::RIGHT;
    const BOTTOM_LEFT: u32 = edges::BOTTOM | edges::LEFT;
    const BOTTOM_RIGHT: u32 = edges::BOTTOM | edges::RIGHT;
    match shape {
        CursorShape::Default => Shape::Default,
        CursorShape::Resize(e) => match e {
            TOP_LEFT => Shape::NwResize,
            TOP_RIGHT => Shape::NeResize,
            BOTTOM_LEFT => Shape::SwResize,
            BOTTOM_RIGHT => Shape::SeResize,
            edges::TOP => Shape::NResize,
            edges::BOTTOM => Shape::SResize,
            edges::LEFT => Shape::WResize,
            edges::RIGHT => Shape::EResize,
            _ => Shape::AllResize,
        },
    }
}

/// A binding river knows: a key or a pointer binding. Both are switched on
/// and off and destroyed alike.
pub(super) enum BindingObject {
    Key(RiverXkbBindingV1),
    Pointer(RiverPointerBindingV1),
}

impl BindingObject {
    pub(super) fn enable(&self) {
        match self {
            Self::Key(b) => b.enable(),
            Self::Pointer(b) => b.enable(),
        }
    }

    pub(super) fn disable(&self) {
        match self {
            Self::Key(b) => b.disable(),
            Self::Pointer(b) => b.disable(),
        }
    }

    pub(super) fn destroy(&self) {
        match self {
            Self::Key(b) => b.destroy(),
            Self::Pointer(b) => b.destroy(),
        }
    }
}

/// The number of one of Tessera's surfaces.
fn surface_id(surface: &WlSurface) -> Option<u32> {
    surface.data::<u32>().copied()
}

impl Dispatch<WlSeat, u32> for State {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        &name: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities { capabilities } = event else {
            return;
        };
        let caps = match capabilities {
            WEnum::Value(caps) => caps,
            WEnum::Unknown(raw) => wl_seat::Capability::from_bits_truncate(raw),
        };
        let Some(input) = state.wl_seats.get_mut(&name) else {
            return;
        };
        match (
            caps.contains(wl_seat::Capability::Keyboard),
            &input.keyboard,
        ) {
            (true, None) => {
                input.keyboard = Some(seat.get_keyboard(qh, name));
                state.keyboards.insert(name, KeyboardState::default());
            }
            (false, Some(_)) => {
                if let Some(keyboard) = input.keyboard.take() {
                    keyboard.release();
                }
                state.keyboards.remove(&name);
            }
            _ => {}
        }
        match (caps.contains(wl_seat::Capability::Pointer), &input.pointer) {
            (true, None) => {
                let pointer = seat.get_pointer(qh, name);
                input.cursor_shape = state
                    .cursor_shape
                    .as_ref()
                    .map(|m| m.get_pointer(&pointer, qh, ()));
                input.pointer = Some(pointer);
                state.pointers.insert(name, PointerState::default());
            }
            (false, Some(_)) => {
                if let Some(device) = input.cursor_shape.take() {
                    device.destroy();
                }
                if let Some(pointer) = input.pointer.take() {
                    pointer.release();
                }
                state.pointers.remove(&name);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlKeyboard, u32> for State {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        seat: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(keyboard) = state.keyboards.get_mut(seat) else {
            return;
        };
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if format == WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) {
                    keyboard.table = compile_keymap(fd, size);
                }
            }
            wl_keyboard::Event::Enter { surface, .. } => {
                keyboard.focus = surface_id(&surface);
                if let Some(id) = keyboard.focus {
                    state.surface_event(id, SurfaceEvent::Focused);
                }
            }
            wl_keyboard::Event::Leave { .. } => {
                if let Some(id) = keyboard.focus.take() {
                    state.surface_event(id, SurfaceEvent::Unfocused);
                }
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                let c = &mut keyboard.components;
                c.mods_pressed = ModifierMask(mods_depressed);
                c.mods_latched = ModifierMask(mods_latched);
                c.mods_locked = ModifierMask(mods_locked);
                c.group_locked = GroupIndex(group);
                c.update_effective();
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                keyboard.repeat = (rate > 0).then(|| {
                    (
                        Duration::from_millis(u64::from(delay.max(0).cast_unsigned())),
                        Duration::from_micros(1_000_000 / u64::from(rate.cast_unsigned())),
                    )
                });
            }
            wl_keyboard::Event::Key {
                key,
                state: key_state,
                ..
            } => {
                let Some(surface) = keyboard.focus else {
                    return;
                };
                if key_state != WEnum::Value(wl_keyboard::KeyState::Pressed) {
                    state.surface_event(surface, SurfaceEvent::KeyReleased { code: key });
                    return;
                }
                let Some(table) = &keyboard.table else {
                    return;
                };
                let (key, repeats) = look_up(table, &keyboard.components, key);
                let repeat = keyboard.repeat.filter(|_| repeats);
                state.surface_inputs.push(SurfaceInput {
                    surface,
                    event: SurfaceEvent::Key(key),
                    repeat,
                });
            }
            _ => {}
        }
    }
}

/// Reads and compiles the keymap river sent. The file may be shared with
/// other clients, so it is read at an explicit offset (never through the
/// shared file position).
fn compile_keymap(fd: OwnedFd, size: u32) -> Option<LookupTable> {
    let mut bytes = vec![0; size as usize];
    if let Err(e) = File::from(fd).read_exact_at(&mut bytes, 0) {
        tracing::warn!("Cannot read the keymap: {e}");
        return None;
    }
    // A C string: the terminating NUL is not part of the keymap.
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    match XkbContext::default().keymap_from_bytes(&mut diagnostics, None, &bytes) {
        Ok(keymap) => {
            tracing::debug!(warnings = diagnostics.len(), "Keymap compiled");
            Some(keymap.to_builder().build_lookup_table())
        }
        Err(e) => {
            tracing::warn!("Cannot compile the keymap: {e}");
            None
        }
    }
}

/// The key that the evdev key `code` is with the current modifiers and
/// layout, and whether it repeats.
fn look_up(table: &LookupTable, components: &Components, code: u32) -> (Key, bool) {
    let keycode = Keycode::from_evdev(code);
    let lookup = table
        .lookup(components.group, components.mods, keycode)
        .with_ctrl_transform(false);
    let first = lookup.into_iter().next();
    let mods = components.mods;
    let key = Key {
        keysym: first.map_or(0, |p| p.keysym().0),
        ch: first.and_then(|p| p.char()),
        code,
        shift: mods.contains(ModifierMask::SHIFT),
        ctrl: mods.contains(ModifierMask::CONTROL),
        alt: mods.contains(ModifierMask::MOD1),
    };
    (key, table.repeats(keycode))
}

impl Dispatch<WlPointer, u32> for State {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        seat: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(pointer) = state.pointers.get_mut(seat) else {
            return;
        };
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                pointer.focus = surface_id(&surface);
                (pointer.x, pointer.y) = (surface_x, surface_y);
                pointer.scroll = 0.0;
                if pointer.focus.is_some()
                    && let Some(device) = state
                        .wl_seats
                        .get(seat)
                        .and_then(|s| s.cursor_shape.as_ref())
                {
                    device.set_shape(serial, Shape::Default);
                }
                let Some(pointer) = state.pointers.get_mut(seat) else {
                    return;
                };
                if let Some(id) = pointer.focus {
                    let (x, y) = (pointer.x, pointer.y);
                    state.surface_event(id, SurfaceEvent::Motion { x, y });
                }
            }
            wl_pointer::Event::Leave { .. } => {
                if let Some(id) = pointer.focus.take() {
                    state.surface_event(id, SurfaceEvent::Left);
                }
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                (pointer.x, pointer.y) = (surface_x, surface_y);
                if let Some(id) = pointer.focus {
                    let (x, y) = (pointer.x, pointer.y);
                    state.surface_event(id, SurfaceEvent::Motion { x, y });
                }
            }
            // Clicks act on the button going up, like the Windows
            // displays; the press is for menus and dragging.
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(button_state),
                ..
            } => {
                let button = match button {
                    BTN_LEFT => Button::Left,
                    BTN_MIDDLE => Button::Middle,
                    BTN_RIGHT => Button::Right,
                    _ => return,
                };
                if let Some(surface) = pointer.focus {
                    let (x, y) = (pointer.x, pointer.y);
                    let event = if button_state == wl_pointer::ButtonState::Pressed {
                        SurfaceEvent::Pressed { x, y, button }
                    } else {
                        SurfaceEvent::Click { x, y, button }
                    };
                    state.surface_event(surface, event);
                }
            }
            wl_pointer::Event::AxisDiscrete {
                axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
                discrete,
            } => {
                pointer.discrete = true;
                if let Some(id) = pointer.focus {
                    let (x, y) = (pointer.x, pointer.y);
                    // Wayland counts down the page, Windows away from the user.
                    let steps = -discrete;
                    state.surface_event(id, SurfaceEvent::Scroll { x, y, steps });
                }
            }
            wl_pointer::Event::Axis {
                axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
                value,
                ..
            } => {
                if pointer.discrete {
                    return;
                }
                pointer.scroll += value;
                let steps = (pointer.scroll / SCROLL_STEP).trunc();
                pointer.scroll -= steps * SCROLL_STEP;
                if let Some(id) = pointer.focus.filter(|_| steps != 0.0) {
                    let (x, y) = (pointer.x, pointer.y);
                    let steps = -(steps as i32);
                    state.surface_event(id, SurfaceEvent::Scroll { x, y, steps });
                }
            }
            wl_pointer::Event::Frame => pointer.discrete = false,
            _ => {}
        }
    }
}

impl Dispatch<ZwlrDataControlManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrDataControlManagerV1,
        _: <ZwlrDataControlManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrDataControlDeviceV1, u32> for State {
    fn event(
        state: &mut Self,
        device: &ZwlrDataControlDeviceV1,
        event: zwlr_data_control_device_v1::Event,
        _: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_data_control_device_v1::Event as E;
        match event {
            E::DataOffer { id } => {
                state.offers.insert(id.id(), (id, Vec::new()));
            }
            E::Selection { id } => {
                let new = id.map(|o| o.id());
                if state.selection != new
                    && let Some(old) = state.selection.take()
                {
                    state.forget_offer(&old);
                }
                state.selection = new;
            }
            E::PrimarySelection { id: Some(offer) } => {
                // Only the clipboard is pasted.
                if state.selection.as_ref() != Some(&offer.id()) {
                    state.forget_offer(&offer.id());
                }
            }
            E::Finished => device.destroy(),
            _ => {}
        }
    }

    event_created_child!(State, ZwlrDataControlDeviceV1, [
        zwlr_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ZwlrDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ZwlrDataControlOfferV1, ()> for State {
    fn event(
        state: &mut Self,
        offer: &ZwlrDataControlOfferV1,
        event: zwlr_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_data_control_offer_v1::Event::Offer { mime_type } = event
            && let Some((_, types)) = state.offers.get_mut(&offer.id())
        {
            types.push(mime_type);
        }
    }
}

impl Dispatch<RiverPointerBindingV1, BindingId> for State {
    fn event(
        state: &mut Self,
        _: &RiverPointerBindingV1,
        event: river_pointer_binding_v1::Event,
        &id: &BindingId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // The release does not matter: the operation a pointer binding
        // starts ends with `op_release`.
        if let river_pointer_binding_v1::Event::Pressed = event {
            state.inputs.push(Input::ButtonPressed(id));
        }
    }
}

wayland_client::delegate_noop!(State: ignore WpCursorShapeManagerV1);
wayland_client::delegate_noop!(State: ignore WpCursorShapeDeviceV1);
