//! Holdout of #912 and #913: held directories after further changes of the tree.

#![cfg(unix)]
#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::assert_matches;
use std::io::Write as _;
use std::os::unix::fs::{MetadataExt as _, symlink};
use std::path::{Path, PathBuf};

use mcp_execution_core::{
    ConfinementError, DirTarget, EntryName, FileTarget, HeldDir, resolve_confined_dir,
    resolve_confined_segment,
};
use tempfile::TempDir;

fn name(text: &str) -> EntryName {
    EntryName::new(text).expect("a plain name")
}

/// `base/server`, held, next to an `outside` directory.
struct Fixture {
    _root: TempDir,
    base: PathBuf,
    segment: PathBuf,
    moved: PathBuf,
    outside: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = TempDir::new().expect("temp dir");
        let top = root.path().canonicalize().expect("canonical");
        let base = top.join("base");
        let segment = base.join("server");
        let outside = top.join("outside");
        std::fs::create_dir_all(&segment).expect("segment");
        std::fs::create_dir(&outside).expect("outside");
        std::fs::write(outside.join("victim"), "outside").expect("victim");
        Self {
            moved: top.join("moved"),
            _root: root,
            base,
            segment,
            outside,
        }
    }

    async fn held(&self) -> HeldDir {
        resolve_confined_dir(&self.base, "server", Path::new(""))
            .await
            .expect("held segment")
    }

    /// Moves the segment aside and puts a link to `outside` at its path.
    fn exchange(&self) {
        std::fs::rename(&self.segment, &self.moved).expect("move aside");
        symlink(&self.outside, &self.segment).expect("link");
    }

    /// Nothing was added to, removed from or changed in `outside`.
    fn assert_outside_untouched(&self) {
        let entries: Vec<_> = std::fs::read_dir(&self.outside)
            .expect("outside")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(entries, ["victim"]);
        assert_eq!(
            std::fs::read_to_string(self.outside.join("victim")).expect("victim"),
            "outside"
        );
    }
}

const fn assert_debug_send_sync<T: std::fmt::Debug + Send + Sync>() {}

#[test]
fn held_types_are_debug_send_and_sync() {
    assert_debug_send_sync::<mcp_execution_core::HeldDir>();
    assert_debug_send_sync::<FileTarget>();
    assert_debug_send_sync::<mcp_execution_core::DirTarget>();
}

#[tokio::test]
async fn open_dir_of_a_held_directory_follows_the_directory_after_an_exchange() {
    let root = TempDir::new().expect("temp dir");
    let base = root.path().join("base");
    let outside = root.path().join("outside");
    let moved = root.path().join("moved");
    std::fs::create_dir_all(base.join("server/a/b")).expect("tree");
    std::fs::create_dir_all(outside.join("b")).expect("outside");
    let held = resolve_confined_dir(&base, "server", Path::new("a"))
        .await
        .expect("held");
    std::fs::rename(base.join("server/a"), &moved).expect("move aside");
    symlink(&outside, base.join("server/a")).expect("link");

    let child = held.open_dir(&name("b")).expect("child");
    child
        .open_write(&name("file"))
        .expect("open")
        .write_all(b"data")
        .expect("write");

    assert!(moved.join("b/file").is_file());
    assert!(!outside.join("b/file").exists());
}

#[tokio::test]
async fn write_after_the_walked_directory_was_removed_fails_without_writing_elsewhere() {
    let root = TempDir::new().expect("temp dir");
    let base = root.path().join("base");
    let outside = root.path().join("outside");
    std::fs::create_dir_all(base.join("server")).expect("tree");
    std::fs::create_dir(&outside).expect("outside");
    let target =
        mcp_execution_core::resolve_confined_file(&base, "server", Path::new(""), name("file"))
            .await
            .expect("target");
    std::fs::remove_dir(base.join("server")).expect("remove");
    symlink(&outside, base.join("server")).expect("link");

    let outcome = target.write(b"data").await;

    assert_matches!(outcome, Err(ConfinementError::Write(_)));
    assert_eq!(std::fs::read_dir(&outside).expect("outside").count(), 0);
}

