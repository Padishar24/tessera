//! The shadow model of river's state and Tessera's wishes, without any
//! Wayland in it.
//!
//! river lets the window manager change window-management state only inside a
//! *manage sequence* and rendering state only inside a manage or *render
//! sequence* (see `protocols/river-window-management-v1.xml`). Tessera, on the
//! other hand, calls `position::set_rect`, `focus` and friends whenever it
//! likes and reads the result back right away. This model sits between the
//! two:
//!
//! - river's events come in as [`Input`]s and update the model
//!   ([`Model::apply`]). Reads such as `Window::title` or `monitor::enumerate`
//!   answer from it synchronously.
//! - Tessera's calls change the model at once (a moved window reports its new
//!   rectangle immediately) and remember what river still has to be told.
//!   Outside a manage sequence they set [`Model::take_needs_manage`], so the
//!   connection asks river for one (`manage_dirty`).
//! - At the end of a manage sequence [`Model::finish_manage`] turns everything
//!   outstanding into [`Request`]s; in a render sequence
//!   [`Model::finish_render`] does the same for rendering state only.
//! - What Tessera must hear about becomes `events::Event`s. Events caused by
//!   river are held back until the next manage sequence starts
//!   ([`Model::begin_manage`]), so that the daemon reacts to them in the same
//!   frame; events caused by Tessera itself (it focused a window) and window
//!   size changes reported in render sequences are ready at once
//!   ([`Model::take_events`]).
//!
//! - Tessera's own surfaces (zone overlay, launcher, hints, tab bars; see
//!   `river::surface`) are tracked here too, as far as river's sequences are
//!   concerned: where they go, whether they are shown, whether they have the
//!   keyboard focus. Their pixels stay with the connection. A change to a
//!   surface becomes a [`Request::CommitSurface`] in the next manage or
//!   render sequence, so that its new position, its stacking and its new
//!   buffer appear in the same frame (see `sync_next_commit` in the
//!   protocol).
//!
//! Because the model is plain data, the sequence logic is tested here without
//! a compositor.

use std::collections::BTreeMap;
use std::collections::HashMap;

use tessera_core::config::Color;
use tessera_core::geometry::Rect;

use crate::events::{Event, WindowEvent};
use crate::window::Window;

/// Width of the border river draws around every window, in logical pixels.
///
/// river draws borders *outside* the window content. Tessera's rectangles
/// (tiles, floating positions) include the border, so the content is always
/// inset by this much; a window without a border color simply has a
/// transparent frame of this width. Keeping the inset constant means that
/// moving the focus border from one window to another resizes nothing.
pub const BORDER: i32 = 2;

/// `river_window_v1.edges` and `capabilities` bits as plain numbers, so that
/// the model needs no generated code.
pub mod edges {
    pub const TOP: u32 = 1;
    pub const BOTTOM: u32 = 2;
    pub const LEFT: u32 = 4;
    pub const RIGHT: u32 = 8;
}

/// `river_seat_v1.modifiers` bits.
pub mod modifiers {
    pub const SHIFT: u32 = 1;
    pub const CTRL: u32 = 4;
    /// Alt.
    pub const MOD1: u32 = 8;
    /// Super (the Windows key).
    pub const MOD4: u32 = 64;
}

/// `river_window_v1.capabilities`: what Tessera offers windows. No window
/// menu: Tessera shows none.
const CAPABILITIES: u32 = 2 | 4 | 8;

/// Identifies a key binding (`river_xkb_binding_v1`) made with
/// [`Model::bind_key`], or one of the model's own pointer bindings
/// (`river_pointer_binding_v1`, see `POINTER_BINDINGS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BindingId(pub u32);

/// What sets a binding off: a key (an xkbcommon keysym) or a pointer button
/// (a Linux input event code such as `BTN_LEFT`), each with modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Key(u32),
    Button(u32),
}

/// `BTN_LEFT` and `BTN_RIGHT` of `linux/input-event-codes.h`.
pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;

/// What a pointer binding does when pressed over a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PointerAction {
    /// Super+drag: move the window, like dragging its title bar.
    Move,
    /// Super+right-drag: resize it from the edges nearest to the pointer.
    Resize,
}

/// The pointer bindings Tessera defines on its own, as button, modifiers
/// and action.
///
/// Windows has no modifier drag (Tessera's drags there are the title bar
/// drags Windows itself offers), but many Wayland clients draw no title bar
/// at all (terminals with client-side decorations switched off, kiosk-style
/// apps): without Super+drag they could not be dragged into a zone or onto
/// another window. Super+drag starts the very same interactive move a title
/// bar drag asks for, so `wm.rs` sees the same `MoveSizeStart` … `MoveSizeEnd`
/// and swaps or, with the zone key (`[drag] modifier`) held, drops into a
/// zone. river compares a binding's modifiers exactly, so Super+drag is
/// bound once more with each zone key (Shift, Ctrl, Alt) held from the
/// start; pressing the zone key only later works anyway, as the operation
/// is river's from the press on.
///
/// Super+right-drag resizes, as in most tiling window managers (river's own
/// examples included); `wm.rs` treats a drag that changes the size as a
/// resize and carries the new edges into the tiling ratios.
const POINTER_BINDINGS: [(u32, u32, PointerAction); 5] = [
    (BTN_LEFT, modifiers::MOD4, PointerAction::Move),
    (
        BTN_LEFT,
        modifiers::MOD4 | modifiers::SHIFT,
        PointerAction::Move,
    ),
    (
        BTN_LEFT,
        modifiers::MOD4 | modifiers::CTRL,
        PointerAction::Move,
    ),
    (
        BTN_LEFT,
        modifiers::MOD4 | modifiers::MOD1,
        PointerAction::Move,
    ),
    (BTN_RIGHT, modifiers::MOD4, PointerAction::Resize),
];

/// What the keyboard did that the hotkeys hear of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    /// A key binding was pressed.
    Pressed(BindingId),
    /// A key binding was released.
    Released(BindingId),
    /// Another key was pressed while the binding's key is held: it stops
    /// repeating.
    StopRepeat(BindingId),
    /// A held binding's key repeats (see `river::repeat_binding`).
    Repeated(BindingId),
    /// river ate a key press that matched no binding
    /// ([`Model::set_eat_keys`]).
    Eaten,
    /// The modifiers held changed (`modifiers::*`, those watched: Shift,
    /// Ctrl, Alt and Super).
    Modifiers(u32),
}

/// Which key presses river eats while no binding matches them
/// ([`Model::set_eat_keys`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EatKeys {
    /// None: keys go to the focused window.
    #[default]
    Never,
    /// Keys without Super, Ctrl or Alt (Shift is fine): a key mode, which
    /// on Windows swallows the plain keys it does not bind, so that they do
    /// not type into the window, but lets shortcuts like Ctrl+C through.
    Plain,
    /// Every key: capturing the hint keys.
    All,
}

/// The modifiers that make a key a shortcut rather than typing.
const COMMAND_MODIFIERS: u32 = modifiers::CTRL | modifiers::MOD1 | modifiers::MOD4;

/// The pointer shape Tessera asks for while no client has the pointer
/// (during a pointer operation), see [`Request::CursorShape`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    /// The arrow.
    Default,
    /// The resize arrow for these [`edges`].
    Resize(u32),
}

/// What river told about an output's `wl_output` (identified by the global's
/// name): connector, description, make, model and scale.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WlOutputInfo {
    /// Connector name, e.g. `DP-1` (`wl_output.name`, version 4).
    pub name: Option<String>,
    pub description: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    /// Integer scale factor (`wl_output.scale`).
    pub scale: i32,
}

/// What wlr-output-management told about a monitor ("head"): the same as
/// `wl_output` plus the EDID serial number and the fractional scale.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HeadInfo {
    /// Connector name, which links the head to its `wl_output`.
    pub name: String,
    pub description: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub scale: Option<f64>,
}

/// Who has the keyboard according to river's layer shell (bars, launchers
/// and lock screens of other programs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerFocus {
    /// A layer surface takes the keyboard; focus requests are ignored.
    Exclusive,
    /// A layer surface has the keyboard until the window manager moves it.
    NonExclusive,
    /// No layer surface has the keyboard.
    None,
}

/// A river event, with objects replaced by the numbers the connection gave
/// them. Window numbers are Tessera's [`Window`] numbers.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// Another window manager is running; nothing else will come.
    Unavailable,
    /// river has finished with the window manager.
    Finished,
    ManageStart,
    RenderStart,
    SessionLocked(bool),

    NewWindow(u32),
    WindowClosed(u32),
    DimensionsHint {
        window: u32,
        min_width: i32,
        min_height: i32,
        max_width: i32,
        max_height: i32,
    },
    Dimensions {
        window: u32,
        width: i32,
        height: i32,
    },
    AppId {
        window: u32,
        app_id: Option<String>,
    },
    Title {
        window: u32,
        title: Option<String>,
    },
    Parent {
        window: u32,
        parent: Option<u32>,
    },
    Pid {
        window: u32,
        pid: i32,
    },
    PointerMoveRequested {
        window: u32,
        seat: u32,
    },
    PointerResizeRequested {
        window: u32,
        seat: u32,
        edges: u32,
    },
    MaximizeRequested(u32),
    UnmaximizeRequested(u32),
    FullscreenRequested {
        window: u32,
        output: Option<u32>,
    },
    ExitFullscreenRequested(u32),
    MinimizeRequested(u32),

    NewOutput(u32),
    OutputRemoved(u32),
    /// The `wl_output` global (its name in the registry) of an output.
    OutputGlobal {
        output: u32,
        global: u32,
    },
    OutputPosition {
        output: u32,
        x: i32,
        y: i32,
    },
    OutputDimensions {
        output: u32,
        width: i32,
        height: i32,
    },
    /// What layer-shell surfaces (bars) leave free, in global coordinates.
    NonExclusiveArea {
        output: u32,
        area: Rect,
    },
    /// A `wl_output` sent `done`. Not part of any sequence.
    OutputInfo {
        global: u32,
        info: WlOutputInfo,
    },
    /// wlr-output-management sent `done` for a head. Not part of any sequence.
    HeadInfo(HeadInfo),

    NewSeat(u32),
    SeatRemoved(u32),
    PointerPosition {
        seat: u32,
        x: i32,
        y: i32,
    },
    /// A click (or touch) on a window.
    WindowInteraction {
        seat: u32,
        window: u32,
    },
    /// The pointer entered a window (its content, borders or decorations).
    PointerEnter {
        seat: u32,
        window: u32,
    },
    /// The pointer left the window it entered last.
    PointerLeave(u32),
    OpDelta {
        seat: u32,
        dx: i32,
        dy: i32,
    },
    OpRelease(u32),
    ModifiersChanged {
        seat: u32,
        modifiers: u32,
    },
    KeyPressed(BindingId),
    KeyReleased(BindingId),
    /// Another key was pressed while the binding's key is held: a repeat
    /// of it ends.
    KeyStopRepeat(BindingId),
    /// A key press was eaten because of `ensure_next_key_eaten`.
    AteUnboundKey(u32),
    /// A pointer binding was pressed (its release does not matter: the
    /// operation it starts ends with `op_release`).
    ButtonPressed(BindingId),
    LayerFocus {
        seat: u32,
        focus: LayerFocus,
    },
}

/// A request for river, again with numbers for objects. The connection
/// translates it into the protocol request of the same name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    // Window management state: only in a manage sequence.
    ProposeDimensions {
        window: u32,
        width: i32,
        height: i32,
    },
    SetCapabilities {
        window: u32,
        caps: u32,
    },
    /// `use_ssd`: no title bar or frame of its own (see
    /// [`WindowState::server_side`]).
    UseSsd(u32),
    /// `use_csd`: its own title bar and frame again.
    UseCsd(u32),
    Close(u32),
    Fullscreen {
        window: u32,
        output: u32,
    },
    ExitFullscreen(u32),
    InformFullscreen(u32),
    InformNotFullscreen(u32),
    InformMaximized(u32),
    InformUnmaximized(u32),
    InformResizeStart(u32),
    InformResizeEnd(u32),
    FocusWindow {
        seat: u32,
        window: u32,
    },
    ClearFocus {
        seat: u32,
    },
    OpStartPointer(u32),
    OpEnd(u32),
    PointerWarp {
        seat: u32,
        x: i32,
        y: i32,
    },
    WatchModifiers {
        seat: u32,
        modifiers: u32,
    },
    /// `river_xkb_bindings_seat_v1.ensure_next_key_eaten`.
    EnsureNextKeyEaten(u32),
    /// `river_xkb_bindings_seat_v1.cancel_ensure_next_key_eaten`.
    CancelEnsureNextKeyEaten(u32),
    /// The shape of the pointer while no client has it. Not window
    /// management state, but it must reach river before the operation it is
    /// for starts, so it travels with the manage sequence.
    CursorShape {
        seat: u32,
        shape: CursorShape,
    },
    /// Creating a binding is allowed at any time, but it is sent together
    /// with its `enable`, which is not.
    CreateBinding {
        binding: BindingId,
        seat: u32,
        trigger: Trigger,
        modifiers: u32,
    },
    EnableBinding(BindingId),
    DisableBinding(BindingId),
    DestroyBinding(BindingId),
    SetDefaultLayerOutput(u32),
    /// Keyboard focus to one of Tessera's shell surfaces (the launcher).
    FocusSurface {
        seat: u32,
        surface: u32,
    },

    // Rendering state: in a manage or render sequence.
    SetPosition {
        window: u32,
        x: i32,
        y: i32,
    },
    PlaceTop(u32),
    PlaceBelow {
        window: u32,
        above: u32,
    },
    Show(u32),
    Hide(u32),
    SetBorders {
        window: u32,
        width: i32,
        color: Option<Color>,
    },
    /// Applies a Tessera surface's state with the next frame: its position
    /// (global for a shell surface, relative to the window's content for a
    /// decoration), then `sync_next_commit` and a commit of the buffer staged
    /// for it, or of no buffer when it is hidden.
    CommitSurface {
        surface: u32,
        x: i32,
        y: i32,
        visible: bool,
    },
    /// Puts a shell surface above everything else.
    PlaceSurfaceTop(u32),
}

