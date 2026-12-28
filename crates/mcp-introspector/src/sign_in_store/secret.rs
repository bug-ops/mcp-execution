//! The secret bytes and the interface of the store that keeps them.

#[cfg(any(test, feature = "test-fixtures"))]
use std::collections::HashMap;
use std::fmt;
#[cfg(any(test, feature = "test-fixtures"))]
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mcp_execution_core::REDACTED_PLACEHOLDER;
use zeroize::Zeroize as _;

use super::{PartIndex, RecordKey, Slot, parts};

/// Bytes that must not be printed: a secret or one part of it.
///
/// The buffer is wiped on drop. A copy made of the bytes, before they were wrapped or from
/// [`expose`](Self::expose), is not.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::SecretBytes;
///
/// let secret = SecretBytes::new(b"token".to_vec());
/// assert!(!format!("{secret:?}").contains("token"));
/// ```
pub struct SecretBytes(Vec<u8>);

impl SecretBytes {
    /// Largest payload that [`SignInStore::save`](super::SignInStore::save) accepts.
    pub const MAX_LEN: usize = parts::MAX_SECRET_LEN;

    /// Wraps `bytes`.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_introspector::SecretBytes;
    ///
    /// let _secret = SecretBytes::new(vec![0; 16]);
    /// ```
    #[must_use]
    pub const fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// An empty buffer with room for `capacity` bytes.
    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self(Vec::with_capacity(capacity))
    }

    /// Appends `bytes`. The caller stays within the capacity, because growing would leave a
    /// copy that is never wiped.
    pub(super) fn extend(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    #[cfg(test)]
    pub(super) const fn capacity(&self) -> usize {
        self.0.capacity()
    }

    /// The secret itself.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_introspector::SecretBytes;
    ///
    /// assert_eq!(SecretBytes::new(vec![1, 2]).expose(), [1, 2]);
    /// ```
    #[must_use]
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for SecretBytes {
    fn drop(&mut self) {
        // Covers the whole capacity, not only the bytes in use.
        self.0.zeroize();
    }
}

impl fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretBytes({REDACTED_PLACEHOLDER})")
    }
}

/// Keeps the parts of secrets, one per key, slot and position.
///
/// The methods block. An implementation must give back exactly the bytes of the last
/// successful [`set`](Self::set) of a part, and must not print them.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::{
///     PartIndex, RecordKey, SecretBytes, SecretStore, SecretStoreError, Slot,
/// };
///
/// /// A store that is locked: every operation fails.
/// struct Locked;
///
/// impl SecretStore for Locked {
///     fn get(
///         &self,
///         _: &RecordKey,
///         _: Slot,
///         _: PartIndex,
///     ) -> Result<Option<SecretBytes>, SecretStoreError> {
///         Err(SecretStoreError::new("locked"))
///     }
///
///     fn set(
///         &self,
///         _: &RecordKey,
///         _: Slot,
///         _: PartIndex,
///         _: &SecretBytes,
///     ) -> Result<(), SecretStoreError> {
///         Err(SecretStoreError::new("locked"))
///     }
///
///     fn delete(&self, _: &RecordKey, _: Slot, _: PartIndex) -> Result<(), SecretStoreError> {
///         Err(SecretStoreError::new("locked"))
///     }
/// }
/// ```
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
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::SecretStoreError;
/// use std::error::Error as _;
///
/// let error = SecretStoreError::new("the keychain is locked");
/// assert!(error.source().is_some());
/// ```
#[derive(Debug, thiserror::Error)]
#[error("secret store operation failed")]
pub struct SecretStoreError {
    #[source]
    source: Box<dyn std::error::Error + Send + Sync>,
}

impl SecretStoreError {
    /// Wraps the cause, which must not contain the secret.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_introspector::SecretStoreError;
    ///
    /// let _error = SecretStoreError::new(std::io::Error::other("no store"));
    /// ```
    pub fn new(source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self {
            source: source.into(),
        }
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
type Parts = HashMap<(RecordKey, Slot, PartIndex), SecretBytes>;

/// A [`SecretStore`] in memory, for tests. Clones share their contents.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::{
///     MemorySecretStore, PartIndex, RecordKey, SecretBytes, SecretStore, Slot,
/// };
///
/// let store = MemorySecretStore::default();
/// let key = RecordKey::new(&url::Url::parse("https://example.com/mcp")?);
/// store.set(&key, Slot::A, PartIndex::FIRST, &SecretBytes::new(vec![1]))?;
/// assert!(store.clone().get(&key, Slot::A, PartIndex::FIRST)?.is_some());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[cfg(any(test, feature = "test-fixtures"))]
#[derive(Clone, Default)]
pub struct MemorySecretStore {
    parts: Arc<Mutex<Parts>>,
}

#[cfg(any(test, feature = "test-fixtures"))]
impl fmt::Debug for MemorySecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The parts are secrets.
        f.debug_struct("MemorySecretStore").finish_non_exhaustive()
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
impl MemorySecretStore {
    fn parts(&self) -> MutexGuard<'_, Parts> {
        // Every change is a single map operation, so a poisoned map is still whole.
        self.parts.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
impl SecretStore for MemorySecretStore {
    fn get(
        &self,
        key: &RecordKey,
        slot: Slot,
        part: PartIndex,
    ) -> Result<Option<SecretBytes>, SecretStoreError> {
        Ok(self
            .parts()
            .get(&(key.clone(), slot, part))
            .map(|part| SecretBytes::new(part.expose().to_vec())))
    }

    fn set(
        &self,
        key: &RecordKey,
        slot: Slot,
        part: PartIndex,
        value: &SecretBytes,
    ) -> Result<(), SecretStoreError> {
        self.parts().insert(
            (key.clone(), slot, part),
            SecretBytes::new(value.expose().to_vec()),
        );
        Ok(())
    }

    fn delete(&self, key: &RecordKey, slot: Slot, part: PartIndex) -> Result<(), SecretStoreError> {
        self.parts().remove(&(key.clone(), slot, part));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_memory_store_debug_shows_no_secret() {
        let store = MemorySecretStore::default();
        let key = RecordKey::new(&url::Url::parse("https://example.test/mcp").unwrap());
        store
            .set(
                &key,
                Slot::A,
                PartIndex::FIRST,
                &SecretBytes::new(vec![251; 4]),
            )
            .unwrap();

        let text = format!("{store:?}");

        assert!(!text.contains("251"), "{text}");
    }
}
