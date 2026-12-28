//! Acceptance tests of `HeldDir::publish_dir` giving the held child back after a failure (#933).

#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::Write as _;

use mcp_execution_core::{DirTarget, EntryName, HeldDir};
use tempfile::TempDir;

fn name(text: &str) -> EntryName {
    EntryName::new(text).expect("a plain name")
}

/// `server` as the target and a held `staging` directory holding one file.
fn staged() -> (TempDir, DirTarget, HeldDir) {
    let root = TempDir::new().expect("temp dir");
    let target = DirTarget::at(&root.path().join("server")).expect("target");
    let child = target.dir().obtain_dir(&name("staging")).expect("staging");
    child
        .create_new(&name("tool.ts"))
        .expect("file")
        .write_all(b"staged")
        .expect("content");
    (root, target, child)
}

#[test]
fn test_publish_dir_onto_occupied_name_gives_the_child_back_and_publishes_later() {
    let (root, target, child) = staged();
    let occupied = root.path().join("server");
    std::fs::create_dir(&occupied).expect("occupant");
    std::fs::write(occupied.join("other"), "other").expect("content");

    let error = target
        .dir()
        .publish_dir(child, &name("staging"), target.name())
        .expect_err("the name is occupied");

    assert!(root.path().join("staging/tool.ts").is_file());
    assert_eq!(
        std::fs::read_to_string(occupied.join("other")).expect("other"),
        "other"
    );
    let child = error.child.expect("`from` still names the child");
    std::fs::remove_dir_all(&occupied).expect("free the name");
    target
        .dir()
        .publish_dir(child, &name("staging"), target.name())
        .expect("second attempt");
    assert_eq!(
        std::fs::read_to_string(occupied.join("tool.ts")).expect("published"),
        "staged"
    );
}

#[cfg(unix)]
#[test]
fn test_publish_dir_exchanged_from_renames_nothing_and_keeps_no_child() {
    let (root, target, child) = staged();
    std::fs::rename(root.path().join("staging"), root.path().join("moved")).expect("aside");
    std::fs::create_dir(root.path().join("staging")).expect("impostor");

    let error = target
        .dir()
        .publish_dir(child, &name("staging"), target.name())
        .expect_err("`from` names another directory");

    assert!(error.child.is_none());
    assert!(!root.path().join("server").exists());
    assert!(root.path().join("staging").is_dir());
}
