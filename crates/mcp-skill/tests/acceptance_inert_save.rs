//! Acceptance tests of the save path of FR-043.9: what `extract_skill_metadata` refuses in
//! model-written content, and what it still accepts.

use mcp_execution_skill::{SkillMetadataError, extract_skill_metadata};
use std::assert_matches;

const MARKER: &str = "BODY-SECRET-MARKER-77c1";

fn content(extra_frontmatter: &str, body: &str) -> String {
    format!("---\nname: acme\ndescription: Does things\n{extra_frontmatter}---\n\n{body}\n")
}

#[test]
fn a_command_form_in_the_body_is_refused_with_its_line_and_without_an_echo() {
    for form in [
        format!("!`echo {MARKER}`"),
        format!("Run this: !`echo {MARKER}`"),
        format!("```! {MARKER}"),
        format!("- ```! {MARKER}"),
        format!("> ~~~ ! {MARKER}"),
        format!("``` \\! {MARKER}"),
        format!("```&#33; {MARKER}"),
    ] {
        let text = content("", &format!("# Skill\n\n{form}"));

        let error = extract_skill_metadata(&text).unwrap_err();

        assert_matches!(
            error,
            SkillMetadataError::LoadTimeCommand { line: 8 },
            "{form}"
        );
        assert!(!error.to_string().contains(MARKER), "{error}");
    }
}

#[test]
fn a_command_form_in_the_frontmatter_is_refused() {
    let text = "---\nname: acme\ndescription: Does !`echo marker` things\n---\n\n# Skill\n";

    assert_matches!(
        extract_skill_metadata(text),
        Err(SkillMetadataError::LoadTimeCommand { line: 3 })
    );
}

#[test]
fn inline_code_ending_in_a_bang_and_placeholders_are_accepted() {
    let body = "Use `println!` and x!`y`.\n\n```rust\nprintln!(\"hi\");\n```\n\n\
                Arguments: $ARGUMENTS $1 ${CLAUDE_SESSION_ID}";

    let result = extract_skill_metadata(&content("", body));

    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn an_earlier_error_keeps_precedence_over_a_command_form() {
    let text = format!(
        "---\nname: acme\ndescription: {}\n---\n\n!`echo marker`\n",
        "d".repeat(1025)
    );

    assert_matches!(
        extract_skill_metadata(&text),
        Err(SkillMetadataError::DescriptionTooLong { .. })
    );
}

#[test]
fn frontmatter_keys_that_change_host_behaviour_are_refused() {
    for entry in [
        "hooks: {}",
        "allowed-tools: Bash(*)",
        "disallowed-tools: Read",
        "shell: bash",
        "context: fork",
        "agent: general-purpose",
        "background: true",
        "model: other",
        "effort: high",
        "paths: '**'",
        "Allowed_Tools: Bash(*)",
        "HOOKS: {}",
        "\"allowed-tools\": Bash(*)",
        "<<: {hooks: {}}",
        "base: &b {hooks: {}}\n<<: *b",
    ] {
        let text = content(&format!("{entry}\n"), "# Skill");

        let result = extract_skill_metadata(&text);

        assert_matches!(
            result,
            Err(SkillMetadataError::RestrictedFrontmatterKey),
            "{entry}"
        );
    }
}

#[test]
fn a_nested_key_with_a_restricted_name_is_accepted() {
    let text = content("metadata:\n  model: x\n  hooks: y\n", "# Skill");

    let result = extract_skill_metadata(&text);

    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn a_line_that_only_starts_like_a_delimiter_is_refused() {
    for line in ["---x", "----", "--- # note"] {
        let text =
            format!("---\nname: acme\ndescription: d\n{line}\nhooks: {{}}\n---\n\n# Skill\n");

        assert_matches!(
            extract_skill_metadata(&text),
            Err(SkillMetadataError::AmbiguousFrontmatterDelimiter),
            "{line}"
        );
    }
}

#[test]
fn delimiters_with_a_crlf_end_or_trailing_blanks_are_accepted() {
    let crlf = "---\r\nname: acme\r\ndescription: d\r\n---\r\n\r\n# Skill\r\n";
    let blanks = "--- \t\nname: acme\ndescription: d\n---  \n\n# Skill\n";
    let both = "--- \r\nname: acme\r\ndescription: d\r\n---\t\r\n# Skill\r\n";

    for text in [crlf, blanks, both] {
        let metadata = extract_skill_metadata(text);

        assert_eq!(metadata.unwrap().name, "acme", "{text:?}");
    }
}

#[test]
fn a_command_form_is_refused_in_crlf_content() {
    let text = "---\r\nname: acme\r\ndescription: d\r\n---\r\n\r\n!`echo marker`\r\n";

    assert_matches!(
        extract_skill_metadata(text),
        Err(SkillMetadataError::LoadTimeCommand { line: 6 })
    );
}
