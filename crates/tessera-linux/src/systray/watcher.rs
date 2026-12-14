//! The `org.kde.StatusNotifierWatcher` that Tessera serves while it owns
//! the name: the registry the tray items announce themselves to and other
//! hosts (waybar started after Tessera, say) read them from.
//!
//! What the watcher does is little: remember the items (and hosts) that
//! register, tell everybody with a signal, and forget items when their
//! program leaves the bus (the host thread sees `NameOwnerChanged` and
//! calls [`Registry::forget`]). The host side of Tessera learns of a new
//! item directly through its channel, without relying on getting its own
//! signal back from the bus.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};

use zbus::message::Header;
use zbus::object_server::SignalEmitter;

use super::HostMsg;
use super::item::DEFAULT_PATH;

/// The items and hosts registered with the watcher.
#[derive(Debug, Default)]
pub(crate) struct Registry {
    /// Each as `bus/path` (`org.kde.StatusNotifierItem-12-1/StatusNotifierItem`,
    /// `:1.42/org/ayatana/NotificationItem/app`), the form KDE's watcher
    /// uses and the hosts expect.
    pub(crate) items: Vec<String>,
    pub(crate) hosts: Vec<String>,
}

impl Registry {
    /// Forgets what belongs to the bus name `name`, which left the bus;
    /// returns the items forgotten.
    pub(crate) fn forget(&mut self, name: &str) -> Vec<String> {
        self.hosts.retain(|h| h != name);
        let (gone, kept) = std::mem::take(&mut self.items)
            .into_iter()
            .partition(|item| split_service(item).0 == name);
        self.items = kept;
        gone
    }
}

/// Bus name and object path of an item that registered with `service`
/// from the connection `sender`: a path means an object of the sender (as
/// libappindicator registers), a bus name the default path of that name
/// (as KDE's and `ksni`'s items register). `None` for an empty argument.
pub(crate) fn registration(service: &str, sender: &str) -> Option<(String, String)> {
    if service.starts_with('/') {
        (!sender.is_empty()).then(|| (sender.to_owned(), service.to_owned()))
    } else if service.is_empty() {
        None
    } else {
        Some((service.to_owned(), DEFAULT_PATH.to_owned()))
    }
}

/// Bus name and object path of an entry of `RegisteredStatusNotifierItems`
/// or of a `StatusNotifierItemRegistered` signal: `bus/path`, or a bare bus
/// name for an item at the default path (some watchers list those).
pub(crate) fn split_service(service: &str) -> (&str, &str) {
    match service.find('/') {
        Some(slash) => (&service[..slash], &service[slash..]),
        None => (service, DEFAULT_PATH),
    }
}

/// The interface object at `/StatusNotifierWatcher`.
pub(crate) struct Watcher {
    pub(crate) registry: Arc<Mutex<Registry>>,
    /// The host thread, told of every new item.
    pub(crate) host: Sender<HostMsg>,
}

impl Watcher {
    fn registry(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(
        &self,
        service: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        let sender = header.sender().map(|s| s.as_str()).unwrap_or_default();
        let (bus, path) = registration(service, sender)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("not an item: {service:?}")))?;
        let key = format!("{bus}{path}");
        let new = {
            let mut registry = self.registry();
            let new = !registry.items.contains(&key);
            if new {
                registry.items.push(key.clone());
            }
            new
        };
        tracing::debug!(service, sender, key, new, "Tray item registered");
        // Also for one registered before: it may have been restarted.
        let _ = self.host.send(HostMsg::Registered { bus, path });
        if new {
            Self::status_notifier_item_registered(&emitter, &key).await?;
            self.registered_status_notifier_items_changed(&emitter)
                .await?;
        }
        Ok(())
    }

    async fn register_status_notifier_host(
        &self,
        service: &str,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        let new = {
            let mut registry = self.registry();
            let new = !registry.hosts.iter().any(|h| h == service);
            if new {
                registry.hosts.push(service.to_owned());
            }
            new
        };
        tracing::debug!(service, "Tray host registered");
        if new {
            Self::status_notifier_host_registered(&emitter).await?;
        }
        Ok(())
    }

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.registry().items.clone()
    }

    /// Always: Tessera's bar is a host itself.
    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub(crate) async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub(crate) async fn status_notifier_host_registered(
        emitter: &SignalEmitter<'_>,
    ) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_register_with_a_bus_name_or_a_path() {
        // KDE, Qt, ksni: a (well-known or unique) bus name.
        assert_eq!(
            registration("org.kde.StatusNotifierItem-12-1", ":1.7"),
            Some((
                "org.kde.StatusNotifierItem-12-1".into(),
                "/StatusNotifierItem".into()
            ))
        );
        assert_eq!(
            registration(":1.9", ":1.9"),
            Some((":1.9".into(), "/StatusNotifierItem".into()))
        );
        // libappindicator: its object path; the bus name is the sender's.
        assert_eq!(
            registration("/org/ayatana/NotificationItem/nm", ":1.42"),
            Some((":1.42".into(), "/org/ayatana/NotificationItem/nm".into()))
        );
        assert_eq!(registration("/x", ""), None);
        assert_eq!(registration("", ":1.1"), None);
    }

    #[test]
    fn registered_items_are_bus_and_path() {
        assert_eq!(
            split_service(":1.42/org/ayatana/NotificationItem/nm"),
            (":1.42", "/org/ayatana/NotificationItem/nm")
        );
        assert_eq!(
            split_service("org.kde.StatusNotifierItem-1-1/StatusNotifierItem"),
            ("org.kde.StatusNotifierItem-1-1", "/StatusNotifierItem")
        );
        assert_eq!(split_service(":1.5"), (":1.5", "/StatusNotifierItem"));
    }

    #[test]
    fn items_of_a_name_that_left_are_forgotten() {
        let mut registry = Registry {
            items: vec![
                ":1.4/StatusNotifierItem".into(),
                ":1.5/a".into(),
                ":1.4/b".into(),
            ],
            hosts: vec![":1.4".into(), "host".into()],
        };
        assert_eq!(
            registry.forget(":1.4"),
            [":1.4/StatusNotifierItem".to_owned(), ":1.4/b".to_owned()]
        );
        assert_eq!(registry.items, [":1.5/a".to_owned()]);
        assert_eq!(registry.hosts, ["host".to_owned()]);
        assert!(registry.forget(":1.99").is_empty());
    }
}