impl Request {
    /// Is this window-management state, which river accepts only in a
    /// manage sequence?
    pub fn is_manage_state(&self) -> bool {
        !matches!(
            self,
            Self::SetPosition { .. }
                | Self::PlaceTop(_)
                | Self::PlaceBelow { .. }
                | Self::Show(_)
                | Self::Hide(_)
                | Self::SetBorders { .. }
                | Self::CommitSurface { .. }
                | Self::PlaceSurfaceTop(_)
        )
    }
}

/// What kind of surface a Tessera surface is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceKind {
    /// A shell surface (`river_shell_surface_v1`) above all windows; among
    /// each other, higher layers stay above lower ones.
    Shell { layer: u8 },
    /// A decoration drawn above a window (`get_decoration_above`), which
    /// moves with the window in the same frame.
    Decoration { window: u32 },
}

#[derive(Debug, Clone)]
struct SurfaceState {
    kind: SurfaceKind,
    /// Where it goes, in global logical coordinates.
    rect: Rect,
    visible: bool,
    /// Position, visibility or buffer changed since the last commit.
    dirty: bool,
    /// Must be put on top again (it was just shown).
    raise: bool,
    /// When it was last shown: of two surfaces in the same layer the one
    /// shown later stays on top.
    shown_at: u64,
}

/// Who river was last told to give the keyboard to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusTarget {
    Window(u32),
    Surface(u32),
    Nothing,
}

/// Where in river's loop the window manager currently is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    Manage,
    Render,
}

#[derive(Debug, Clone, Default)]
struct WindowState {
    app_id: String,
    title: String,
    parent: Option<u32>,
    pid: Option<u32>,
    /// Preferred min/max content size (0: no preference).
    min: (i32, i32),
    max: (i32, i32),
    /// Content rectangle (without the border): position as last set, size
    /// as proposed or, once river reported it, as the window took it.
    content: Rect,
    /// Has the window been given a position (by Tessera or by the model)?
    placed: bool,
    /// Has river reported its size at least once?
    sized: bool,
    minimized: bool,
    maximized: bool,
    /// Output the window is fullscreen on.
    fullscreen: Option<u32>,
    /// Frame rectangle to return to after maximize or fullscreen.
    normal: Option<Rect>,
    border: Option<Color>,
    /// Whether river was told to have the window drop its own title bar and
    /// frame (`use_ssd`; river draws none, Tessera's borders and task bar
    /// take their place). Tiling has no use for them, and Qt's own ones shift
    /// parts of some windows against where clicks land (CEWE Fotowelt).
    /// Dialogs and Tessera's own windows keep theirs: they float and are
    /// moved by their title bar. Apps that only draw their own are not
    /// affected.
    server_side: bool,
    /// Has Tessera been told about the window (`Shown`)?
    announced: bool,
    /// Has the window had its first manage sequence (capabilities and a
    /// first size proposal)?
    initialized: bool,
    // What river still has to be told.
    size_dirty: bool,
    pos_dirty: bool,
    border_dirty: bool,
    /// Whether river currently hides the window (new windows are shown).
    sent_hidden: bool,
}

impl WindowState {
    /// The rectangle Tessera sees: content plus border.
    fn frame(&self) -> Rect {
        if !self.placed && !self.sized {
            return Rect::default();
        }
        grow(self.content, BORDER)
    }
}

#[derive(Debug, Clone, Default)]
struct OutputState {
    rect: Rect,
    /// From the layer shell; `None` until reported.
    non_exclusive: Option<Rect>,
    /// The `wl_output` global's name.
    global: Option<u32>,
}

#[derive(Debug, Clone, Default)]
struct SeatState {
    pointer: Option<(i32, i32)>,
    modifiers: u32,
    /// Asked to report changes of Shift, Ctrl, Alt and Super?
    watching: bool,
    /// The window the pointer is over (`pointer_enter`).
    hovered: Option<u32>,
    /// river was asked to eat the next unbound key and has not done so yet
    /// (river forgets the request once it ate a key or a binding matched).
    eat_armed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpKind {
    Move,
    Resize(u32),
}

/// An interactive move or resize with the pointer, which river reports as
/// deltas since its start.
#[derive(Debug, Clone, Copy)]
struct PointerOp {
    window: u32,
    seat: u32,
    kind: OpKind,
    /// Content rectangle when it started.
    start: Rect,
    /// Pointer position when it started.
    start_pointer: (i32, i32),
    /// A pointer shape was set for it, to be reset at its end.
    shaped: bool,
}

#[derive(Debug, Clone)]
struct Binding {
    trigger: Trigger,
    modifiers: u32,
    enabled: bool,
    /// Created with river (on which seat)?
    created: Option<u32>,
    sent_enabled: bool,
}

/// One monitor as `monitor::enumerate` needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputSnapshot {
    pub id: u32,
    pub rect: Rect,
    pub work_area: Rect,
    pub connector: Option<String>,
    pub description: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub scale: f64,
}

/// See the module documentation.
#[derive(Debug, Default)]
pub struct Model {
    phase: Phase,
    windows: BTreeMap<u32, WindowState>,
    outputs: BTreeMap<u32, OutputState>,
    wl_outputs: HashMap<u32, WlOutputInfo>,
    heads: HashMap<String, HeadInfo>,
    seats: BTreeMap<u32, SeatState>,
    /// The window with the keyboard focus, as Tessera wants it.
    focused: Option<u32>,
    /// What river was last told about the focus (`None`: nothing yet).
    sent_focus: Option<FocusTarget>,
    /// Tessera's own shell surface that should have the keyboard (the open
    /// launcher); it takes precedence over [`Model::focused`], which keeps
    /// the window that gets the keyboard back afterwards.
    surface_focus: Option<u32>,
    surfaces: BTreeMap<u32, SurfaceState>,
    next_surface: u32,
    /// Counter for [`SurfaceState::shown_at`].
    shows: u64,
    /// Windows in the order they had the focus, most recent last.
    focus_history: Vec<u32>,
    layer_focus: Option<LayerFocus>,
    op: Option<PointerOp>,
    bindings: BTreeMap<BindingId, Binding>,
    next_binding: u32,
    /// The model's own pointer bindings (Super+drag), defined with the
    /// first seat.
    pointer_actions: HashMap<BindingId, PointerAction>,
    /// Which unbound keys river should eat (key modes, capturing).
    eat_keys: EatKeys,
    /// One-off window-management requests, in order.
    manage_queue: Vec<Request>,
    /// One-off rendering requests, in order.
    render_queue: Vec<Request>,
    /// Windows to raise, in order (each with its children above it).
    raise_queue: Vec<u32>,
    default_layer_output: Option<u32>,
    displays_changed: bool,
    work_area_changed: bool,
    locked: bool,
    /// Events waiting for the next manage sequence.
    held: Vec<Event>,
    /// Events for the daemon right away.
    ready: Vec<Event>,
    /// What the keyboard did, for the hotkeys.
    keys: Vec<KeyEvent>,
    needs_manage: bool,
}

impl Model {
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Something for river was queued: ask for a manage sequence unless one
    /// is running (it takes the change along).
    fn touch(&mut self) {
        if self.phase != Phase::Manage {
            self.needs_manage = true;
        }
    }

    /// Does river have to be asked for a manage sequence? Clears the flag.
    pub fn take_needs_manage(&mut self) -> bool {
        std::mem::take(&mut self.needs_manage)
    }

