//! Platform-independent logic of Tessera. Deliberately contains no Win32 code,
//! so that everything here can be tested via `cargo test`.

pub mod action;
pub mod arrival;
pub mod config;
pub mod display;
pub mod events;
pub mod geometry;
pub mod hint;
pub mod ipc;
pub mod keys;
pub mod launcher;
pub mod layout;
pub mod layout_edit;
pub mod lenient;
pub mod monitor_id;
pub mod nav;
pub mod parked;
pub mod placement;
pub mod privacy;
pub mod rules;
pub mod scene;
pub mod scratchpad;
pub mod shortcuts;
pub mod spaces;
pub mod state;
pub mod tree;
pub mod workspace;
