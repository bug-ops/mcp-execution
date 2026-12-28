//! Holdout test of the sign-in store below a state root (#938): an earlier sign-in is removed
//! through the same layout, and a dangling `sign-in` link creates nothing.

#![cfg(unix)]
use mcp_execution_introspector::{MemorySecretStore, RecordKey, SecretBytes, SignInStore};
use tempfile::TempDir;
use url::Url;

#[test]
fn test_dangling_sign_in_link_is_refused_and_not_followed() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().join("state");
    let missing = temp.path().join("missing");
    std::fs::create_dir(&root).expect("root");
    std::os::unix::fs::symlink(&missing, root.join("sign-in")).expect("link");
    let key = RecordKey::new(&Url::parse("https://example.com/mcp").expect("url"));
    let store = SignInStore::new(root, MemorySecretStore::default());

    assert!(
        store
            .save(&key, &SecretBytes::new(b"token".to_vec()))
            .is_err()
    );
    assert!(store.remove(&key).is_err());
    assert!(!missing.exists());
}
