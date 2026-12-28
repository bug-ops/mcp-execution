//! Holdout property of #939: no spelling that ends as a directory resolves to a file.

use std::path::Path;

use mcp_execution_core::ServerSlug;
use mcp_execution_skill::{OutputPathError, resolve_skill_output_path};
use proptest::prelude::*;
use tempfile::TempDir;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn test_resolve_skill_output_path_directory_spelling_is_refused(
        directories in prop::collection::vec("[a-z]{1,6}", 1..4),
        suffix in prop::sample::select(vec!["/", "/.", "//", "/./"]),
    ) {
        let base = TempDir::new().expect("temp dir");
        let spelling = format!("{}{suffix}", directories.join("/"));
        let server = ServerSlug::new("acme").expect("slug");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");

        let outcome = runtime.block_on(resolve_skill_output_path(
            base.path(),
            &server,
            Some(Path::new(&spelling)),
        ));

        prop_assert!(
            matches!(outcome, Err(OutputPathError::InvalidPath { .. })),
            "{}: {:?}", spelling, outcome
        );
        prop_assert_eq!(std::fs::read_dir(base.path()).expect("base").count(), 0);
    }
}
