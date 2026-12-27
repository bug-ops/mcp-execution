//! Acceptance tests of #897: the storage layer of sign-in records.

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

use mcp_execution_introspector::{
    MemorySecretStore, PartIndex, SecretBytes, SignInStore, SignInStoreError,
};
use store_support::{Fake, Fault, files, key, loaded, payload, server};
use tempfile::TempDir;

fn store() -> (TempDir, Fake, SignInStore<Fake>) {
    let temp = tempfile::tempdir().unwrap();
    let fake = Fake::default();
    let store = SignInStore::new(temp.path().join("sign-in"), fake.clone());
    (temp, fake, store)
}

#[test]
fn record_key_ignores_the_fragment_only() {
    let base = "https://example.test/mcp?tenant=a";

    assert_eq!(key(base), key(&format!("{base}#section")));
    for other in [
        "https://example.test/mcp?tenant=b",
        "https://example.test/other?tenant=a",
        "https://example.test:8443/mcp?tenant=a",
        "http://example.test/mcp?tenant=a",
    ] {
        assert_ne!(key(base), key(other), "{other}");
    }
}

#[test]
fn record_key_and_secret_bytes_debug_show_no_secret() {
    let key = key("https://SENTINELuser:SENTINELpw@example.test/SENTINELpath?t=SENTINELquery");
    let secret = SecretBytes::new(b"SENTINELsecret".to_vec());

    let text = format!("{key:?} {secret:?}");

    assert!(!text.contains("SENTINEL"), "{text}");
}

#[test]
fn part_index_new_stops_at_the_part_count() {
    assert_eq!(PartIndex::new(0), Some(PartIndex::FIRST));
    assert_eq!(PartIndex::new(31).map(PartIndex::get), Some(31));
    assert_eq!(PartIndex::new(PartIndex::COUNT), None);
}

#[test]
fn save_then_load_returns_the_same_bytes() {
    for len in [0, 1, 2048, 2049, SecretBytes::MAX_LEN] {
        let (_temp, fake, store) = store();

        store.save(&server(), &payload(1, len)).unwrap();

        assert_eq!(
            loaded(&store, &server()).as_deref(),
            Some(payload(1, len).expose()),
            "{len}"
        );
        assert!(fake.largest_set() <= 2048, "{len}");
        assert!(fake.parts().len() <= usize::from(PartIndex::COUNT), "{len}");
    }
}

#[test]
fn save_over_the_largest_payload_is_refused_and_writes_nothing() {
    let (temp, fake, store) = store();

    let error = store
        .save(&server(), &payload(1, SecretBytes::MAX_LEN + 1))
        .unwrap_err();

    assert!(
        matches!(
            error,
            SignInStoreError::TooLarge { len, max }
                if len == SecretBytes::MAX_LEN + 1 && max == SecretBytes::MAX_LEN
        ),
        "{error:?}"
    );
    assert_eq!(fake.calls(), 0);
    assert_eq!(files(&temp.path().join("sign-in"), "json").len(), 0);
}

#[test]
fn load_without_an_entry_creates_and_asks_nothing() {
    let (temp, fake, store) = store();

    assert!(loaded(&store, &server()).is_none());

    assert_eq!(fake.calls(), 0);
    assert!(!temp.path().join("sign-in").exists());
}

#[test]
fn save_over_an_older_record_keeps_only_the_new_parts() {
    let (_temp, fake, store) = store();
    store.save(&server(), &payload(1, 5000)).unwrap();
    let parts_of_one_record = fake.parts().len();

    store.save(&server(), &payload(2, 5000)).unwrap();

    assert_eq!(
        loaded(&store, &server()).as_deref(),
        Some(payload(2, 5000).expose())
    );
    assert_eq!(fake.parts().len(), parts_of_one_record);
}

