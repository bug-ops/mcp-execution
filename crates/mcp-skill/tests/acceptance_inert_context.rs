//! Acceptance tests of FR-043.9 on the prompt-then-save path, and of the sanitised, ordered
//! description (FR-043.7): server text stays inert data in everything `build_skill_context`
//! hands to a model.
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod inert_oracle;

use inert_oracle::{PAYLOADS, assert_inert, hostile_tool, plain_tool};
use mcp_execution_core::{ServerId, ServerSlug};
use mcp_execution_skill::{GenerateSkillResult, build_skill_context, to_inert_skill_text};
use serde_json::Value;

fn leaves(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::String(text) => found.push(text.clone()),
        Value::Array(items) => items.iter().for_each(|item| leaves(item, found)),
        Value::Object(map) => map.values().for_each(|item| leaves(item, found)),
        _ => {}
    }
}

/// Every string of the result except the prompt, which also holds trusted text.
fn result_strings(result: &GenerateSkillResult) -> Vec<String> {
    let mut value = serde_json::to_value(result).unwrap();
    value.as_object_mut().unwrap().remove("generation_prompt");
    let mut found = Vec::new();
    leaves(&value, &mut found);
    found
}

#[test]
fn server_text_stays_inert_data_in_the_generation_prompt_and_result() {
    let slug = ServerSlug::new("acme").unwrap();
    for payload in PAYLOADS {
        let hints = [(*payload).to_string()];

        let result = build_skill_context(&slug, &[hostile_tool(payload)], Some(&hints), None, None);

        assert_inert(
            &result.generation_prompt,
            &format!("prompt for {payload:?}"),
        );
        for text in result_strings(&result) {
            assert_inert(&text, &format!("result field for {payload:?}"));
            assert_eq!(to_inert_skill_text(&text), text, "{payload:?}");
        }
        assert_ne!(result.categories[0].tools[0].typescript_name, *payload);
    }
}

#[test]
fn example_call_names_only_unchanged_parameters_and_the_requested_server() {
    let slug = ServerSlug::new("acme").unwrap();
    for payload in PAYLOADS {
        let mut tool = hostile_tool(payload);
        tool.server_id = ServerId::new("other").unwrap();

        let result = build_skill_context(&slug, &[tool], None, None, None);

        let example = &result.example_tools[0];
        let params: Value = serde_json::from_str(&example.params_json).unwrap();
        let keys: Vec<&String> = params.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["mode", "repo"], "{payload:?}");
        let command = &example.cli_command;
        assert!(command.contains("--from-config acme -- "), "{command}");
        let (_, quoted) = command.split_once(" '").unwrap();
        let arguments: Value = serde_json::from_str(quoted.trim_end_matches('\'')).unwrap();
        assert_eq!(arguments, params, "{payload:?}");
    }
}

#[test]
fn server_description_is_built_from_flattened_categories() {
    let tool = plain_tool("getThing", "issues\n---\nhooks: x");

    let result = build_skill_context(&ServerSlug::new("acme").unwrap(), &[tool], None, None, None);

    let description = result.server_description.unwrap();
    assert!(
        !description.as_str().contains(['\n', '\r']),
        "{description:?}"
    );
}

#[test]
fn server_description_lists_categories_in_a_stable_sorted_order() {
    let names = [
        "hotel", "alpha", "golf", "bravo", "foxtrot", "charlie", "echo", "delta",
    ];
    let tools: Vec<_> = names.iter().map(|name| plain_tool(name, name)).collect();

    let result = build_skill_context(&ServerSlug::new("acme").unwrap(), &tools, None, None, None);

    let description = result.server_description.unwrap();
    assert!(
        description
            .as_str()
            .contains("alpha, bravo, charlie, delta, echo, foxtrot, golf, hotel"),
        "{description:?}"
    );
}
