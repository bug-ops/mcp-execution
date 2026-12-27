//! The secret bytes and the interface of the store that keeps them.

#[cfg(any(test, feature = "test-fixtures"))]
use std::collections::HashMap;
use std::fmt;
#[cfg(any(test, feature = "test-fixtures"))]
use std::sync::{Arc, Mutex};

use super::{PartIndex, RecordKey, Slot};

/// Bytes that must not be printed: a secret or one part of it.
pub struct SecretBytes(Vec<u8>);

impl SecretBytes {
    /// Largest payload that [`SignInStore::save`](super::SignInStore::save) accepts.
    pub const MAX_LEN: usize = 65_503;

    /// Wraps `bytes`.
    #[must_use]
    pub const fn new(bytes: Vec<u8>) -> Self {
        todo!()
    }

    /// The secret itself.
    #[must_use]
    pub fn expose(&self) -> &[u8] {
        todo!()
    }
}

impl fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        todo!()
    }
}

/// Keeps the parts of secrets, one per key, slot and position.
///
/// The methods block. An implementation must give back exactly the bytes of the last
/// successful [`set`](Self::set) of a part, and must not print them.
pub trait SecretStore: Send + Sync {
    /// The part, or `None` when it is absent.
    ///
    /// # Errors
    ///
    /// Returns [`SecretStoreError`] when the store cannot be read.
    fn get(
        &self,
        key: &RecordKey,
        slot: Slot,
        part: PartIndex,
    ) -> Result<Option<SecretBytes>, SecretStoreError>;

    /// Creates or replaces the part.
    ///
    /// # Errors
    ///
    /// Returns [`SecretStoreError`] when the part cannot be written.
    fn set(
        &self,
        key: &RecordKey,
        slot: Slot,
        part: PartIndex,
        value: &SecretBytes,
    ) -> Result<(), SecretStoreError>;

    /// Deletes the part. Deleting an absent part succeeds.
    ///
    /// # Errors
    ///
    /// Returns [`SecretStoreError`] when the part cannot be deleted.
    fn delete(&self, key: &RecordKey, slot: Slot, part: PartIndex) -> Result<(), SecretStoreError>;
}

/// A failure of a [`SecretStore`], with its cause.
#[derive(Debug, thiserror::Error)]
#[error("secret store operation failed")]
pub struct SecretStoreError {
    #[source]
    source: Box<dyn std::error::Error + Send + Sync>,
}

impl SecretStoreError {
    /// Wraps the cause, which must not contain the secret.
    pub fn new(source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        todo!()
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
type Parts = HashMap<(RecordKey, Slot, PartIndex), Vec<u8>>;

/// A [`SecretStore`] in memory, for tests. Clones share their contents.
#[cfg(any(test, feature = "test-fixtures"))]
#[derive(Debug, Clone, Default)]
pub struct MemorySecretStore {
    parts: Arc<Mutex<Parts>>,
}

#[cfg(any(test, feature = "test-fixtures"))]
impl SecretStore for MemorySecretStore {
    fn get(
        &self,
        key: &RecordKey,
        slot: Slot,
        part: PartIndex,
    ) -> Result<Option<SecretBytes>, SecretStoreError> {
        todo!()
    }

    fn set(
        &self,
        key: &RecordKey,
        slot: Slot,
        part: PartIndex,
        value: &SecretBytes,
    ) -> Result<(), SecretStoreError> {
        todo!()
    }

    fn delete(&self, key: &RecordKey, slot: Slot, part: PartIndex) -> Result<(), SecretStoreError> {
        todo!()
    }
}