    /// Events for the daemon (see the module documentation).
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.ready)
    }

    /// What the keyboard did since the last call.
    pub fn take_keys(&mut self) -> Vec<KeyEvent> {
        std::mem::take(&mut self.keys)
    }

    fn first_seat(&self) -> Option<u32> {
        self.seats.keys().next().copied()
    }

    /// Queues a window event: for the next manage sequence if river caused
    /// it (`held`), else right away.
    fn event(&mut self, kind: WindowEvent, window: u32, held: bool) {
        let event = Event::Window(kind, Window(window));
        if held {
            self.held.push(event);
        } else {
            self.ready.push(event);
        }
    }

    // ----- river's events -------------------------------------------------

    /// Takes one of river's events into the model. Sequence starts are
    /// [`Model::begin_manage`] and [`Model::begin_render`] instead.
    pub fn apply(&mut self, input: Input) {
        match input {
            Input::ManageStart => self.begin_manage(),
            Input::RenderStart => self.begin_render(),
            Input::Unavailable | Input::Finished => {}
            Input::SessionLocked(locked) => self.locked = locked,
            Input::NewWindow(id) => {
                self.windows.insert(id, WindowState::default());
                self.event(WindowEvent::Shown, id, true);
            }
            Input::WindowClosed(id) => self.window_closed(id),
            Input::DimensionsHint {
                window,
                min_width,
                min_height,
                max_width,
                max_height,
            } => {
                let Some(w) = self.windows.get_mut(&window) else {
                    return;
                };
                let min = (min_width.max(0), min_height.max(0));
                let changed = w.min != min;
                w.min = min;
                w.max = (max_width.max(0), max_height.max(0));
                // Programs may set or change their minimum size after the
                // window was announced (Qt apps once their layout is built):
                // Tessera reads it again with this event, so that tiles are
                // not made smaller than the window allows (and it covers its
                // neighbors).
                if changed && w.announced {
                    self.event(WindowEvent::LocationChanged, window, true);
                }
            }
            Input::Dimensions {
                window,
                width,
                height,
            } => self.dimensions(window, width, height),
            Input::AppId { window, app_id } => {
                if let Some(w) = self.windows.get_mut(&window) {
                    w.app_id = app_id.unwrap_or_default();
                }
            }
            Input::Title { window, title } => {
                if let Some(w) = self.windows.get_mut(&window) {
                    let title = title.unwrap_or_default();
                    if w.title != title {
                        w.title = title;
                        // New windows are announced with their title.
                        if w.announced {
                            self.event(WindowEvent::TitleChanged, window, true);
                        }
                    }
                }
            }
            Input::Parent { window, parent } => {
                if let Some(w) = self.windows.get_mut(&window) {
                    w.parent = parent;
                }
            }
            Input::Pid { window, pid } => {
                if let Some(w) = self.windows.get_mut(&window) {
                    w.pid = u32::try_from(pid).ok();
                }
            }
            Input::PointerMoveRequested { window, seat } => {
                self.start_op(window, seat, OpKind::Move);
            }
            Input::PointerResizeRequested {
                window,
                seat,
                edges,
            } => self.start_op(window, seat, OpKind::Resize(edges)),
            Input::MaximizeRequested(window) => self.set_maximized(window, true, true),
            Input::UnmaximizeRequested(window) => self.set_maximized(window, false, true),
            Input::FullscreenRequested { window, output } => self.fullscreen(window, output),
            Input::ExitFullscreenRequested(window) => self.exit_fullscreen(window, true),
            Input::MinimizeRequested(window) => self.minimize(window, MinimizeFocus::Next, true),
            Input::NewOutput(id) => {
                self.outputs.insert(id, OutputState::default());
                self.displays_changed = true;
            }
            Input::OutputRemoved(id) => self.output_removed(id),
            Input::OutputGlobal { output, global } => {
                if let Some(o) = self.outputs.get_mut(&output) {
                    o.global = Some(global);
                    self.displays_changed = true;
                }
            }
            Input::OutputPosition { output, x, y } => {
                if let Some(o) = self.outputs.get_mut(&output)
                    && (o.rect.x, o.rect.y) != (x, y)
                {
                    o.rect.x = x;
                    o.rect.y = y;
                    self.displays_changed = true;
                }
            }
            Input::OutputDimensions {
                output,
                width,
                height,
            } => {
                if let Some(o) = self.outputs.get_mut(&output)
                    && (o.rect.width, o.rect.height) != (width, height)
                {
                    o.rect.width = width;
                    o.rect.height = height;
                    self.displays_changed = true;
                }
            }
            Input::NonExclusiveArea { output, area } => {
                if let Some(o) = self.outputs.get_mut(&output)
                    && o.non_exclusive != Some(area)
                {
                    o.non_exclusive = Some(area);
                    self.work_area_changed = true;
                }
            }
            Input::OutputInfo { global, info } => {
                if self.wl_outputs.get(&global) != Some(&info) {
                    self.wl_outputs.insert(global, info);
                    // Outside any sequence: tell the daemon right away if a
                    // known monitor changed its identity.
                    if self.outputs.values().any(|o| o.global == Some(global)) {
                        self.ready.push(Event::DisplayChanged);
                    }
                }
            }
            Input::HeadInfo(head) => {
                if self.heads.get(&head.name) != Some(&head) {
                    let known = self.outputs.values().any(|o| {
                        o.global
                            .and_then(|g| self.wl_outputs.get(&g))
                            .and_then(|i| i.name.as_deref())
                            == Some(head.name.as_str())
                    });
                    self.heads.insert(head.name.clone(), head);
                    if known {
                        self.ready.push(Event::DisplayChanged);
                    }
                }
            }
            Input::NewSeat(id) => {
                self.seats.insert(id, SeatState::default());
                // The bindings were made for no seat or another one.
                for binding in self.bindings.values_mut() {
                    if binding.created.is_none() {
                        binding.sent_enabled = false;
                    }
                }
                if self.pointer_actions.is_empty() {
                    for (button, mods, action) in POINTER_BINDINGS {
                        let id = self.bind(Trigger::Button(button), mods);
                        self.pointer_actions.insert(id, action);
                    }
                }
            }
            Input::SeatRemoved(id) => {
                self.seats.remove(&id);
                for binding in self.bindings.values_mut() {
                    if binding.created == Some(id) {
                        binding.created = None;
                        binding.sent_enabled = false;
                    }
                }
                if self.op.is_some_and(|op| op.seat == id) {
                    self.op = None;
                }
            }
            Input::PointerPosition { seat, x, y } => {
                if let Some(s) = self.seats.get_mut(&seat) {
                    s.pointer = Some((x, y));
                }
            }
            Input::PointerEnter { seat, window } => {
                if let Some(s) = self.seats.get_mut(&seat) {
                    s.hovered = Some(window);
                }
            }
            Input::PointerLeave(seat) => {
                if let Some(s) = self.seats.get_mut(&seat) {
                    s.hovered = None;
                }
            }
            Input::WindowInteraction { window, .. } => {
                // Click to focus, which also raises the window (and takes
                // the keyboard from the launcher, like on Windows).
                if self.windows.contains_key(&window) {
                    self.drop_surface_focus();
                    self.set_focus(Some(window), true);
                    self.raise(window);
                }
            }
            Input::OpDelta { seat, dx, dy } => self.op_delta(seat, dx, dy),
            Input::OpRelease(seat) => self.end_op(seat),
            Input::ModifiersChanged { seat, modifiers } => {
                if let Some(s) = self.seats.get_mut(&seat) {
                    s.modifiers = modifiers;
                }
                self.keys.push(KeyEvent::Modifiers(modifiers));
            }
            Input::KeyPressed(id) => {
                // A binding that matched ends river's `ensure_next_key_eaten`.
                if let Some(seat) = self.bindings.get(&id).and_then(|b| b.created)
                    && let Some(s) = self.seats.get_mut(&seat)
                {
                    s.eat_armed = false;
                }
                self.keys.push(KeyEvent::Pressed(id));
            }
            Input::KeyReleased(id) => self.keys.push(KeyEvent::Released(id)),
            Input::KeyStopRepeat(id) => self.keys.push(KeyEvent::StopRepeat(id)),
            Input::AteUnboundKey(seat) => {
                if let Some(s) = self.seats.get_mut(&seat) {
                    s.eat_armed = false;
                }
                self.keys.push(KeyEvent::Eaten);
            }
            Input::ButtonPressed(id) => self.button_pressed(id),
            Input::LayerFocus { focus, .. } => {
                // When a bar or launcher lets go of the keyboard, river
                // expects the window manager to give it back to a window.
                if focus == LayerFocus::None && self.layer_focus.is_some() {
                    self.sent_focus = None;
                }
                self.layer_focus = Some(focus);
            }
        }
    }

    fn window_closed(&mut self, id: u32) {
        let Some(closed) = self.windows.remove(&id) else {
            return;
        };
        self.focus_history.retain(|&w| w != id);
        self.raise_queue.retain(|&w| w != id);
        for s in self.seats.values_mut() {
            if s.hovered == Some(id) {
                s.hovered = None;
            }
        }
        self.manage_queue.retain(|r| request_window(r) != Some(id));
        self.render_queue.retain(|r| request_window(r) != Some(id));
        if let Some(op) = self.op.filter(|op| op.window == id) {
            self.manage_queue.push(Request::OpEnd(op.seat));
            self.op = None;
        }
        for w in self.windows.values_mut() {
            if w.parent == Some(id) {
                w.parent = closed.parent;
            }
        }
        self.event(WindowEvent::Destroyed, id, true);
        if self.focused == Some(id) {
            // Like Windows: the window that had the focus before gets it.
            let next = self.next_focus(id);
            self.set_focus(next, true);
        }
        if self.sent_focus == Some(FocusTarget::Window(id)) {
            self.sent_focus = None;
        }
    }

    fn output_removed(&mut self, id: u32) {
        self.outputs.remove(&id);
        self.displays_changed = true;
        if self.default_layer_output == Some(id) {
            self.default_layer_output = None;
        }
        // river ends fullscreen on a removed output by itself (as if
        // `exit_fullscreen` was sent); the window gets its old place back.
        let fullscreen: Vec<u32> = self
            .windows
            .iter()
            .filter(|(_, w)| w.fullscreen == Some(id))
            .map(|(&id, _)| id)
            .collect();
        for window in fullscreen {
            self.exit_fullscreen(window, false);
        }
    }

    fn dimensions(&mut self, window: u32, width: i32, height: i32) {
        let op = self.op.filter(|op| op.window == window);
        let Some(w) = self.windows.get_mut(&window) else {
            return;
        };
        let first = !w.sized;
        w.sized = true;
        if w.fullscreen.is_some() {
            return;
        }
        let changed = (w.content.width, w.content.height) != (width, height);
        // Resizing from the left or top edge keeps the opposite edge still.
        if let Some(PointerOp {
            kind: OpKind::Resize(edges),
            start,
            ..
        }) = op
        {
            if edges & edges::LEFT != 0 {
                w.content.x = start.right() - width;
                w.pos_dirty = true;
            }
            if edges & edges::TOP != 0 {
                w.content.y = start.bottom() - height;
                w.pos_dirty = true;
            }
        }
        w.content.width = width;
        w.content.height = height;
        // Size changes come in render sequences: Tessera hears of them at
        // once (and can correct them in the next manage sequence).
        if changed && !first && w.announced {
            self.ready
                .push(Event::Window(WindowEvent::LocationChanged, Window(window)));
        }
    }

    fn start_op(&mut self, window: u32, seat: u32, kind: OpKind) {
        if self.op.is_some() {
            return;
        }
        let Some(w) = self.windows.get(&window) else {
            return;
        };
        if w.fullscreen.is_some() || w.minimized || !self.seats.contains_key(&seat) {
            return;
        }
        let start = w.content;
        let start_pointer = self.seats[&seat].pointer.unwrap_or(start.center());
        // During the operation no client has the pointer, so the client
        // cannot show the resize arrow it showed at its edge: river shows
        // the window manager's shape instead (the arrow, unless set). A move
        // keeps the arrow, as on Windows.
        let shaped = matches!(kind, OpKind::Resize(edges) if edges != 0);
        if let OpKind::Resize(edges) = kind
            && shaped
        {
            self.manage_queue.push(Request::CursorShape {
                seat,
                shape: CursorShape::Resize(edges),
            });
        }
        self.op = Some(PointerOp {
            window,
            seat,
            kind,
            start,
            start_pointer,
            shaped,
        });
        self.manage_queue.push(Request::OpStartPointer(seat));
        if matches!(kind, OpKind::Resize(_)) {
            self.manage_queue.push(Request::InformResizeStart(window));
        }
        self.set_focus(Some(window), true);
        self.raise(window);
        self.event(WindowEvent::MoveSizeStart, window, true);
    }

    fn op_delta(&mut self, seat: u32, dx: i32, dy: i32) {
        let Some(op) = self.op.filter(|op| op.seat == seat) else {
            return;
        };
        if let Some(s) = self.seats.get_mut(&seat) {
            s.pointer = Some((op.start_pointer.0 + dx, op.start_pointer.1 + dy));
        }
        let Some(w) = self.windows.get_mut(&op.window) else {
            return;
        };
        let start = op.start;
        match op.kind {
            OpKind::Move => {
                w.content.x = start.x + dx;
                w.content.y = start.y + dy;
                w.pos_dirty = true;
            }
            OpKind::Resize(edges) => {
                let min_w = w.min.0.max(1);
                let min_h = w.min.1.max(1);
                let mut r = start;
                if edges & edges::LEFT != 0 {
                    r.width = (start.width - dx).max(min_w);
                    r.x = start.right() - r.width;
                } else if edges & edges::RIGHT != 0 {
                    r.width = (start.width + dx).max(min_w);
                }
                if edges & edges::TOP != 0 {
                    r.height = (start.height - dy).max(min_h);
                    r.y = start.bottom() - r.height;
                } else if edges & edges::BOTTOM != 0 {
                    r.height = (start.height + dy).max(min_h);
                }
                w.content = r;
                w.pos_dirty = true;
                w.size_dirty = true;
            }
        }
        w.placed = true;
        self.event(WindowEvent::LocationChanged, op.window, true);
    }

    fn end_op(&mut self, seat: u32) {
        let Some(op) = self.op.filter(|op| op.seat == seat) else {
            return;
        };
        self.op = None;
        self.manage_queue.push(Request::OpEnd(seat));
        if op.shaped {
            self.manage_queue.push(Request::CursorShape {
                seat,
                shape: CursorShape::Default,
            });
        }
        if matches!(op.kind, OpKind::Resize(_)) {
            self.manage_queue.push(Request::InformResizeEnd(op.window));
        }
        self.event(WindowEvent::MoveSizeEnd, op.window, true);
    }

    /// One of the model's pointer bindings was pressed: Super+drag over a
    /// window starts the same interactive move (or resize) that a client
    /// asks for when its title bar (or edge) is dragged.
    fn button_pressed(&mut self, id: BindingId) {
        let Some(&action) = self.pointer_actions.get(&id) else {
            return;
        };
        let Some(seat) = self.bindings.get(&id).and_then(|b| b.created) else {
            return;
        };
        let Some(s) = self.seats.get(&seat) else {
            return;
        };
        // river sends no `window_interaction` for a binding: the window is
        // the one the pointer entered last. Over the desktop: nothing.
        let Some(window) = s.hovered.filter(|w| self.windows.contains_key(w)) else {
            return;
        };
        let kind = match action {
            PointerAction::Move => OpKind::Move,
            PointerAction::Resize => {
                if !self.is_resizable(window) {
                    return;
                }
                let content = self.windows[&window].content;
                let pointer = s.pointer.unwrap_or(content.center());
                OpKind::Resize(resize_edges(content, pointer))
            }
        };
        self.start_op(window, seat, kind);
    }

    // ----- sequences ------------------------------------------------------

    /// A manage sequence starts: the events river caused become ready for
    /// the daemon, and new windows get the focus (as on Windows).
    pub fn begin_manage(&mut self) {
        self.phase = Phase::Manage;
        if std::mem::take(&mut self.displays_changed) {
            self.ready.push(Event::DisplayChanged);
        }
        if std::mem::take(&mut self.work_area_changed) {
            self.ready.push(Event::WorkAreaChanged);
        }
        let held = std::mem::take(&mut self.held);
        let mut newest = None;
        for event in held {
            if let Event::Window(WindowEvent::Shown, Window(id)) = event {
                let Some(w) = self.windows.get_mut(&id) else {
                    // Opened and closed again before Tessera heard of it.
                    continue;
                };
                w.announced = true;
                newest = Some(id);
            }
            self.ready.push(event);
        }
        if let Some(id) = newest {
            // A new window takes the keyboard, also from the launcher (on
            // Windows it would become the foreground window).
            self.drop_surface_focus();
            self.set_focus(Some(id), false);
            self.raise(id);
        }
    }

    /// Ends a manage sequence: everything river still has to be told.
    pub fn finish_manage(&mut self) -> Vec<Request> {
        let mut out = Vec::new();
        let seat = self.first_seat();

        // Seats: watch Shift, Ctrl and Alt for `drag_modifier_held`, and
        // Super too for eating plain keys only (see `eat_requests`).
        for (&id, s) in &mut self.seats {
            if !s.watching {
                s.watching = true;
                out.push(Request::WatchModifiers {
                    seat: id,
                    modifiers: modifiers::SHIFT | COMMAND_MODIFIERS,
                });
            }
        }

        // Key bindings: create them on the first seat, then switch them on
        // or off.
        if let Some(seat) = seat {
            for (&id, b) in &mut self.bindings {
                if b.created.is_none() {
                    b.created = Some(seat);
                    b.sent_enabled = false;
                    out.push(Request::CreateBinding {
                        binding: id,
                        seat,
                        trigger: b.trigger,
                        modifiers: b.modifiers,
                    });
                }
                if b.enabled != b.sent_enabled {
                    b.sent_enabled = b.enabled;
                    out.push(if b.enabled {
                        Request::EnableBinding(id)
                    } else {
                        Request::DisableBinding(id)
                    });
                }
            }
        }

        self.eat_requests(&mut out);

        // Layer-shell surfaces without an output of their own go to the
        // primary monitor.
        if self.default_layer_output.is_none()
            && let Some(primary) = self.primary_output()
        {
            self.default_layer_output = Some(primary);
            out.push(Request::SetDefaultLayerOutput(primary));
        }

        // One-off requests first: `exit_fullscreen` must come before the
        // size proposal that puts the window back.
        out.append(&mut self.manage_queue);

        // Windows: capabilities and a first size, then the sizes Tessera
        // asked for. A new window is not shown before river got a size
        // proposal for it; zero lets it choose its own size.
        for (&id, w) in &mut self.windows {
            if !w.initialized {
                w.initialized = true;
                out.push(Request::SetCapabilities {
                    window: id,
                    caps: CAPABILITIES,
                });
                if !w.size_dirty && w.fullscreen.is_none() {
                    out.push(Request::ProposeDimensions {
                        window: id,
                        width: 0,
                        height: 0,
                    });
                }
            }
            let server_side = wants_server_side(w);
            if w.server_side != server_side {
                w.server_side = server_side;
                out.push(if server_side {
                    Request::UseSsd(id)
                } else {
                    Request::UseCsd(id)
                });
            }
            if w.size_dirty {
                w.size_dirty = false;
                if w.fullscreen.is_none() {
                    out.push(Request::ProposeDimensions {
                        window: id,
                        width: w.content.width.max(1),
                        height: w.content.height.max(1),
                    });
                }
            }
        }

        if let Some(seat) = seat {
            let target = self.focus_target();
            if self.sent_focus != Some(target) {
                self.sent_focus = Some(target);
                out.push(match target {
                    FocusTarget::Window(window) => Request::FocusWindow { seat, window },
                    FocusTarget::Surface(surface) => Request::FocusSurface { seat, surface },
                    FocusTarget::Nothing => Request::ClearFocus { seat },
                });
            }
        }

        self.render_requests(&mut out);
        self.phase = Phase::Idle;
        // Whatever was queued is on its way.
        self.needs_manage = false;
        out
    }

    /// A render sequence starts: the window sizes are known now.
    pub fn begin_render(&mut self) {
        self.phase = Phase::Render;
    }

    /// Ends a render sequence: the rendering state river still has to be
    /// told (positions, stacking, visibility, borders).
    pub fn finish_render(&mut self) -> Vec<Request> {
        let mut out = Vec::new();
        self.render_requests(&mut out);
        self.phase = Phase::Idle;
        out
    }

    fn render_requests(&mut self, out: &mut Vec<Request>) {
        // Windows Tessera did not place (dialogs, ignored windows) go to the
        // middle of their parent or of the monitor with the pointer, once
        // their size is known.
        let unplaced: Vec<u32> = self
            .windows
            .iter()
            .filter(|(_, w)| !w.placed && w.sized && w.fullscreen.is_none())
            .map(|(&id, _)| id)
            .collect();
        for id in unplaced {
            let area = self.placement_area(id);
            let w = self.windows.get_mut(&id).expect("listed above");
            w.content.x = area.x + (area.width - w.content.width) / 2;
            w.content.y = area.y + (area.height - w.content.height) / 2;
            w.placed = true;
            w.pos_dirty = true;
        }

        for (&id, w) in &mut self.windows {
            if w.pos_dirty && w.placed && w.fullscreen.is_none() {
                out.push(Request::SetPosition {
                    window: id,
                    x: w.content.x,
                    y: w.content.y,
                });
            }
            w.pos_dirty = false;
            if w.minimized != w.sent_hidden {
                w.sent_hidden = w.minimized;
                out.push(if w.minimized {
                    Request::Hide(id)
                } else {
                    Request::Show(id)
                });
            }
            if w.border_dirty {
                w.border_dirty = false;
                out.push(Request::SetBorders {
                    window: id,
                    width: if w.border.is_some() { BORDER } else { 0 },
                    color: w.border,
                });
            }
        }

        // Raised windows, each with its dialogs directly above it.
        let raise = std::mem::take(&mut self.raise_queue);
        for (i, &id) in raise.iter().enumerate() {
            if raise[i + 1..].contains(&id) {
                continue;
            }
            out.push(Request::PlaceTop(id));
            let children: Vec<u32> = self
                .windows
                .iter()
                .filter(|(_, w)| w.parent == Some(id))
                .map(|(&c, _)| c)
                .collect();
            out.extend(children.into_iter().map(Request::PlaceTop));
        }
        out.append(&mut self.render_queue);
        self.surface_requests(!raise.is_empty(), out);
    }

    /// Tessera's surfaces: what changed, and the shell surfaces back on top
    /// when windows were raised above them or one was just shown.
    fn surface_requests(&mut self, windows_raised: bool, out: &mut Vec<Request>) {
        let mut restack = windows_raised;
        for (&id, s) in &mut self.surfaces {
            restack |= std::mem::take(&mut s.raise);
            if !std::mem::take(&mut s.dirty) {
                continue;
            }
            let (x, y) = match s.kind {
                SurfaceKind::Shell { .. } => (s.rect.x, s.rect.y),
                // Relative to the window's content, which river positions.
                SurfaceKind::Decoration { window } => match self.windows.get(&window) {
                    Some(w) => (s.rect.x - w.content.x, s.rect.y - w.content.y),
                    None => continue,
                },
            };
            out.push(Request::CommitSurface {
                surface: id,
                x,
                y,
                visible: s.visible,
            });
        }
        if restack {
            let mut shown: Vec<(u8, u64, u32)> = self
                .surfaces
                .iter()
                .filter_map(|(&id, s)| match s.kind {
                    SurfaceKind::Shell { layer } if s.visible => Some((layer, s.shown_at, id)),
                    _ => None,
                })
                .collect();
            shown.sort_unstable();
            out.extend(
                shown
                    .into_iter()
                    .map(|(_, _, id)| Request::PlaceSurfaceTop(id)),
            );
        }
    }

    /// Who should have the keyboard: the launcher while it wants it and is
    /// shown, else the focused window.
    fn focus_target(&self) -> FocusTarget {
        match self.surface_focus.filter(|s| self.surface_visible(*s)) {
            Some(surface) => FocusTarget::Surface(surface),
            None => self
                .focused
                .map_or(FocusTarget::Nothing, FocusTarget::Window),
        }
    }

    /// Where a window that Tessera did not place goes: centered over its
    /// parent, else on the monitor with the pointer (or the focus).
    fn placement_area(&self, id: u32) -> Rect {
        if let Some(parent) = self.windows[&id]
            .parent
            .and_then(|p| self.windows.get(&p))
            .filter(|p| p.placed)
        {
            return parent.content;
        }
        let pointer = self.first_seat().and_then(|s| self.seats[&s].pointer);
        let output = pointer
            .and_then(|(x, y)| self.output_at(x, y))
            .or_else(|| {
                self.focused
                    .filter(|&f| f != id)
                    .map(|f| self.output_of_window(f))
            })
            .or_else(|| self.primary_output());
        output.map_or(Rect::new(0, 0, 0, 0), |o| self.work_area(o))
    }

    // ----- Tessera's reads ------------------------------------------------

    pub fn exists(&self, window: u32) -> bool {
        self.windows.contains_key(&window)
    }

    /// Windows, most recently focused first, then the rest in the order
    /// they appeared (like Windows' z-order enumeration).
    pub fn windows(&self) -> Vec<u32> {
        let mut out: Vec<u32> = self.focus_history.iter().rev().copied().collect();
        let rest: Vec<u32> = self
            .windows
            .keys()
            .filter(|id| !out.contains(id))
            .copied()
            .collect();
        out.extend(rest);
        out
    }

    pub fn title(&self, window: u32) -> String {
        self.windows
            .get(&window)
            .map(|w| w.title.clone())
            .unwrap_or_default()
    }

    pub fn app_id(&self, window: u32) -> String {
        self.windows
            .get(&window)
            .map(|w| w.app_id.clone())
            .unwrap_or_default()
    }

    pub fn parent(&self, window: u32) -> Option<u32> {
        self.windows.get(&window)?.parent
    }

    pub fn pid(&self, window: u32) -> Option<u32> {
        self.windows.get(&window)?.pid
    }

    pub fn is_minimized(&self, window: u32) -> bool {
        self.windows.get(&window).is_some_and(|w| w.minimized)
    }

    /// Maximized or fullscreen: Tessera leaves both alone.
    pub fn is_maximized(&self, window: u32) -> bool {
        self.windows
            .get(&window)
            .is_some_and(|w| w.maximized || w.fullscreen.is_some())
    }

    /// Fixed size: the window wants the same minimum and maximum size.
    pub fn is_resizable(&self, window: u32) -> bool {
        self.windows
            .get(&window)
            .is_none_or(|w| !(w.min.0 > 0 && w.min == w.max && w.min.1 > 0))
    }

    /// The window's rectangle including the border; for a fullscreen window
    /// its monitor.
    pub fn rect(&self, window: u32) -> Rect {
        let Some(w) = self.windows.get(&window) else {
            return Rect::default();
        };
        match w.fullscreen.and_then(|o| self.outputs.get(&o)) {
            Some(output) => output.rect,
            None => w.frame(),
        }
    }

    /// The rectangle before it was maximized or made fullscreen.
    pub fn normal_rect(&self, window: u32) -> Rect {
        match self.windows.get(&window) {
            Some(w) if w.maximized || w.fullscreen.is_some() => {
                w.normal.unwrap_or_else(|| w.frame())
            }
            _ => self.rect(window),
        }
    }

    /// Smallest frame size the window wants, if it said.
    pub fn min_size(&self, window: u32) -> Option<(i32, i32)> {
        let w = self.windows.get(&window)?;
        (w.min.0 > 0 || w.min.1 > 0).then(|| (w.min.0 + 2 * BORDER, w.min.1 + 2 * BORDER))
    }

    pub fn focused(&self) -> Option<u32> {
        self.focused
    }

    pub fn cursor_pos(&self) -> Option<(i32, i32)> {
        self.seats.get(&self.first_seat()?)?.pointer
    }

    /// Modifier keys held (`modifiers::*`), as far as river reported them.
    pub fn modifiers(&self) -> u32 {
        self.first_seat()
            .and_then(|s| self.seats.get(&s))
            .map_or(0, |s| s.modifiers)
    }

    /// Is a pointer operation (an interactive move or resize) running?
    pub fn pointer_op_active(&self) -> bool {
        self.op.is_some()
    }

    pub fn work_area(&self, output: u32) -> Rect {
        self.outputs.get(&output).map_or(Rect::default(), |o| {
            o.non_exclusive.filter(|a| !a.is_empty()).unwrap_or(o.rect)
        })
    }

    /// The output at the top-left corner of the layout, else the first.
    pub fn primary_output(&self) -> Option<u32> {
        self.outputs
            .iter()
            .find(|(_, o)| o.rect.x == 0 && o.rect.y == 0 && !o.rect.is_empty())
            .or_else(|| self.outputs.iter().next())
            .map(|(&id, _)| id)
    }

    fn output_at(&self, x: i32, y: i32) -> Option<u32> {
        self.outputs
            .iter()
            .find(|(_, o)| o.rect.contains_point(x, y))
            .map(|(&id, _)| id)
    }

    /// The output that contains the middle of the window, else the nearest
    /// one, else the primary.
    pub fn output_of_window(&self, window: u32) -> u32 {
        let (x, y) = self.rect(window).center();
        self.output_at(x, y)
            .or_else(|| {
                self.outputs
                    .iter()
                    .min_by_key(|(_, o)| distance_sq(o.rect, x, y))
                    .map(|(&id, _)| id)
            })
            .unwrap_or(0)
    }

    pub fn outputs(&self) -> Vec<OutputSnapshot> {
        self.outputs
            .iter()
            .map(|(&id, o)| {
                let wl = o.global.and_then(|g| self.wl_outputs.get(&g));
                let connector = wl.and_then(|i| i.name.clone());
                let head = connector.as_ref().and_then(|c| self.heads.get(c));
                let scale = head
                    .and_then(|h| h.scale)
                    .or_else(|| wl.map(|i| f64::from(i.scale.max(1))))
                    .unwrap_or(1.0);
                OutputSnapshot {
                    id,
                    rect: o.rect,
                    work_area: self.work_area(id),
                    description: wl
                        .and_then(|i| i.description.clone())
                        .or_else(|| head.and_then(|h| h.description.clone())),
                    make: head
                        .and_then(|h| h.make.clone())
                        .or_else(|| wl.and_then(|i| i.make.clone())),
                    model: head
                        .and_then(|h| h.model.clone())
                        .or_else(|| wl.and_then(|i| i.model.clone())),
                    serial: head.and_then(|h| h.serial.clone()),
                    connector,
                    scale,
                }
            })
            .collect()
    }

    /// The `wl_output` global of the output whose rectangle is `rect` (else
    /// the one under its middle), for docking a task bar to it.
    pub fn output_global_at(&self, rect: Rect) -> Option<u32> {
        let (x, y) = rect.center();
        self.outputs
            .values()
            .find(|o| o.rect == rect)
            .or_else(|| self.outputs.values().find(|o| o.rect.contains_point(x, y)))
            .and_then(|o| o.global)
    }

    // ----- Tessera's writes -----------------------------------------------

    /// Moves and sizes a window so that its frame (content plus border) is
    /// `frame`. Ends maximize; a fullscreen window keeps it and goes there
    /// once fullscreen ends.
    pub fn set_rect(&mut self, window: u32, frame: Rect) {
        let Some(w) = self.windows.get_mut(&window) else {
            return;
        };
        if w.fullscreen.is_some() {
            w.normal = Some(frame);
            return;
        }
        if w.maximized {
            w.maximized = false;
            w.normal = None;
            self.manage_queue.push(Request::InformUnmaximized(window));
            self.ready
                .push(Event::Window(WindowEvent::LocationChanged, Window(window)));
        }
        let w = self.windows.get_mut(&window).expect("checked above");
        let content = shrink(frame, BORDER);
        w.content = Rect::new(
            content.x,
            content.y,
            content.width.max(1),
            content.height.max(1),
        );
        w.placed = true;
        w.pos_dirty = true;
        w.size_dirty = true;
        self.touch();
    }

    /// Places `window` directly below `above` in the stacking order.
    pub fn place_below(&mut self, window: u32, above: u32) {
        if window != above && self.exists(window) && self.exists(above) {
            self.render_queue
                .push(Request::PlaceBelow { window, above });
            self.touch();
        }
    }

    fn raise(&mut self, window: u32) {
        self.raise_queue.push(window);
        self.touch();
    }

    /// Fills the work area of its monitor; Tessera hears `LocationChanged`.
    pub fn maximize(&mut self, window: u32) {
        self.set_maximized(window, true, false);
    }

    fn set_maximized(&mut self, window: u32, maximized: bool, held: bool) {
        let output = self.output_of_window(window);
        let area = self.work_area(output);
        let Some(w) = self.windows.get_mut(&window) else {
            return;
        };
        if w.maximized == maximized || w.fullscreen.is_some() {
            return;
        }
        w.maximized = maximized;
        let target = if maximized {
            w.normal = Some(w.frame());
            self.manage_queue.push(Request::InformMaximized(window));
            Some(area)
        } else {
            self.manage_queue.push(Request::InformUnmaximized(window));
            w.normal.take()
        };
        if let Some(frame) = target.filter(|r| !r.is_empty()) {
            let w = self.windows.get_mut(&window).expect("checked above");
            w.content = shrink(frame, BORDER);
            w.placed = true;
            w.pos_dirty = true;
            w.size_dirty = true;
        }
        self.event(WindowEvent::LocationChanged, window, held);
        self.touch();
    }

    fn fullscreen(&mut self, window: u32, output: Option<u32>) {
        let output = output
            .filter(|o| self.outputs.contains_key(o))
            .unwrap_or_else(|| self.output_of_window(window));
        if !self.outputs.contains_key(&output) {
            return;
        }
        let Some(w) = self.windows.get_mut(&window) else {
            return;
        };
        if w.fullscreen == Some(output) {
            return;
        }
        if w.fullscreen.is_none() && !w.maximized {
            w.normal = Some(w.frame());
        }
        w.fullscreen = Some(output);
        self.manage_queue
            .push(Request::Fullscreen { window, output });
        self.manage_queue.push(Request::InformFullscreen(window));
        self.raise(window);
        self.event(WindowEvent::LocationChanged, window, true);
    }

    /// Ends fullscreen (`send`: river must be asked, it did not end it by
    /// itself) and puts the window back where it was.
    fn exit_fullscreen(&mut self, window: u32, send: bool) {
        let Some(w) = self.windows.get_mut(&window) else {
            return;
        };
        if w.fullscreen.take().is_none() {
            return;
        }
        if send {
            self.manage_queue.push(Request::ExitFullscreen(window));
        }
        self.manage_queue.push(Request::InformNotFullscreen(window));
        let w = self.windows.get_mut(&window).expect("checked above");
        // river: position and size are undefined until both are set again,
        // in the same manage sequence for a clean frame.
        if let Some(frame) =
            (if w.maximized { None } else { w.normal.take() }).filter(|r| !r.is_empty())
        {
            w.content = shrink(frame, BORDER);
        }
        w.pos_dirty = true;
        w.size_dirty = true;
        self.event(WindowEvent::LocationChanged, window, true);
        self.touch();
    }

    /// Hides a window as minimized. `focus` says what happens if it has
    /// the focus.
    pub fn minimize(&mut self, window: u32, focus: MinimizeFocus, held: bool) {
        let Some(w) = self.windows.get_mut(&window) else {
            return;
        };
        if !w.minimized {
            w.minimized = true;
            self.event(WindowEvent::MinimizeStart, window, held);
        }
        if focus == MinimizeFocus::Next && self.focused == Some(window) {
            let next = self.next_focus(window);
            self.set_focus(next, held);
        }
        self.touch();
    }

    /// Shows a minimized window again without giving it the focus.
    pub fn restore(&mut self, window: u32) {
        let Some(w) = self.windows.get_mut(&window) else {
            return;
        };
        if w.minimized {
            w.minimized = false;
            self.event(WindowEvent::MinimizeEnd, window, false);
            self.touch();
        }
    }

    /// Asks the window to close (it may ask about unsaved changes first).
    pub fn close(&mut self, window: u32) {
        if self.exists(window) {
            self.manage_queue.push(Request::Close(window));
            self.touch();
        }
    }

    /// Gives a window the keyboard focus and raises it; a minimized one is
    /// restored first.
    pub fn focus(&mut self, window: u32) -> bool {
        if !self.exists(window) {
            return false;
        }
        self.restore(window);
        // Like SetForegroundWindow: the launcher loses the keyboard.
        self.drop_surface_focus();
        self.set_focus(Some(window), false);
        self.raise(window);
        true
    }

    /// Takes the keyboard focus away from all windows.
    pub fn clear_focus(&mut self) {
        self.set_focus(None, false);
    }

    fn set_focus(&mut self, window: Option<u32>, held: bool) {
        if self.focused == window {
            return;
        }
        self.focused = window;
        if let Some(id) = window {
            self.focus_history.retain(|&w| w != id);
            self.focus_history.push(id);
            self.event(WindowEvent::Foreground, id, held);
        }
        self.touch();
    }

    /// The window that had the focus before `leaving`, skipping minimized
    /// ones.
    fn next_focus(&self, leaving: u32) -> Option<u32> {
        self.focus_history
            .iter()
            .rev()
            .copied()
            .find(|&w| w != leaving && !self.is_minimized(w))
    }

    /// Colors the window's border; `None` removes it.
    pub fn set_border(&mut self, window: u32, color: Option<Color>) {
        if let Some(w) = self.windows.get_mut(&window)
            && w.border != color
        {
            w.border = color;
            w.border_dirty = true;
            self.touch();
        }
    }

    /// Moves the pointer to the middle of `window` if that is on another
    /// monitor. Not during a drag.
    pub fn move_cursor_to(&mut self, window: u32) -> bool {
        let Some(seat) = self.first_seat() else {
            return false;
        };
        if self.op.is_some() || !self.exists(window) {
            return false;
        }
        let there = self.output_of_window(window);
        let here = self.cursor_pos().and_then(|(x, y)| self.output_at(x, y));
        if here == Some(there) {
            return false;
        }
        let (x, y) = self.rect(window).center();
        self.manage_queue.push(Request::PointerWarp { seat, x, y });
        if let Some(s) = self.seats.get_mut(&seat) {
            s.pointer = Some((x, y));
        }
        self.touch();
        true
    }

    // ----- Tessera's surfaces ---------------------------------------------

    /// Registers a new surface of Tessera (hidden) and returns its number.
    pub fn add_surface(&mut self, kind: SurfaceKind) -> u32 {
        self.next_surface += 1;
        let id = self.next_surface;
        self.surfaces.insert(
            id,
            SurfaceState {
                kind,
                rect: Rect::default(),
                visible: false,
                dirty: false,
                raise: false,
                shown_at: 0,
            },
        );
        id
    }

    /// Forgets a surface (the connection destroys its objects).
    pub fn remove_surface(&mut self, id: u32) {
        if self.surfaces.remove(&id).is_some() && self.surface_focus == Some(id) {
            self.surface_focus = None;
            self.touch();
        }
    }

    /// Shows a surface at `rect` (global logical coordinates) with the
    /// buffer the connection staged for it, in the next frame.
    pub fn present_surface(&mut self, id: u32, rect: Rect) {
        let Some(s) = self.surfaces.get_mut(&id) else {
            return;
        };
        if !s.visible {
            s.visible = true;
            s.raise = true;
            self.shows += 1;
            s.shown_at = self.shows;
        }
        s.rect = rect;
        s.dirty = true;
        self.touch();
    }

    /// Hides a surface with the next frame; it loses the keyboard focus.
    pub fn hide_surface(&mut self, id: u32) {
        let Some(s) = self.surfaces.get_mut(&id) else {
            return;
        };
        if s.visible {
            s.visible = false;
            s.dirty = true;
            self.touch();
        }
        if self.surface_focus == Some(id) {
            self.surface_focus = None;
            self.touch();
        }
    }

    pub fn surface_visible(&self, id: u32) -> bool {
        self.surfaces.get(&id).is_some_and(|s| s.visible)
    }

    /// Gives a shown shell surface the keyboard focus (in the next manage
    /// sequence). The focused window stays [`Model::focused`] and gets the
    /// keyboard back when the surface is hidden.
    pub fn focus_surface(&mut self, id: u32) -> bool {
        let shell = self
            .surfaces
            .get(&id)
            .is_some_and(|s| s.visible && matches!(s.kind, SurfaceKind::Shell { .. }));
        if !shell || self.first_seat().is_none() {
            return false;
        }
        if self.surface_focus != Some(id) {
            self.surface_focus = Some(id);
            self.touch();
        }
        true
    }

    /// Does the surface have (or is it about to get) the keyboard focus?
    pub fn surface_has_focus(&self, id: u32) -> bool {
        self.surface_focus == Some(id) && self.surface_visible(id)
    }

    /// The keyboard goes back to the windows (a click on a window, a new
    /// window).
    fn drop_surface_focus(&mut self) {
        if self.surface_focus.take().is_some() {
            self.touch();
        }
    }

    /// The scale factor of the output under the middle of `rect` (else of
    /// the primary output), for drawing a surface there sharply.
    pub fn scale_at(&self, rect: Rect) -> f64 {
        let (x, y) = rect.center();
        let Some(output) = self.output_at(x, y).or_else(|| self.primary_output()) else {
            return 1.0;
        };
        self.outputs()
            .into_iter()
            .find(|o| o.id == output)
            .map_or(1.0, |o| o.scale)
    }

    // ----- key bindings ---------------------------------------------------

    /// Defines a key binding (enabled). river learns of it in the next
    /// manage sequence, once a seat exists.
    pub fn bind_key(&mut self, keysym: u32, modifiers: u32) -> BindingId {
        self.bind(Trigger::Key(keysym), modifiers)
    }

    fn bind(&mut self, trigger: Trigger, modifiers: u32) -> BindingId {
        self.next_binding += 1;
        let id = BindingId(self.next_binding);
        self.bindings.insert(
            id,
            Binding {
                trigger,
                modifiers,
                enabled: true,
                created: None,
                sent_enabled: false,
            },
        );
        self.touch();
        id
    }

    /// Removes a key binding.
    pub fn unbind_key(&mut self, id: BindingId) {
        if let Some(binding) = self.bindings.remove(&id)
            && binding.created.is_some()
        {
            self.manage_queue.push(Request::DestroyBinding(id));
            self.touch();
        }
    }

    /// Switches a key binding on or off (key modes, capturing).
    pub fn set_binding_enabled(&mut self, id: BindingId, enabled: bool) {
        if let Some(binding) = self.bindings.get_mut(&id)
            && binding.enabled != enabled
        {
            binding.enabled = enabled;
            self.touch();
        }
    }

    /// Which key presses that match no binding river should eat instead of
    /// passing them to the focused window.
    ///
    /// river has no lasting "eat" switch, only the one-off
    /// `ensure_next_key_eaten`: it eats the next non-modifier key press that
    /// matches no binding (and reports `ate_unbound_key`), and a press that
    /// matches a binding ends it too (river `KeyboardGroup.zig`, `processKey`).
    /// Either way river starts a manage sequence and processes no further
    /// input until it is finished, so asking again in that sequence leaves
    /// no gap. For [`EatKeys::Plain`] the request is cancelled while Super,
    /// Ctrl or Alt is held (river reports their changes the same way), so
    /// that shortcuts of the focused window still work, as on Windows.
    pub fn set_eat_keys(&mut self, eat: EatKeys) {
        if self.eat_keys != eat {
            self.eat_keys = eat;
            self.touch();
        }
    }

    /// Asks river to eat the next unbound key, or cancels that, as
    /// [`Model::set_eat_keys`] and the held modifiers want it. Only on the
    /// first seat, which has the key bindings.
    fn eat_requests(&mut self, out: &mut Vec<Request>) {
        let eat = self.eat_keys;
        let Some(seat) = self.first_seat() else {
            return;
        };
        let Some(s) = self.seats.get_mut(&seat) else {
            return;
        };
        let want = match eat {
            EatKeys::Never => false,
            EatKeys::Plain => s.modifiers & COMMAND_MODIFIERS == 0,
            EatKeys::All => true,
        };
        if want != s.eat_armed {
            s.eat_armed = want;
            out.push(if want {
                Request::EnsureNextKeyEaten(seat)
            } else {
                Request::CancelEnsureNextKeyEaten(seat)
            });
        }
    }
}

