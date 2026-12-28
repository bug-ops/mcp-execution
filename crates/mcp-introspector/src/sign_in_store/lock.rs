//! The lock that serializes the changes of one server's sign-in data across processes.

use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use mcp_execution_core::state_dir::{ensure_private_dir_below_blocking, open_private_lock_file};

use super::{RecordKey, SignInStoreError};

/// Pause between two attempts to take a held lock.
const POLL: Duration = Duration::from_millis(20);

/// Proof that the lock of a key is held; released on drop.
///
/// The operations that change sign-in data take it, so that a caller can do several of them
/// under one lock.
pub(super) struct KeyLock {
    key: RecordKey,
    _file: File,
}

impl KeyLock {
    /// Takes the lock of `key` in `dir`, waiting at most `wait`. Creates `dir` and every
    /// directory from `state_root` down to it, and refuses a linked one.
    ///
    /// The lock file is never deleted, so all processes lock the same file.
    pub(super) fn acquire(
        state_root: &Path,
        dir: &Path,
        key: &RecordKey,
        wait: Duration,
    ) -> Result<Self, SignInStoreError> {
        ensure_private_dir_below_blocking(state_root, dir)
            .map_err(|error| SignInStoreError::Index(io::Error::other(error)))?;
        let file = open_private_lock_file(&dir.join(format!("{}.lock", key.file_stem())))
            .map_err(SignInStoreError::Index)?;
        let started = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => {
                    return Ok(Self {
                        key: key.clone(),
                        _file: file,
                    });
                }
                Err(TryLockError::Error(error)) => return Err(SignInStoreError::Index(error)),
                Err(TryLockError::WouldBlock) if started.elapsed() >= wait => {
                    return Err(SignInStoreError::Busy);
                }
                Err(TryLockError::WouldBlock) => std::thread::sleep(POLL),
            }
        }
    }

    /// The key that is locked.
    pub(super) const fn key(&self) -> &RecordKey {
        &self.key
    }
}
