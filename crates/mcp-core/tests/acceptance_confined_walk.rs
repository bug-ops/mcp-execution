//! Acceptance tests of the confinement walk (#777, #914, #918): `..` handling, the spelling of the
//! returned path, unsearchable directories, links that stay inside, and the entry name type.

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

use mcp_execution_core::{
    ConfinementError, EntryName, resolve_confined_dir, resolve_confined_file,
};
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

fn name(text: &str) -> EntryName {
    EntryName::new(text).expect("a plain name")
}

/// The path of the walked directory, or of the file `target` in it.
async fn walk(
    base: &Path,
    segment: &str,
    relative: &str,
    target: Option<&str>,
) -> Result<PathBuf, ConfinementError> {
    let relative = Path::new(relative);
    match target {
        None => resolve_confined_dir(base, segment, relative)
            .await
            .map(|held| held.path().to_path_buf()),
        Some(target) => resolve_confined_file(base, segment, relative, name(target))
            .await
            .map(|file| file.path()),
    }
}

#[test]
fn test_entry_name_refuses_every_name_that_is_not_one_plain_component() {
    for refused in ["", ".", "..", "a/", "./a", "/a", "a/b", "/", "a/..", "../a"] {
        assert!(EntryName::new(refused).is_err(), "{refused:?}");
    }
}

#[test]
fn test_entry_name_accepts_plain_components_unchanged() {
    for accepted in ["a", "SKILL.md", ".hidden", "...", "a b", "é"] {
        let entry = EntryName::new(accepted).expect(accepted);

        assert_eq!(entry.as_os_str(), OsStr::new(accepted));
    }
}

#[tokio::test]
async fn test_resolve_confined_dir_parent_component_is_escape() {
    let (base, _segment) = base_with("nested");

    for relative in ["nested/..", "nested/../nested", "created/.."] {
        let outcome = walk(base.path(), SEGMENT, relative, None).await;

        assert_matches!(outcome, Err(ConfinementError::Escape { .. }), "{relative}");
    }
}

#[tokio::test]
async fn test_resolve_confined_dir_creates_nothing_past_a_parent_component() {
    let (base, segment) = base_with("nested");

    let outcome = walk(base.path(), SEGMENT, "nested/../after", None).await;

    assert_matches!(outcome, Err(ConfinementError::Escape { .. }));
    assert!(!segment.join("after").exists());
}

/// Whether the filesystem finds `Nested` under the name `nested`.
fn ignores_case(directory: &Path, spelled: &str) -> bool {
    directory.join(spelled).is_dir()
}

#[tokio::test]
async fn test_resolve_confined_dir_keeps_callers_spelling_of_existing_relative_dir() {
    let (base, segment) = base_with("Nested");
    if !ignores_case(&segment, "nested") {
        return;
    }

    let resolved = walk(base.path(), SEGMENT, "nested", None)
        .await
        .expect("existing dir");

    assert_eq!(resolved.as_os_str(), segment.join("nested").as_os_str());
}

/// Once started, the walk completes even when its future is dropped.
#[tokio::test]
async fn test_resolve_confined_dir_completes_after_future_is_dropped() {
    let base = TempDir::new().expect("temp dir");
    let mut call = Box::pin(resolve_confined_dir(
        base.path(),
        SEGMENT,
        Path::new("a/b/c"),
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

    #[tokio::test]
    async fn test_resolve_confined_file_in_unsearchable_segment_is_io() {
        let (base, segment) = base_with("sub");
        let _mode = Mode::set(segment.clone(), 0o600);
        if !is_restricted(&segment) {
            return;
        }

        let outcome = walk(base.path(), SEGMENT, "", Some("out")).await;

        assert_matches!(outcome, Err(ConfinementError::Io(_)));
    }

    async fn assert_link_inside_segment_is_followed(absolute: bool) {
        let (base, segment) = base_with("real");
        let destination = if absolute {
            segment.join("real")
        } else {
            PathBuf::from("real")
        };
        symlink(destination, segment.join("link")).expect("link");

        let resolved = walk(base.path(), SEGMENT, "link/new", None)
            .await
            .expect("in-segment link");

        assert_eq!(resolved, segment.join("real/new"));
        assert!(segment.join("real/new").is_dir());
    }

    #[tokio::test]
    async fn test_resolve_confined_dir_follows_relative_link_inside_segment() {
        assert_link_inside_segment_is_followed(false).await;
    }

    #[tokio::test]
    async fn test_resolve_confined_dir_follows_absolute_link_inside_segment() {
        assert_link_inside_segment_is_followed(true).await;
    }

    #[tokio::test]
    async fn test_resolve_confined_dir_walks_through_dir_without_read_permission() {
        let (base, segment) = base_with("sub");
        let _mode = Mode::set(segment.join("sub"), 0o300);

        let resolved = walk(base.path(), SEGMENT, "sub/new", None)
            .await
            .expect("searchable dir");

        assert_eq!(resolved, segment.join("sub/new"));
        assert!(resolved.is_dir());
    }

    /// `<base>/Srv/dir` and a link `<base>/Srv/link` to it, or `None` where case matters.
    fn differently_spelled(absolute: bool) -> Option<(TempDir, PathBuf)> {
        let base = TempDir::new().expect("temp dir");
        let segment = base.path().join("Srv");
        std::fs::create_dir_all(segment.join("dir")).expect("dir");
        if !ignores_case(base.path(), "srv") {
            eprintln!("skipped: the file system distinguishes case");
            return None;
        }
        let destination = if absolute {
            segment.canonicalize().expect("canonical").join("dir")
        } else {
            PathBuf::from("dir")
        };
        symlink(destination, segment.join("link")).expect("link");
        Some((base, segment))
    }

    #[tokio::test]
    async fn test_resolve_confined_dir_follows_link_when_segment_case_differs() {
        for absolute in [false, true] {
            let Some((base, segment)) = differently_spelled(absolute) else {
                return;
            };

            let held = resolve_confined_dir(base.path(), "srv", Path::new("link/new"))
                .await
                .expect("a link inside the segment");

            assert!(segment.join("dir/new").is_dir(), "absolute: {absolute}");
            assert!(held.path().is_dir());
        }
    }

    #[tokio::test]
    async fn test_resolve_confined_file_accepts_existing_dir_when_segment_case_differs() {
        let Some((base, segment)) = differently_spelled(false) else {
            return;
        };

        let target = resolve_confined_file(base.path(), "srv", Path::new("link"), name("out"))
            .await
            .expect("inside the segment");
        target.write(b"data").await.expect("write");

        assert_eq!(
            std::fs::read(segment.join("dir/out")).expect("out"),
            b"data"
        );
    }

    #[tokio::test]
    async fn test_resolve_confined_dir_refuses_leaving_link_when_segment_case_differs() {
        let Some((base, segment)) = differently_spelled(false) else {
            return;
        };
        std::fs::create_dir(base.path().join("outside")).expect("outside");
        symlink("../outside", segment.join("away")).expect("link");

        let outcome = walk(base.path(), "srv", "away/new", None).await;

        assert_matches!(outcome, Err(ConfinementError::Escape { .. }));
        assert!(!base.path().join("outside/new").exists());
    }
}
