//! Acceptance tests of exports of one target that are not serialized (#933): every call succeeds,
//! nothing is left beside the target, and the policy check never fails on an exchanged target.

#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use mcp_execution_files::{ExportOptions, FileSystem, FilesBuilder, ReplacePolicy};
use tempfile::TempDir;

const EXPORTS: usize = 300;
const CHECKS: usize = 20_000;
const CHILD_TARGET: &str = "ACCEPTANCE_EXPORT_CHILD_TARGET";

/// A package that `ReplacePolicy::GeneratedPackageOnly` accepts as a replaceable one.
fn package(content: &str) -> FileSystem {
    FilesBuilder::new()
        .add_file("/index.ts", content)
        .add_file("/_meta.json", r#"{"schema_version":999}"#)
        .add_file("/_runtime/mcp-bridge.ts", content)
        .build()
        .expect("package")
}

fn export(files: &FileSystem, target: &Path) -> mcp_execution_files::Result<()> {
    let options = ExportOptions::default().with_replace_policy(ReplacePolicy::GeneratedPackageOnly);
    files.export_to_filesystem_with_options(target, &options)
}

fn export_repeatedly(content: &str, target: &Path) {
    let files = package(content);
    let failures: Vec<String> = (0..EXPORTS)
        .filter_map(|_| export(&files, target).err())
        .map(|error| format!("{error:?}"))
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {EXPORTS} exports failed, the first: {}",
        failures.len(),
        failures[0]
    );
}

fn assert_one_complete_package(servers: &Path) {
    let left: Vec<_> = std::fs::read_dir(servers)
        .expect("servers")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(left, ["server"]);
    let target = servers.join("server");
    let index = std::fs::read_to_string(target.join("index.ts")).expect("index");
    let bridge = std::fs::read_to_string(target.join("_runtime/mcp-bridge.ts")).expect("bridge");
    assert_eq!(index, bridge, "the files are of one export");
}

fn servers_dir() -> (TempDir, PathBuf) {
    let root = TempDir::new().expect("temp dir");
    let servers = root.path().canonicalize().expect("canonical");
    (root, servers)
}

#[test]
fn test_export_same_target_from_two_threads_always_succeeds() {
    let (_root, servers) = servers_dir();
    let target = servers.join("server");

    std::thread::scope(|scope| {
        for content in ["first", "second"] {
            let target = &target;
            scope.spawn(move || export_repeatedly(content, target));
        }
    });

    assert_one_complete_package(&servers);
}

/// The body of one of the two processes; does nothing in an ordinary test run.
#[test]
fn concurrent_export_child() {
    if let Some(target) = std::env::var_os(CHILD_TARGET) {
        export_repeatedly(&std::process::id().to_string(), Path::new(&target));
    }
}

#[test]
fn test_export_same_target_from_two_processes_always_succeeds() {
    let (_root, servers) = servers_dir();
    let target = servers.join("server");
    let spawn = || {
        Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", "concurrent_export_child", "--nocapture"])
            .env(CHILD_TARGET, &target)
            .spawn()
            .expect("child")
    };

    let children = [spawn(), spawn()];

    for mut child in children {
        assert!(child.wait().expect("child").success());
    }
    assert_one_complete_package(&servers);
}

#[test]
fn test_replace_policy_check_beside_exports_never_fails() {
    let (_root, servers) = servers_dir();
    let target = servers.join("server");
    let files = package("content");
    export(&files, &target).expect("first export");
    let done = AtomicBool::new(false);

    let failures: Vec<String> = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                export(&files, &target).expect("a single exporter");
            }
        });
        let failures = (0..CHECKS)
            .filter_map(|_| ReplacePolicy::GeneratedPackageOnly.check(&target).err())
            .map(|error| format!("{error:?}"))
            .collect();
        done.store(true, Ordering::Relaxed);
        failures
    });

    assert!(
        failures.is_empty(),
        "{} of {CHECKS} checks failed, the first: {}",
        failures.len(),
        failures[0]
    );
}

#[test]
fn test_replace_policy_check_refuses_a_hand_written_directory() {
    let (_root, servers) = servers_dir();
    std::fs::write(servers.join("notes.txt"), "mine").expect("content");

    let outcome = ReplacePolicy::GeneratedPackageOnly.check(&servers);

    assert!(matches!(
        outcome,
        Err(mcp_execution_files::FilesError::NotAGeneratedPackage { .. })
    ));
}
