//! Acceptance tests of #897: a reader or a second writer beside a `save` (NFR-REL-001 of #787).
//!
//! The other process runs at a chosen operation of the secret store, on the same thread, so every
//! interleaving is fixed.

#![cfg(feature = "test-fixtures")]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mcp_execution_introspector::{
    MemorySecretStore, PartIndex, RecordKey, SecretBytes, SecretStore, SecretStoreError,
    SignInStore, SignInStoreError, Slot,
};
use url::Url;

type Action = Box<dyn FnOnce() + Send>;

/// A secret store that runs the next action before an operation of the chosen kind.
#[derive(Clone, Default)]
struct Interleaved {
    secrets: MemorySecretStore,
    before_get: Arc<Mutex<VecDeque<(PartIndex, Action)>>>,
    before_set: Arc<Mutex<VecDeque<(PartIndex, Action)>>>,
}

fn run_due(queue: &Mutex<VecDeque<(PartIndex, Action)>>, part: PartIndex) {
    let due = {
        let mut queue = queue.lock().unwrap();
        match queue.front() {
            Some((at, _)) if *at == part => queue.pop_front(),
            _ => None,
        }
    };
    if let Some((_, action)) = due {
        action();
    }
}

impl SecretStore for Interleaved {
    fn get(
        &self,
        key: &RecordKey,
        slot: Slot,
        part: PartIndex,
    ) -> Result<Option<SecretBytes>, SecretStoreError> {
        run_due(&self.before_get, part);
        self.secrets.get(key, slot, part)
    }

    fn set(
        &self,
        key: &RecordKey,
        slot: Slot,
        part: PartIndex,
        value: &SecretBytes,
    ) -> Result<(), SecretStoreError> {
        run_due(&self.before_set, part);
        self.secrets.set(key, slot, part, value)
    }

    fn delete(&self, key: &RecordKey, slot: Slot, part: PartIndex) -> Result<(), SecretStoreError> {
        self.secrets.delete(key, slot, part)
    }
}

fn server() -> RecordKey {
    RecordKey::new(&Url::parse("https://example.test/mcp").unwrap())
}

/// Three parts of one byte value.
fn payload(value: u8) -> SecretBytes {
    SecretBytes::new(vec![value; 5000])
}

fn read(store: &SignInStore<Interleaved>) -> Vec<u8> {
    store.load(&server()).unwrap().unwrap().expose().to_vec()
}

/// An action that saves `payload(value)` as another process would.
fn save_elsewhere(dir: PathBuf, secrets: MemorySecretStore, value: u8) -> Action {
    Box::new(move || {
        SignInStore::new(dir, secrets)
            .save(&server(), &payload(value))
            .unwrap();
    })
}

/// A load during which the record is replaced at each of the given reads.
fn load_beside_saves(replaced_at: &[PartIndex]) {
    let temp = tempfile::tempdir().unwrap();
    let fake = Interleaved::default();
    let store = SignInStore::new(temp.path().to_path_buf(), fake.clone());
    store.save(&server(), &payload(1)).unwrap();
    let mut last = 1;
    for part in replaced_at {
        last += 1;
        let action = save_elsewhere(temp.path().to_path_buf(), fake.secrets.clone(), last);
        fake.before_get.lock().unwrap().push_back((*part, action));
    }

    let loaded = read(&store);

    assert_eq!(loaded, payload(last).expose(), "{replaced_at:?}");
    assert_eq!(fake.before_get.lock().unwrap().len(), 0, "{replaced_at:?}");
    assert_eq!(read(&store), payload(last).expose(), "the entry is sound");
}

#[test]
fn load_beside_a_save_returns_the_new_record() {
    let second = PartIndex::new(1).unwrap();

    load_beside_saves(&[PartIndex::FIRST]);
    load_beside_saves(&[second]);
    // Both lock-free reads lose the race; the one under the lock does not.
    load_beside_saves(&[PartIndex::FIRST, PartIndex::FIRST]);
}

#[test]
fn save_beside_a_save_waits_for_the_lock_and_gives_up_busy() {
    let temp = tempfile::tempdir().unwrap();
    let fake = Interleaved::default();
    let store = SignInStore::new(temp.path().to_path_buf(), fake.clone());
    store.save(&server(), &payload(1)).unwrap();
    let (dir, secrets) = (temp.path().to_path_buf(), fake.secrets.clone());
    let second = Arc::new(Mutex::new(None));
    let outcome = Arc::clone(&second);
    let action: Action = Box::new(move || {
        let result = SignInStore::new(dir, secrets)
            .with_lock_wait(Duration::from_millis(50))
            .save(&server(), &payload(3));
        *outcome.lock().unwrap() = Some(result);
    });
    fake.before_set
        .lock()
        .unwrap()
        .push_back((PartIndex::FIRST, action));

    store.save(&server(), &payload(2)).unwrap();

    let second = second.lock().unwrap().take();
    assert!(
        matches!(second, Some(Err(SignInStoreError::Busy))),
        "{second:?}"
    );
    assert_eq!(read(&store), payload(2).expose());
}
