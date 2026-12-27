//! Acceptance tests of the `resolve_confined_path` directory walk (#777): `..` handling, the
//! spelling of the returned path, unsearchable directories, and links that stay inside.

#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::assert_matches;
use std::ffi::OsStr;
use std::future::Future as _;
use std::path::{Path, PathBuf};
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

use mcp_execution_core::{ConfinementError, ConfinementTarget, resolve_confined_path};
use tempfile::TempDir;

const SEGMENT: &str = "server";

/// A base directory whose segment already holds the directory `existing`.
fn base_with(existing: &str) -> (TempDir, PathBuf) {
    let base = TempDir::new().expect("temp dir");
    let segment = base.path().join(SEGMENT);
    std::fs::create_dir_all(segment.join(existing)).expect("existing directories");
    let canonical = segment.canonicalize().expect("canonical segment");
    (base, canonical)
}

async fn walk(
    base: &TempDir,
    relative: &str,
    target: Option<ConfinementTarget<'_>>,
) -> Result<PathBuf, ConfinementError> {
    resolve_confined_path(base.path(), SEGMENT, Path::new(relative), target).await
}

#[tokio::test]
async fn test_resolve_confined_path_parent_component_is_escape() {
    let (base, _segment) = base_with("nested");

    for relative in ["nested/..", "nested/../nested", "created/.."] {
        let outcome = walk(&base, relative, None).await;

        assert_matches!(outcome, Err(ConfinementError::Escape { .. }), "{relative}");
    }
}

#[tokio::test]
async fn test_resolve_confined_path_creates_nothing_past_a_parent_component() {
    let (base, segment) = base_with("nested");

    let outcome = walk(&base, "nested/../after", None).await;

    assert_matches!(outcome, Err(ConfinementError::Escape { .. }));
    assert!(!segment.join("after").exists());
}

/// Whether the filesystem finds `Nested` under the name `nested`.
fn ignores_case(segment: &Path) -> bool {
    segment.join("nested").is_dir()
}

#[tokio::test]
async fn test_resolve_confined_path_keeps_callers_spelling_of_existing_relative_dir() {
    let (base, segment) = base_with("Nested");
    if !ignores_case(&segment) {
        return;
    }

    let resolved = walk(&base, "nested", None).await.expect("existing dir");

    assert_eq!(resolved.as_os_str(), segment.join("nested").as_os_str());
}

#[tokio::test]
async fn test_resolve_confined_path_keeps_callers_spelling_of_existing_directory_target() {
    let (base, segment) = base_with("Nested");
    if !ignores_case(&segment) {
        return;
    }

    let target = ConfinementTarget::Directory(OsStr::new("nested"));
    let resolved = walk(&base, "", Some(target)).await.expect("existing dir");

    assert_eq!(resolved.as_os_str(), segment.join("nested").as_os_str());
}

/// Once started, the walk completes even when its future is dropped.
#[tokio::test]
async fn test_resolve_confined_path_completes_after_future_is_dropped() {
    let base = TempDir::new().expect("temp dir");
    let mut call = Box::pin(resolve_confined_path(
        base.path(),
        SEGMENT,
        Path::new("a/b/c"),
        None,
    ));

    let _ = call.as_mut().poll(&mut Context::from_waker(Waker::noop()));
    drop(call);

    let created = base.path().join(SEGMENT).join("a/b/c");
    let deadline = Instant::now() + Duration::from_secs(2);
    while !created.is_dir() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(created.is_dir());
}

#[cfg(unix)]
mod unix {
    use std::fs::Permissions;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use super::*;

    /// Restores the mode on drop, so the temp dir can be removed after a failed assertion.
    struct Mode(PathBuf);

    impl Mode {
        fn set(path: PathBuf, mode: u32) -> Self {
            std::fs::set_permissions(&path, Permissions::from_mode(mode)).expect("set mode");
            Self(path)
        }
    }

    impl Drop for Mode {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, Permissions::from_mode(0o700));
        }
    }

    /// False for a user that permission bits do not restrict, such as root.
    fn is_restricted(unsearchable: &Path) -> bool {
        std::fs::symlink_metadata(unsearchable.join("absent"))
            .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied)
    }

    async fn assert_unsearchable_parent_is_io(parent: &str, target: ConfinementTarget<'_>) {
        let (base, segment) = base_with("sub");
        let parent_dir = segment.join(parent);
        let _mode = Mode::set(parent_dir.clone(), 0o600);
        if !is_restricted(&parent_dir) {
            return;
        }

        let outcome = walk(&base, parent, Some(target)).await;

        assert_matches!(outcome, Err(ConfinementError::Io(_)), "{target:?}");
    }

    #[tokio::test]
    async fn test_resolve_confined_path_file_target_in_unsearchable_segment_is_io() {
        assert_unsearchable_parent_is_io("", ConfinementTarget::File(OsStr::new("out"))).await;
    }

    #[tokio::test]
    async fn test_resolve_confined_path_directory_target_in_unsearchable_dir_is_io() {
        assert_unsearchable_parent_is_io("sub", ConfinementTarget::Directory(OsStr::new("out")))
            .await;
    }

    async fn assert_link_inside_segment_is_followed(absolute: bool) {
        let (base, segment) = base_with("real");
        let destination = if absolute {
            segment.join("real")
        } else {
            PathBuf::from("real")
        };
        symlink(destination, segment.join("link")).expect("link");

        let resolved = walk(&base, "link/new", None)
            .await
            .expect("in-segment link");

        assert_eq!(resolved, segment.join("real/new"));
        assert!(segment.join("real/new").is_dir());
    }

    #[tokio::test]
    async fn test_resolve_confined_path_follows_relative_link_inside_segment() {
        assert_link_inside_segment_is_followed(false).await;
    }

    #[tokio::test]
    async fn test_resolve_confined_path_follows_absolute_link_inside_segment() {
        assert_link_inside_segment_is_followed(true).await;
    }

    #[tokio::test]
    async fn test_resolve_confined_path_walks_through_dir_without_read_permission() {
        let (base, segment) = base_with("sub");
        let _mode = Mode::set(segment.join("sub"), 0o300);

        let resolved = walk(&base, "sub/new", None).await.expect("searchable dir");

        assert_eq!(resolved, segment.join("sub/new"));
        assert!(resolved.is_dir());
    }
}
