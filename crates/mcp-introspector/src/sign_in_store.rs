//! Storage of the sign-in data of remote MCP servers (issue #897).
//!
//! One index file and one lock file per server live in `sign-in` below the state root, and the
//! secret itself goes to a [`SecretStore`] in parts. A new secret is written to the slot the
//! index does not name, read back, and only then made the live one by replacing the index file, so
//! a reader never sees a mix. The adapters for the stores of the operating systems are not part of
//! this module (issue #898).
//!
//! Workspace-internal: not part of this crate's API.

mod index;
mod lock;
mod parts;
mod record;
mod secret;

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use mcp_execution_core::state_dir::{remove_replacement_leftovers, sync_dir};

use index::EntryState;
use lock::KeyLock;
use parts::SlotImage;
pub use record::{PartIndex, RecordKey, Slot};
#[cfg(any(test, feature = "test-fixtures"))]
pub use secret::MemorySecretStore;
pub use secret::{SecretBytes, SecretStore, SecretStoreError};

/// Directory of the index and lock files below the state root.
const INDEX_DIR: &str = "sign-in";

/// Longest wait for another process to release a key.
const LOCK_WAIT: Duration = Duration::from_secs(15);

/// What the index and the slot it names hold.
enum Look {
    /// No entry, or one that names no payload.
    NotSignedIn,
    Payload(SecretBytes),
    /// The entry names a slot whose parts are missing or altered.
    Mismatch,
}

/// The sign-in data of all servers: the index below the state root, the secrets in `S`.
///
/// All methods block; async callers use `spawn_blocking`.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "test-fixtures")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use mcp_execution_introspector::{MemorySecretStore, RecordKey, SecretBytes, SignInStore};
///
/// let dir = tempfile::tempdir()?;
/// let store = SignInStore::new(dir.path().to_path_buf(), MemorySecretStore::default());
/// let key = RecordKey::new(&url::Url::parse("https://example.com/mcp")?);
///
/// store.save(&key, &SecretBytes::new(b"token".to_vec()))?;
/// assert_eq!(store.load(&key)?.ok_or("not signed in")?.expose(), b"token");
///
/// store.remove(&key)?;
/// assert!(store.load(&key)?.is_none());
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "test-fixtures"))]
/// # fn main() {}
/// ```
#[derive(Debug)]
pub struct SignInStore<S> {
    state_root: PathBuf,
    dir: PathBuf,
    secrets: S,
    lock_wait: Duration,
}

impl<S: SecretStore> SignInStore<S> {
    /// A store that keeps its index in `<state_root>/sign-in` and its secrets in `secrets`.
    /// Touches no file.
    ///
    /// `state_root` must be absolute. [`save`](Self::save) and [`remove`](Self::remove) refuse a
    /// linked `state_root` or `sign-in` directory before they create anything below it; the
    /// directories above `state_root` are not examined.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "test-fixtures")]
    /// # {
    /// use mcp_execution_introspector::{MemorySecretStore, SignInStore};
    ///
    /// let state_root = std::env::temp_dir().join("state");
    /// let _store = SignInStore::new(state_root, MemorySecretStore::default());
    /// # }
    /// ```
    pub fn new(state_root: PathBuf, secrets: S) -> Self {
        Self {
            dir: state_root.join(INDEX_DIR),
            state_root,
            secrets,
            lock_wait: LOCK_WAIT,
        }
    }

    /// Replaces the secret of `key`, so that a later [`load`](Self::load) gives the old bytes,
    /// the new bytes or nothing, never a mix.
    ///
    /// A failure after the new secret became the live one is logged and not returned; the old
    /// parts then stay until the next save.
    ///
    /// # Errors
    ///
    /// Returns [`SignInStoreError`]. Nothing is written for a payload above
    /// [`SecretBytes::MAX_LEN`], and every error leaves the previous secret loadable.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "test-fixtures")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use mcp_execution_introspector::{MemorySecretStore, RecordKey, SecretBytes, SignInStore};
    ///
    /// let dir = tempfile::tempdir()?;
    /// let store = SignInStore::new(dir.path().to_path_buf(), MemorySecretStore::default());
    /// let key = RecordKey::new(&url::Url::parse("https://example.com/mcp")?);
    ///
    /// store.save(&key, &SecretBytes::new(b"first".to_vec()))?;
    /// store.save(&key, &SecretBytes::new(b"second".to_vec()))?;
    /// assert_eq!(store.load(&key)?.ok_or("not signed in")?.expose(), b"second");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "test-fixtures"))]
    /// # fn main() {}
    /// ```
    pub fn save(&self, key: &RecordKey, secret: &SecretBytes) -> Result<(), SignInStoreError> {
        let image = SlotImage::of(secret)?;
        let lock = self.lock(key)?;
        self.save_locked(&lock, &image)
    }

