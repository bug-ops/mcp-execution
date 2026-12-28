//! Holdout tests of the depth bound (#935): the parallel export, and a target that already exists.

use mcp_execution_files::{FilesBuilder, FilesError, FilesResourceKind};
use tempfile::TempDir;

#[test]
fn test_export_too_deep_leaves_the_previous_target_in_place() {
    let root = TempDir::new().expect("temp dir");
    let target = root.path().join("server");
    FilesBuilder::new()
        .add_file("/index.ts", "old")
        .build()
        .expect("package")
        .export_to_filesystem(&target)
        .expect("first export");
    let deep = FilesBuilder::new()
        .add_file("/index.ts", "new")
        .add_file(format!("/{}tool.ts", "d/".repeat(65)), "new")
        .build()
        .expect("package");

    let outcome = deep.export_to_filesystem(&target);

    assert!(matches!(
        outcome,
        Err(FilesError::ResourceLimitExceeded {
            resource: FilesResourceKind::ExportDepth,
            ..
        })
    ));
    assert_eq!(
        std::fs::read_to_string(target.join("index.ts")).expect("index"),
        "old"
    );
    assert_eq!(std::fs::read_dir(root.path()).expect("parent").count(), 1);
}

#[cfg(feature = "parallel")]
#[test]
fn test_export_parallel_too_deep_is_refused_before_staging() {
    let root = TempDir::new().expect("temp dir");
    let deep = FilesBuilder::new()
        .add_file(format!("/{}tool.ts", "d/".repeat(65)), "new")
        .build()
        .expect("package");

    let outcome = deep.export_to_filesystem_parallel(root.path().join("server"));

    assert!(matches!(
        outcome,
        Err(FilesError::ResourceLimitExceeded {
            resource: FilesResourceKind::ExportDepth,
            ..
        })
    ));
    assert_eq!(std::fs::read_dir(root.path()).expect("parent").count(), 0);
}
