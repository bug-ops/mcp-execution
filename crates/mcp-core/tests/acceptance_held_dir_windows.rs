//! Acceptance tests of the pinned walk on Windows (#913): a held directory and each held ancestor
//! below the base cannot be exchanged while the handle lives.

#![cfg(windows)]
#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::assert_matches;
use std::path::{Path, PathBuf};
use std::process::Command;

use mcp_execution_core::{ConfinementError, EntryKind, EntryName, HeldDir, resolve_confined_dir};
use tempfile::TempDir;

fn name(text: &str) -> EntryName {
    EntryName::new(text).expect("a plain name")
}

/// `base/server/a/b`, held.
async fn held_chain() -> (TempDir, PathBuf, HeldDir) {
    let base = TempDir::new().expect("temp dir");
    let segment = base.path().join("server");
    let held = resolve_confined_dir(base.path(), "server", Path::new("a/b"))
        .await
        .expect("held chain");
    (base, segment, held)
}

/// A junction needs no privilege, so a failure here is a failure of the test.
fn junction(link: &Path, target: &Path) {
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .expect("cmd");
    assert!(status.success(), "mklink /J failed");
}

#[tokio::test]
async fn test_held_dir_and_its_ancestors_cannot_be_renamed_or_removed_until_dropped() {
    let (_base, segment, held) = held_chain().await;
    let chain = [segment.join("a/b"), segment.join("a"), segment.clone()];

    for directory in &chain {
        let aside = directory.with_extension("aside");
        assert!(std::fs::rename(directory, &aside).is_err(), "{directory:?}");
    }
    assert!(std::fs::remove_dir(&chain[0]).is_err());
    drop(held);

    for directory in &chain {
        let aside = directory.with_extension("aside");
        std::fs::rename(directory, &aside).expect("free after the drop");
        std::fs::rename(&aside, directory).expect("back");
    }
    std::fs::remove_dir(&chain[0]).expect("removable after the drop");
}

#[tokio::test]
async fn test_held_dir_entry_and_open_dir_treat_a_junction_as_a_link() {
    let (base, segment, held) = held_chain().await;
    let outside = base.path().join("outside");
    std::fs::create_dir(&outside).expect("outside");
    // `cmd` reads a forward slash as the start of a switch.
    junction(&segment.join("a").join("b").join("junction"), &outside);

    assert_matches!(held.entry(&name("junction")), Ok(Some(EntryKind::Link)));
    assert_matches!(
        held.open_dir(&name("junction")),
        Err(ConfinementError::Escape { .. })
    );
}

#[tokio::test]
async fn test_held_dir_entry_reports_a_symlink_as_a_link() {
    let (base, segment, held) = held_chain().await;
    if std::os::windows::fs::symlink_dir(base.path(), segment.join("a/b/link")).is_err() {
        eprintln!("skipped: creating a symlink needs a privilege");
        return;
    }

    assert_matches!(held.entry(&name("link")), Ok(Some(EntryKind::Link)));
}

#[tokio::test]
async fn test_held_dir_creates_renames_and_links_inside_itself() {
    let (_base, segment, held) = held_chain().await;
    let directory = segment.join("a/b");

    drop(held.create_new(&name("first")).expect("create"));
    held.rename(&name("first"), &name("second"))
        .expect("rename");
    held.hard_link(&name("second"), &name("third"))
        .expect("link");
    let child = held.obtain_dir(&name("child")).expect("child");
    held.publish_dir(child, &name("child"), &name("published"))
        .expect("publish");

    assert!(directory.join("second").is_file());
    assert!(directory.join("third").is_file());
    assert!(directory.join("published").is_dir());
}