/// The edges a Super+right-drag resizes: those of the third of the window
/// the pointer is in, horizontally and vertically (a corner in the corners,
/// one edge in the middle of a side). In the middle of the window, the
/// bottom right corner.
fn resize_edges(content: Rect, (x, y): (i32, i32)) -> u32 {
    let third_w = content.width / 3;
    let third_h = content.height / 3;
    let mut result = 0;
    if x < content.x + third_w {
        result |= edges::LEFT;
    } else if x >= content.right() - third_w {
        result |= edges::RIGHT;
    }
    if y < content.y + third_h {
        result |= edges::TOP;
    } else if y >= content.bottom() - third_h {
        result |= edges::BOTTOM;
    }
    if result == 0 {
        edges::BOTTOM | edges::RIGHT
    } else {
        result
    }
}

/// What minimizing does with the focus of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MinimizeFocus {
    /// It goes to the window that had it before.
    Next,
    /// It stays (until the caller moves it).
    Keep,
}

/// Whether a window is to drop its own title bar and frame (see
/// [`WindowState::server_side`]): not a dialog, not one of Tessera's.
fn wants_server_side(w: &WindowState) -> bool {
    w.parent.is_none() && !tessera_core::ipc::app_id::ALL.contains(&w.app_id.as_str())
}

