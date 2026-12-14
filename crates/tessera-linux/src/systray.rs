//! The system tray of Tessera's task bar on Linux: a host of
//! StatusNotifierItems, the D-Bus tray icons of Linux desktops (KDE's
//! protocol, spoken by Qt, Electron, libappindicator, `ksni` and so
//! Tessera's own tray icon). On Windows the notification area of the
//! Windows task bar shows the tray icons; under river nothing does unless
//! a bar hosts them, which used to take waybar.
//!
//! # Watcher and host
//!
//! Items find hosts through the `org.kde.StatusNotifierWatcher` on the
//! session bus: they register with it, hosts read its list and follow its
//! signals. While Tessera's bar is shown, the tray thread takes that name
//! if it is free and serves the watcher itself ([`watcher`]); if another
//! program has it (waybar started first), Tessera registers as a host
//! (`org.kde.StatusNotifierHost-<pid>`) with that watcher and follows it.
//! Either way the bar shows all items; when a foreign watcher leaves,
//! Tessera takes over (the items register anew by themselves, as the spec
//! asks of them). The name is given back when the last bar goes
//! ([`stop`]); the bus releases it anyway when Tessera ends.
//!
//! # Threads
//!
//! All D-Bus traffic of the tray except opening a menu runs on its own
//! threads, so a hanging app never stops the window manager: `tray` reads
//! the items' properties (`GetAll`, again on their `New*` signals) and
//! makes the calls of clicks; `tray-bus` only hands the bus's signals to
//! it; the watcher's methods run on zbus's executor and post new items to
//! `tray` as well. The result, the list of items ([`TrayItem`]), is shared
//! with the main thread, which `tray` wakes after every change
//! (`msgloop::interrupt`); the task bar compares [`revision`]s and draws
//! anew (see `taskbar::tray`).
//!
//! Opening a menu is the exception: the main thread fetches it itself
//! ([`menu`]: `AboutToShow` and `GetLayout`, each with a short timeout)
//! because it shows it right away and blocks in the menu anyway, like
//! Windows' `TrackPopupMenu`. That cannot deadlock with Tessera's own tray
//! icon: `ksni` answers on a thread of its own and never waits for the main
//! thread (a chosen entry is posted to the daemon).

mod dbusmenu;
mod item;
mod watcher;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, MessageIterator};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::message::Type as MessageType;
use zbus::{MatchRule, Message};

pub(crate) use dbusmenu::Menu;
pub(crate) use item::{Props, TrayItem};
use watcher::{Registry, Watcher, split_service};

const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const WATCHER_INTERFACE: &str = "org.kde.StatusNotifierWatcher";
const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";
const DBUS_NAME: &str = "org.freedesktop.DBus";

/// No call of the tray waits longer for an app: the main thread waits for
/// the menus, and a hanging item must not keep the others from updating.
const CALL_TIMEOUT: Duration = Duration::from_secs(1);

/// After failing to register with a foreign watcher (it may have taken the
/// name before serving its object), try again this much later.
const RETRY: Duration = Duration::from_millis(500);

/// A click on a tray icon, passed on to its item. Coordinates are where on
/// the screen it happened, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Click {
    /// The left button: `Activate`, the item's main action.
    Activate,
    /// The middle button: `SecondaryActivate`.
    SecondaryActivate,
    /// The right button on an item without a dbusmenu: `ContextMenu`,
    /// which shows the app's own menu.
    ContextMenu,
    /// The wheel: `Scroll` by `delta` (120 per notch, positive away from
    /// the user, as KDE sends it).
    Scroll { delta: i32 },
}

/// What the tray thread gets to do.
pub(crate) enum HostMsg {
    /// A signal from the bus (`tray-bus`).
    Signal(Message),
    /// An item registered with Tessera's watcher.
    Registered {
        bus: String,
        path: String,
    },
    /// A click to pass on to the item `key`.
    Click {
        key: String,
        click: Click,
        x: i32,
        y: i32,
    },
    /// The entry `id` of the menu of item `key` was chosen.
    MenuChosen {
        key: String,
        id: i32,
    },
    /// The bus connection broke.
    Disconnected,
    Stop,
}

