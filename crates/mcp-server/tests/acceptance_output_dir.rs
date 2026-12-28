//! Acceptance tests of `resolve_output_dir` returning a `DirTarget` (#912, #913): it creates no
//! server directory, and resolving never gets in the way of an export of the same server.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mcp_execution_files::{ExportOptions, FilesBuilder};
use mcp_execution_server::resolve_output_dir;
use tempfile::TempDir;

#[tokio::test]
async fn test_resolve_output_dir_creates_the_base_but_no_server_directory() {
    let root = TempDir::new().expect("temp dir");
    let base = root.path().join("servers");

    let target = resolve_output_dir(&base, "acme").await.expect("target");

    assert_eq!(target.path(), base.join("acme"));
    assert!(base.is_dir());
    assert!(!base.join("acme").exists(), "an empty directory was left");
}

#[cfg(unix)]
#[tokio::test]
async fn test_resolve_output_dir_refuses_a_linked_server_directory() {
    let root = TempDir::new().expect("temp dir");
    let base = root.path().join("servers");
    let outside = root.path().join("outside");
    std::fs::create_dir_all(&base).expect("base");
    std::fs::create_dir(&outside).expect("outside");
    std::os::unix::fs::symlink(&outside, base.join("acme")).expect("link");

    let error = resolve_output_dir(&base, "acme")
        .await
        .expect_err("a link is refused");

    assert!(error.to_string().contains("symlink"), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_resolve_output_dir_never_fails_an_export_of_the_same_server() {
    let root = TempDir::new().expect("temp dir");
    let base = root.path().join("servers");
    let files = FilesBuilder::new()
        .add_file("/index.ts", "export {};")
        .build()
        .expect("package");
    let first = resolve_output_dir(&base, "acme").await.expect("target");
    files
        .export_to_target(&first, &ExportOptions::default())
        .expect("first export");
    drop(first);

    let stop = Arc::new(AtomicBool::new(false));
    let looker = tokio::spawn({
        let (base, stop) = (base.clone(), Arc::clone(&stop));
        async move {
            while !stop.load(Ordering::Relaxed) {
                resolve_output_dir(&base, "acme").await.expect("resolve");
            }
        }
    });
    for round in 0..100 {
        let target = resolve_output_dir(&base, "acme").await.expect("target");
        files
            .export_to_target(&target, &ExportOptions::default())
            .unwrap_or_else(|error| panic!("export {round}: {error}"));
    }
    stop.store(true, Ordering::Relaxed);

    looker.await.expect("every resolve succeeded");
}
