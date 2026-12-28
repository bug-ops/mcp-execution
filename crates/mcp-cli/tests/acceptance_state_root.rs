//! Acceptance tests of #925: every writer under the state root treats it as `server approve` does.
//! A linked root or level is refused before anything is written or pruned, and a loose root is
//! tightened.

#![cfg(all(feature = "test-fixtures", unix))]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};

use common::{Sandbox, require_node, seed_file};

const OLD: u64 = 60 * 60 * 24 * 60;

/// Every entry below `dir`, with the mode and, for a file, the content.
fn listing(dir: &Path) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
    let mut found = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(at) = pending.pop() {
        let meta = std::fs::symlink_metadata(&at).unwrap();
        let content = if meta.is_dir() {
            pending.extend(
                std::fs::read_dir(&at)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
            Vec::new()
        } else {
            std::fs::read(&at).unwrap()
        };
        found.insert(at, (meta.permissions().mode() & 0o777, content));
    }
    found
}

/// A 0755 directory that holds old entries of every kind the runner prunes.
fn victim(sb: &Sandbox) -> PathBuf {
    let victim = sb.root.join("victim");
    for sub in ["runs/0123456789abcdef", "journals", "spill", "probe"] {
        std::fs::create_dir_all(victim.join(sub)).unwrap();
    }
    for (dir, file) in [
        ("runs/0123456789abcdef", "script.mts"),
        ("journals", "old.jsonl"),
        ("spill", "old.txt"),
    ] {
        seed_file(&victim.join(dir), file, 4, OLD);
    }
    common::back_date(&victim.join("runs/0123456789abcdef"), OLD);
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o755)).unwrap();
    victim
}

fn link_at(path: &Path, target: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    symlink(target, path).unwrap();
}

#[test]
fn run_refuses_a_symlinked_state_root_and_leaves_its_target_unchanged() {
    if !require_node("run_refuses_a_symlinked_state_root_and_leaves_its_target_unchanged") {
        return;
    }
    let sb = Sandbox::new();
    let victim = victim(&sb);
    link_at(&sb.state_root(), &victim);
    let script = sb.script("ok.mts", "console.log('ok');\n");
    let before = listing(&victim);

    let out = sb.run_script(&script, &[]);

    assert_ne!(out.code, Some(0), "{out:?}");
    assert_eq!(listing(&victim), before, "nothing written, nothing deleted");
}

#[test]
fn run_prunes_and_writes_nothing_through_a_linked_runs_directory() {
    if !require_node("run_prunes_and_writes_nothing_through_a_linked_runs_directory") {
        return;
    }
    let sb = Sandbox::new();
    let victim = victim(&sb);
    let target = victim.join("runs");
    link_at(&sb.state_root().join("runs"), &target);
    let script = sb.script("ok.mts", "console.log('ok');\n");
    let before = listing(&target);

    let _ = sb.run_script(&script, &[]);

    assert_eq!(listing(&target), before);
}

#[test]
fn run_tightens_a_world_readable_state_root() {
    if !require_node("run_tightens_a_world_readable_state_root") {
        return;
    }
    let sb = Sandbox::new();
    std::fs::create_dir_all(sb.state_root()).unwrap();
    std::fs::set_permissions(sb.state_root(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let script = sb.script("ok.mts", "console.log('ok');\n");

    let out = sb.run_script(&script, &[]);

    assert_eq!(out.code, Some(0), "{out:?}");
    let mode = std::fs::metadata(sb.state_root())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);
}
