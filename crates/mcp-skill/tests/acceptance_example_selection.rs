//! Which tools the skill context shows as examples: priority verbs first, one per category.

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use mcp_execution_core::{ServerId, ServerSlug};
use mcp_execution_skill::{ParsedToolFile, build_skill_context};

fn tool(name: &str, category: &str) -> ParsedToolFile {
    let mut tool = ParsedToolFile::new(
        name.to_string(),
        name.to_string(),
        ServerId::new("fixture").unwrap(),
        Vec::new(),
        Vec::new(),
    );
    tool.category = Some(category.to_string());
    tool
}

fn selected(tools: &[ParsedToolFile]) -> Vec<String> {
    let server = ServerSlug::new("fixture").unwrap();
    build_skill_context(&server, tools, None, None, None)
        .example_tools
        .into_iter()
        .map(|example| example.tool_name)
        .collect()
}

#[test]
fn build_skill_context_takes_priority_verbs_first_and_one_example_per_category() {
    let tools = [
        tool("delete_c", "y"),
        tool("list_b", "x"),
        tool("create_a", "x"),
        tool("purge_d", "z"),
        tool("purge_e", "z"),
    ];

    assert_eq!(selected(&tools), ["create_a", "delete_c", "purge_d"]);
}

#[test]
fn build_skill_context_shows_at_most_five_examples() {
    let tools: Vec<_> = (0..7)
        .map(|i| tool(&format!("purge_{i}"), &format!("c{i}")))
        .collect();

    assert_eq!(selected(&tools).len(), 5);
}
