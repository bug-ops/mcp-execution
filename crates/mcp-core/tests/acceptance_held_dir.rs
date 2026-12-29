//! Acceptance tests of the held directory API (#912): after the walk, writes, creates, links and
//! renames act in the directory that was checked, also when a link takes its old path.

#![cfg(unix)]
#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::assert_matches;
use std::io::Write as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};

use mcp_execution_core::{
    ConfinementError, DirTarget, EntryKind, EntryName, FileTarget, HeldDir, resolve_confined_dir,
    resolve_confined_file, resolve_confined_segment,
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

#[tokio::test]
async fn test_file_target_write_after_exchange_writes_into_the_checked_directory() {
    let fixture = Fixture::new();
    let target = resolve_confined_file(&fixture.base, "server", Path::new(""), name("victim"))
        .await
        .expect("target");
    fixture.exchange();

    target.write(b"data").await.expect("write");

    assert_eq!(
        std::fs::read(fixture.moved.join("victim")).expect("moved"),
        b"data"
    );
    fixture.assert_outside_untouched();
}

#[tokio::test]
async fn test_held_dir_create_new_and_rename_after_exchange_stay_inside() {
    let fixture = Fixture::new();
    let held = fixture.held().await;
    fixture.exchange();

    let mut staged = held.create_new(&name("staged")).expect("create");
    staged.write_all(b"data").expect("write");
    drop(staged);
    held.rename(&name("staged"), &name("victim"))
        .expect("rename");

    assert_eq!(
        std::fs::read(fixture.moved.join("victim")).expect("moved"),
        b"data"
    );
    assert!(!fixture.moved.join("staged").exists());
    fixture.assert_outside_untouched();
}

#[tokio::test]
async fn test_held_dir_publish_dir_exchanged_staging_fails_and_renames_nothing() {
    let fixture = Fixture::new();
    let held = fixture.held().await;
    let child = held.obtain_dir(&name("staging")).expect("staging");
    let staging = fixture.segment.join("staging");
    std::fs::rename(&staging, &fixture.moved).expect("move aside");
    symlink(&fixture.outside, &staging).expect("link");

    let outcome = held.publish_dir(child, &name("staging"), &name("published"));

    assert!(outcome.is_err());
    assert!(
        fixture
            .segment
            .join("published")
            .symlink_metadata()
            .is_err()
    );
    assert!(
        staging
            .symlink_metadata()
            .expect("still there")
            .is_symlink()
    );
    fixture.assert_outside_untouched();
}

#[tokio::test]
async fn test_held_dir_publish_dir_renames_the_staged_directory() {
    let fixture = Fixture::new();
    let held = fixture.held().await;
    let child = held.obtain_dir(&name("staging")).expect("staging");
    drop(child.create_new(&name("file")).expect("file"));

    held.publish_dir(child, &name("staging"), &name("published"))
        .expect("publish");

    assert!(fixture.segment.join("published/file").is_file());
    assert!(!fixture.segment.join("staging").exists());
}

#[tokio::test]
async fn test_held_dir_entry_reports_the_kind_without_following() {
    let fixture = Fixture::new();
    std::fs::create_dir(fixture.segment.join("dir")).expect("dir");
    std::fs::write(fixture.segment.join("file"), "").expect("file");
    symlink(&fixture.outside, fixture.segment.join("link")).expect("link");
    let held = fixture.held().await;

    let kind = |entry: &str| held.entry(&name(entry)).expect("entry");

    assert_matches!(kind("dir"), Some(EntryKind::Dir));
    assert_matches!(kind("link"), Some(EntryKind::Link));
    assert_matches!(kind("file"), Some(EntryKind::Other));
    assert_matches!(kind("absent"), None);
}

#[tokio::test]
async fn test_held_dir_open_write_refuses_a_link_at_the_name() {
    let fixture = Fixture::new();
    symlink(fixture.outside.join("victim"), fixture.segment.join("link")).expect("link");
    let held = fixture.held().await;

    assert!(held.open_write(&name("link")).is_err());
    fixture.assert_outside_untouched();
}

#[tokio::test]
async fn test_held_dir_open_write_truncates_and_keeps_the_mode() {
    let fixture = Fixture::new();
    let file = fixture.segment.join("file");
    std::fs::write(&file, "long old content").expect("file");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).expect("mode");
    let held = fixture.held().await;

    held.open_write(&name("file"))
        .expect("open")
        .write_all(b"new")
        .expect("write");

    assert_eq!(std::fs::read(&file).expect("read"), b"new");
    assert_eq!(
        std::fs::metadata(&file).expect("meta").mode() & 0o777,
        0o640
    );
}

