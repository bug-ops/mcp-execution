//! Acceptance test of #897: a private state directory that is a symlink is refused, so index and
//! lock files are never written where a link points.

#![cfg(unix)]

use std::os::unix::fs::{PermissionsExt as _, symlink};

use mcp_execution_core::state_dir::{StateDirError, ensure_private_dir_blocking};

#[test]
fn ensure_private_dir_refuses_a_symlink_to_a_directory() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    std::fs::create_dir(&target).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
    let link = temp.path().join("link");
    symlink(&target, &link).unwrap();

    let error = ensure_private_dir_blocking(&link).unwrap_err();

    assert!(
        matches!(error, StateDirError::NotDirectory { .. }),
        "{error:?}"
    );
    let mode = std::fs::metadata(&target).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755, "the target is left as it was");
}
