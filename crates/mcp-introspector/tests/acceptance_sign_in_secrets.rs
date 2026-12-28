//! Acceptance tests of #924: a stored part longer than a part may be reads as "not signed in", so
//! that reading a secret never grows its buffer.

#![cfg(feature = "test-fixtures")]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use mcp_execution_introspector::{
    PartIndex, RecordKey, SecretBytes, SecretStore, SecretStoreError, SignInStore, Slot,
};

/// Largest part the store is ever given.
const MAX_PART_LEN: usize = 2048;

type Parts = Arc<Mutex<HashMap<(Slot, PartIndex), Vec<u8>>>>;

#[derive(Clone, Default)]
struct Shared(Parts);

impl SecretStore for Shared {
    fn get(
        &self,
        _: &RecordKey,
        slot: Slot,
        part: PartIndex,
    ) -> Result<Option<SecretBytes>, SecretStoreError> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .get(&(slot, part))
            .map(|bytes| SecretBytes::new(bytes.clone())))
    }

    fn set(
        &self,
        _: &RecordKey,
        slot: Slot,
        part: PartIndex,
        value: &SecretBytes,
    ) -> Result<(), SecretStoreError> {
        self.0
            .lock()
            .unwrap()
            .insert((slot, part), value.expose().to_vec());
        Ok(())
    }

    fn delete(&self, _: &RecordKey, slot: Slot, part: PartIndex) -> Result<(), SecretStoreError> {
        self.0.lock().unwrap().remove(&(slot, part));
        Ok(())
    }
}

/// Saves a secret of three parts and then moves `extra` bytes of the third into the second, which
/// leaves the digest valid.
fn loaded_after_moving(extra: usize) -> Option<usize> {
    let dir = tempfile::tempdir().unwrap();
    let parts = Shared::default();
    let store = SignInStore::new(dir.path().join("sign-in"), parts.clone());
    let key = RecordKey::new(&url::Url::parse("https://example.test/mcp").unwrap());
    store.save(&key, &SecretBytes::new(vec![7; 5000])).unwrap();
    {
        let mut held = parts.0.lock().unwrap();
        let slot = held.keys().next().unwrap().0;
        let second = (slot, PartIndex::new(1).unwrap());
        let third = (slot, PartIndex::new(2).unwrap());
        assert_eq!(held[&second].len(), MAX_PART_LEN);
        let moved: Vec<u8> = held.get_mut(&third).unwrap().drain(..extra).collect();
        held.get_mut(&second).unwrap().extend(moved);
    }
    store
        .load(&key)
        .unwrap()
        .map(|secret| secret.expose().len())
}

#[test]
fn load_with_an_untouched_layout_returns_the_secret() {
    assert_eq!(loaded_after_moving(0), Some(5000));
}

#[test]
fn load_with_a_part_over_the_limit_is_not_signed_in() {
    assert_eq!(loaded_after_moving(1), None);
}
