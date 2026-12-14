//! The few D-Bus calls the sensors and the power menu make (zbus, blocking
//! API): reading properties and calling methods of NetworkManager, logind
//! and MPRIS players. Kept as plain calls by name instead of generated
//! proxies: each service is asked for a handful of properties only, and the
//! values are taken apart with the helpers below, which the tests use too.

use std::collections::HashMap;
use std::time::Duration;

use zbus::blocking::Connection;
use zbus::zvariant::{OwnedValue, Value};

/// No call waits longer: a player or service that hangs must not stop the
/// sensor thread (or, for the power menu, the main thread) for good.
const CALL_TIMEOUT: Duration = Duration::from_secs(2);

const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// The properties of one interface, by name.
pub(crate) type Properties = HashMap<String, OwnedValue>;

/// Which bus to connect to.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Bus {
    /// The user's session bus: media players.
    Session,
    /// The system bus: NetworkManager, logind.
    System,
}

/// A new connection to `bus`, with [`CALL_TIMEOUT`] for every call.
pub(crate) fn connect(bus: Bus) -> zbus::Result<Connection> {
    let builder = match bus {
        Bus::Session => zbus::blocking::connection::Builder::session()?,
        Bus::System => zbus::blocking::connection::Builder::system()?,
    };
    builder.method_timeout(CALL_TIMEOUT).build()
}

/// All properties of `interface` of the object at `path` of `destination`.
pub(crate) fn get_all(
    conn: &Connection,
    destination: &str,
    path: &str,
    interface: &str,
) -> zbus::Result<Properties> {
    conn.call_method(
        Some(destination),
        path,
        Some(PROPERTIES),
        "GetAll",
        &(interface,),
    )?
    .body()
    .deserialize()
}

/// One property of `interface` of the object at `path` of `destination`.
pub(crate) fn get(
    conn: &Connection,
    destination: &str,
    path: &str,
    interface: &str,
    property: &str,
) -> zbus::Result<OwnedValue> {
    conn.call_method(
        Some(destination),
        path,
        Some(PROPERTIES),
        "Get",
        &(interface, property),
    )?
    .body()
    .deserialize()
}

/// The value itself, without the variants wrapped around it (values in
/// `a{sv}` dictionaries can come as a variant in a variant).
pub(crate) fn plain<'a>(value: &'a Value<'a>) -> &'a Value<'a> {
    match value {
        Value::Value(inner) => plain(inner),
        other => other,
    }
}

pub(crate) fn as_str<'a>(value: &'a Value<'a>) -> Option<&'a str> {
    match plain(value) {
        Value::Str(s) => Some(s.as_str()),
        Value::ObjectPath(p) => Some(p.as_str()),
        _ => None,
    }
}

pub(crate) fn as_u32(value: &Value<'_>) -> Option<u32> {
    match plain(value) {
        Value::U32(n) => Some(*n),
        _ => None,
    }
}

/// A list of strings (or object paths); a single string counts as a list
/// of one (some players send `xesam:artist` as a plain string).
pub(crate) fn as_strings(value: &Value<'_>) -> Vec<String> {
    match plain(value) {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| as_str(item).map(str::to_owned))
            .collect(),
        Value::Str(s) => vec![s.to_string()],
        Value::ObjectPath(p) => vec![p.to_string()],
        _ => Vec::new(),
    }
}

/// A dictionary of strings to values (`a{sv}`), such as MPRIS metadata.
pub(crate) fn as_dict(value: &Value<'_>) -> Properties {
    match plain(value) {
        Value::Dict(_) => plain(value)
            .try_clone()
            .ok()
            .and_then(|v| Properties::try_from(v).ok())
            .unwrap_or_default(),
        _ => Properties::new(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A property value as it would come from the bus.
    pub(crate) fn owned(value: impl Into<Value<'static>>) -> OwnedValue {
        OwnedValue::try_from(value.into()).expect("no file descriptors")
    }

    #[test]
    fn values_inside_variants() {
        let nested = Value::Value(Box::new(Value::Value(Box::new(Value::from("x")))));
        assert_eq!(as_str(&nested), Some("x"));
        assert_eq!(as_u32(&Value::from(7u32)), Some(7));
        assert_eq!(as_u32(&Value::from("7")), None);
    }

    #[test]
    fn string_lists() {
        assert_eq!(
            as_strings(&Value::from(vec!["a", "b"])),
            ["a".to_owned(), "b".to_owned()]
        );
        assert_eq!(as_strings(&Value::from("solo")), ["solo".to_owned()]);
        assert!(as_strings(&Value::from(3u32)).is_empty());
    }

    #[test]
    fn dictionaries() {
        let mut map = HashMap::new();
        map.insert("xesam:title", Value::from("Song"));
        let value = Value::Value(Box::new(Value::from(map)));
        let dict = as_dict(&value);
        assert_eq!(
            dict.get("xesam:title").and_then(|v| as_str(v)),
            Some("Song")
        );
        assert!(as_dict(&Value::from(1u32)).is_empty());
    }
}