#[test]
fn save_writes_one_private_index_and_lock_file_without_secrets() {
    let (temp, _fake, store) = store();
    let key = key("https://SENTINELuser@example.test/SENTINELpath?t=SENTINELquery");

    store
        .save(&key, &SecretBytes::new(b"SENTINELsecret".to_vec()))
        .unwrap();

    let dir = temp.path().join("sign-in");
    let (index, lock) = (files(&dir, "json"), files(&dir, "lock"));
    assert_eq!((index.len(), lock.len()), (1, 1));
    let name = index[0].file_stem().unwrap().to_str().unwrap();
    assert_eq!(name.len(), 64, "{name}");
    assert!(
        name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "{name}"
    );
    assert_eq!(lock[0].file_stem().unwrap(), name);
    let text = std::fs::read_to_string(&index[0]).unwrap();
    assert!(!text.contains("SENTINEL"), "{text}");
    assert!(text.contains("example.test"), "{text}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        for path in [&index[0], &lock[0]] {
            let mode = std::fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{}", path.display());
        }
    }
}

#[test]
fn remove_leaves_only_the_lock_file_and_can_be_repeated() {
    let (temp, fake, store) = store();
    store.save(&server(), &payload(1, 5000)).unwrap();

    store.remove(&server()).unwrap();
    store.remove(&server()).unwrap();

    let dir = temp.path().join("sign-in");
    assert_eq!(fake.parts().len(), 0);
    assert_eq!(files(&dir, "json").len(), 0);
    assert_eq!(files(&dir, "lock").len(), 1);
    assert!(loaded(&store, &server()).is_none());
}

#[test]
fn remove_without_an_entry_still_asks_the_secret_store() {
    let (_temp, fake, store) = store();

    store.remove(&server()).unwrap();

    assert!(fake.calls() > 0);
}

#[test]
fn load_never_returns_a_payload_that_was_altered() {
    let (_temp, fake, store) = store();
    store.save(&server(), &payload(1, 5000)).unwrap();
    fake.tamper();

    assert!(loaded(&store, &server()).is_none());

    store.save(&server(), &payload(2, 10)).unwrap();
    assert_eq!(
        loaded(&store, &server()).as_deref(),
        Some(payload(2, 10).expose())
    );
}

#[test]
fn load_with_a_failing_store_reports_it_and_keeps_the_entry() {
    let (_temp, fake, store) = store();
    store.save(&server(), &payload(1, 100)).unwrap();
    fake.inject(Fault::From(0));

    let error = store.load(&server()).unwrap_err();

    assert!(matches!(error, SignInStoreError::Secret(_)), "{error:?}");
    fake.inject(Fault::None);
    assert!(loaded(&store, &server()).is_some());
}

#[test]
fn save_and_remove_with_the_lock_held_elsewhere_are_busy() {
    let (temp, _fake, store) = store();
    store.save(&server(), &payload(1, 100)).unwrap();
    let held = std::fs::File::open(&files(&temp.path().join("sign-in"), "lock")[0]).unwrap();
    held.lock().unwrap();
    let store = store.with_lock_wait(Duration::from_millis(50));

    let save = store.save(&server(), &payload(2, 100)).unwrap_err();
    let remove = store.remove(&server()).unwrap_err();

    assert!(matches!(save, SignInStoreError::Busy), "{save:?}");
    assert!(matches!(remove, SignInStoreError::Busy), "{remove:?}");
    assert_eq!(
        loaded(&store, &server()).as_deref(),
        Some(payload(1, 100).expose()),
        "a sound entry is read without the lock"
    );
}

#[test]
fn memory_secret_store_clones_share_their_records() {
    let temp = tempfile::tempdir().unwrap();
    let secrets = MemorySecretStore::default();
    SignInStore::new(temp.path().to_path_buf(), secrets.clone())
        .save(&server(), &payload(1, 3000))
        .unwrap();

    let read = SignInStore::new(temp.path().to_path_buf(), secrets)
        .load(&server())
        .unwrap()
        .unwrap();

    assert_eq!(read.expose(), payload(1, 3000).expose());
}
