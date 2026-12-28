//! Acceptance tests of an `output_path` spelled as a directory (#939).

#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::path::Path;

use mcp_execution_core::ServerSlug;
use mcp_execution_skill::{OutputPathError, resolve_skill_output_path};
use tempfile::TempDir;

fn server() -> ServerSlug {
    ServerSlug::new("acme").expect("slug")
}

async fn assert_refused(spelling: &str) {
    let base = TempDir::new().expect("temp dir");

    let outcome =
        resolve_skill_output_path(base.path(), &server(), Some(Path::new(spelling))).await;

    assert!(
        matches!(outcome, Err(OutputPathError::InvalidPath { .. })),
        "{spelling:?}: {outcome:?}"
    );
    assert_eq!(
        std::fs::read_dir(base.path()).expect("base").count(),
        0,
        "{spelling:?} creates nothing"
    );
}

#[tokio::test]
async fn test_resolve_skill_output_path_trailing_separator_is_refused() {
    assert_refused("notes/").await;
}

#[tokio::test]
async fn test_resolve_skill_output_path_trailing_dot_is_refused() {
    assert_refused("notes/.").await;
}

#[cfg(windows)]
#[tokio::test]
async fn test_resolve_skill_output_path_trailing_backslash_is_refused() {
    assert_refused("notes\\").await;
}

#[tokio::test]
async fn test_resolve_skill_output_path_file_spellings_are_accepted() {
    for spelling in ["notes", "a/b.md", "./a.md"] {
        let base = TempDir::new().expect("temp dir");

        let outcome =
            resolve_skill_output_path(base.path(), &server(), Some(Path::new(spelling))).await;

        assert!(outcome.is_ok(), "{spelling:?}: {outcome:?}");
    }
}
