//! The one skill this server offers over the Skills extension (#784): how to use its tools.
//!
//! The text is compiled in from `skills/generate-tool-sdk/SKILL.md`, so `skills/list`,
//! `skills/get`, `resources/list` and `resources/read` describe and serve the same bytes.

use mcp_execution_skill::extract_skill_metadata;
use rmcp::ErrorData as McpError;
use rmcp::model::{
    GetSkillResult, ReadResourceResult, Resource, ResourceContents, Skill, SkillFrontmatter,
    SkillResource, SkillResources,
};
use std::sync::LazyLock;

const SKILL_URI: &str = "skill://generate-tool-sdk/SKILL.md";
const SKILL_TEXT: &str = include_str!("../skills/generate-tool-sdk/SKILL.md");
const MARKDOWN_MIME_TYPE: &str = "text/markdown";

static SKILL: LazyLock<Skill> = LazyLock::new(|| {
    #[expect(
        clippy::expect_used,
        reason = "the file is compiled in, and this module's test parses it"
    )]
    let metadata = extract_skill_metadata(SKILL_TEXT).expect("the embedded SKILL.md is valid");
    Skill::new(
        SKILL_URI,
        SkillFrontmatter::new(metadata.name, metadata.description),
        SkillResources::Files(vec![SkillResource::from_bytes(
            SKILL_URI,
            SKILL_TEXT.as_bytes(),
        )]),
    )
});

/// The skill's manifest, as `skills/list` and `skills/get` return it.
pub fn skill() -> &'static Skill {
    &SKILL
}

/// The skill's `SKILL.md` as `resources/list` names it.
pub fn resource() -> Resource {
    let skill = skill();
    Resource::new(SKILL_URI, skill.frontmatter.name.clone())
        .with_description(skill.frontmatter.description.clone())
        .with_mime_type(MARKDOWN_MIME_TYPE)
        .with_size(SKILL_TEXT.len() as u64)
}

/// The answer to `skills/get`.
///
/// # Errors
///
/// Returns `invalid_params` for any other URI.
pub fn get(uri: &str) -> Result<GetSkillResult, McpError> {
    if uri != SKILL_URI {
        return Err(unknown_uri());
    }
    Ok(GetSkillResult::new(skill().clone()))
}

/// The answer to `resources/read`.
///
/// # Errors
///
/// Returns `invalid_params` for any other URI.
pub fn read(uri: &str) -> Result<ReadResourceResult, McpError> {
    if uri != SKILL_URI {
        return Err(unknown_uri());
    }
    Ok(ReadResourceResult::new(vec![
        ResourceContents::text(SKILL_TEXT, SKILL_URI).with_mime_type(MARKDOWN_MIME_TYPE),
    ]))
}

fn unknown_uri() -> McpError {
    McpError::invalid_params("unknown resource URI", None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_skill_has_a_valid_manifest_with_its_whole_frontmatter() {
        let skill = skill();

        skill.validate().unwrap();
        assert_eq!(skill.name(), "generate-tool-sdk");
        let keys: Vec<&str> = SKILL_TEXT
            .lines()
            .skip(1)
            .take_while(|line| *line != "---")
            .filter_map(|line| line.split_once(':').map(|(key, _)| key))
            .collect();
        assert_eq!(keys, ["name", "description"]);
    }
}
