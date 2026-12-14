//! Only one daemon (and one editor of each kind) at a time.
//!
//! TODO: `flock` on `$XDG_RUNTIME_DIR/tessera/<name>.lock`.

pub struct SingleInstance(());

impl SingleInstance {
    /// `None` if another process holds `name`.
    pub fn acquire(_name: &str) -> anyhow::Result<Option<Self>> {
        Ok(Some(Self(())))
    }
}
