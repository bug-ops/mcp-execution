//! Acceptance tests of `FileSystem::export_to_target` (#912): the export stays in the held parent
//! of its target and leaves the file modes as they were.

#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::path::{Path, PathBuf};

use mcp_execution_core::DirTarget;
use mcp_execution_files::{ExportOptions, FileSystem, FilesBuilder};
use tempfile::TempDir;

fn package(content: &str) -> FileSystem {
    FilesBuilder::new()
        .add_file("/index.ts", content)
        .add_file("/nested/deep/tool.ts", content)
        .build()
        .expect("package")
}

/// `top/servers`, the parent of the export target.
fn servers_dir() -> (TempDir, PathBuf, PathBuf) {
    let root = TempDir::new().expect("temp dir");
    let top = root.path().canonicalize().expect("canonical");
    let servers = top.join("servers");
    std::fs::create_dir(&servers).expect("servers");
    (root, top, servers)
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("exported file")
}

#[test]
fn test_export_to_target_publishes_and_then_replaces_the_target() {
    let (_root, _top, servers) = servers_dir();
    let output = servers.join("server");

    for content in ["first", "second"] {
        let target = DirTarget::at(&output).expect("target");
        package(content)
            .export_to_target(&target, &ExportOptions::default())
            .expect("export");

        assert_eq!(read(&output.join("index.ts")), content);
        assert_eq!(read(&output.join("nested/deep/tool.ts")), content);
    }
    let left: Vec<_> = std::fs::read_dir(&servers)
        .expect("servers")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(
        left,
        ["server"],
        "no staging or displaced directory is left"
    );
}

#[test]
fn test_export_to_target_succeeds_while_another_handle_holds_the_parent() {
    let (_root, _top, servers) = servers_dir();
    let output = servers.join("server");
    package("old")
        .export_to_target(
            &DirTarget::at(&output).expect("first"),
            &ExportOptions::default(),
        )
        .expect("first export");
    let other = DirTarget::at(&output).expect("other holder");

    let target = DirTarget::at(&output).expect("target");
    package("new")
        .export_to_target(&target, &ExportOptions::default())
        .expect("export");

    assert_eq!(read(&output.join("index.ts")), "new");
    drop(other);
}

/// The servers directory is exchanged for a link after the target was taken: nothing is exported
/// into the link's target, and the previous package is whole, old or new.
#[cfg(unix)]
#[test]
fn test_export_to_target_after_parent_exchange_exports_nothing_outside() {
    let (_root, top, servers) = servers_dir();
    let output = servers.join("server");
    package("old")
        .export_to_target(
            &DirTarget::at(&output).expect("first"),
            &ExportOptions::default(),
        )
        .expect("first export");
    let target = DirTarget::at(&output).expect("target");
    let moved = top.join("moved");
    let outside = top.join("outside");
    std::fs::create_dir_all(outside.join("server")).expect("outside");
    std::fs::write(outside.join("server/index.ts"), "victim").expect("victim");
    std::fs::rename(&servers, &moved).expect("move aside");
    std::os::unix::fs::symlink(&outside, &servers).expect("link");

    let outcome = package("new").export_to_target(&target, &ExportOptions::default());

    assert_eq!(read(&outside.join("server/index.ts")), "victim");
    assert!(!outside.join("server/nested").exists());
    let entries = std::fs::read_dir(&outside).expect("outside").count();
    assert_eq!(entries, 1, "nothing is left in the link's target");
    let expected = if outcome.is_ok() { "new" } else { "old" };
    assert_eq!(read(&moved.join("server/index.ts")), expected);
}

/// Staged files get the mode of an ordinary new file, as before the export used handles.
#[cfg(unix)]
#[test]
fn test_export_to_target_leaves_file_modes_to_the_umask() {
    use std::os::unix::fs::MetadataExt as _;

    let (_root, top, servers) = servers_dir();
    let reference = top.join("reference");
    std::fs::write(&reference, "").expect("reference");
    let output = servers.join("server");

    package("x")
        .export_to_target(
            &DirTarget::at(&output).expect("target"),
            &ExportOptions::default(),
        )
        .expect("export");

    let mode = |path: &Path| std::fs::metadata(path).expect("metadata").mode() & 0o777;
    assert_eq!(mode(&output.join("index.ts")), mode(&reference));
    assert_eq!(mode(&output.join("nested/deep/tool.ts")), mode(&reference));
}
