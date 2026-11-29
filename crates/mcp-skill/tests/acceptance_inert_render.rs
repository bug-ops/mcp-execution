//! Acceptance tests of `to_inert_skill_text` and the deterministic render (FR-043.9) and of the
//! opt-in load-time catalog section (FR-043.8).
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod inert_oracle;

use inert_oracle::{
    PAYLOADS, assert_inert, command_form_line, hostile_tool, placeholder_line, plain_tool,
};
use mcp_execution_core::ServerSlug;
use mcp_execution_skill::{
    CatalogInsertion, GenerateSkillResult, SkillDescription, TemplateError, build_skill_context,
    extract_skill_metadata, render_skill_md, to_inert_skill_text,
};
use serde_json::Value;

const LOAD_LINE: &str = "!`mcp-execution-cli catalog --server=acme`";
const ALLOWED_TOOLS: &str = "Bash(mcp-execution-cli catalog --server=acme)";

fn context(tools: &[mcp_execution_skill::ParsedToolFile]) -> GenerateSkillResult {
    build_skill_context(&ServerSlug::new("acme").unwrap(), tools, None, None, None)
}

fn hostile_context(payload: &str) -> GenerateSkillResult {
    let hints = [payload.to_string()];
    build_skill_context(
        &ServerSlug::new("acme").unwrap(),
        &[hostile_tool(payload)],
        Some(&hints),
        None,
        None,
    )
}

fn frontmatter(rendered: &str) -> Value {
    let block = rendered
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .unwrap()
        .0;
    serde_saphyr::from_str(block).unwrap()
}

fn is_subsequence(input: &str, output: &str) -> bool {
    let mut rest = output.chars();
    input.chars().all(|wanted| rest.any(|c| c == wanted))
}

#[test]
fn to_inert_skill_text_neutralises_each_documented_form() {
    for (input, expected) in [
        ("!`x`", "\\!`x`"),
        ("see !`x`", "see \\!`x`"),
        ("```!", "`\\``!"),
        ("pass $ARGUMENTS", "pass $ ARGUMENTS"),
        ("pass $1", "pass $ 1"),
        ("${CLAUDE_SKILL_DIR}", "$ {CLAUDE_SKILL_DIR}"),
    ] {
        assert_eq!(to_inert_skill_text(input), expected, "{input:?}");
    }
}

#[test]
fn to_inert_skill_text_leaves_ordinary_markdown_unchanged() {
    for text in [
        "Call `println!` to print",
        "Wow! `x` works",
        "x!`y`",
        "```rust",
        "costs $ 5 in $HOME and ${PATH}",
        "a ~ b !",
    ] {
        assert_eq!(to_inert_skill_text(text), text);
    }
}

#[test]
fn to_inert_skill_text_handles_every_payload() {
    for payload in PAYLOADS {
        let output = to_inert_skill_text(payload);

        assert_inert(&output, payload);
        assert!(is_subsequence(payload, &output), "{payload:?} {output:?}");
        assert_eq!(to_inert_skill_text(&output), output, "{payload:?}");
    }
}

/// Every concatenation of up to four fragments the rules are made of.
#[test]
fn to_inert_skill_text_contract_holds_for_all_short_fragment_sequences() {
    const FRAGMENTS: &[&str] = &[
        "`",
        "``",
        "```",
        "~",
        "~~~",
        "!",
        " ",
        "\u{a0}",
        "\\",
        "a",
        "$",
        "1",
        "ARGUMENTS",
        "{CLAUDE_",
        "&excl;",
        "&#33;",
        "&#x21;",
    ];
    let mut inputs = vec![String::new()];
    for _ in 0..4 {
        inputs = inputs
            .iter()
            .flat_map(|prefix| FRAGMENTS.iter().map(move |next| format!("{prefix}{next}")))
            .collect();
        for input in &inputs {
            let output = to_inert_skill_text(input);
            assert_eq!(command_form_line(&output), None, "{input:?} -> {output:?}");
            assert_eq!(placeholder_line(&output), None, "{input:?} -> {output:?}");
            assert!(is_subsequence(input, &output), "{input:?} -> {output:?}");
            assert_eq!(to_inert_skill_text(&output), output, "{input:?}");
        }
    }
}

