//! Acceptance tests of the sign-in store below a state root (#938): the index lives in
//! `<state root>/sign-in` and a link on either level is refused.

#![cfg(unix)]
#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::os::unix::fs::symlink;
use std::path::Path;

use mcp_execution_introspector::{
    MemorySecretStore, RecordKey, SecretBytes, SignInStore, SignInStoreError,
};
use tempfile::TempDir;
use url::Url;

fn key() -> RecordKey {
    RecordKey::new(&Url::parse("https://example.com/mcp").expect("url"))
}

fn secret() -> SecretBytes {
    SecretBytes::new(b"token".to_vec())
}

fn entries(dir: &Path) -> usize {
    std::fs::read_dir(dir).expect("directory").count()
}

/// Both operations that create state refuse, and nothing appears behind the link.
fn assert_refused(state_root: &Path, behind: &Path) {
    let before = entries(behind);
    let store = SignInStore::new(state_root.to_path_buf(), MemorySecretStore::default());

    let saved = store.save(&key(), &secret());
    let removed = store.remove(&key());

    assert!(
        matches!(saved, Err(SignInStoreError::Index(_))),
        "{saved:?}"
    );
    assert!(
        matches!(removed, Err(SignInStoreError::Index(_))),
        "{removed:?}"
    );
    assert_eq!(entries(behind), before);
}

#[test]
fn test_new_keeps_the_index_below_the_state_root() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().join("state");
    let store = SignInStore::new(root.clone(), MemorySecretStore::default());
    assert!(!root.exists(), "`new` touches no file");

    store.save(&key(), &secret()).expect("save");

    assert!(entries(&root.join("sign-in")) > 0);
    assert_eq!(entries(&root), 1, "only `sign-in` is below the state root");
}

#[test]
fn test_linked_state_root_is_refused_for_save_and_remove() {
    let temp = TempDir::new().expect("temp dir");
    let real = temp.path().join("real");
    std::fs::create_dir(&real).expect("real");
    let link = temp.path().join("state");
    symlink(&real, &link).expect("link");

    assert_refused(&link, &real);
}

#[test]
fn test_linked_sign_in_directory_is_refused_for_save_and_remove() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().join("state");
    let elsewhere = temp.path().join("elsewhere");
    std::fs::create_dir(&root).expect("root");
    std::fs::create_dir(&elsewhere).expect("elsewhere");
    symlink(&elsewhere, root.join("sign-in")).expect("link");

    assert_refused(&root, &elsewhere);
}