/// A menu the tray thread wants shown: the item `key` has no `Activate`
/// (an item that is only a menu without saying so), so its left click
/// opens the menu after all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MenuRequest {
    pub(crate) key: String,
    pub(crate) x: i32,
    pub(crate) y: i32,
}

/// What the main thread and the tray thread share.
#[derive(Default)]
struct Shared {
    /// Counts the starts and stops: a tray thread whose epoch is over
    /// changes nothing any more.
    epoch: u64,
    running: bool,
    /// Counts up with every change of `items`.
    revision: u64,
    /// In the order they registered.
    items: Vec<Arc<TrayItem>>,
    menu_requests: Vec<MenuRequest>,
    /// The tray thread's connection and channel, once connected.
    host: Option<(Connection, Sender<HostMsg>)>,
}

fn lock() -> MutexGuard<'static, Shared> {
    static SHARED: Mutex<Shared> = Mutex::new(Shared {
        epoch: 0,
        running: false,
        revision: 0,
        items: Vec::new(),
        menu_requests: Vec::new(),
        host: None,
    });
    SHARED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Numbers the states of items, for the icon caches of the bars.
static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

/// Starts hosting tray icons (see the module documentation), unless it
/// runs already. Never fails: without a session bus the bar has no tray
/// (logged).
pub(crate) fn start() {
    let epoch = {
        let mut shared = lock();
        if shared.running {
            return;
        }
        shared.running = true;
        shared.epoch += 1;
        shared.epoch
    };
    let spawned = std::thread::Builder::new()
        .name("tray".into())
        .spawn(move || run(epoch));
    if let Err(e) = spawned {
        tracing::warn!("No tray in the task bar: {e}");
        lock().running = false;
    }
}

/// Stops hosting: the items disappear from the bar and the watcher name is
/// given back.
pub(crate) fn stop() {
    let host = {
        let mut shared = lock();
        if !shared.running {
            return;
        }
        shared.running = false;
        shared.epoch += 1;
        shared.items.clear();
        shared.menu_requests.clear();
        shared.revision += 1;
        shared.host.take()
    };
    if let Some((_, tx)) = host {
        let _ = tx.send(HostMsg::Stop);
    }
}

/// Changes with every change of the items.
pub(crate) fn revision() -> u64 {
    lock().revision
}

/// The items and the [`revision`] they belong to.
pub(crate) fn snapshot() -> (u64, Vec<Arc<TrayItem>>) {
    let shared = lock();
    (shared.revision, shared.items.clone())
}

/// Whether menus wait to be shown ([`take_menu_requests`]).
pub(crate) fn has_menu_requests() -> bool {
    !lock().menu_requests.is_empty()
}

pub(crate) fn take_menu_requests() -> Vec<MenuRequest> {
    std::mem::take(&mut lock().menu_requests)
}

fn send(msg: HostMsg) {
    if let Some((_, tx)) = &lock().host {
        let _ = tx.send(msg);
    }
}

/// Passes a click on to `item` (on the tray thread).
pub(crate) fn click(item: &TrayItem, click: Click, x: i32, y: i32) {
    tracing::debug!(key = item.key, ?click, x, y, "Tray icon clicked");
    send(HostMsg::Click {
        key: item.key.clone(),
        click,
        x,
        y,
    });
}

/// Tells `item` that the entry `id` of its menu was chosen.
pub(crate) fn menu_chosen(item: &TrayItem, id: i32) {
    tracing::debug!(key = item.key, id, "Tray menu entry chosen");
    send(HostMsg::MenuChosen {
        key: item.key.clone(),
        id,
    });
}