    /// The secret of `key`, or `None` when the server is not signed in.
    ///
    /// Reading the index does not check for links; only taking the lock does.
    ///
    /// Takes the lock of the key only when the stored parts do not match the index, and marks the
    /// entry unreadable when they still do not match under the lock.
    ///
    /// # Errors
    ///
    /// Returns [`SignInStoreError::Index`] when the index or the lock file cannot be accessed,
    /// also when the entry cannot be marked unreadable,
    /// [`SignInStoreError::UnsupportedIndex`] for an index of another version,
    /// [`SignInStoreError::Secret`] when the secret store fails, and [`SignInStoreError::Busy`]
    /// when the parts do not match and another process keeps the lock. Every error leaves the
    /// entry unchanged.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "test-fixtures")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use mcp_execution_introspector::{MemorySecretStore, RecordKey, SecretBytes, SignInStore};
    ///
    /// let dir = tempfile::tempdir()?;
    /// let store = SignInStore::new(dir.path().to_path_buf(), MemorySecretStore::default());
    /// let key = RecordKey::new(&url::Url::parse("https://example.com/mcp")?);
    ///
    /// assert!(store.load(&key)?.is_none());
    ///
    /// store.save(&key, &SecretBytes::new(b"token".to_vec()))?;
    /// assert_eq!(store.load(&key)?.ok_or("not signed in")?.expose(), b"token");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "test-fixtures"))]
    /// # fn main() {}
    /// ```
    pub fn load(&self, key: &RecordKey) -> Result<Option<SecretBytes>, SignInStoreError> {
        // A concurrent save can move the secret between the two reads of one look.
        for _ in 0..2 {
            match self.look(key)? {
                Look::NotSignedIn => return Ok(None),
                Look::Payload(payload) => return Ok(Some(payload)),
                Look::Mismatch => {}
            }
        }
        let lock = self.lock(key)?;
        self.load_locked(&lock)
    }

    /// Deletes every part and the entry of `key`. Repeating it succeeds.
    ///
    /// # Errors
    ///
    /// Returns [`SignInStoreError`]; the entry stays when the secret store fails.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "test-fixtures")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use mcp_execution_introspector::{MemorySecretStore, RecordKey, SecretBytes, SignInStore};
    ///
    /// let dir = tempfile::tempdir()?;
    /// let store = SignInStore::new(dir.path().to_path_buf(), MemorySecretStore::default());
    /// let key = RecordKey::new(&url::Url::parse("https://example.com/mcp")?);
    ///
    /// store.save(&key, &SecretBytes::new(b"token".to_vec()))?;
    ///
    /// store.remove(&key)?;
    /// store.remove(&key)?;
    /// assert!(store.load(&key)?.is_none());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "test-fixtures"))]
    /// # fn main() {}
    /// ```
    pub fn remove(&self, key: &RecordKey) -> Result<(), SignInStoreError> {
        let lock = self.lock(key)?;
        self.remove_locked(&lock)
    }

    /// Sets how long an operation waits for the lock of a key, for tests of
    /// [`SignInStoreError::Busy`].
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_introspector::{MemorySecretStore, SignInStore};
    /// use std::time::Duration;
    ///
    /// let state_root = std::env::temp_dir().join("state");
    /// let _store = SignInStore::new(state_root, MemorySecretStore::default())
    ///     .with_lock_wait(Duration::from_millis(50));
    /// ```
    #[cfg(any(test, feature = "test-fixtures"))]
    #[must_use]
    pub const fn with_lock_wait(mut self, wait: Duration) -> Self {
        self.lock_wait = wait;
        self
    }

    fn lock(&self, key: &RecordKey) -> Result<KeyLock, SignInStoreError> {
        KeyLock::acquire(&self.state_root, &self.dir, key, self.lock_wait)
    }

    fn index_path(&self, key: &RecordKey) -> PathBuf {
        self.dir.join(format!("{}.json", key.file_stem()))
    }

    fn look(&self, key: &RecordKey) -> Result<Look, SignInStoreError> {
        let Some(EntryState::SignedIn { slot }) = index::read(&self.index_path(key))? else {
            return Ok(Look::NotSignedIn);
        };
        Ok(parts::read(&self.secrets, key, slot)
            .map_err(SignInStoreError::Secret)?
            .map_or(Look::Mismatch, Look::Payload))
    }

    fn save_locked(&self, lock: &KeyLock, image: &SlotImage) -> Result<(), SignInStoreError> {
        let key = lock.key();
        let path = self.index_path(key);
        let state = index::read(&path)?;
        sweep(&path);
        if state.is_none() {
            index::write(&path, key, EntryState::Incomplete)?;
        }
        let (target, old) = match state {
            Some(EntryState::SignedIn { slot }) => {
                let target = slot.other();
                parts::clear_recorded(&self.secrets, key, target)
                    .map_err(SignInStoreError::Secret)?;
                (target, Some(slot))
            }
            None | Some(EntryState::Incomplete | EntryState::Unreadable) => {
                self.clear_both(key)?;
                (Slot::A, None)
            }
        };
        image.write(&self.secrets, key, target)?;
        index::write(&path, key, EntryState::SignedIn { slot: target })?;
        self.retire(key, old);
        Ok(())
    }