/// The window a request is about, for dropping requests of closed windows.
fn request_window(request: &Request) -> Option<u32> {
    match *request {
        Request::ProposeDimensions { window, .. }
        | Request::SetCapabilities { window, .. }
        | Request::UseSsd(window)
        | Request::UseCsd(window)
        | Request::Close(window)
        | Request::Fullscreen { window, .. }
        | Request::ExitFullscreen(window)
        | Request::InformFullscreen(window)
        | Request::InformNotFullscreen(window)
        | Request::InformMaximized(window)
        | Request::InformUnmaximized(window)
        | Request::InformResizeStart(window)
        | Request::InformResizeEnd(window)
        | Request::FocusWindow { window, .. }
        | Request::SetPosition { window, .. }
        | Request::PlaceTop(window)
        | Request::Show(window)
        | Request::Hide(window)
        | Request::SetBorders { window, .. }
        | Request::PlaceBelow { window, .. } => Some(window),
        _ => None,
    }
}

const fn grow(r: Rect, by: i32) -> Rect {
    Rect::new(r.x - by, r.y - by, r.width + 2 * by, r.height + 2 * by)
}

const fn shrink(r: Rect, by: i32) -> Rect {
    Rect::new(r.x + by, r.y + by, r.width - 2 * by, r.height - 2 * by)
}