#[tokio::test]
async fn segment_target_holds_the_base_when_the_base_path_changes() {
    let root = TempDir::new().expect("temp dir");
    let base = root.path().join("base");
    let moved = root.path().join("moved");
    let target = resolve_confined_segment(&base, "server")
        .await
        .expect("target");
    std::fs::rename(&base, &moved).expect("move aside");
    std::fs::create_dir(&base).expect("another base");

    target.dir().obtain_dir(target.name()).expect("segment");

    assert!(moved.join("server").is_dir());
    assert!(!base.join("server").exists());
}

#[test]
fn file_target_at_a_bare_name_uses_the_current_directory() {
    let target = FileTarget::at(Path::new("out-holdout")).expect("target");

    assert_eq!(target.path(), Path::new("out-holdout"));
}

#[tokio::test]
async fn test_held_dir_hard_link_after_exchange_stays_inside() {
    let fixture = Fixture::new();
    std::fs::write(fixture.segment.join("source"), "data").expect("source");
    let held = fixture.held().await;
    fixture.exchange();

    held.hard_link(&name("source"), &name("second"))
        .expect("hard link");

    assert_eq!(
        std::fs::metadata(fixture.moved.join("second"))
            .expect("second")
            .ino(),
        std::fs::metadata(fixture.moved.join("source"))
            .expect("source")
            .ino()
    );
    fixture.assert_outside_untouched();
}

#[tokio::test]
async fn test_held_dir_remove_file_after_exchange_removes_the_inside_file_only() {
    let fixture = Fixture::new();
    std::fs::write(fixture.segment.join("victim"), "inside").expect("inside");
    let held = fixture.held().await;
    fixture.exchange();

    held.remove_file(&name("victim")).expect("remove");

    assert!(!fixture.moved.join("victim").exists());
    fixture.assert_outside_untouched();
}

#[tokio::test]
async fn test_held_dir_open_dir_refuses_links_gaps_and_files() {
    let fixture = Fixture::new();
    std::fs::write(fixture.segment.join("file"), "").expect("file");
    symlink(&fixture.outside, fixture.segment.join("link")).expect("link");
    let held = fixture.held().await;

    for gap in ["link", "absent"] {
        assert_matches!(
            held.open_dir(&name(gap)),
            Err(ConfinementError::Escape { .. }),
            "{gap}"
        );
    }
    assert_matches!(
        held.open_dir(&name("file")),
        Err(ConfinementError::NotADirectory { .. })
    );
    assert_matches!(
        held.obtain_dir(&name("link")),
        Err(ConfinementError::Escape { .. })
    );
    fixture.assert_outside_untouched();
}

#[tokio::test]
async fn test_held_dir_rename_of_a_directory_onto_a_link_fails() {
    let fixture = Fixture::new();
    std::fs::create_dir(fixture.segment.join("dir")).expect("dir");
    symlink(&fixture.outside, fixture.segment.join("link")).expect("link");
    let held = fixture.held().await;

    assert!(held.rename(&name("dir"), &name("link")).is_err());
    assert!(fixture.segment.join("dir").is_dir());
    fixture.assert_outside_untouched();
}

#[tokio::test]
async fn test_resolve_confined_segment_refuses_what_is_not_a_directory() {
    let fixture = Fixture::new();
    symlink(&fixture.outside, fixture.base.join("linked")).expect("link");
    std::fs::write(fixture.base.join("file"), "").expect("file");
    let resolve = |segment: &'static str| resolve_confined_segment(&fixture.base, segment);

    assert_matches!(
        resolve("linked").await,
        Err(ConfinementError::SegmentIsSymlink { .. })
    );
    assert_matches!(
        resolve("file").await,
        Err(ConfinementError::NotADirectory { .. })
    );
    assert_matches!(
        resolve("a/b").await,
        Err(ConfinementError::InvalidSegment { .. })
    );
}

#[test]
fn test_file_target_and_dir_target_at_without_a_file_name_are_invalid_input() {
    for path in ["/", "..", "a/.."] {
        let file = FileTarget::at(Path::new(path)).expect_err(path);
        let dir = DirTarget::at(Path::new(path)).expect_err(path);

        assert_eq!(file.kind(), std::io::ErrorKind::InvalidInput, "{path}");
        assert_eq!(dir.kind(), std::io::ErrorKind::InvalidInput, "{path}");
    }
}
