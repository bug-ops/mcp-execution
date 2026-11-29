//! Acceptance tests of counted nouns in generated skill text (#726): a count of one takes the
//! singular, any other count the plural.
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use mcp_execution_core::{ServerId, ServerSlug};
use mcp_execution_skill::{
    CatalogInsertion, GenerateSkillResult, ParsedToolFile, build_skill_context,
    extract_skill_metadata, render_skill_md,
};
use serde_json::{Value, json};

fn tool(index: usize, category: Option<&str>) -> ParsedToolFile {
    let mut tool = ParsedToolFile::new(
        format!("get_thing_{index}"),
        format!("getThing{index}"),
        ServerId::new("acme").unwrap(),
        vec![],
        vec![],
    );
    tool.category = category.map(str::to_string);
    tool
}

fn context(tools: &[ParsedToolFile]) -> GenerateSkillResult {
    build_skill_context(&ServerSlug::new("acme").unwrap(), tools, None, None, None)
}

fn in_one_category(count: usize) -> GenerateSkillResult {
    let tools: Vec<_> = (0..count).map(|i| tool(i, Some("issues"))).collect();
    context(&tools)
}

fn in_categories(count: usize) -> String {
    let tools: Vec<_> = (0..count)
        .map(|i| tool(i, Some(&format!("cat{i:02}"))))
        .collect();
    render_skill_md(&context(&tools), CatalogInsertion::Static).unwrap()
}

/// The description as serialized, so the assertion does not depend on the field's type.
fn description(context: &GenerateSkillResult) -> Value {
    serde_json::to_value(context).unwrap()["server_description"].clone()
}

#[test]
fn one_tool_is_singular_in_the_inferred_description() {
    assert_eq!(
        description(&in_one_category(1)),
        json!("MCP server for issues operations (1 tool)")
    );
    assert_eq!(
        description(&context(&[tool(0, None)])),
        json!("MCP server with 1 tool")
    );
    assert_eq!(
        description(&in_one_category(11)),
        json!("MCP server for issues operations (11 tools)")
    );
}

#[test]
fn one_tool_is_singular_in_the_rendered_skill() {
    let rendered = render_skill_md(&in_one_category(1), CatalogInsertion::Static).unwrap();

    assert!(
        rendered.contains("Skill for the `acme` MCP server (1 tool)."),
        "{rendered}"
    );
    assert!(rendered.contains("\n1 tool; `catalog.ts`"), "{rendered}");
    assert!(rendered.contains("\n### Issues (1 tool)\n"), "{rendered}");
    assert!(!rendered.contains("1 tools"), "{rendered}");
}

#[test]
fn one_tool_is_singular_in_the_generation_prompt_heading() {
    let one = in_one_category(1).generation_prompt;
    let two = in_one_category(2).generation_prompt;

    assert!(one.contains("#### Issues (1 tool)\n"), "{one}");
    assert!(two.contains("#### Issues (2 tools)\n"), "{two}");
}

#[test]
fn default_description_is_singular_for_one_tool_and_plural_for_none() {
    for (count, expected) in [
        (0, "acme MCP server tools (0 tools)"),
        (1, "acme MCP server tools (1 tool)"),
    ] {
        let mut value = serde_json::to_value(in_one_category(count)).unwrap();
        value["server_description"] = Value::Null;
        let context: GenerateSkillResult = serde_json::from_value(value).unwrap();

        let rendered = render_skill_md(&context, CatalogInsertion::Static).unwrap();

        assert_eq!(
            extract_skill_metadata(&rendered).unwrap().description,
            expected
        );
    }
}

#[test]
fn unlisted_categories_are_counted_with_a_matching_noun() {
    let one = in_categories(13);
    let two = in_categories(14);

    assert!(one.contains("\nAnd 1 more category.\n"), "{one}");
    assert!(two.contains("\nAnd 2 more categories.\n"), "{two}");
    assert!(!in_categories(12).contains("more categor"));
}
