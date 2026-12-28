//! Acceptance tests of the depth bound of an export (#935).

#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use mcp_execution_files::{FileSystem, FilesBuilder, FilesError, FilesResourceKind};
use tempfile::TempDir;

const MAX_DEPTH: usize = 64;

/// One file `depth` directories below the target.
fn nested(depth: usize) -> FileSystem {
    let path = format!("/{}tool.ts", "d/".repeat(depth));
    FilesBuilder::new()
        .add_file(path.as_str(), "content")
        .build()
        .expect("package")
}

fn assert_too_deep(outcome: &mcp_execution_files::Result<()>) {
    assert!(
        matches!(
            outcome,
            Err(FilesError::ResourceLimitExceeded {
                resource: FilesResourceKind::ExportDepth,
                actual: 65,
                limit: MAX_DEPTH,
            })
        ),
        "{outcome:?}"
    );
}

#[test]
fn test_export_at_the_depth_bound_succeeds() {
    let root = TempDir::new().expect("temp dir");
    let target = root.path().join("server");

    nested(MAX_DEPTH)
        .export_to_filesystem(&target)
        .expect("export");

    let file = target.join(format!("{}tool.ts", "d/".repeat(MAX_DEPTH)));
    assert!(file.is_file());
}

#[test]
fn test_export_above_the_depth_bound_is_refused_before_staging() {
    let root = TempDir::new().expect("temp dir");

    assert_too_deep(&nested(MAX_DEPTH + 1).export_to_filesystem(root.path().join("server")));

    assert_eq!(std::fs::read_dir(root.path()).expect("parent").count(), 0);
}