/// The menu of `item`, fetched now (blocking, see the module
/// documentation); `None` if it has none or it cannot be read.
pub(crate) fn menu(item: &TrayItem) -> Option<Menu> {
    let path = item.props.menu.as_deref()?;
    let conn = lock().host.as_ref()?.0.clone();
    dbusmenu::fetch(&conn, &item.bus, path)
        .inspect_err(|e| tracing::warn!(key = item.key, "Tray menu not read: {e}"))
        .ok()
}

/// The tray thread: connects, subscribes, takes the watcher name or
/// registers as a host, then handles what comes until it is stopped.
fn run(epoch: u64) {
    let conn = match zbus::blocking::connection::Builder::session()
        .and_then(|b| b.method_timeout(CALL_TIMEOUT).build())
    {
        Ok(conn) => conn,
        Err(e) => {
            tracing::warn!("No tray in the task bar, no session bus: {e}");
            let mut shared = lock();
            if shared.epoch == epoch {
                shared.running = false;
            }
            return;
        }
    };
    let (tx, rx) = mpsc::channel();
    {
        let mut shared = lock();
        if shared.epoch != epoch {
            let _ = conn.close();
            return;
        }
        shared.host = Some((conn.clone(), tx.clone()));
    }
    // Before subscribing: signals that arrive before the iterator exists
    // would be lost.
    let messages = MessageIterator::from(&conn);
    let mut host = Host {
        conn,
        epoch,
        tx,
        watcher: None,
        host_name: None,
        items: Vec::new(),
        retry: None,
    };
    if let Err(e) = host.subscribe() {
        tracing::warn!("Tray: signals not subscribed, icons will not update: {e}");
    }
    host.spawn_reader(messages);
    host.claim();
    host.serve(&rx);
    host.shutdown();
}

struct Host {
    conn: Connection,
    epoch: u64,
    tx: Sender<HostMsg>,
    /// The registry while Tessera serves the watcher.
    watcher: Option<Arc<Mutex<Registry>>>,
    /// The name Tessera registered as a host with a foreign watcher.
    host_name: Option<String>,
    items: Vec<Arc<TrayItem>>,
    /// When to try [`Host::claim`] again.
    retry: Option<Instant>,
}

impl Host {
    /// Asks the bus for the signals of all items, of the watcher and of
    /// names coming and going.
    fn subscribe(&self) -> zbus::Result<()> {
        let dbus = zbus::blocking::fdo::DBusProxy::new(&self.conn)?;
        let signals = || MatchRule::builder().msg_type(MessageType::Signal);
        let rules = [
            signals().interface(ITEM_INTERFACE)?.build(),
            signals().interface(WATCHER_INTERFACE)?.build(),
            signals()
                .sender(DBUS_NAME)?
                .interface(DBUS_NAME)?
                .member("NameOwnerChanged")?
                .build(),
        ];
        for rule in rules {
            dbus.add_match_rule(rule)?;
        }
        Ok(())
    }

    /// Hands every signal to the tray thread, on a thread of its own: the
    /// tray thread waits for its channel only, which the watcher and the
    /// main thread post to as well.
    fn spawn_reader(&self, messages: MessageIterator) {
        let tx = self.tx.clone();
        let conn = self.conn.clone();
        let spawned = std::thread::Builder::new()
            .name("tray-bus".into())
            .spawn(move || {
                for message in messages {
                    let forwarded = match message {
                        Ok(m) if m.message_type() == MessageType::Signal => {
                            tx.send(HostMsg::Signal(m)).is_ok()
                        }
                        Ok(_) => true,
                        Err(e) => {
                            tracing::trace!("Tray: bad message: {e}");
                            !conn.is_closed()
                        }
                    };
                    if !forwarded {
                        break;
                    }
                }
                let _ = tx.send(HostMsg::Disconnected);
            });
        if let Err(e) = spawned {
            tracing::warn!("Tray: signals not read, icons will not update: {e}");
        }
    }

