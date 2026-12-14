# Vendored river protocols

These protocol descriptions are copied unchanged from the river repository
(<https://codeberg.org/river/river>), directory `protocol/`, at release tag
**v0.5.2** (commit `872d9a4938625559e4e03662af985f38e6037d91`, 2026-11-10):

- `river-window-management-v1.xml` (`river_window_manager_v1` version 6)
- `river-xkb-bindings-v1.xml` (`river_xkb_bindings_v1` version 3)
- `river-layer-shell-v1.xml` (`river_layer_shell_v1` version 1)

`src/river/protocols.rs` generates the Rust bindings from them at compile time
with `wayland-scanner`. They are vendored, not fetched, so that the build needs
no river checkout and the bindings change only when someone updates them here
deliberately. To update: copy the files from a newer river tag, adjust this
note, and check the changelog of the protocols for new events (the generated
enums are non-exhaustive, but new requests or changed sequence rules need code).

The files are licensed MIT (see the copyright block in each file).
