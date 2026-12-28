//! Holdout of #912: a link planted at `SKILL.md` after the resolution is not written through.

#![cfg(unix)]

use mcp_execution_core::ServerSlug;
use mcp_execution_skill::resolve_skill_output_path;

#[tokio::test]
async fn link_planted_after_resolution_is_not_written_through() {
    let root = tempfile::tempdir().expect("temp dir");
    let victim = root.path().join("victim");
    std::fs::write(&victim, "kept").expect("victim");
    let base = root.path().join("skills");
    let server = ServerSlug::new("acme").expect("slug");
    let target = resolve_skill_output_path(&base, &server, None)
        .await
        .expect("target");
    std::os::unix::fs::symlink(&victim, target.path()).expect("link");

    let outcome = target.write(b"data").await;

    assert!(outcome.is_err());
    assert_eq!(std::fs::read_to_string(victim).expect("victim"), "kept");
}
