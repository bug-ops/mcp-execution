//! Holdout test of `publish_dir` (#933): a removed source leaves no child to retry with.

// Windows refuses to remove a held directory (os error 32).
#![cfg(unix)]
#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use mcp_execution_core::{DirTarget, EntryName};
use tempfile::TempDir;

fn name(text: &str) -> EntryName {
    EntryName::new(text).expect("a plain name")
}

#[test]
fn test_publish_dir_removed_from_keeps_no_child() {
    let root = TempDir::new().expect("temp dir");
    let target = DirTarget::at(&root.path().join("server")).expect("target");
    let child = target.dir().obtain_dir(&name("staging")).expect("staging");
    std::fs::remove_dir(root.path().join("staging")).expect("removed");

    let error = target
        .dir()
        .publish_dir(child, &name("staging"), target.name())
        .expect_err("`from` names nothing");

    assert!(error.child.is_none());
    assert!(!root.path().join("server").exists());
}
