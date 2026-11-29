//! Acceptance test of count wording in the generated `index.ts` header (#731): one tool reads
//! `1 tool`, every other count reads `tools`.

#![expect(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod support;

use mcp_execution_codegen::PackageGenerator;
use support::{create_test_server_info, test_config};

fn header_line(tool_count: usize) -> String {
    let mut server_info = create_test_server_info();
    server_info.tools.truncate(tool_count);
    assert_eq!(server_info.tools.len(), tool_count, "fixture too small");

    let code = PackageGenerator::new()
        .expect("create generator")
        .generate(&server_info, &test_config())
        .expect("generate package");
    code.files()
        .find(|file| file.path == "index.ts")
        .expect("index.ts")
        .content
        .lines()
        .find(|line| line.contains("This server provides"))
        .unwrap()
        .to_string()
}

#[test]
fn index_header_names_one_tool_in_the_singular() {
    assert_eq!(header_line(1), " * This server provides 1 tool:");
}

#[test]
fn index_header_keeps_the_plural_for_zero_and_two() {
    assert_eq!(header_line(0), " * This server provides 0 tools:");
    assert_eq!(header_line(2), " * This server provides 2 tools:");
}