    /// Makes the switch of the index durable and only then deletes the slot it no longer names.
    /// The new secret is already live, so a failure is only logged.
    fn retire(&self, key: &RecordKey, old: Option<Slot>) {
        if let Err(error) = sync_dir(&self.dir) {
            tracing::warn!(
                error = %error.kind(),
                "cannot sync the sign-in index; the replaced sign-in data is kept"
            );
            return;
        }
        if let Some(slot) = old
            && parts::clear_recorded(&self.secrets, key, slot).is_err()
        {
            tracing::warn!("cannot delete the replaced sign-in data; it stays until the next save");
        }
    }

    fn load_locked(&self, lock: &KeyLock) -> Result<Option<SecretBytes>, SignInStoreError> {
        let key = lock.key();
        match self.look(key)? {
            Look::NotSignedIn => Ok(None),
            Look::Payload(payload) => Ok(Some(payload)),
            Look::Mismatch => {
                index::write(&self.index_path(key), key, EntryState::Unreadable)?;
                Ok(None)
            }
        }
    }

    fn remove_locked(&self, lock: &KeyLock) -> Result<(), SignInStoreError> {
        let key = lock.key();
        let path = self.index_path(key);
        // Refuses the index of a newer version before anything is deleted.
        index::read(&path)?;
        sweep(&path);
        self.clear_both(key)?;
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                Err(SignInStoreError::Index(error))
            }
            _ => Ok(()),
        }
    }

    /// Deletes every part of both slots, also those no first part accounts for.
    fn clear_both(&self, key: &RecordKey) -> Result<(), SignInStoreError> {
        for slot in [Slot::A, Slot::B] {
            parts::clear_all(&self.secrets, key, slot).map_err(SignInStoreError::Secret)?;
        }
        Ok(())
    }
}

/// Deletes what a killed write of the index at `path` left. The lock of its key must be held.
fn sweep(path: &Path) {
    if let Err(error) = remove_replacement_leftovers(path) {
        tracing::warn!(error = %error.kind(), "cannot delete leftover sign-in index files");
    }
}

/// Why a [`SignInStore`] operation failed.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::SignInStoreError;
///
/// assert_eq!(
///     SignInStoreError::Busy.to_string(),
///     "the sign-in data is in use by another process"
/// );
/// ```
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
    Index(#[source] io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> RecordKey {
        RecordKey::new(&url::Url::parse("https://example.test/mcp").unwrap())
    }

    fn store() -> (tempfile::TempDir, SignInStore<MemorySecretStore>) {
        let temp = tempfile::tempdir().unwrap();
        let store = SignInStore::new(temp.path().to_path_buf(), MemorySecretStore::default());
        (temp, store)
    }

    #[test]
    fn an_index_of_a_newer_version_is_left_untouched() {
        let (_temp, store) = store();
        let secret = SecretBytes::new(vec![1]);
        store.save(&key(), &secret).unwrap();
        let path = store.index_path(&key());
        let newer = r#"{"version":2,"something":"else"}"#;
        std::fs::write(&path, newer).unwrap();

        for error in [
            store.load(&key()).map(|_| ()).unwrap_err(),
            store.save(&key(), &secret).unwrap_err(),
            store.remove(&key()).unwrap_err(),
        ] {
            assert!(
                matches!(error, SignInStoreError::UnsupportedIndex { version: 2 }),
                "{error:?}"
            );
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
    }

    #[test]
    fn an_index_that_is_not_ours_reads_as_signed_out_and_is_replaced_by_a_save() {
        let (_temp, store) = store();
        let secret = SecretBytes::new(vec![1]);
        store.save(&key(), &secret).unwrap();
        std::fs::write(store.index_path(&key()), "not json").unwrap();

        assert!(store.load(&key()).unwrap().is_none());
        store.save(&key(), &secret).unwrap();

        assert_eq!(store.load(&key()).unwrap().unwrap().expose(), [1]);
    }

    #[test]
    fn parts_that_stay_wrong_under_the_lock_mark_the_entry_unreadable() {
        let (_temp, store) = store();
        store.save(&key(), &SecretBytes::new(vec![1])).unwrap();
        store
            .secrets
            .delete(&key(), Slot::A, PartIndex::FIRST)
            .unwrap();

        assert!(store.load(&key()).unwrap().is_none());

        let state = index::read(&store.index_path(&key())).unwrap();
        assert_eq!(state, Some(EntryState::Unreadable));
    }

    #[test]
    fn save_and_remove_delete_what_a_killed_index_write_left() {
        let (_temp, store) = store();
        let secret = SecretBytes::new(vec![1]);
        store.save(&key(), &secret).unwrap();
        let leftover = store.index_path(&key()).with_added_extension("1-0.tmp");

        std::fs::write(&leftover, "").unwrap();
        store.save(&key(), &secret).unwrap();
        assert!(!leftover.exists());

        std::fs::write(&leftover, "").unwrap();
        store.remove(&key()).unwrap();
        assert!(!leftover.exists());
    }
}
