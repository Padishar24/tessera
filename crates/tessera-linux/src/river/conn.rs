//! The Wayland side of the river connection: binds the globals, turns
//! protocol events into model [`Input`]s and model [`Request`]s into protocol
//! requests.
//!
//! Nothing here decides anything; that is the model's job. The event
//! handlers only translate and collect, so that the model sees river's events
//! in exactly the order river sent them, and so that no handler runs Tessera
//! code while the connection is borrowed.
//!
//! Objects river creates (windows, outputs, seats) get a Tessera number as
//! their user data the moment they are created; requests name objects by
//! that number, and the maps here find the proxy again.
//!
//! Tessera's own surfaces (`surfaces`) and the input to them and the
//! clipboard (`input`) are in submodules.

mod input;
mod surfaces;

pub use input::SurfaceInput;

use std::collections::HashMap;
use std::io::ErrorKind;
use std::os::fd::BorrowedFd;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use rustix::event::{PollFd, PollFlags, Timespec};
use wayland_client::backend::{ObjectId, WaylandError};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop, event_created_child,
};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;
use wayland_protocols_wlr::output_management::v1::client::{
    zwlr_output_head_v1::{self, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};

use super::model::{BindingId, HeadInfo, Input, LayerFocus, Request, WlOutputInfo};
use super::protocols::layer_shell::{
    river_layer_shell_output_v1::{self, RiverLayerShellOutputV1},
    river_layer_shell_seat_v1::{self, RiverLayerShellSeatV1},
    river_layer_shell_v1::RiverLayerShellV1,
};
use super::protocols::window_management::{
    river_node_v1::RiverNodeV1,
    river_output_v1::{self, RiverOutputV1},
    river_seat_v1::{self, RiverSeatV1},
    river_window_manager_v1::{self, RiverWindowManagerV1},
    river_window_v1::{self, RiverWindowV1},
};
use super::protocols::xkb_bindings::{
    river_xkb_binding_v1::{self, RiverXkbBindingV1},
    river_xkb_bindings_seat_v1::{self, RiverXkbBindingsSeatV1},
    river_xkb_bindings_v1::RiverXkbBindingsV1,
};

/// The message for a compositor without the window management protocol
/// (COSMIC, GNOME, Sway, …).
pub const NOT_AVAILABLE: &str = "river-window-management-v1 not available: Tessera must run as \
     river's window manager (start it from river's init file); see README";

/// How long to wait for river's first manage sequence after binding.
const FIRST_MANAGE_TIMEOUT: Duration = Duration::from_secs(3);

/// Numbers for the objects river creates. Never reused, so a stale number
/// can never name a new window.
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

fn next_id() -> u32 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

struct WindowObjects {
    window: RiverWindowV1,
    node: RiverNodeV1,
}

struct OutputObjects {
    output: RiverOutputV1,
    layer: Option<RiverLayerShellOutputV1>,
}

struct SeatObjects {
    seat: RiverSeatV1,
    xkb: Option<RiverXkbBindingsSeatV1>,
    layer: Option<RiverLayerShellSeatV1>,
    /// The name of its `wl_seat` global (`river_seat_v1.wl_seat`), which
    /// leads to the seat's `wl_pointer` for the cursor shape.
    wl_seat: Option<u32>,
}

/// What the event handlers see.
struct State {
    wm: RiverWindowManagerV1,
    xkb: Option<RiverXkbBindingsV1>,
    layer: Option<RiverLayerShellV1>,
    windows: HashMap<u32, WindowObjects>,
    outputs: HashMap<u32, OutputObjects>,
    seats: HashMap<u32, SeatObjects>,
    bindings: HashMap<BindingId, input::BindingObject>,
    /// `wl_output` global name → what it reported so far.
    wl_outputs: HashMap<u32, (WlOutput, WlOutputInfo)>,
    /// wlr-output-management heads collected until the manager's `done`.
    heads: HashMap<ObjectId, (ZwlrOutputHeadV1, HeadInfo)>,
    /// river's events in order, for the model.
    inputs: Vec<Input>,

    // Tessera's own surfaces and the input to them.
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    viewporter: Option<WpViewporter>,
    /// For the task bars (`zwlr_layer_shell_v1`).
    layer_shell: Option<ZwlrLayerShellV1>,
    data_control: Option<ZwlrDataControlManagerV1>,
    cursor_shape: Option<WpCursorShapeManagerV1>,
    surfaces: HashMap<u32, surfaces::SurfaceObjects>,
    /// `wl_seat` global name → its devices.
    wl_seats: HashMap<u32, input::SeatInput>,
    keyboards: HashMap<u32, input::KeyboardState>,
    pointers: HashMap<u32, input::PointerState>,
    /// Data offers announced by data control, with their MIME types.
    offers: HashMap<ObjectId, (ZwlrDataControlOfferV1, Vec<String>)>,
    /// The offer that is the clipboard.
    selection: Option<ObjectId>,
    /// Input to Tessera's surfaces in order, for their handlers.
    surface_inputs: Vec<SurfaceInput>,
}

/// The connection to river.
pub struct Conn {
    connection: Connection,
    queue: EventQueue<State>,
    qh: QueueHandle<State>,
    state: State,
}

impl Conn {
    /// Connects to `$WAYLAND_DISPLAY`, binds the river globals and waits for
    /// river's first manage sequence (which brings the windows, outputs and
    /// seats that exist already). Returns the events up to and including
    /// its `manage_start`; that sequence stays open for the caller.
    pub fn connect() -> anyhow::Result<(Self, Vec<Input>)> {
        let connection = Connection::connect_to_env().map_err(|e| {
            anyhow!(
                "cannot connect to a Wayland compositor ({e}); {}",
                NOT_AVAILABLE
            )
        })?;
        let (globals, queue) =
            registry_queue_init::<State>(&connection).context("reading the Wayland globals")?;
        let qh = queue.handle();
        let wm = globals
            .bind::<RiverWindowManagerV1, _, _>(&qh, 1..=6, ())
            .map_err(|_| anyhow!(NOT_AVAILABLE))?;
        let xkb = globals
            .bind::<RiverXkbBindingsV1, _, _>(&qh, 1..=3, ())
            .inspect_err(|_| {
                tracing::warn!("river-xkb-bindings-v1 not available: no keyboard shortcuts");
            })
            .ok();
        // river closes layer-shell surfaces (waybar, …) unless the window
        // manager binds this.
        let layer = globals
            .bind::<RiverLayerShellV1, _, _>(&qh, 1..=1, ())
            .inspect_err(|_| {
                tracing::warn!("river-layer-shell-v1 not available: bars are not supported");
            })
            .ok();
        // Only for the monitors' serial numbers; optional.
        let _wlr = globals
            .bind::<ZwlrOutputManagerV1, _, _>(&qh, 1..=4, ())
            .inspect_err(|_| {
                tracing::info!("wlr-output-management not available: monitors without serials");
            })
            .ok();
        // Tessera's own surfaces (overlay, launcher, …): optional, the
        // window management works without them.
        let compositor = globals
            .bind::<WlCompositor, _, _>(&qh, 4..=6, ())
            .inspect_err(|e| tracing::warn!("No wl_compositor ({e}): no overlays or launcher"))
            .ok();
        let shm = globals
            .bind::<WlShm, _, _>(&qh, 1..=1, ())
            .inspect_err(|e| tracing::warn!("No wl_shm ({e}): no overlays or launcher"))
            .ok();
        let viewporter = globals
            .bind::<WpViewporter, _, _>(&qh, 1..=1, ())
            .inspect_err(|_| {
                tracing::info!("No wp_viewporter: Tessera's surfaces are drawn at scale 1");
            })
            .ok();
        // Tessera's own task bars dock to the outputs' edges with it, like
        // waybar; optional.
        let layer_shell = globals
            .bind::<ZwlrLayerShellV1, _, _>(&qh, 1..=4, ())
            .inspect_err(|_| tracing::info!("No wlr layer shell: no task bars"))
            .ok();
        let data_control = globals
            .bind::<ZwlrDataControlManagerV1, _, _>(&qh, 1..=2, ())
            .inspect_err(|_| tracing::info!("No data control: the clipboard is read with wl-paste"))
            .ok();
        let cursor_shape = globals
            .bind::<WpCursorShapeManagerV1, _, _>(&qh, 1..=1, ())
            .inspect_err(|_| tracing::info!("No cursor shapes: river picks the pointer's image"))
            .ok();
        let mut wl_outputs = HashMap::new();
        let mut seat_globals = Vec::new();
        for global in globals.contents().clone_list() {
            if global.interface == WlSeat::interface().name {
                seat_globals.push((global.name, global.version));
            }
            if global.interface == WlOutput::interface().name {
                let output = globals.registry().bind::<WlOutput, _, _>(
                    global.name,
                    global.version.min(4),
                    &qh,
                    global.name,
                );
                wl_outputs.insert(global.name, (output, WlOutputInfo::default()));
            }
        }
        let mut state = State {
            wm,
            xkb,
            layer,
            windows: HashMap::new(),
            outputs: HashMap::new(),
            seats: HashMap::new(),
            bindings: HashMap::new(),
            wl_outputs,
            heads: HashMap::new(),
            inputs: Vec::new(),
            compositor,
            shm,
            viewporter,
            layer_shell,
            data_control,
            cursor_shape,
            surfaces: HashMap::new(),
            wl_seats: HashMap::new(),
            keyboards: HashMap::new(),
            pointers: HashMap::new(),
            offers: HashMap::new(),
            selection: None,
            surface_inputs: Vec::new(),
        };
        for (name, version) in seat_globals {
            state.bind_seat(globals.registry(), name, version, &qh);
        }
        let mut conn = Self {
            connection,
            queue,
            qh,
            state,
        };

        let deadline = Instant::now() + FIRST_MANAGE_TIMEOUT;
        let mut inputs = Vec::new();
        loop {
            conn.queue
                .roundtrip(&mut conn.state)
                .context("talking to the compositor")?;
            inputs.append(&mut conn.state.inputs);
            if inputs.contains(&Input::Unavailable) {
                bail!(
                    "river refuses Tessera as its window manager: another window \
                     manager is already running"
                );
            }
            if let Some(start) = inputs.iter().position(|i| *i == Input::ManageStart) {
                // What came after it belongs to later sequences.
                conn.state.inputs = inputs.split_off(start + 1);
                return Ok((conn, inputs));
            }
            if Instant::now() >= deadline {
                tracing::warn!("river sent no manage sequence; continuing without");
                return Ok((conn, inputs));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// river's events since the last call, in order.
    pub fn take_inputs(&mut self) -> Vec<Input> {
        std::mem::take(&mut self.state.inputs)
    }

    /// Input to Tessera's surfaces since the last call, in order.
    pub fn take_surface_inputs(&mut self) -> Vec<SurfaceInput> {
        std::mem::take(&mut self.state.surface_inputs)
    }

    /// Sends what the model asked for. Requests for objects that are gone
    /// (closed while the request was queued) are dropped.
    pub fn send(&mut self, requests: Vec<Request>) {
        for request in requests {
            self.send_one(request);
        }
    }

    fn send_one(&mut self, request: Request) {
        let s = &mut self.state;
        let window = |id: u32| s.windows.get(&id);
        match request {
            Request::ProposeDimensions {
                window: id,
                width,
                height,
            } => {
                if let Some(w) = window(id) {
                    w.window.propose_dimensions(width.max(0), height.max(0));
                }
            }
            Request::SetCapabilities { window: id, caps } => {
                if let Some(w) = window(id) {
                    w.window
                        .set_capabilities(river_window_v1::Capabilities::from_bits_truncate(caps));
                }
            }
            Request::UseSsd(id) => {
                if let Some(w) = window(id) {
                    w.window.use_ssd();
                }
            }
            Request::UseCsd(id) => {
                if let Some(w) = window(id) {
                    w.window.use_csd();
                }
            }
            Request::Close(id) => {
                if let Some(w) = window(id) {
                    w.window.close();
                }
            }
            Request::Fullscreen { window: id, output } => {
                if let (Some(w), Some(o)) = (window(id), s.outputs.get(&output)) {
                    w.window.fullscreen(&o.output);
                }
            }
            Request::ExitFullscreen(id) => {
                if let Some(w) = window(id) {
                    w.window.exit_fullscreen();
                }
            }
            Request::InformFullscreen(id) => {
                if let Some(w) = window(id) {
                    w.window.inform_fullscreen();
                }
            }
            Request::InformNotFullscreen(id) => {
                if let Some(w) = window(id) {
                    w.window.inform_not_fullscreen();
                }
            }
            Request::InformMaximized(id) => {
                if let Some(w) = window(id) {
                    w.window.inform_maximized();
                }
            }
            Request::InformUnmaximized(id) => {
                if let Some(w) = window(id) {
                    w.window.inform_unmaximized();
                }
            }
            Request::InformResizeStart(id) => {
                if let Some(w) = window(id) {
                    w.window.inform_resize_start();
                }
            }
            Request::InformResizeEnd(id) => {
                if let Some(w) = window(id) {
                    w.window.inform_resize_end();
                }
            }
            Request::FocusWindow { seat, window: id } => {
                if let (Some(seat), Some(w)) = (s.seats.get(&seat), window(id)) {
                    seat.seat.focus_window(&w.window);
                }
            }
            Request::ClearFocus { seat } => {
                if let Some(seat) = s.seats.get(&seat) {
                    seat.seat.clear_focus();
                }
            }
            Request::OpStartPointer(seat) => {
                if let Some(seat) = s.seats.get(&seat) {
                    seat.seat.op_start_pointer();
                }
            }
            Request::OpEnd(seat) => {
                if let Some(seat) = s.seats.get(&seat) {
                    seat.seat.op_end();
                }
            }
            Request::PointerWarp { seat, x, y } => {
                if let Some(seat) = s.seats.get(&seat)
                    && seat.seat.version() >= river_seat_v1::REQ_POINTER_WARP_SINCE
                {
                    seat.seat.pointer_warp(x, y);
                }
            }
            Request::WatchModifiers { seat, modifiers } => {
                if let Some(xkb) = s.seats.get(&seat).and_then(|s| s.xkb.as_ref())
                    && xkb.version() >= river_xkb_bindings_seat_v1::REQ_MODIFIERS_WATCH_SINCE
                {
                    xkb.modifiers_watch(river_seat_v1::Modifiers::from_bits_truncate(modifiers));
                }
            }
            Request::EnsureNextKeyEaten(seat) | Request::CancelEnsureNextKeyEaten(seat) => {
                if let Some(xkb) = s.seats.get(&seat).and_then(|s| s.xkb.as_ref())
                    && xkb.version() >= river_xkb_bindings_seat_v1::REQ_ENSURE_NEXT_KEY_EATEN_SINCE
                {
                    if matches!(request, Request::EnsureNextKeyEaten(_)) {
                        xkb.ensure_next_key_eaten();
                    } else {
                        xkb.cancel_ensure_next_key_eaten();
                    }
                }
            }
            Request::CursorShape { seat, shape } => {
                // Only from version 4 on does river show the window
                // manager's shape while no client has the pointer.
                if let Some(name) = s.seats.get(&seat).and_then(|s| s.wl_seat)
                    && s.wm.version() >= 4
                {
                    s.set_cursor_shape(name, shape);
                }
            }
            Request::CreateBinding {
                binding,
                seat,
                trigger,
                modifiers,
            } => s.create_binding(binding, seat, trigger, modifiers, &self.qh),
            Request::EnableBinding(id) => {
                if let Some(b) = s.bindings.get(&id) {
                    b.enable();
                }
            }
            Request::DisableBinding(id) => {
                if let Some(b) = s.bindings.get(&id) {
                    b.disable();
                }
            }
            Request::DestroyBinding(id) => {
                if let Some(b) = s.bindings.remove(&id) {
                    b.destroy();
                }
            }
            Request::FocusSurface { seat, surface } => {
                if let (Some(seat), Some(shell)) = (
                    s.seats.get(&seat),
                    s.surfaces.get(&surface).and_then(|o| o.shell_surface()),
                ) {
                    seat.seat.focus_shell_surface(shell);
                }
            }
            Request::CommitSurface {
                surface,
                x,
                y,
                visible,
            } => self.commit_surface(surface, x, y, visible),
            Request::PlaceSurfaceTop(surface) => self.place_surface_top(surface),
            Request::SetDefaultLayerOutput(id) => {
                if let Some(layer) = s.outputs.get(&id).and_then(|o| o.layer.as_ref()) {
                    layer.set_default();
                }
            }
            Request::SetPosition { window: id, x, y } => {
                if let Some(w) = window(id) {
                    w.node.set_position(x, y);
                }
            }
            Request::PlaceTop(id) => {
                if let Some(w) = window(id) {
                    w.node.place_top();
                }
            }
            Request::PlaceBelow { window: id, above } => {
                if let (Some(w), Some(a)) = (window(id), window(above)) {
                    w.node.place_below(&a.node);
                }
            }
            Request::Show(id) => {
                if let Some(w) = window(id) {
                    w.window.show();
                }
            }
            Request::Hide(id) => {
                if let Some(w) = window(id) {
                    w.window.hide();
                }
            }
            Request::SetBorders {
                window: id,
                width,
                color,
            } => {
                if let Some(w) = window(id) {
                    match color {
                        Some(c) => {
                            // 8 bits → 32 bits: 0xab → 0xabababab. Opaque, so
                            // pre-multiplying changes nothing.
                            let wide = |v: u8| u32::from(v) * 0x0101_0101;
                            w.window.set_borders(
                                river_window_v1::Edges::all(),
                                width,
                                wide(c.r),
                                wide(c.g),
                                wide(c.b),
                                u32::MAX,
                            );
                        }
                        None => {
                            w.window
                                .set_borders(river_window_v1::Edges::empty(), 0, 0, 0, 0, 0);
                        }
                    }
                }
            }
        }
    }

    pub fn manage_finish(&self) {
        self.state.wm.manage_finish();
    }

    pub fn render_finish(&self) {
        self.state.wm.render_finish();
    }

    pub fn manage_dirty(&self) {
        self.state.wm.manage_dirty();
    }

    /// Sends the queued requests to river. A full socket buffer is not an
    /// error: the rest goes with the next flush.
    pub fn flush(&self) -> anyhow::Result<()> {
        match self.connection.flush() {
            Ok(()) => Ok(()),
            Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => Ok(()),
            Err(e) => Err(self.describe(e)),
        }
    }

    fn describe(&self, error: WaylandError) -> anyhow::Error {
        match self.connection.protocol_error() {
            Some(p) => anyhow!(
                "river closed the connection: protocol error {} on {}@{}: {}",
                p.code,
                p.object_interface,
                p.object_id,
                p.message
            ),
            None => anyhow!("connection to river lost: {error}"),
        }
    }

    /// Waits until river sends something, one of `others` becomes readable
    /// or `timeout` runs out; reads and translates what river sent. Returns
    /// which of `others` are readable.
    pub fn poll(
        &mut self,
        others: &[BorrowedFd<'_>],
        timeout: Option<Duration>,
    ) -> anyhow::Result<Vec<bool>> {
        // Events read earlier but not yet handled come first.
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|e| anyhow!("handling river's events: {e}"))?;
        self.flush()?;
        let timeout = if self.state.inputs.is_empty() {
            timeout
        } else {
            Some(Duration::ZERO)
        };
        let Some(guard) = self.queue.prepare_read() else {
            // More events arrived meanwhile; handle them first.
            self.queue
                .dispatch_pending(&mut self.state)
                .map_err(|e| anyhow!("handling river's events: {e}"))?;
            return Ok(vec![false; others.len()]);
        };
        let ready = {
            let mut fds = Vec::with_capacity(others.len() + 1);
            fds.push(PollFd::from_borrowed_fd(
                guard.connection_fd(),
                PollFlags::IN,
            ));
            fds.extend(
                others
                    .iter()
                    .map(|fd| PollFd::from_borrowed_fd(*fd, PollFlags::IN)),
            );
            poll(&mut fds, timeout)?
        };
        if ready[0] {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(self.describe(e)),
            }
        } else {
            drop(guard);
        }
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|e| anyhow!("handling river's events: {e}"))?;
        Ok(ready[1..].to_vec())
    }
}

/// `poll(2)` on `fds` for reading; interrupted by a signal counts as nothing
/// ready. Returns which descriptors are ready (or hung up).
pub fn poll(fds: &mut [PollFd<'_>], timeout: Option<Duration>) -> anyhow::Result<Vec<bool>> {
    let timespec = timeout.map(|t| {
        Timespec::try_from(t).unwrap_or(Timespec {
            tv_sec: i64::MAX,
            tv_nsec: 0,
        })
    });
    match rustix::event::poll(fds, timespec.as_ref()) {
        Ok(_) => Ok(fds.iter().map(|fd| !fd.revents().is_empty()).collect()),
        Err(rustix::io::Errno::INTR) => Ok(vec![false; fds.len()]),
        Err(e) => Err(anyhow!("waiting for events: {e}")),
    }
}

/// The number a river object got when it was created.
fn id_of<I: Proxy>(proxy: &I) -> Option<u32> {
    proxy.data::<u32>().copied()
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            // A monitor plugged in later: river announces its river_output_v1
            // only after the wl_output global, so binding here is in time.
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == WlOutput::interface().name => {
                let output = registry.bind::<WlOutput, _, _>(name, version.min(4), qh, name);
                state
                    .wl_outputs
                    .insert(name, (output, WlOutputInfo::default()));
            }
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == WlSeat::interface().name => {
                state.bind_seat(registry, name, version, qh);
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some((output, _)) = state.wl_outputs.remove(&name)
                    && output.version() >= 3
                {
                    output.release();
                }
                if let Some(seat) = state.wl_seats.remove(&name) {
                    seat.release();
                    state.keyboards.remove(&name);
                    state.pointers.remove(&name);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        global: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some((_, info)) = state.wl_outputs.get_mut(global) else {
            return;
        };
        match event {
            wl_output::Event::Geometry { make, model, .. } => {
                info.make = Some(make).filter(|s| !s.is_empty());
                info.model = Some(model).filter(|s| !s.is_empty());
            }
            wl_output::Event::Scale { factor } => info.scale = factor,
            wl_output::Event::Name { name } => info.name = Some(name),
            wl_output::Event::Description { description } => {
                info.description = Some(description);
            }
            wl_output::Event::Done => {
                let info = info.clone();
                state.inputs.push(Input::OutputInfo {
                    global: *global,
                    info,
                });
            }
            _ => {}
        }
    }
}

impl Dispatch<RiverWindowManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &RiverWindowManagerV1,
        event: river_window_manager_v1::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use river_window_manager_v1::Event as E;
        let input = match event {
            E::Unavailable => Input::Unavailable,
            E::Finished => Input::Finished,
            E::ManageStart => Input::ManageStart,
            E::RenderStart => Input::RenderStart,
            E::SessionLocked => Input::SessionLocked(true),
            E::SessionUnlocked => Input::SessionLocked(false),
            E::Window { id: window } => {
                let Some(id) = id_of(&window) else { return };
                let node = window.get_node(qh, ());
                state.windows.insert(id, WindowObjects { window, node });
                Input::NewWindow(id)
            }
            E::Output { id: output } => {
                let Some(id) = id_of(&output) else { return };
                let layer = state.layer.as_ref().map(|l| l.get_output(&output, qh, id));
                state.outputs.insert(id, OutputObjects { output, layer });
                Input::NewOutput(id)
            }
            E::Seat { id: seat } => {
                let Some(id) = id_of(&seat) else { return };
                let xkb = state
                    .xkb
                    .as_ref()
                    .filter(|x| x.version() >= 2)
                    .map(|x| x.get_seat(&seat, qh, id));
                let layer = state.layer.as_ref().map(|l| l.get_seat(&seat, qh, id));
                state.seats.insert(
                    id,
                    SeatObjects {
                        seat,
                        xkb,
                        layer,
                        wl_seat: None,
                    },
                );
                Input::NewSeat(id)
            }
        };
        state.inputs.push(input);
    }

    event_created_child!(State, RiverWindowManagerV1, [
        river_window_manager_v1::EVT_WINDOW_OPCODE => (RiverWindowV1, next_id()),
        river_window_manager_v1::EVT_OUTPUT_OPCODE => (RiverOutputV1, next_id()),
        river_window_manager_v1::EVT_SEAT_OPCODE => (RiverSeatV1, next_id()),
    ]);
}

impl Dispatch<RiverWindowV1, u32> for State {
    fn event(
        state: &mut Self,
        _: &RiverWindowV1,
        event: river_window_v1::Event,
        &window: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use river_window_v1::Event as E;
        let input = match event {
            E::Closed => {
                if let Some(objects) = state.windows.remove(&window) {
                    objects.node.destroy();
                    objects.window.destroy();
                }
                Input::WindowClosed(window)
            }
            E::DimensionsHint {
                min_width,
                min_height,
                max_width,
                max_height,
            } => Input::DimensionsHint {
                window,
                min_width,
                min_height,
                max_width,
                max_height,
            },
            E::Dimensions { width, height } => Input::Dimensions {
                window,
                width,
                height,
            },
            E::AppId { app_id } => Input::AppId { window, app_id },
            E::Title { title } => Input::Title { window, title },
            E::Parent { parent } => Input::Parent {
                window,
                parent: parent.as_ref().and_then(id_of),
            },
            E::UnreliablePid { unreliable_pid } => Input::Pid {
                window,
                pid: unreliable_pid,
            },
            E::PointerMoveRequested { seat } => match id_of(&seat) {
                Some(seat) => Input::PointerMoveRequested { window, seat },
                None => return,
            },
            E::PointerResizeRequested { seat, edges } => match id_of(&seat) {
                Some(seat) => Input::PointerResizeRequested {
                    window,
                    seat,
                    edges: bits(edges, river_window_v1::Edges::bits),
                },
                None => return,
            },
            E::MaximizeRequested => Input::MaximizeRequested(window),
            E::UnmaximizeRequested => Input::UnmaximizeRequested(window),
            E::FullscreenRequested { output } => Input::FullscreenRequested {
                window,
                output: output.as_ref().and_then(id_of),
            },
            E::ExitFullscreenRequested => Input::ExitFullscreenRequested(window),
            E::MinimizeRequested => Input::MinimizeRequested(window),
            _ => return,
        };
        state.inputs.push(input);
    }
}

/// The bits of a bitfield argument, also for values this version does not
/// know.
fn bits<T: Copy>(value: WEnum<T>, to_bits: fn(&T) -> u32) -> u32 {
    match value {
        WEnum::Value(v) => to_bits(&v),
        WEnum::Unknown(raw) => raw,
    }
}

impl Dispatch<RiverOutputV1, u32> for State {
    fn event(
        state: &mut Self,
        _: &RiverOutputV1,
        event: river_output_v1::Event,
        &output: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use river_output_v1::Event as E;
        let input = match event {
            E::Removed => {
                if let Some(objects) = state.outputs.remove(&output) {
                    if let Some(layer) = objects.layer {
                        layer.destroy();
                    }
                    objects.output.destroy();
                }
                Input::OutputRemoved(output)
            }
            E::WlOutput { name } => Input::OutputGlobal {
                output,
                global: name,
            },
            E::Position { x, y } => Input::OutputPosition { output, x, y },
            E::Dimensions { width, height } => Input::OutputDimensions {
                output,
                width,
                height,
            },
            _ => return,
        };
        state.inputs.push(input);
    }
}

impl Dispatch<RiverSeatV1, u32> for State {
    fn event(
        state: &mut Self,
        _: &RiverSeatV1,
        event: river_seat_v1::Event,
        &seat: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use river_seat_v1::Event as E;
        let input = match event {
            E::Removed => {
                if let Some(objects) = state.seats.remove(&seat) {
                    if let Some(xkb) = objects.xkb {
                        xkb.destroy();
                    }
                    if let Some(layer) = objects.layer {
                        layer.destroy();
                    }
                    objects.seat.destroy();
                }
                Input::SeatRemoved(seat)
            }
            E::WindowInteraction { window } => match id_of(&window) {
                Some(window) => Input::WindowInteraction { seat, window },
                None => return,
            },
            E::PointerEnter { window } => match id_of(&window) {
                Some(window) => Input::PointerEnter { seat, window },
                None => return,
            },
            E::PointerLeave => Input::PointerLeave(seat),
            E::WlSeat { name } => {
                if let Some(objects) = state.seats.get_mut(&seat) {
                    objects.wl_seat = Some(name);
                }
                return;
            }
            E::OpDelta { dx, dy } => Input::OpDelta { seat, dx, dy },
            E::OpRelease => Input::OpRelease(seat),
            E::PointerPosition { x, y } => Input::PointerPosition { seat, x, y },
            _ => return,
        };
        state.inputs.push(input);
    }
}

impl Dispatch<RiverXkbBindingsSeatV1, u32> for State {
    fn event(
        state: &mut Self,
        _: &RiverXkbBindingsSeatV1,
        event: river_xkb_bindings_seat_v1::Event,
        &seat: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            river_xkb_bindings_seat_v1::Event::ModifiersUpdate { new, .. } => {
                state.inputs.push(Input::ModifiersChanged {
                    seat,
                    modifiers: bits(new, river_seat_v1::Modifiers::bits),
                });
            }
            river_xkb_bindings_seat_v1::Event::AteUnboundKey => {
                state.inputs.push(Input::AteUnboundKey(seat));
            }
        }
    }
}

impl Dispatch<RiverXkbBindingV1, BindingId> for State {
    fn event(
        state: &mut Self,
        _: &RiverXkbBindingV1,
        event: river_xkb_binding_v1::Event,
        &id: &BindingId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            river_xkb_binding_v1::Event::Pressed => state.inputs.push(Input::KeyPressed(id)),
            river_xkb_binding_v1::Event::Released => state.inputs.push(Input::KeyReleased(id)),
            river_xkb_binding_v1::Event::StopRepeat => state.inputs.push(Input::KeyStopRepeat(id)),
        }
    }
}

