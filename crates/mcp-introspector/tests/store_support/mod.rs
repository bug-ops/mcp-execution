//! An inspectable secret store with injected faults, shared by the sign-in store acceptance tests.

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mcp_execution_introspector::{
    PartIndex, RecordKey, SecretBytes, SecretStore, SecretStoreError, SignInStore, Slot,
};
use url::Url;

/// Which operations of the store fail.
#[derive(Debug, Clone, Copy)]
pub enum Fault {
    None,
    /// Only the operation with this number, counted from 0.
    Once(usize),
    /// Every operation from this number on, as when the process stops there.
    From(usize),
    /// Every `set` keeps other bytes than it was given.
    Garble,
}

#[derive(Debug)]
struct State {
    parts: HashMap<(Slot, PartIndex), Vec<u8>>,
    fault: Fault,
    calls: usize,
    failed: usize,
    largest_set: usize,
}

/// The store; clones share their contents.
#[derive(Debug, Clone)]
pub struct Fake(Arc<Mutex<State>>);

impl Default for Fake {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(State {
            parts: HashMap::new(),
            fault: Fault::None,
            calls: 0,
            failed: 0,
            largest_set: 0,
        })))
    }
}

impl Fake {
    /// Injects `fault` and restarts the count of operations.
    pub fn inject(&self, fault: Fault) {
        let mut state = self.0.lock().unwrap();
        state.fault = fault;
        state.calls = 0;
        state.failed = 0;
    }

    /// Operations since the last `inject`.
    pub fn calls(&self) -> usize {
        self.0.lock().unwrap().calls
    }

    /// Operations that failed since the last `inject`.
    pub fn failed(&self) -> usize {
        self.0.lock().unwrap().failed
    }

    /// The parts held now.
    pub fn parts(&self) -> Vec<(Slot, PartIndex)> {
        self.0.lock().unwrap().parts.keys().copied().collect()
    }

    /// The longest value any `set` was given.
    pub fn largest_set(&self) -> usize {
        self.0.lock().unwrap().largest_set
    }

    /// Changes the last byte of every part held.
    pub fn tamper(&self) {
        for value in self.0.lock().unwrap().parts.values_mut() {
            if let Some(last) = value.last_mut() {
                *last ^= 0xff;
            }
        }
    }

    /// Drops the first part of every slot.
    pub fn lose_first_parts(&self) {
        self.0
            .lock()
            .unwrap()
            .parts
            .retain(|(_, part), _| *part != PartIndex::FIRST);
    }

    fn operation(&self) -> Result<std::sync::MutexGuard<'_, State>, SecretStoreError> {
        let mut state = self.0.lock().unwrap();
        let number = state.calls;
        state.calls += 1;
        let fails = match state.fault {
            Fault::Once(at) => number == at,
            Fault::From(at) => number >= at,
            Fault::None | Fault::Garble => false,
        };
        if fails {
            state.failed += 1;
            return Err(SecretStoreError::new("injected"));
        }
        Ok(state)
    }
}

impl SecretStore for Fake {
    fn get(
        &self,
        _key: &RecordKey,
        slot: Slot,
        part: PartIndex,
    ) -> Result<Option<SecretBytes>, SecretStoreError> {
        let state = self.operation()?;
        Ok(state
            .parts
            .get(&(slot, part))
            .map(|value| SecretBytes::new(value.clone())))
    }

    fn set(
        &self,
        _key: &RecordKey,
        slot: Slot,
        part: PartIndex,
        value: &SecretBytes,
    ) -> Result<(), SecretStoreError> {
        let mut state = self.operation()?;
        let mut kept = value.expose().to_vec();
        state.largest_set = state.largest_set.max(kept.len());
        if matches!(state.fault, Fault::Garble)
            && let Some(last) = kept.last_mut()
        {
            *last ^= 0xff;
        }
        state.parts.insert((slot, part), kept);
        Ok(())
    }

    fn delete(
        &self,
        _key: &RecordKey,
        slot: Slot,
        part: PartIndex,
    ) -> Result<(), SecretStoreError> {
        self.operation()?.parts.remove(&(slot, part));
        Ok(())
    }
}

pub fn key(url: &str) -> RecordKey {
    RecordKey::new(&Url::parse(url).unwrap())
}

pub fn server() -> RecordKey {
    key("https://example.test/mcp")
}

/// A payload of `len` bytes that differs for each `seed`.
pub fn payload(seed: u8, len: usize) -> SecretBytes {
    SecretBytes::new(
        (0..len)
            .map(|i| seed.wrapping_add(u8::try_from(i % 251).unwrap()))
            .collect(),
    )
}

pub fn loaded(store: &SignInStore<Fake>, key: &RecordKey) -> Option<Vec<u8>> {
    store
        .load(key)
        .unwrap()
        .map(|secret| secret.expose().to_vec())
}

/// The files of `dir` with the extension `extension`; none when `dir` does not exist.
pub fn files(dir: &Path, extension: &str) -> Vec<PathBuf> {
    std::fs::read_dir(dir).map_or_else(
        |_| Vec::new(),
        |entries| {
            entries
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.extension().is_some_and(|e| e == extension))
                .collect()
        },
    )
}
