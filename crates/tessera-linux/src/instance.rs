//! Ensures that only one daemon (and one editor of each kind) runs per
//! user: the Linux counterpart of the named mutex on Windows.
//!
//! An exclusive `flock` on `<name>.lock` in the runtime folder of the IPC
//! socket (`pipe::runtime_dir`). The kernel releases the lock when
//! the file is closed, also when the process crashes, so a stale lock file
//! never blocks a new start; the file itself stays and is reused.

use std::fs::{File, OpenOptions, TryLockError};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use anyhow::Context;

use crate::pipe::{ensure_runtime_dir, runtime_dir};

/// A held lock file; the lock is released on drop.
pub struct SingleInstance {
    _file: File,
}

impl SingleInstance {
    /// `None` if an instance with this name is already running.
    pub fn acquire(name: &str) -> anyhow::Result<Option<Self>> {
        let dir = runtime_dir();
        ensure_runtime_dir(&dir).with_context(|| dir.display().to_string())?;
        acquire_in(&dir, name)
    }
}

fn acquire_in(dir: &Path, name: &str) -> anyhow::Result<Option<SingleInstance>> {
    anyhow::ensure!(
        !name.is_empty() && !name.contains('/'),
        "invalid instance name `{name}`"
    );
    let path = dir.join(format!("{name}.lock"));
    // Opened, not created anew, so a running instance keeps its lock on the
    // same file. Closed on exec (the default), so programs started by
    // Tessera do not hold the lock.
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&path)
        .with_context(|| path.display().to_string())?;
    match file.try_lock() {
        Ok(()) => Ok(Some(SingleInstance { _file: file })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e).with_context(|| path.display().to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_holder_at_a_time() {
        let dir = std::env::temp_dir().join(format!("tessera-lock-{}", std::process::id()));
        ensure_runtime_dir(&dir).unwrap();
        let first = acquire_in(&dir, "Test.Instance").unwrap();
        assert!(first.is_some());
        // The lock belongs to the open file, so a second open in the same
        // process conflicts like another process would.
        assert!(acquire_in(&dir, "Test.Instance").unwrap().is_none());
        // Other names are independent.
        assert!(acquire_in(&dir, "Test.Other").unwrap().is_some());
        drop(first);
        assert!(acquire_in(&dir, "Test.Instance").unwrap().is_some());
        assert!(acquire_in(&dir, "../escape").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