impl Dispatch<RiverLayerShellOutputV1, u32> for State {
    fn event(
        state: &mut Self,
        _: &RiverLayerShellOutputV1,
        event: river_layer_shell_output_v1::Event,
        &output: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let river_layer_shell_output_v1::Event::NonExclusiveArea {
            x,
            y,
            width,
            height,
        } = event;
        state.inputs.push(Input::NonExclusiveArea {
            output,
            area: tessera_core::geometry::Rect::new(x, y, width, height),
        });
    }
}

impl Dispatch<RiverLayerShellSeatV1, u32> for State {
    fn event(
        state: &mut Self,
        _: &RiverLayerShellSeatV1,
        event: river_layer_shell_seat_v1::Event,
        &seat: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use river_layer_shell_seat_v1::Event as E;
        let focus = match event {
            E::FocusExclusive => LayerFocus::Exclusive,
            E::FocusNonExclusive => LayerFocus::NonExclusive,
            E::FocusNone => LayerFocus::None,
        };
        state.inputs.push(Input::LayerFocus { seat, focus });
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrOutputManagerV1,
        event: zwlr_output_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_output_manager_v1::Event::Head { head } => {
                state.heads.insert(head.id(), (head, HeadInfo::default()));
            }
            zwlr_output_manager_v1::Event::Done { .. } => {
                for (_, info) in state.heads.values() {
                    if !info.name.is_empty() {
                        state.inputs.push(Input::HeadInfo(info.clone()));
                    }
                }
            }
            _ => {}
        }
    }

    event_created_child!(State, ZwlrOutputManagerV1, [
        zwlr_output_manager_v1::EVT_HEAD_OPCODE => (ZwlrOutputHeadV1, ()),
    ]);
}

