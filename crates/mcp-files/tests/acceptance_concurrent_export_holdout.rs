//! Holdout test of unserialized exports (#933): four writers under the default policy.

use mcp_execution_files::FilesBuilder;
use tempfile::TempDir;

#[test]
fn test_export_same_target_from_four_threads_leaves_one_package() {
    let root = TempDir::new().expect("temp dir");
    let target = root.path().join("server");

    std::thread::scope(|scope| {
        for content in ["a", "b", "c", "d"] {
            let target = &target;
            scope.spawn(move || {
                let files = FilesBuilder::new()
                    .add_file("/index.ts", content)
                    .add_file("/nested/tool.ts", content)
                    .build()
                    .expect("package");
                for _ in 0..100 {
                    files.export_to_filesystem(target).expect("export");
                }
            });
        }
    });

    let left: Vec<_> = std::fs::read_dir(root.path())
        .expect("parent")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(left, ["server"]);
    assert_eq!(
        std::fs::read_to_string(target.join("index.ts")).expect("index"),
        std::fs::read_to_string(target.join("nested/tool.ts")).expect("tool")
    );
}