    /// Handles what comes until stopped.
    fn serve(&mut self, rx: &Receiver<HostMsg>) {
        loop {
            let msg = match self.retry {
                Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(msg) => msg,
                    Err(RecvTimeoutError::Timeout) => {
                        self.retry = None;
                        if self.watcher.is_none() {
                            self.claim();
                        }
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                },
                None => match rx.recv() {
                    Ok(msg) => msg,
                    Err(_) => return,
                },
            };
            match msg {
                HostMsg::Signal(message) => self.on_signal(&message),
                HostMsg::Registered { bus, path } => self.add(&bus, &path),
                HostMsg::Click { key, click, x, y } => self.on_click(&key, click, x, y),
                HostMsg::MenuChosen { key, id } => {
                    if let Some(item) = self.items.iter().find(|i| i.key == key)
                        && let Some(path) = &item.props.menu
                        && let Err(e) = dbusmenu::clicked(&self.conn, &item.bus, path, id)
                    {
                        tracing::debug!(key, id, "Tray menu event not delivered: {e}");
                    }
                }
                HostMsg::Disconnected => {
                    tracing::warn!("Tray: the session bus connection broke");
                    return;
                }
                HostMsg::Stop => return,
            }
        }
    }

    /// Serves the watcher if its name is free, else registers with the one
    /// that has it.
    fn claim(&mut self) {
        if self.take_watcher() {
            tracing::info!("Tray: serving the StatusNotifierWatcher");
        } else {
            self.register_host();
        }
    }