impl Dispatch<ZwlrOutputHeadV1, ()> for State {
    fn event(
        state: &mut Self,
        head: &ZwlrOutputHeadV1,
        event: zwlr_output_head_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_head_v1::Event as E;
        if let E::Finished = event {
            if let Some((head, _)) = state.heads.remove(&head.id())
                && head.version() >= 3
            {
                head.release();
            }
            return;
        }
        let Some((_, info)) = state.heads.get_mut(&head.id()) else {
            return;
        };
        match event {
            E::Name { name } => info.name = name,
            E::Description { description } => info.description = Some(description),
            E::Make { make } => info.make = Some(make).filter(|s| !s.is_empty()),
            E::Model { model } => info.model = Some(model).filter(|s| !s.is_empty()),
            E::SerialNumber { serial_number } => {
                info.serial = Some(serial_number).filter(|s| !s.trim().is_empty());
            }
            E::Scale { scale } => info.scale = Some(scale),
            _ => {}
        }
    }

    event_created_child!(State, ZwlrOutputHeadV1, [
        zwlr_output_head_v1::EVT_MODE_OPCODE => (ZwlrOutputModeV1, ()),
    ]);
}

impl Dispatch<ZwlrOutputModeV1, ()> for State {
    fn event(
        _: &mut Self,
        mode: &ZwlrOutputModeV1,
        event: zwlr_output_mode_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_output_mode_v1::Event::Finished = event
            && mode.version() >= 3
        {
            mode.release();
        }
    }
}

delegate_noop!(State: ignore RiverXkbBindingsV1);
delegate_noop!(State: ignore RiverLayerShellV1);
delegate_noop!(State: ignore RiverNodeV1);
