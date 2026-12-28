//! Holdout acceptance tests of #897: a secret store that fails or stops at each operation, and
//! damaged state.

#![cfg(feature = "test-fixtures")]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

#[expect(
    dead_code,
    reason = "shared by several test crates; each uses a subset"
)]
mod store_support;

use std::time::Duration;

use mcp_execution_introspector::{SignInStore, SignInStoreError};
use store_support::{Fake, Fault, files, loaded, payload, server};
use tempfile::TempDir;

const LEN: usize = 5000;

fn store() -> (TempDir, Fake, SignInStore<Fake>) {
    let temp = tempfile::tempdir().unwrap();
    let fake = Fake::default();
    let store = SignInStore::new(temp.path().join("sign-in"), fake.clone());
    (temp, fake, store)
}

/// Saves with a fault at every operation in turn, until a save meets none.
fn save_with_every_fault(before: Option<u8>, fault: fn(usize) -> Fault) {
    for at in 0.. {
        let (_temp, fake, store) = store();
        if let Some(seed) = before {
            store.save(&server(), &payload(seed, LEN)).unwrap();
        }
        fake.inject(fault(at));

        let result = store.save(&server(), &payload(9, LEN));

        let failed = fake.failed();
        fake.inject(Fault::None);
        let read = loaded(&store, &server());
        match result {
            Ok(()) => assert_eq!(read.as_deref(), Some(payload(9, LEN).expose()), "at {at}"),
            Err(error) => {
                assert!(matches!(error, SignInStoreError::Secret(_)), "{error:?}");
                let old = before.map(|seed| payload(seed, LEN).expose().to_vec());
                assert_eq!(read, old, "at {at}");
            }
        }
        store.save(&server(), &payload(7, LEN)).unwrap();
        assert_eq!(
            loaded(&store, &server()).as_deref(),
            Some(payload(7, LEN).expose()),
            "at {at}"
        );
        if failed == 0 {
            break;
        }
    }
}

#[test]
fn save_with_a_store_that_fails_once_never_mixes_records() {
    save_with_every_fault(None, Fault::Once);
    save_with_every_fault(Some(1), Fault::Once);
}

#[test]
fn save_with_a_store_that_stops_never_mixes_records() {
    save_with_every_fault(None, Fault::From);
    save_with_every_fault(Some(1), Fault::From);
}

#[test]
fn remove_with_a_failing_store_keeps_the_entry_until_it_succeeds() {
    for fault in [Fault::Once as fn(usize) -> Fault, Fault::From] {
        for at in 0.. {
            let (temp, fake, store) = store();
            store.save(&server(), &payload(1, LEN)).unwrap();
            fake.inject(fault(at));

            let result = store.remove(&server());

            let failed = fake.failed();
            fake.inject(Fault::None);
            if let Err(error) = result {
                assert!(matches!(error, SignInStoreError::Secret(_)), "{error:?}");
                assert_eq!(files(&temp.path().join("sign-in"), "json").len(), 1);
                if let Some(read) = loaded(&store, &server()) {
                    assert_eq!(read, payload(1, LEN).expose(), "at {at}");
                }
                store.remove(&server()).unwrap();
            }
            assert_eq!(fake.parts().len(), 0, "at {at}");
            assert_eq!(files(&temp.path().join("sign-in"), "json").len(), 0);
            if failed == 0 {
                break;
            }
        }
    }
}

#[test]
fn save_that_reads_back_other_bytes_keeps_the_old_record() {
    let (_temp, fake, store) = store();
    store.save(&server(), &payload(1, LEN)).unwrap();
    fake.inject(Fault::Garble);

    let error = store.save(&server(), &payload(2, LEN)).unwrap_err();

    assert!(
        matches!(error, SignInStoreError::ReadBackMismatch),
        "{error:?}"
    );
    fake.inject(Fault::None);
    assert_eq!(
        loaded(&store, &server()).as_deref(),
        Some(payload(1, LEN).expose())
    );
}

#[test]
fn load_of_mismatching_parts_with_the_lock_held_elsewhere_is_busy() {
    let (temp, fake, store) = store();
    store.save(&server(), &payload(1, LEN)).unwrap();
    fake.lose_first_parts();
    let held = std::fs::File::open(&files(&temp.path().join("sign-in"), "lock")[0]).unwrap();
    held.lock().unwrap();
    let store = store.with_lock_wait(Duration::from_millis(50));

    let error = store.load(&server()).map(drop).unwrap_err();

    assert!(matches!(error, SignInStoreError::Busy), "{error:?}");
}
