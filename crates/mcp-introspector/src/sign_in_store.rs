//! Storage of the sign-in data of remote MCP servers (issue #897).
//!
//! One index file and one lock file per server live in a private state directory, and the
//! secret itself goes to a [`SecretStore`] in parts. The adapters for the stores of the
//! operating systems are not part of this module (issue #898).
//!
//! Not part of this crate's public API.

#![expect(
    unused_variables,
    dead_code,
    clippy::needless_pass_by_value,
    reason = "signature stubs: the bodies land with the implementation of issue #897"
)]

mod record;
mod secret;

use std::path::PathBuf;
#[cfg(any(test, feature = "test-fixtures"))]
use std::time::Duration;

pub use record::{PartIndex, RecordKey, Slot};
#[cfg(any(test, feature = "test-fixtures"))]
pub use secret::MemorySecretStore;
pub use secret::{SecretBytes, SecretStore, SecretStoreError};

/// The sign-in data of all servers: the index in `dir`, the secrets in `S`.
///
/// All methods block; async callers use `spawn_blocking`.
#[derive(Debug)]
pub struct SignInStore<S> {
    dir: PathBuf,
    secrets: S,
}

impl<S: SecretStore> SignInStore<S> {
    /// A store that keeps its index in `dir` and its secrets in `secrets`. Touches no file.
    pub const fn new(dir: PathBuf, secrets: S) -> Self {
        todo!()
    }

    /// Replaces the secret of `key`, so that a later [`load`](Self::load) gives the old bytes,
    /// the new bytes or nothing, never a mix.
    ///
    /// # Errors
    ///
    /// Returns [`SignInStoreError`]; nothing is written for a payload above
    /// [`SecretBytes::MAX_LEN`].
    pub fn save(&self, key: &RecordKey, secret: &SecretBytes) -> Result<(), SignInStoreError> {
        todo!()
    }

    /// The secret of `key`, or `None` when the server is not signed in.
    ///
    /// # Errors
    ///
    /// Returns [`SignInStoreError`] when the index or the secret store cannot be read.
    pub fn load(&self, key: &RecordKey) -> Result<Option<SecretBytes>, SignInStoreError> {
        todo!()
    }

    /// Deletes every part and the entry of `key`. Repeating it succeeds.
    ///
    /// # Errors
    ///
    /// Returns [`SignInStoreError`]; the entry stays when the secret store fails.
    pub fn remove(&self, key: &RecordKey) -> Result<(), SignInStoreError> {
        todo!()
    }

    /// Sets how long an operation waits for the lock of a key, for tests of
    /// [`SignInStoreError::Busy`].
    #[cfg(any(test, feature = "test-fixtures"))]
    #[must_use]
    pub const fn with_lock_wait(self, wait: Duration) -> Self {
        todo!()
    }
}

/// Why a [`SignInStore`] operation failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SignInStoreError {
    /// Another process held the lock of the key for the whole wait.
    #[error("the sign-in data is in use by another process")]
    Busy,
    /// The payload does not fit the parts of a slot.
    #[error("the sign-in data has {len} bytes; at most {max} can be stored")]
    TooLarge {
        /// Length of the refused payload.
        len: usize,
        /// [`SecretBytes::MAX_LEN`].
        max: usize,
    },
    /// The secret store failed.
    #[error("the secret store failed")]
    Secret(#[source] SecretStoreError),
    /// The secret store returned other bytes than were written.
    #[error("the secret store returned other data than was written")]
    ReadBackMismatch,
    /// The index was written by a newer version and is left untouched.
    #[error("the sign-in index has the unsupported version {version}")]
    UnsupportedIndex {
        /// Version found in the index file.
        version: u32,
    },
    /// The state directory, the index file or the lock file failed.
    #[error("cannot access the sign-in index")]
    Index(#[source] std::io::Error),
}