    /// Takes the watcher name and serves the watcher; `false` if another
    /// program has the name.
    fn take_watcher(&mut self) -> bool {
        let registry = Arc::new(Mutex::new(Registry::default()));
        let watcher = Watcher {
            registry: registry.clone(),
            host: self.tx.clone(),
        };
        // The object first: an item may call the moment the name is ours.
        if let Err(e) = self.conn.object_server().at(WATCHER_PATH, watcher) {
            tracing::warn!("Tray: watcher not served: {e}");
            return false;
        }
        let flags = RequestNameFlags::DoNotQueue.into();
        match self.conn.request_name_with_flags(WATCHER_NAME, flags) {
            Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
                self.watcher = Some(registry);
                // Tessera's bar is a host: tell the items waiting for one.
                let _ = self.conn.emit_signal(
                    None::<&str>,
                    WATCHER_PATH,
                    WATCHER_INTERFACE,
                    "StatusNotifierHostRegistered",
                    &(),
                );
                true
            }
            other => {
                if let Err(e) = other {
                    tracing::debug!("Tray: watcher name not taken: {e}");
                }
                let _ = self.conn.object_server().remove::<Watcher, _>(WATCHER_PATH);
                false
            }
        }
    }

    /// Registers as a host with the foreign watcher and adds the items it
    /// knows.
    fn register_host(&mut self) {
        let name = match &self.host_name {
            Some(name) => name.clone(),
            None => {
                let name = format!("org.kde.StatusNotifierHost-{}", std::process::id());
                if let Err(e) = self.conn.request_name(name.as_str()) {
                    tracing::debug!("Tray: host name {name} not taken: {e}");
                }
                self.host_name = Some(name.clone());
                name
            }
        };
        let registered = self.conn.call_method(
            Some(WATCHER_NAME),
            WATCHER_PATH,
            Some(WATCHER_INTERFACE),
            "RegisterStatusNotifierHost",
            &(name.as_str(),),
        );
        if let Err(e) = registered {
            tracing::debug!("Tray: not registered with the watcher (yet): {e}");
            self.retry = Some(Instant::now() + RETRY);
            return;
        }
        tracing::info!("Tray: hosting the items of another StatusNotifierWatcher");
        match crate::dbus::get(
            &self.conn,
            WATCHER_NAME,
            WATCHER_PATH,
            WATCHER_INTERFACE,
            "RegisteredStatusNotifierItems",
        ) {
            Ok(value) => {
                for service in crate::dbus::as_strings(&value) {
                    let (bus, path) = split_service(&service);
                    self.add(bus, path);
                }
            }
            Err(e) => tracing::debug!("Tray: the watcher's items not read: {e}"),
        }
    }

    fn on_signal(&mut self, message: &Message) {
        let header = message.header();
        let (Some(interface), Some(member)) = (header.interface(), header.member()) else {
            return;
        };
        let sender = header.sender().map(|s| s.as_str()).unwrap_or_default();
        let path = header.path().map(|p| p.as_str()).unwrap_or_default();
        match (interface.as_str(), member.as_str()) {
            (DBUS_NAME, "NameOwnerChanged") => {
                if let Ok((name, _, new)) = message.body().deserialize::<(String, String, String)>()
                {
                    self.on_owner_changed(&name, &new);
                }
            }
            // Tessera's own watcher tells the tray thread directly.
            (WATCHER_INTERFACE, "StatusNotifierItemRegistered") if self.watcher.is_none() => {
                if let Ok(service) = message.body().deserialize::<String>() {
                    let (bus, path) = split_service(&service);
                    self.add(bus, path);
                }
            }
            (WATCHER_INTERFACE, "StatusNotifierItemUnregistered") if self.watcher.is_none() => {
                if let Ok(service) = message.body().deserialize::<String>() {
                    let (bus, path) = split_service(&service);
                    self.remove(|i| (i.bus == bus || i.owner == bus) && i.path == path);
                }
            }
            // NewIcon, NewAttentionIcon, NewOverlayIcon, NewStatus,
            // NewTitle, NewToolTip, NewMenu, NewIconThemePath: read all
            // properties again, they are few.
            (ITEM_INTERFACE, member) if member.starts_with("New") => {
                self.refresh(sender, path);
            }
            _ => {}
        }
    }

    /// A bus name changed its owner: the watcher came or went, or a
    /// program with items left the bus.
    fn on_owner_changed(&mut self, name: &str, new: &str) {
        if name == WATCHER_NAME {
            if self.watcher.is_some() {
                return;
            }
            if new.is_empty() {
                // The other watcher left: take over, or follow the next.
                self.claim();
            } else {
                // Another watcher (waybar restarted): register with it.
                self.register_host();
            }
            return;
        }
        if !new.is_empty() {
            return;
        }
        self.remove(|i| i.bus == name || i.owner == name);
        if let Some(registry) = &self.watcher {
            let gone = registry
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .forget(name);
            for key in gone {
                tracing::debug!(key, "Tray item unregistered");
                let _ = self.conn.emit_signal(
                    None::<&str>,
                    WATCHER_PATH,
                    WATCHER_INTERFACE,
                    "StatusNotifierItemUnregistered",
                    &(key.as_str(),),
                );
            }
        }
    }

    /// The properties of the item at `bus`, `path`.
    fn read(&self, bus: &str, path: &str) -> zbus::Result<Props> {
        crate::dbus::get_all(&self.conn, bus, path, ITEM_INTERFACE).map(|p| Props::parse(&p))
    }

    /// Adds the item at `bus`, `path` (or reads it again if known).
    fn add(&mut self, bus: &str, path: &str) {
        let owner = if bus.starts_with(':') {
            bus.to_owned()
        } else {
            let reply = self.conn.call_method(
                Some(DBUS_NAME),
                "/org/freedesktop/DBus",
                Some(DBUS_NAME),
                "GetNameOwner",
                &(bus,),
            );
            match reply.and_then(|r| r.body().deserialize::<String>()) {
                Ok(owner) => owner,
                Err(e) => {
                    tracing::debug!(bus, "Tray item gone before it was read: {e}");
                    return;
                }
            }
        };
        if self
            .items
            .iter()
            .any(|i| i.owner == owner && i.path == path)
        {
            self.refresh(&owner, path);
            return;
        }
        let props = match self.read(bus, path) {
            Ok(props) => props,
            Err(e) => {
                tracing::debug!(bus, path, "Tray item not read: {e}");
                return;
            }
        };
        tracing::debug!(bus, path, id = props.id, "Tray item added");
        self.items.push(Arc::new(TrayItem {
            key: format!("{bus}{path}"),
            bus: bus.to_owned(),
            owner,
            path: path.to_owned(),
            revision: NEXT_REVISION.fetch_add(1, Ordering::Relaxed),
            props,
        }));
        self.publish();
    }

    /// Reads the items of `owner` at `path` again.
    fn refresh(&mut self, owner: &str, path: &str) {
        let mut changed = false;
        for i in 0..self.items.len() {
            let item = &self.items[i];
            if item.owner != owner || item.path != path {
                continue;
            }
            match self.read(&item.bus, &item.path) {
                Ok(props) if props != item.props => {
                    let item = TrayItem {
                        revision: NEXT_REVISION.fetch_add(1, Ordering::Relaxed),
                        props,
                        ..TrayItem::clone(item)
                    };
                    self.items[i] = Arc::new(item);
                    changed = true;
                }
                Ok(_) => {}
                Err(e) => tracing::debug!(owner, path, "Tray item not read again: {e}"),
            }
        }
        if changed {
            self.publish();
        }
    }

    fn remove(&mut self, gone: impl Fn(&TrayItem) -> bool) {
        let before = self.items.len();
        self.items.retain(|i| !gone(i));
        if self.items.len() != before {
            self.publish();
        }
    }

    /// Hands the items to the main thread and wakes it.
    fn publish(&self) {
        {
            let mut shared = lock();
            if shared.epoch != self.epoch {
                return;
            }
            shared.items = self.items.clone();
            shared.revision += 1;
        }
        crate::msgloop::interrupt();
    }

    fn on_click(&self, key: &str, click: Click, x: i32, y: i32) {
        let Some(item) = self.items.iter().find(|i| i.key == key) else {
            return;
        };
        let (bus, path, interface) = (
            Some(item.bus.as_str()),
            item.path.as_str(),
            Some(ITEM_INTERFACE),
        );
        let result = match click {
            Click::Activate => self
                .conn
                .call_method(bus, path, interface, "Activate", &(x, y)),
            Click::SecondaryActivate => {
                self.conn
                    .call_method(bus, path, interface, "SecondaryActivate", &(x, y))
            }
            Click::ContextMenu => {
                self.conn
                    .call_method(bus, path, interface, "ContextMenu", &(x, y))
            }
            Click::Scroll { delta } => {
                self.conn
                    .call_method(bus, path, interface, "Scroll", &(delta, "vertical"))
            }
        };
        let Err(e) = result else {
            return;
        };
        let unknown = matches!(&e, zbus::Error::MethodError(name, ..)
            if name.as_str() == "org.freedesktop.DBus.Error.UnknownMethod");
        if click == Click::Activate && unknown && item.props.menu.is_some() {
            // An item that is only a menu without saying so (`ksni`'s
            // items with `MENU_ON_ACTIVATE` leave `Activate` out).
            lock().menu_requests.push(MenuRequest {
                key: key.to_owned(),
                x,
                y,
            });
            crate::msgloop::interrupt();
        } else {
            tracing::debug!(key, ?click, "Tray click not delivered: {e}");
        }
    }

    /// Gives the names back and closes the connection, which ends
    /// `tray-bus`.
    fn shutdown(self) {
        if self.watcher.is_some() {
            let _ = self.conn.release_name(WATCHER_NAME);
            let _ = self.conn.object_server().remove::<Watcher, _>(WATCHER_PATH);
        }
        if let Some(name) = &self.host_name {
            let _ = self.conn.release_name(name.as_str());
        }
        {
            let mut shared = lock();
            if shared.epoch == self.epoch {
                shared.host = None;
                shared.running = false;
            }
        }
        let _ = self.conn.close();
        tracing::debug!("Tray stopped");
    }
}