fn distance_sq(r: Rect, x: i32, y: i32) -> i64 {
    let dx = i64::from((r.x - x).max(0).max(x - r.right()));
    let dy = i64::from((r.y - y).max(0).max(y - r.bottom()));
    dx * dx + dy * dy
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEAT: u32 = 100;
    const OUT: u32 = 200;

    /// A model with one seat and one 1920×1080 output, after its first
    /// manage sequence.
    fn model() -> Model {
        let mut m = Model::default();
        m.apply(Input::NewSeat(SEAT));
        m.apply(Input::NewOutput(OUT));
        m.apply(Input::OutputDimensions {
            output: OUT,
            width: 1920,
            height: 1080,
        });
        m.apply(Input::OutputPosition {
            output: OUT,
            x: 0,
            y: 0,
        });
        m.apply(Input::ManageStart);
        m.finish_manage();
        m.take_events();
        m
    }

    /// Opens a window and runs its first manage and render sequence (river
    /// replies with `size`).
    fn open(m: &mut Model, id: u32, size: (i32, i32)) {
        m.apply(Input::NewWindow(id));
        m.apply(Input::ManageStart);
        m.finish_manage();
        m.apply(Input::Dimensions {
            window: id,
            width: size.0,
            height: size.1,
        });
        m.apply(Input::RenderStart);
        m.finish_render();
        m.take_events();
    }

    fn window_events(events: &[Event]) -> Vec<(WindowEvent, u32)> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Window(kind, Window(id)) => Some((*kind, *id)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn new_window_is_announced_focused_and_gets_a_first_proposal() {
        let mut m = model();
        m.apply(Input::NewWindow(1));
        m.apply(Input::AppId {
            window: 1,
            app_id: Some("foot".into()),
        });
        m.apply(Input::Title {
            window: 1,
            title: Some("shell".into()),
        });
        // Held back until the manage sequence starts.
        assert!(m.take_events().is_empty());
        m.apply(Input::ManageStart);
        assert_eq!(
            window_events(&m.take_events()),
            [(WindowEvent::Shown, 1), (WindowEvent::Foreground, 1)]
        );
        assert_eq!(m.app_id(1), "foot");
        assert_eq!(m.title(1), "shell");
        assert_eq!(m.focused(), Some(1));
        let requests = m.finish_manage();
        assert!(requests.contains(&Request::ProposeDimensions {
            window: 1,
            width: 0,
            height: 0
        }));
        assert!(requests.contains(&Request::FocusWindow {
            seat: SEAT,
            window: 1
        }));
        assert!(requests.contains(&Request::PlaceTop(1)));
    }

    #[test]
    fn set_rect_in_manage_proposes_there_and_positions_the_content() {
        let mut m = model();
        m.apply(Input::NewWindow(1));
        m.apply(Input::ManageStart);
        m.take_events();
        // The daemon tiles the new window while the sequence runs.
        m.set_rect(1, Rect::new(10, 20, 500, 400));
        assert!(!m.take_needs_manage());
        assert_eq!(m.rect(1), Rect::new(10, 20, 500, 400));
        let requests = m.finish_manage();
        assert!(requests.contains(&Request::ProposeDimensions {
            window: 1,
            width: 500 - 2 * BORDER,
            height: 400 - 2 * BORDER
        }));
        // No zero proposal besides it.
        assert!(!requests.contains(&Request::ProposeDimensions {
            window: 1,
            width: 0,
            height: 0
        }));
        assert!(requests.contains(&Request::SetPosition {
            window: 1,
            x: 10 + BORDER,
            y: 20 + BORDER
        }));
    }

    #[test]
    fn unplaced_window_is_centered_in_render_once_its_size_is_known() {
        let mut m = model();
        m.apply(Input::NewWindow(1));
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        assert!(
            !requests
                .iter()
                .any(|r| matches!(r, Request::SetPosition { .. }))
        );
        m.apply(Input::Dimensions {
            window: 1,
            width: 400,
            height: 300,
        });
        m.apply(Input::RenderStart);
        let requests = m.finish_render();
        assert!(requests.contains(&Request::SetPosition {
            window: 1,
            x: 760,
            y: 390
        }));
        assert!(requests.iter().all(|r| !r.is_manage_state()));
    }

    #[test]
    fn set_rect_outside_a_sequence_asks_for_one() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        assert!(!m.take_needs_manage());
        m.set_rect(1, Rect::new(0, 0, 960, 1080));
        assert!(m.take_needs_manage());
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        assert!(requests.contains(&Request::ProposeDimensions {
            window: 1,
            width: 960 - 2 * BORDER,
            height: 1080 - 2 * BORDER
        }));
    }

    #[test]
    fn size_the_window_did_not_take_is_reported() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        m.set_rect(1, Rect::new(0, 0, 1000, 800));
        m.apply(Input::ManageStart);
        m.finish_manage();
        // A terminal rounds to its cell size.
        m.apply(Input::Dimensions {
            window: 1,
            width: 990,
            height: 790,
        });
        assert_eq!(
            window_events(&m.take_events()),
            [(WindowEvent::LocationChanged, 1)]
        );
        assert_eq!(
            m.rect(1),
            Rect::new(0, 0, 990 + 2 * BORDER, 790 + 2 * BORDER)
        );
    }

    #[test]
    fn windows_drop_their_own_title_bar_but_dialogs_and_tesseras_keep_it() {
        let mut m = model();
        m.apply(Input::NewWindow(1));
        m.apply(Input::NewWindow(2));
        m.apply(Input::Parent {
            window: 2,
            parent: Some(1),
        });
        m.apply(Input::NewWindow(3));
        m.apply(Input::AppId {
            window: 3,
            app_id: Some(tessera_core::ipc::app_id::EDITOR.into()),
        });
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        let decorations = |requests: &[Request]| -> Vec<Request> {
            requests
                .iter()
                .filter(|r| matches!(r, Request::UseSsd(_) | Request::UseCsd(_)))
                .cloned()
                .collect()
        };
        assert_eq!(decorations(&requests), [Request::UseSsd(1)]);
        // Told once; a window that becomes a dialog gets its own back.
        m.apply(Input::Parent {
            window: 1,
            parent: Some(2),
        });
        m.apply(Input::Parent {
            window: 2,
            parent: None,
        });
        m.apply(Input::ManageStart);
        let mut requests = decorations(&m.finish_manage());
        requests.sort_by_key(|r| format!("{r:?}"));
        assert_eq!(requests, [Request::UseCsd(1), Request::UseSsd(2)]);
        m.apply(Input::ManageStart);
        assert_eq!(decorations(&m.finish_manage()), []);
    }

    #[test]
    fn later_minimum_size_is_reported() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        m.take_events();
        let hint = |min_width| Input::DimensionsHint {
            window: 1,
            min_width,
            min_height: 600,
            max_width: 0,
            max_height: 0,
        };
        m.apply(hint(1145));
        m.apply(Input::ManageStart);
        assert_eq!(
            window_events(&m.take_events()),
            [(WindowEvent::LocationChanged, 1)]
        );
        assert_eq!(m.min_size(1), Some((1145 + 2 * BORDER, 600 + 2 * BORDER)));
        m.finish_manage();
        // The same hint again is no news.
        m.apply(hint(1145));
        m.apply(Input::ManageStart);
        assert_eq!(window_events(&m.take_events()), []);
    }

    #[test]
    fn closed_window_is_destroyed_and_the_focus_goes_back() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        open(&mut m, 2, (400, 300));
        assert_eq!(m.focused(), Some(2));
        m.apply(Input::WindowClosed(2));
        assert!(!m.exists(2));
        m.apply(Input::ManageStart);
        assert_eq!(
            window_events(&m.take_events()),
            [(WindowEvent::Destroyed, 2), (WindowEvent::Foreground, 1)]
        );
        let requests = m.finish_manage();
        assert!(requests.contains(&Request::FocusWindow {
            seat: SEAT,
            window: 1
        }));
    }

    #[test]
    fn outputs_added_and_removed_change_the_displays() {
        let mut m = model();
        m.apply(Input::NewOutput(201));
        m.apply(Input::OutputDimensions {
            output: 201,
            width: 2560,
            height: 1440,
        });
        m.apply(Input::OutputPosition {
            output: 201,
            x: 1920,
            y: 0,
        });
        m.apply(Input::ManageStart);
        assert_eq!(m.take_events(), [Event::DisplayChanged]);
        m.finish_manage();
        assert_eq!(m.outputs().len(), 2);
        m.apply(Input::OutputRemoved(201));
        m.apply(Input::ManageStart);
        assert_eq!(m.take_events(), [Event::DisplayChanged]);
        assert_eq!(m.outputs().len(), 1);
    }

    #[test]
    fn layer_shell_area_is_the_work_area() {
        let mut m = model();
        m.apply(Input::NonExclusiveArea {
            output: OUT,
            area: Rect::new(0, 30, 1920, 1050),
        });
        m.apply(Input::ManageStart);
        assert_eq!(m.take_events(), [Event::WorkAreaChanged]);
        assert_eq!(m.outputs()[0].work_area, Rect::new(0, 30, 1920, 1050));
        assert_eq!(m.outputs()[0].rect, Rect::new(0, 0, 1920, 1080));
    }

    #[test]
    fn minimize_hides_and_restore_shows() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        open(&mut m, 2, (400, 300));
        m.minimize(2, MinimizeFocus::Next, false);
        assert!(m.is_minimized(2));
        assert_eq!(m.focused(), Some(1));
        assert_eq!(
            window_events(&m.take_events()),
            [
                (WindowEvent::MinimizeStart, 2),
                (WindowEvent::Foreground, 1)
            ]
        );
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        assert!(requests.contains(&Request::Hide(2)));
        m.restore(2);
        assert_eq!(
            window_events(&m.take_events()),
            [(WindowEvent::MinimizeEnd, 2)]
        );
        // Restoring quietly keeps the focus where it is.
        assert_eq!(m.focused(), Some(1));
        m.apply(Input::ManageStart);
        assert!(m.finish_manage().contains(&Request::Show(2)));
    }

    #[test]
    fn interactive_move_follows_the_deltas_and_ends_with_the_release() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        m.set_rect(1, Rect::new(100, 100, 404, 304));
        m.apply(Input::PointerPosition {
            seat: SEAT,
            x: 150,
            y: 110,
        });
        m.apply(Input::ManageStart);
        m.finish_manage();
        m.take_events();

        m.apply(Input::PointerMoveRequested {
            window: 1,
            seat: SEAT,
        });
        m.apply(Input::ManageStart);
        assert_eq!(
            window_events(&m.take_events()),
            [(WindowEvent::MoveSizeStart, 1)]
        );
        assert!(m.finish_manage().contains(&Request::OpStartPointer(SEAT)));

        m.apply(Input::OpDelta {
            seat: SEAT,
            dx: 50,
            dy: -20,
        });
        m.apply(Input::ManageStart);
        assert_eq!(m.rect(1), Rect::new(150, 80, 404, 304));
        assert_eq!(m.cursor_pos(), Some((200, 90)));
        assert!(m.finish_manage().contains(&Request::SetPosition {
            window: 1,
            x: 150 + BORDER,
            y: 80 + BORDER
        }));
        m.take_events();

        m.apply(Input::OpRelease(SEAT));
        m.apply(Input::ManageStart);
        assert_eq!(
            window_events(&m.take_events()),
            [(WindowEvent::MoveSizeEnd, 1)]
        );
        assert!(m.finish_manage().contains(&Request::OpEnd(SEAT)));
        assert!(!m.pointer_op_active());
    }

    #[test]
    fn maximize_fills_the_work_area_and_set_rect_ends_it() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        m.set_rect(1, Rect::new(100, 100, 404, 304));
        m.apply(Input::MaximizeRequested(1));
        m.apply(Input::ManageStart);
        assert!(m.is_maximized(1));
        assert_eq!(m.rect(1), Rect::new(0, 0, 1920, 1080));
        assert_eq!(m.normal_rect(1), Rect::new(100, 100, 404, 304));
        assert!(m.finish_manage().contains(&Request::InformMaximized(1)));
        m.set_rect(1, Rect::new(0, 0, 960, 1080));
        assert!(!m.is_maximized(1));
        m.apply(Input::ManageStart);
        assert!(m.finish_manage().contains(&Request::InformUnmaximized(1)));
    }

    #[test]
    fn fullscreen_request_is_honored_and_keeps_tessera_out() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        m.set_rect(1, Rect::new(100, 100, 404, 304));
        m.apply(Input::FullscreenRequested {
            window: 1,
            output: None,
        });
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        assert!(requests.contains(&Request::Fullscreen {
            window: 1,
            output: OUT
        }));
        assert!(requests.contains(&Request::InformFullscreen(1)));
        assert_eq!(m.rect(1), Rect::new(0, 0, 1920, 1080));
        // Tessera re-tiles meanwhile: remembered for later, not sent.
        m.set_rect(1, Rect::new(0, 0, 960, 1080));
        m.apply(Input::ExitFullscreenRequested(1));
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        assert!(requests.contains(&Request::ExitFullscreen(1)));
        assert!(requests.contains(&Request::ProposeDimensions {
            window: 1,
            width: 960 - 2 * BORDER,
            height: 1080 - 2 * BORDER
        }));
        assert!(requests.contains(&Request::SetPosition {
            window: 1,
            x: BORDER,
            y: BORDER
        }));
    }

    #[test]
    fn key_bindings_are_created_and_enabled_in_a_manage_sequence() {
        let mut m = model();
        let id = m.bind_key(0x71, modifiers::MOD4);
        assert!(m.take_needs_manage());
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        assert_eq!(
            requests
                .iter()
                .filter(|r| matches!(r, Request::CreateBinding { .. } | Request::EnableBinding(_)))
                .cloned()
                .collect::<Vec<_>>(),
            [
                Request::CreateBinding {
                    binding: id,
                    seat: SEAT,
                    trigger: Trigger::Key(0x71),
                    modifiers: modifiers::MOD4
                },
                Request::EnableBinding(id)
            ]
        );
        m.set_binding_enabled(id, false);
        m.apply(Input::ManageStart);
        assert!(m.finish_manage().contains(&Request::DisableBinding(id)));
        m.apply(Input::KeyPressed(id));
        assert_eq!(m.take_keys(), [KeyEvent::Pressed(id)]);
        m.unbind_key(id);
        m.apply(Input::ManageStart);
        assert!(m.finish_manage().contains(&Request::DestroyBinding(id)));
    }

    /// The id of the model's pointer binding for `button` with `mods`.
    fn pointer_binding(m: &Model, button: u32, mods: u32) -> BindingId {
        *m.bindings
            .iter()
            .find(|(_, b)| b.trigger == Trigger::Button(button) && b.modifiers == mods)
            .expect("pointer binding")
            .0
    }

    #[test]
    fn pointer_bindings_are_made_with_the_first_seat() {
        let mut m = Model::default();
        m.apply(Input::NewSeat(SEAT));
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        let created: Vec<(Trigger, u32)> = requests
            .iter()
            .filter_map(|r| match r {
                Request::CreateBinding {
                    trigger, modifiers, ..
                } => Some((*trigger, *modifiers)),
                _ => None,
            })
            .collect();
        assert_eq!(
            created,
            POINTER_BINDINGS
                .iter()
                .map(|&(button, mods, _)| (Trigger::Button(button), mods))
                .collect::<Vec<_>>()
        );
        let enabled = requests
            .iter()
            .filter(|r| matches!(r, Request::EnableBinding(_)))
            .count();
        assert_eq!(enabled, POINTER_BINDINGS.len());
        // A second seat defines no more.
        m.apply(Input::NewSeat(SEAT + 1));
        m.apply(Input::ManageStart);
        assert!(
            !m.finish_manage()
                .iter()
                .any(|r| matches!(r, Request::CreateBinding { .. }))
        );
    }

    #[test]
    fn super_drag_over_a_window_moves_it_like_a_title_bar_drag() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        open(&mut m, 2, (400, 300));
        m.set_rect(1, Rect::new(100, 100, 404, 304));
        m.apply(Input::ManageStart);
        m.finish_manage();
        m.take_events();
        let drag = pointer_binding(&m, BTN_LEFT, modifiers::MOD4);

        // Over the desktop: nothing.
        m.apply(Input::ButtonPressed(drag));
        m.apply(Input::ManageStart);
        assert!(window_events(&m.take_events()).is_empty());
        assert!(!m.finish_manage().contains(&Request::OpStartPointer(SEAT)));

        m.apply(Input::PointerEnter {
            seat: SEAT,
            window: 1,
        });
        m.apply(Input::PointerPosition {
            seat: SEAT,
            x: 200,
            y: 200,
        });
        m.apply(Input::ButtonPressed(drag));
        m.apply(Input::ManageStart);
        // Like a click, it focuses the window (2 had the focus).
        assert_eq!(
            window_events(&m.take_events()),
            [
                (WindowEvent::Foreground, 1),
                (WindowEvent::MoveSizeStart, 1)
            ]
        );
        assert_eq!(m.focused(), Some(1));
        let requests = m.finish_manage();
        assert!(requests.contains(&Request::OpStartPointer(SEAT)));
        assert!(requests.contains(&Request::FocusWindow {
            seat: SEAT,
            window: 1
        }));
        // A move keeps the arrow.
        assert!(
            !requests
                .iter()
                .any(|r| matches!(r, Request::CursorShape { .. }))
        );

        m.apply(Input::OpDelta {
            seat: SEAT,
            dx: 30,
            dy: 40,
        });
        m.apply(Input::ManageStart);
        assert_eq!(m.rect(1), Rect::new(130, 140, 404, 304));
        m.finish_manage();
        m.take_events();
        m.apply(Input::OpRelease(SEAT));
        m.apply(Input::ManageStart);
        assert_eq!(
            window_events(&m.take_events()),
            [(WindowEvent::MoveSizeEnd, 1)]
        );
        assert!(m.finish_manage().contains(&Request::OpEnd(SEAT)));

        // With the zone key held from the start: the same.
        let with_shift = pointer_binding(&m, BTN_LEFT, modifiers::MOD4 | modifiers::SHIFT);
        m.apply(Input::ButtonPressed(with_shift));
        m.apply(Input::ManageStart);
        assert!(m.pointer_op_active());
        m.finish_manage();

        // The window under the pointer closes: no window any more.
        m.apply(Input::OpRelease(SEAT));
        m.apply(Input::ManageStart);
        m.finish_manage();
        m.apply(Input::WindowClosed(1));
        m.apply(Input::ButtonPressed(drag));
        m.apply(Input::ManageStart);
        assert!(!m.pointer_op_active());
    }

    #[test]
    fn super_right_drag_resizes_from_the_nearest_edges_with_their_arrow() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        m.set_rect(1, Rect::new(100, 100, 404, 304));
        m.apply(Input::ManageStart);
        m.finish_manage();
        m.take_events();
        let resize = pointer_binding(&m, BTN_RIGHT, modifiers::MOD4);
        m.apply(Input::PointerEnter {
            seat: SEAT,
            window: 1,
        });
        // Top left corner of the content (102, 102, 400, 300).
        m.apply(Input::PointerPosition {
            seat: SEAT,
            x: 110,
            y: 110,
        });
        m.apply(Input::ButtonPressed(resize));
        m.apply(Input::ManageStart);
        assert_eq!(
            window_events(&m.take_events()),
            [(WindowEvent::MoveSizeStart, 1)]
        );
        let requests = m.finish_manage();
        let shape = requests
            .iter()
            .position(|r| {
                *r == Request::CursorShape {
                    seat: SEAT,
                    shape: CursorShape::Resize(edges::TOP | edges::LEFT),
                }
            })
            .expect("resize arrow");
        let start = requests
            .iter()
            .position(|r| *r == Request::OpStartPointer(SEAT))
            .expect("op start");
        assert!(shape < start, "the shape is set before the operation");
        assert!(requests.contains(&Request::InformResizeStart(1)));

        m.apply(Input::OpDelta {
            seat: SEAT,
            dx: -20,
            dy: -10,
        });
        m.apply(Input::ManageStart);
        // The bottom right corner stays.
        assert_eq!(m.rect(1), Rect::new(80, 90, 424, 314));
        m.finish_manage();
        m.apply(Input::OpRelease(SEAT));
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        assert!(requests.contains(&Request::OpEnd(SEAT)));
        assert!(requests.contains(&Request::InformResizeEnd(1)));
        assert!(requests.contains(&Request::CursorShape {
            seat: SEAT,
            shape: CursorShape::Default
        }));
    }

    #[test]
    fn super_right_drag_leaves_fixed_size_windows_alone() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        m.apply(Input::DimensionsHint {
            window: 1,
            min_width: 400,
            min_height: 300,
            max_width: 400,
            max_height: 300,
        });
        m.apply(Input::PointerEnter {
            seat: SEAT,
            window: 1,
        });
        let resize = pointer_binding(&m, BTN_RIGHT, modifiers::MOD4);
        m.apply(Input::ButtonPressed(resize));
        assert!(!m.pointer_op_active());
    }

    #[test]
    fn resize_edges_follow_the_third_the_pointer_is_in() {
        let r = Rect::new(0, 0, 300, 300);
        assert_eq!(resize_edges(r, (10, 10)), edges::TOP | edges::LEFT);
        assert_eq!(resize_edges(r, (150, 10)), edges::TOP);
        assert_eq!(resize_edges(r, (290, 150)), edges::RIGHT);
        assert_eq!(resize_edges(r, (290, 290)), edges::BOTTOM | edges::RIGHT);
        assert_eq!(resize_edges(r, (10, 290)), edges::BOTTOM | edges::LEFT);
        assert_eq!(resize_edges(r, (150, 150)), edges::BOTTOM | edges::RIGHT);
    }

    fn eat_requests(requests: &[Request]) -> Vec<Request> {
        requests
            .iter()
            .filter(|r| {
                matches!(
                    r,
                    Request::EnsureNextKeyEaten(_) | Request::CancelEnsureNextKeyEaten(_)
                )
            })
            .cloned()
            .collect()
    }

    #[test]
    fn key_mode_keeps_river_eating_plain_keys_until_it_ends() {
        let mut m = model();
        let bound = m.bind_key(0x68, 0);
        m.apply(Input::ManageStart);
        m.finish_manage();

        m.set_eat_keys(EatKeys::Plain);
        assert!(m.take_needs_manage());
        m.apply(Input::ManageStart);
        assert_eq!(
            eat_requests(&m.finish_manage()),
            [Request::EnsureNextKeyEaten(SEAT)]
        );
        // Nothing new while river still waits for a key.
        m.apply(Input::ManageStart);
        assert!(eat_requests(&m.finish_manage()).is_empty());

        // river ate one: ask again, in the sequence that follows.
        m.apply(Input::AteUnboundKey(SEAT));
        assert_eq!(m.take_keys(), [KeyEvent::Eaten]);
        m.apply(Input::ManageStart);
        assert_eq!(
            eat_requests(&m.finish_manage()),
            [Request::EnsureNextKeyEaten(SEAT)]
        );

        // A binding matched: river forgot the request as well.
        m.apply(Input::KeyPressed(bound));
        m.apply(Input::ManageStart);
        assert_eq!(
            eat_requests(&m.finish_manage()),
            [Request::EnsureNextKeyEaten(SEAT)]
        );

        // Ctrl held: shortcuts of the window go through. Shift does not
        // count.
        m.apply(Input::ModifiersChanged {
            seat: SEAT,
            modifiers: modifiers::CTRL | modifiers::SHIFT,
        });
        m.apply(Input::ManageStart);
        assert_eq!(
            eat_requests(&m.finish_manage()),
            [Request::CancelEnsureNextKeyEaten(SEAT)]
        );
        m.apply(Input::ModifiersChanged {
            seat: SEAT,
            modifiers: modifiers::SHIFT,
        });
        m.apply(Input::ManageStart);
        assert_eq!(
            eat_requests(&m.finish_manage()),
            [Request::EnsureNextKeyEaten(SEAT)]
        );

        // The mode ends.
        m.set_eat_keys(EatKeys::Never);
        m.apply(Input::ManageStart);
        assert_eq!(
            eat_requests(&m.finish_manage()),
            [Request::CancelEnsureNextKeyEaten(SEAT)]
        );
        m.apply(Input::AteUnboundKey(SEAT));
        m.apply(Input::ManageStart);
        assert!(eat_requests(&m.finish_manage()).is_empty());
    }

    /// The hotkeys hear when modifiers go down or up (letting go of Alt
    /// ends Alt+Tab), in order with the binding presses.
    #[test]
    fn modifier_changes_reach_the_hotkeys() {
        let mut m = model();
        let tab = m.bind_key(0xff09, modifiers::MOD1);
        m.apply(Input::ModifiersChanged {
            seat: SEAT,
            modifiers: modifiers::MOD1,
        });
        m.apply(Input::KeyPressed(tab));
        m.apply(Input::ModifiersChanged {
            seat: SEAT,
            modifiers: 0,
        });
        assert_eq!(
            m.take_keys(),
            [
                KeyEvent::Modifiers(modifiers::MOD1),
                KeyEvent::Pressed(tab),
                KeyEvent::Modifiers(0),
            ]
        );
        assert_eq!(m.modifiers(), 0);
    }

    #[test]
    fn capture_eats_keys_even_with_super() {
        let mut m = model();
        m.apply(Input::ModifiersChanged {
            seat: SEAT,
            modifiers: modifiers::MOD4,
        });
        m.set_eat_keys(EatKeys::Plain);
        m.apply(Input::ManageStart);
        assert!(eat_requests(&m.finish_manage()).is_empty());
        m.set_eat_keys(EatKeys::All);
        m.apply(Input::ManageStart);
        assert_eq!(
            eat_requests(&m.finish_manage()),
            [Request::EnsureNextKeyEaten(SEAT)]
        );
    }

    #[test]
    fn super_is_watched_along_with_the_zone_keys() {
        let mut m = Model::default();
        m.apply(Input::NewSeat(SEAT));
        m.apply(Input::ManageStart);
        assert!(m.finish_manage().contains(&Request::WatchModifiers {
            seat: SEAT,
            modifiers: modifiers::SHIFT | modifiers::CTRL | modifiers::MOD1 | modifiers::MOD4
        }));
    }

    #[test]
    fn click_focuses_and_raises() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        open(&mut m, 2, (400, 300));
        m.apply(Input::WindowInteraction {
            seat: SEAT,
            window: 1,
        });
        m.apply(Input::ManageStart);
        assert_eq!(
            window_events(&m.take_events()),
            [(WindowEvent::Foreground, 1)]
        );
        let requests = m.finish_manage();
        assert!(requests.contains(&Request::FocusWindow {
            seat: SEAT,
            window: 1
        }));
        assert!(requests.contains(&Request::PlaceTop(1)));
    }

    #[test]
    fn dialogs_are_raised_with_their_parent_and_centered_over_it() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        m.set_rect(1, Rect::new(100, 100, 804, 604));
        m.apply(Input::NewWindow(2));
        m.apply(Input::Parent {
            window: 2,
            parent: Some(1),
        });
        m.apply(Input::ManageStart);
        m.finish_manage();
        assert_eq!(m.parent(2), Some(1));
        m.apply(Input::Dimensions {
            window: 2,
            width: 200,
            height: 100,
        });
        m.apply(Input::RenderStart);
        let requests = m.finish_render();
        assert!(requests.contains(&Request::SetPosition {
            window: 2,
            x: 102 + (800 - 200) / 2,
            y: 102 + (600 - 100) / 2
        }));
        m.focus(1);
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        let top: Vec<_> = requests
            .iter()
            .filter(|r| matches!(r, Request::PlaceTop(_)))
            .collect();
        assert_eq!(top, [&Request::PlaceTop(1), &Request::PlaceTop(2)]);
    }

    #[test]
    fn requests_of_closed_windows_are_dropped() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        m.close(1);
        m.apply(Input::WindowClosed(1));
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        assert!(!requests.contains(&Request::Close(1)));
    }

    #[test]
    fn border_color_becomes_borders_in_render_state() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        let red = Color::rgb(255, 0, 0);
        m.set_border(1, Some(red));
        assert!(m.take_needs_manage());
        m.apply(Input::ManageStart);
        assert!(m.finish_manage().contains(&Request::SetBorders {
            window: 1,
            width: BORDER,
            color: Some(red)
        }));
    }

    #[test]
    fn output_identity_comes_from_wl_output_and_the_head() {
        let mut m = model();
        m.apply(Input::OutputGlobal {
            output: OUT,
            global: 7,
        });
        m.apply(Input::OutputInfo {
            global: 7,
            info: WlOutputInfo {
                name: Some("DP-1".into()),
                description: Some("Dell U2720Q".into()),
                make: Some("Dell".into()),
                model: Some("U2720Q".into()),
                scale: 2,
            },
        });
        m.apply(Input::HeadInfo(HeadInfo {
            name: "DP-1".into(),
            serial: Some("ABC123".into()),
            scale: Some(1.5),
            ..HeadInfo::default()
        }));
        let out = &m.outputs()[0];
        assert_eq!(out.connector.as_deref(), Some("DP-1"));
        assert_eq!(out.serial.as_deref(), Some("ABC123"));
        assert_eq!(out.make.as_deref(), Some("Dell"));
        assert!((out.scale - 1.5).abs() < f64::EPSILON);
    }

    fn surface_requests(requests: &[Request]) -> Vec<Request> {
        requests
            .iter()
            .filter(|r| {
                matches!(
                    r,
                    Request::CommitSurface { .. }
                        | Request::PlaceSurfaceTop(_)
                        | Request::FocusSurface { .. }
                )
            })
            .cloned()
            .collect()
    }

    #[test]
    fn surface_shown_outside_a_sequence_is_committed_and_raised_in_the_next() {
        let mut m = model();
        let s = m.add_surface(SurfaceKind::Shell { layer: 0 });
        assert!(!m.take_needs_manage());
        m.present_surface(s, Rect::new(10, 20, 300, 200));
        assert!(m.take_needs_manage());
        assert!(m.surface_visible(s));
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        assert_eq!(
            surface_requests(&requests),
            vec![
                Request::CommitSurface {
                    surface: s,
                    x: 10,
                    y: 20,
                    visible: true
                },
                Request::PlaceSurfaceTop(s),
            ]
        );
        // Nothing changed: nothing to send.
        m.apply(Input::RenderStart);
        assert!(surface_requests(&m.finish_render()).is_empty());
        // A move is committed without raising it again.
        m.present_surface(s, Rect::new(15, 20, 300, 200));
        m.apply(Input::RenderStart);
        assert_eq!(
            surface_requests(&m.finish_render()),
            vec![Request::CommitSurface {
                surface: s,
                x: 15,
                y: 20,
                visible: true
            }]
        );
        m.hide_surface(s);
        m.apply(Input::ManageStart);
        assert_eq!(
            surface_requests(&m.finish_manage()),
            vec![Request::CommitSurface {
                surface: s,
                x: 15,
                y: 20,
                visible: false
            }]
        );
    }

    #[test]
    fn surfaces_stay_above_raised_windows_in_layer_order() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        let launcher = m.add_surface(SurfaceKind::Shell { layer: 2 });
        let overlay = m.add_surface(SurfaceKind::Shell { layer: 0 });
        let hidden = m.add_surface(SurfaceKind::Shell { layer: 1 });
        m.present_surface(launcher, Rect::new(0, 0, 10, 10));
        m.present_surface(overlay, Rect::new(0, 0, 10, 10));
        m.apply(Input::ManageStart);
        m.finish_manage();
        m.focus(1);
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        let raise = requests
            .iter()
            .position(|r| *r == Request::PlaceTop(1))
            .unwrap();
        let tops: Vec<&Request> = requests[raise..]
            .iter()
            .filter(|r| matches!(r, Request::PlaceSurfaceTop(_)))
            .collect();
        assert_eq!(
            tops,
            [
                &Request::PlaceSurfaceTop(overlay),
                &Request::PlaceSurfaceTop(launcher)
            ]
        );
        assert!(!requests.contains(&Request::PlaceSurfaceTop(hidden)));
    }

    #[test]
    fn launcher_takes_the_keyboard_and_gives_it_back_when_hidden() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        let s = m.add_surface(SurfaceKind::Shell { layer: 2 });
        // Not shown yet: no focus.
        assert!(!m.focus_surface(s));
        m.present_surface(s, Rect::new(0, 0, 10, 10));
        assert!(m.focus_surface(s));
        assert!(m.surface_has_focus(s));
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        assert!(requests.contains(&Request::FocusSurface {
            seat: SEAT,
            surface: s
        }));
        // The window keeps the focus as far as Tessera is concerned.
        assert_eq!(m.focused(), Some(1));
        m.hide_surface(s);
        assert!(!m.surface_has_focus(s));
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        assert!(requests.contains(&Request::FocusWindow {
            seat: SEAT,
            window: 1
        }));
    }

    #[test]
    fn click_on_a_window_takes_the_keyboard_from_the_launcher() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        open(&mut m, 2, (400, 300));
        let s = m.add_surface(SurfaceKind::Shell { layer: 2 });
        m.present_surface(s, Rect::new(0, 0, 10, 10));
        m.focus_surface(s);
        m.apply(Input::ManageStart);
        m.finish_manage();
        m.apply(Input::WindowInteraction {
            seat: SEAT,
            window: 1,
        });
        assert!(!m.surface_has_focus(s));
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        assert!(requests.contains(&Request::FocusWindow {
            seat: SEAT,
            window: 1
        }));
        // Still shown: the launcher hears that it lost the keyboard.
        assert!(m.surface_visible(s));
    }

    #[test]
    fn decoration_is_placed_relative_to_the_window_content() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        m.set_rect(1, Rect::new(100, 130, 404, 304));
        let d = m.add_surface(SurfaceKind::Decoration { window: 1 });
        // The bar sits 30 px above the frame.
        m.present_surface(d, Rect::new(100, 100, 404, 26));
        m.apply(Input::ManageStart);
        let requests = surface_requests(&m.finish_manage());
        assert_eq!(
            requests,
            vec![Request::CommitSurface {
                surface: d,
                x: -BORDER,
                y: -30 - BORDER,
                visible: true
            }]
        );
        // Decorations are not raised: they belong to their window.
        assert!(
            !requests
                .iter()
                .any(|r| matches!(r, Request::PlaceSurfaceTop(_)))
        );
    }

    #[test]
    fn removed_surface_sends_nothing_and_drops_its_focus() {
        let mut m = model();
        open(&mut m, 1, (400, 300));
        let s = m.add_surface(SurfaceKind::Shell { layer: 2 });
        m.present_surface(s, Rect::new(0, 0, 10, 10));
        m.focus_surface(s);
        m.remove_surface(s);
        m.apply(Input::ManageStart);
        let requests = m.finish_manage();
        assert!(surface_requests(&requests).is_empty());
    }

    #[test]
    fn scale_comes_from_the_output_under_the_rectangle() {
        let mut m = model();
        m.apply(Input::OutputGlobal {
            output: OUT,
            global: 7,
        });
        m.apply(Input::OutputInfo {
            global: 7,
            info: WlOutputInfo {
                scale: 2,
                ..WlOutputInfo::default()
            },
        });
        assert!((m.scale_at(Rect::new(10, 10, 100, 100)) - 2.0).abs() < f64::EPSILON);
        // Off every output: the primary's.
        assert!((m.scale_at(Rect::new(5000, 10, 100, 100)) - 2.0).abs() < f64::EPSILON);
    }
}
