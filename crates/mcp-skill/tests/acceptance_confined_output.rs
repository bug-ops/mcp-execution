//! Acceptance tests of `resolve_skill_output_path` returning a held `FileTarget` (#912).

#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

#[cfg(unix)]
use std::path::Path;

use mcp_execution_core::ServerSlug;
use mcp_execution_skill::resolve_skill_output_path;
use tempfile::TempDir;

fn server() -> ServerSlug {
    ServerSlug::new("acme").expect("slug")
}

#[tokio::test]
async fn test_resolve_skill_output_path_default_target_writes_skill_md() {
    let base = TempDir::new().expect("temp dir");

    let target = resolve_skill_output_path(base.path(), &server(), None)
        .await
        .expect("target");
    let path = target.path();
    target.write(b"skill").await.expect("write");

    assert!(path.ends_with("acme/SKILL.md"), "{path:?}");
    assert_eq!(std::fs::read(path).expect("written"), b"skill");
}

#[cfg(unix)]
#[tokio::test]
async fn test_resolve_skill_output_path_exchanged_directory_takes_no_write() {
    let root = TempDir::new().expect("temp dir");
    let top = root.path().canonicalize().expect("canonical");
    let base = top.join("skills");
    let outside = top.join("outside");
    let moved = top.join("moved");
    std::fs::create_dir_all(&base).expect("base");
    std::fs::create_dir(&outside).expect("outside");
    let target = resolve_skill_output_path(&base, &server(), Some(Path::new("sub/SKILL.md")))
        .await
        .expect("target");
    let parent = base.join("acme/sub");
    std::fs::rename(&parent, &moved).expect("move aside");
    std::os::unix::fs::symlink(&outside, &parent).expect("link");

    target.write(b"skill").await.expect("write");

    assert_eq!(
        std::fs::read(moved.join("SKILL.md")).expect("moved"),
        b"skill"
    );
    assert_eq!(std::fs::read_dir(&outside).expect("outside").count(), 0);
}
