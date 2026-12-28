//! Acceptance tests of #897 and #925: a private state directory that is a symlink is refused, so
//! files are never written where a link points, and every level below the state root is checked.

#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::assert_matches;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::Path;

use mcp_execution_core::state_dir::{
    StateDirError, ensure_private_dir_below, ensure_private_dir_below_blocking,
    ensure_private_dir_blocking,
};

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn ensure_private_dir_refuses_a_symlink_to_a_directory() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    std::fs::create_dir(&target).unwrap();
    set_mode(&target, 0o755);
    let link = temp.path().join("link");
    symlink(&target, &link).unwrap();

    let error = ensure_private_dir_blocking(&link).unwrap_err();

    assert_matches!(error, StateDirError::NotDirectory { .. });
    assert_eq!(mode(&target), 0o755, "the target is left as it was");
}

#[test]
fn ensure_private_dir_below_creates_and_tightens_every_level() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("state");
    std::fs::create_dir(&root).unwrap();
    set_mode(&root, 0o755);
    std::fs::create_dir(root.join("runs")).unwrap();
    set_mode(&root.join("runs"), 0o755);
    let leaf = root.join("runs/one/two");

    ensure_private_dir_below_blocking(&root, &leaf).unwrap();

    for level in [&root, &root.join("runs"), &root.join("runs/one"), &leaf] {
        assert_eq!(mode(level), 0o700, "{level:?}");
    }
}

#[test]
fn ensure_private_dir_below_refuses_a_linked_root_before_creating_anything() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    std::fs::create_dir(&target).unwrap();
    set_mode(&target, 0o755);
    let root = temp.path().join("state");
    symlink(&target, &root).unwrap();

    for dir in [root.clone(), root.join("journals")] {
        let error = ensure_private_dir_below_blocking(&root, &dir).unwrap_err();

        assert_matches!(error, StateDirError::NotDirectory { .. }, "{dir:?}");
    }
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
    assert_eq!(mode(&target), 0o755);
}

#[test]
fn ensure_private_dir_below_refuses_a_linked_level_before_creating_below_it() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    std::fs::create_dir(&target).unwrap();
    let root = temp.path().join("state");
    std::fs::create_dir(&root).unwrap();
    symlink(&target, root.join("runs")).unwrap();

    let error = ensure_private_dir_below_blocking(&root, &root.join("runs/one")).unwrap_err();

    assert_matches!(error, StateDirError::NotDirectory { .. });
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
}

#[test]
fn ensure_private_dir_below_refuses_a_directory_outside_the_root() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("state");

    for dir in [
        temp.path().join("elsewhere"),
        root.join("../elsewhere"),
        temp.path().join("state-other"),
    ] {
        let error = ensure_private_dir_below_blocking(&root, &dir).unwrap_err();

        assert_matches!(error, StateDirError::OutsideRoot { .. }, "{dir:?}");
    }
    assert!(!temp.path().join("elsewhere").exists());
}

#[tokio::test]
async fn ensure_private_dir_below_accepts_the_root_itself() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("state");

    ensure_private_dir_below(&root, &root).await.unwrap();

    assert_eq!(mode(&root), 0o700);
}