#[test]
fn server_text_stays_inert_data_in_a_rendered_skill() {
    for payload in PAYLOADS {
        let context = hostile_context(payload);

        let rendered = render_skill_md(&context, CatalogInsertion::Static).unwrap();

        assert_inert(&rendered, payload);
    }
}

#[test]
fn a_rendered_skill_with_server_text_is_valid_save_content() {
    for payload in PAYLOADS {
        let rendered =
            render_skill_md(&hostile_context(payload), CatalogInsertion::Static).unwrap();

        let saved = extract_skill_metadata(&rendered);

        assert!(saved.is_ok(), "{payload:?}: {saved:?}");
    }
}

#[test]
fn text_set_directly_on_the_context_stays_inert_in_the_render() {
    for payload in ["!`echo marker`", "```! echo marker", "$ARGUMENTS"] {
        let mut context = context(&[plain_tool("getThing", "issues")]);
        context.categories[0].tools[0].description = payload.to_string();

        match render_skill_md(&context, CatalogInsertion::Static) {
            Ok(rendered) => assert_inert(&rendered, payload),
            Err(TemplateError::NotInert { line }) => assert!(line >= 1),
            Err(other) => panic!("{payload:?}: {other}"),
        }
    }
}

#[test]
fn static_render_has_no_load_time_section_or_tool_grant() {
    let rendered = render_skill_md(
        &context(&[plain_tool("getThing", "issues")]),
        CatalogInsertion::Static,
    )
    .unwrap();

    assert_inert(&rendered, "benign static render");
    assert!(!rendered.contains("## Catalog at load"), "{rendered}");
    assert!(frontmatter(&rendered).get("allowed-tools").is_none());
}

#[test]
fn at_load_render_holds_exactly_the_trusted_line_in_its_last_section() {
    for payload in PAYLOADS {
        let rendered =
            render_skill_md(&hostile_context(payload), CatalogInsertion::AtLoad).unwrap();

        assert_eq!(
            rendered.lines().filter(|line| *line == LOAD_LINE).count(),
            1,
            "{payload:?}: {rendered}"
        );
        assert_inert(&rendered.replace(LOAD_LINE, ""), payload);
        let (_, section) = rendered.split_once("## Catalog at load").unwrap();
        assert!(section.contains(LOAD_LINE), "{rendered}");
        assert!(!section.contains("\n## "), "{rendered}");
        assert!(
            section.contains("~/.claude/servers/acme/catalog.ts"),
            "the static pointer stays: {rendered}"
        );
        assert_eq!(frontmatter(&rendered)["allowed-tools"], ALLOWED_TOOLS);
    }
}

#[test]
fn at_load_output_is_not_valid_save_content() {
    let rendered = render_skill_md(
        &context(&[plain_tool("getThing", "issues")]),
        CatalogInsertion::AtLoad,
    )
    .unwrap();

    assert!(extract_skill_metadata(&rendered).is_err());
}

#[test]
fn frontmatter_description_stays_on_one_line_at_the_length_limit() {
    let mut context = context(&[plain_tool("getThing", "issues")]);
    let description = "word ".repeat(205)[..1024].trim_end().to_string();
    context.server_description = Some(SkillDescription::new(&description).unwrap());

    let rendered = render_skill_md(&context, CatalogInsertion::Static).unwrap();

    let mut lines = rendered.lines().skip(2);
    assert!(lines.next().unwrap().starts_with("description:"));
    assert_eq!(lines.next(), Some("---"), "{rendered}");
    assert_eq!(frontmatter(&rendered)["description"], description.as_str());
}
