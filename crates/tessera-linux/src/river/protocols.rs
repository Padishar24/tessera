//! Rust bindings for the river protocols, generated at compile time from the
//! XML files vendored in `protocols/` (see the README there for the version).
//!
//! The layout follows the one `wayland-protocols` uses: each protocol gets a
//! module with an `__interfaces` submodule (the interface descriptions the
//! wire code needs) and the generated proxy types. Protocols that refer to
//! interfaces of another protocol (the xkb bindings and layer shell name
//! `river_seat_v1` and `river_output_v1`) import that protocol's modules.

#![allow(
    dead_code,
    non_camel_case_types,
    non_upper_case_globals,
    non_snake_case,
    unused_imports,
    missing_docs,
    clippy::all,
    clippy::pedantic,
    clippy::undocumented_unsafe_blocks
)]

/// `river-window-management-v1`: the window manager protocol itself.
pub mod window_management {
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/river-window-management-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("protocols/river-window-management-v1.xml");
}

/// `river-xkb-bindings-v1`: key bindings in terms of xkbcommon keysyms.
pub mod xkb_bindings {
    use super::window_management::*;
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use super::super::window_management::__interfaces::*;
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/river-xkb-bindings-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("protocols/river-xkb-bindings-v1.xml");
}

/// `river-layer-shell-v1`: lets layer-shell clients (bars like waybar) map
/// their surfaces and reports the area they leave free.
pub mod layer_shell {
    use super::window_management::*;
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use super::super::window_management::__interfaces::*;
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/river-layer-shell-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("protocols/river-layer-shell-v1.xml");
}
