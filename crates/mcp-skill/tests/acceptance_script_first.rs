//! Acceptance tests of the script-first skill (#578, FR-043): one script-first workflow taught by
//! the deterministic render, a body whose size does not depend on the
//! tool count, and the privilege statement. Server text staying inert (FR-043.9) already holds and is
//! pinned by the existing skill tests, so no new test is added for it here.
//!
//! The default name (FR-043.5) and `SkillName` validation (FR-043.6) are already unit-tested at
//! their implementation; the "name differs from the directory" rule is pinned through the CLI in
//! `crates/mcp-cli/tests/acceptance_scripts_cmd.rs`.
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::assert_matches;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use mcp_execution_core::{ServerId, ServerSlug};
use mcp_execution_skill::{
    CatalogInsertion, GenerateSkillResult, ParsedParameter, ParsedToolFile, ServersDirText,
    ServersDirTextError, TemplateError, build_skill_context, extract_skill_metadata,
    render_skill_md,
};

fn tool(index: usize, category: &str, description: &str) -> ParsedToolFile {
    {
        let mut value = ParsedToolFile::new(
            format!("tool_{index:04}"),
            format!("tool{index:04}"),
            ServerId::new("acme").unwrap(),
            vec!["thing".to_string()],
            vec![ParsedParameter::new(
                "repo".to_string(),
                "string".to_string(),
                true,
            )],
        );
        value.category = Some(category.to_string());
        value.description = Some(description.to_string());
        value
    }
}

fn tools(count: usize) -> Vec<ParsedToolFile> {
    (0..count)
        .map(|i| tool(i, "issues", "Does a thing"))
        .collect()
}

/// The CLI subcommands a text tells the reader to run: every word after `mcp-execution-cli `.
fn commands(text: &str) -> BTreeSet<String> {
    text.split("mcp-execution-cli ")
        .skip(1)
        .filter_map(|rest| rest.split_whitespace().next())
        .map(|word| {
            word.trim_matches(|c: char| !c.is_ascii_alphanumeric())
                .to_string()
        })
        .filter(|word| !word.is_empty())
        .collect()
}

#[test]
fn render_teaches_the_direct_call_and_the_script_runner_commands() {
    let context = build_skill_context(
        &ServerSlug::new("acme").unwrap(),
        &tools(12),
        None,
        None,
        None,
    );

    let rendered = render_skill_md(&context, CatalogInsertion::Static).unwrap();

    let taught = commands(&rendered);
    for command in ["call", "run"] {
        assert!(
            taught.contains(command),
            "the workflow teaches `{command}`: {taught:?}"
        );
    }
    assert!(
        rendered.contains("call --from-config acme --"),
        "direct call form: {rendered}"
    );
    assert!(
        rendered.contains("run script.ts"),
        "runner form: {rendered}"
    );
}

#[test]
fn rendered_body_size_does_not_depend_on_the_tool_count() {
    let small = render_skill_md(
        &build_skill_context(
            &ServerSlug::new("acme").unwrap(),
            &tools(10),
            None,
            None,
            None,
        ),
        CatalogInsertion::Static,
    )
    .unwrap();
    let large = render_skill_md(
        &build_skill_context(
            &ServerSlug::new("acme").unwrap(),
            &tools(1000),
            None,
            None,
            None,
        ),
        CatalogInsertion::Static,
    )
    .unwrap();

    assert!(
        small.len().abs_diff(large.len()) <= 256,
        "10 tools render {} bytes, 1000 tools render {} bytes",
        small.len(),
        large.len()
    );
}

#[test]
fn rendered_skill_states_the_privilege_level_and_when_not_to_script() {
    let rendered = render_skill_md(
        &build_skill_context(
            &ServerSlug::new("acme").unwrap(),
            &tools(3),
            None,
            None,
            None,
        ),
        CatalogInsertion::Static,
    )
    .unwrap()
    .to_lowercase();

    assert!(rendered.contains("sandbox"), "{rendered}");
    assert!(rendered.contains("privileges"), "{rendered}");
    assert!(
        rendered.contains("single lookup") || rendered.contains("one lookup"),
        "the skill must say when a direct call is enough: {rendered}"
    );
}

