//! Holdout of #912: a linked export target, and the unchanged refusal of a bare relative one.

#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::assert_matches;

use mcp_execution_files::{FilesBuilder, FilesError};

fn package() -> mcp_execution_files::FileSystem {
    FilesBuilder::new()
        .add_file("/index.ts", "new")
        .build()
        .expect("package")
}

#[cfg(unix)]
#[test]
fn export_to_target_over_a_link_leaves_the_link_target_unchanged() {
    use mcp_execution_core::DirTarget;
    use mcp_execution_files::ExportOptions;

    let root = tempfile::tempdir().expect("temp dir");
    let outside = root.path().join("outside");
    std::fs::create_dir(&outside).expect("outside");
    std::fs::write(outside.join("index.ts"), "victim").expect("victim");
    let output = root.path().join("server");
    std::os::unix::fs::symlink(&outside, &output).expect("link");
    let target = DirTarget::at(&output).expect("target");

    let _ = package().export_to_target(&target, &ExportOptions::default());

    assert_eq!(
        std::fs::read_to_string(outside.join("index.ts")).expect("victim"),
        "victim"
    );
    assert_eq!(std::fs::read_dir(&outside).expect("outside").count(), 1);
}

#[test]
fn export_to_filesystem_of_a_bare_relative_name_is_still_file_not_found() {
    let outcome = package().export_to_filesystem("out-holdout-bare");

    assert_matches!(outcome, Err(FilesError::FileNotFound { .. }));
}
