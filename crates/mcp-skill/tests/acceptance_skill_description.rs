//! Acceptance tests of the validated skill description (#722): `SkillDescription` is the one
//! point that bounds a frontmatter description, for callers and for deserialized results.
//!
//! Absent on purpose: "the render refuses an over-long description" (the field type holds a
//! `SkillDescription`, so such a value cannot be assigned).
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::assert_matches;

use mcp_execution_core::ServerSlug;
use mcp_execution_skill::{
    CatalogInsertion, GenerateSkillResult, MAX_SKILL_DESCRIPTION_LENGTH, SkillDescription,
    SkillDescriptionError, SkillMetadataError, TemplateError, build_skill_context,
    extract_skill_metadata, render_skill_md,
};
use serde_json::{Value, json};

fn context() -> GenerateSkillResult {
    build_skill_context(&ServerSlug::new("acme").unwrap(), &[], None, None, None)
}

fn context_with_description(description: &Value) -> Result<GenerateSkillResult, serde_json::Error> {
    let mut value = serde_json::to_value(context()).unwrap();
    value["server_description"] = description.clone();
    serde_json::from_value(value)
}

#[test]
fn new_keeps_a_non_blank_text_within_the_limit_unchanged() {
    for text in [
        "d".to_string(),
        "  padded  ".to_string(),
        "two\nlines".to_string(),
        "\u{e9}".repeat(MAX_SKILL_DESCRIPTION_LENGTH),
    ] {
        assert_eq!(SkillDescription::new(&text).unwrap().as_str(), text);
    }
}

#[test]
fn new_refuses_a_blank_text_before_looking_at_its_length() {
    for text in ["", " ", "\n\t", &" ".repeat(2000)] {
        assert_eq!(
            SkillDescription::new(text).unwrap_err(),
            SkillDescriptionError::Empty,
            "{text:?}"
        );
    }
}

#[test]
fn new_refuses_a_text_over_the_limit_counted_in_chars() {
    let over = "\u{e9}".repeat(MAX_SKILL_DESCRIPTION_LENGTH + 1);

    assert_eq!(
        SkillDescription::new(&over).unwrap_err(),
        SkillDescriptionError::TooLong {
            len: MAX_SKILL_DESCRIPTION_LENGTH + 1,
            limit: MAX_SKILL_DESCRIPTION_LENGTH,
        }
    );
}

#[test]
fn serde_form_is_the_string_and_deserializing_validates_it() {
    let description: SkillDescription = serde_json::from_value(json!("Acme tools")).unwrap();
    assert_eq!(description.as_str(), "Acme tools");
    assert_eq!(
        serde_json::to_value(&description).unwrap(),
        json!("Acme tools")
    );

    for invalid in ["   ".to_string(), "a".repeat(2000)] {
        assert!(serde_json::from_value::<SkillDescription>(json!(invalid)).is_err());
    }
}

#[test]
fn deserializing_a_result_with_an_invalid_description_fails_the_whole_value() {
    for invalid in [json!("a".repeat(2000)), json!(""), json!("  ")] {
        assert!(context_with_description(&invalid).is_err(), "{invalid}");
    }
    assert!(
        context_with_description(&Value::Null)
            .unwrap()
            .server_description
            .is_none()
    );
}

#[test]
fn render_writes_a_caller_set_description_at_the_limit() {
    let text = "a".repeat(MAX_SKILL_DESCRIPTION_LENGTH);
    let mut context = context();
    context.server_description = Some(SkillDescription::new(&text).unwrap());

    let rendered = render_skill_md(&context, CatalogInsertion::Static).unwrap();

    assert_eq!(extract_skill_metadata(&rendered).unwrap().description, text);
}

/// No accepted description, however wide its YAML escapes, renders into a skill whose
/// description or frontmatter size the project's own validation rejects.
#[test]
fn render_of_any_accepted_description_passes_the_description_checks() {
    for fill in [
        "a",
        "\"",
        "\\",
        "\n",
        "\t",
        "\u{0}",
        "\u{1}",
        "\u{7f}",
        "\u{85}",
        "\u{2028}",
        "\u{feff}",
        "\u{fffe}",
        "\u{ffff}",
        "\u{e9}",
        "\u{1f600}",
        "'",
        ": ",
        "---",
        "!`x`",
        "$1",
    ] {
        let text: String = std::iter::once('a')
            .chain(fill.chars().cycle())
            .take(MAX_SKILL_DESCRIPTION_LENGTH)
            .collect();
        let mut context = context();
        context.server_description = Some(SkillDescription::new(&text).unwrap());

        match render_skill_md(&context, CatalogInsertion::Static) {
            Ok(rendered) => {
                let rejected = extract_skill_metadata(&rendered).err().filter(|error| {
                    matches!(
                        error,
                        SkillMetadataError::DescriptionTooLong { .. }
                            | SkillMetadataError::MissingField {
                                field: "description"
                            }
                            | SkillMetadataError::FrontmatterTooLarge { .. }
                    )
                });
                assert!(rejected.is_none(), "{fill:?}: {rejected:?}");
            }
            Err(error) => assert_matches!(error, TemplateError::NotInert { .. }, "{fill:?}"),
        }
    }
}