#[tokio::test]
async fn test_held_dir_create_new_refuses_any_existing_entry_and_gives_0600() {
    let fixture = Fixture::new();
    std::fs::write(fixture.segment.join("file"), "kept").expect("file");
    symlink("missing", fixture.segment.join("dangling")).expect("link");
    let held = fixture.held().await;

    for taken in ["file", "dangling"] {
        let error = held.create_new(&name(taken)).expect_err(taken);
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists, "{taken}");
    }
    drop(held.create_new(&name("fresh")).expect("fresh"));

    assert_eq!(
        std::fs::metadata(fixture.segment.join("fresh"))
            .expect("meta")
            .mode()
            & 0o077,
        0
    );
    assert!(!fixture.segment.join("missing").exists());
}

#[tokio::test]
async fn test_held_dir_rename_replaces_a_link_and_not_its_target() {
    let fixture = Fixture::new();
    std::fs::write(fixture.segment.join("new"), "new").expect("new");
    symlink(fixture.outside.join("victim"), fixture.segment.join("link")).expect("link");
    let held = fixture.held().await;

    held.rename(&name("new"), &name("link")).expect("rename");

    let meta = fixture
        .segment
        .join("link")
        .symlink_metadata()
        .expect("meta");
    assert!(meta.is_file());
    fixture.assert_outside_untouched();
}

#[tokio::test]
async fn test_file_target_write_refuses_a_link_planted_after_the_walk() {
    let fixture = Fixture::new();
    let target = resolve_confined_file(&fixture.base, "server", Path::new(""), name("late"))
        .await
        .expect("target");
    symlink(fixture.outside.join("victim"), fixture.segment.join("late")).expect("link");

    let outcome = target.write(b"data").await;

    assert_matches!(outcome, Err(ConfinementError::Write(_)));
    fixture.assert_outside_untouched();
}

#[tokio::test]
async fn test_resolve_confined_file_refuses_a_link_or_a_directory_at_the_name() {
    let fixture = Fixture::new();
    std::fs::create_dir(fixture.segment.join("dir")).expect("dir");
    symlink(fixture.outside.join("victim"), fixture.segment.join("link")).expect("link");
    let resolve =
        |entry: &str| resolve_confined_file(&fixture.base, "server", Path::new(""), name(entry));

    assert_matches!(resolve("link").await, Err(ConfinementError::Escape { .. }));
    assert_matches!(
        resolve("dir").await,
        Err(ConfinementError::WrongTargetKind { .. })
    );
    resolve("absent").await.expect("an absent name");
    assert!(
        !fixture.segment.join("absent").exists(),
        "nothing is created"
    );
}

#[tokio::test]
async fn test_resolve_confined_segment_creates_the_base_but_not_the_segment() {
    let root = TempDir::new().expect("temp dir");
    let base = root.path().join("base");

    let target = resolve_confined_segment(&base, "server")
        .await
        .expect("target");

    assert!(base.is_dir());
    assert!(!base.join("server").exists());
    assert_eq!(target.path(), base.join("server"));
    assert_eq!(target.name(), &name("server"));
}

#[test]
fn test_file_target_at_returns_the_given_spelling_and_follows_parent_links() {
    let fixture = Fixture::new();
    let alias = fixture.base.join("alias");
    symlink(&fixture.segment, &alias).expect("link");
    let spelled = alias.join("file");

    let target = FileTarget::at(&spelled).expect("target");

    assert_eq!(target.path(), spelled);
    assert_eq!(target.name(), &name("file"));
    assert_matches!(target.dir().entry(&name("file")), Ok(None));
}

#[test]
fn test_dir_target_at_keeps_the_given_path() {
    let fixture = Fixture::new();

    let target = DirTarget::at(&fixture.segment).expect("target");

    assert_eq!(target.path(), fixture.segment);
    assert_eq!(target.name(), &name("server"));
}