/// A servers directory that is absolute on the host running the test.
fn custom_root(name: &str) -> PathBuf {
    let root = if cfg!(windows) { r"C:\srv" } else { "/srv" };
    PathBuf::from(root).join(name)
}

#[test]
fn servers_dir_text_accepts_only_paths_that_can_be_written_verbatim() {
    for name in ["plain", "with spaces", r"back\slash", "$x", "a!b"] {
        let dir = custom_root(name);
        let text = ServersDirText::new(&dir).unwrap();
        assert_eq!(Some(text.as_str()), dir.to_str(), "{name}");
    }
    let too_long = "d".repeat(501);
    for name in [
        "new\nline",
        "back`tick",
        "it's",
        "a\u{2018}b",
        "a\u{2019}b",
        "a\u{201A}b",
        "a\u{201B}b",
        "@scope",
        "$1",
        "a---b",
        "a !`id`",
        too_long.as_str(),
    ] {
        assert_eq!(
            ServersDirText::new(&custom_root(name)),
            Err(ServersDirTextError::NotPlainText),
            "{name}"
        );
    }
    assert_eq!(
        ServersDirText::new(Path::new("relative/servers")),
        Err(ServersDirTextError::NotAbsolute)
    );
}

#[cfg(unix)]
#[test]
fn servers_dir_text_refuses_a_path_that_is_not_utf8() {
    use std::os::unix::ffi::OsStrExt as _;

    let dir = Path::new("/srv").join(std::ffi::OsStr::from_bytes(b"\xff"));

    assert_eq!(
        ServersDirText::new(&dir),
        Err(ServersDirTextError::NotPlainText)
    );
}

fn context_naming(servers_dir: Option<&ServersDirText>) -> GenerateSkillResult {
    build_skill_context(
        &ServerSlug::new("acme").unwrap(),
        &tools(3),
        None,
        None,
        servers_dir,
    )
}

#[test]
fn render_and_prompt_name_the_same_custom_servers_directory() {
    let dir = custom_root("mcp servers");
    let context = context_naming(Some(&ServersDirText::new(&dir).unwrap()));

    let rendered = render_skill_md(&context, CatalogInsertion::Static).unwrap();

    let catalog = dir.join("acme").join("catalog.ts").display().to_string();
    let run = format!(
        "mcp-execution-cli run --servers-dir '{}' script.ts",
        dir.display()
    );
    for text in [&rendered, &context.generation_prompt] {
        assert!(text.contains(&format!("`{catalog}`")), "{text}");
        assert!(text.contains(&run), "{text}");
        assert!(!text.contains("~/.claude/servers"), "{text}");
    }
    extract_skill_metadata(&rendered).unwrap();
}

#[test]
fn default_servers_directory_is_written_with_a_tilde() {
    let context = context_naming(None);

    let rendered = render_skill_md(&context, CatalogInsertion::Static).unwrap();

    assert!(rendered.contains("Read `~/.claude/servers/acme/catalog.ts`:"));
    assert!(rendered.contains("```bash\nmcp-execution-cli run script.ts\n```"));
    assert!(rendered.contains("Keep scripts outside `~/.claude/servers/`:"));
    assert!(
        context
            .generation_prompt
            .contains("Find tools in `~/.claude/servers/acme/catalog.ts` first")
    );
}

#[test]
fn at_load_render_refuses_a_custom_servers_directory() {
    let named = ServersDirText::new(&custom_root("servers")).unwrap();

    assert_matches!(
        render_skill_md(&context_naming(Some(&named)), CatalogInsertion::AtLoad),
        Err(TemplateError::AtLoadWithServersDir)
    );
}
