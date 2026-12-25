//! The commands a generated skill prints work as printed: the `mcp.json` entry it asks for
//! (#791), the MCP tool names `call` takes (#790), the saved-script header and commands (#794),
//! and a script saved with CRLF line endings and a byte order mark (#793).

#![cfg(feature = "test-fixtures")]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;

use common::{FIXTURE_BIN, Out, Sandbox, require_node};
use serde_json::{Value, json};

/// An id with no `mcp.json` entry until the test adds the one the skill shows.
const ID: &str = "manual1";

fn generate_skill(sb: &Sandbox) -> (Vec<String>, String) {
    let out = sb.cli(&["--format", "json", "skill", "--server", ID, "--overwrite"]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let result: Value = serde_json::from_str(&out.stdout).unwrap();
    let warnings = result["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap().to_string())
        .collect();
    let text = std::fs::read_to_string(sb.skills.join(ID).join("SKILL.md")).unwrap();
    (warnings, text)
}

/// The arguments of the first command of `skill` that starts with `mcp-execution-cli <prefix>`,
/// on a line of its own or in a code span.
fn shown_command(skill: &str, prefix: &str) -> Vec<String> {
    let start = format!("mcp-execution-cli {prefix}");
    let at = skill
        .find(&start)
        .unwrap_or_else(|| panic!("no `{start}` command in:\n{skill}"));
    skill[at..]
        .split(['\n', '`'])
        .next()
        .unwrap()
        .split_whitespace()
        .skip(1)
        .map(str::to_string)
        .collect()
}

fn run_shown(sb: &Sandbox, args: &[String]) -> Out {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    sb.cli(&args)
}

#[test]
fn the_commands_of_a_generated_skill_work_as_printed() {
    let sb = Sandbox::new();
    let out = sb.cli(&["generate", FIXTURE_BIN, "--name", ID]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);

    let (warnings, skill) = generate_skill(&sb);
    let entry = skill
        .lines()
        .find(|line| line.starts_with(r#"{"mcpServers":"#))
        .expect("the skill shows the mcp.json entry");
    assert!(warnings.iter().any(|w| w.contains(entry)), "{warnings:?}");

    let mut config: Value = serde_json::from_str(entry).unwrap();
    config["mcpServers"][ID]["command"] = json!(FIXTURE_BIN);
    sb.write_mcp_json(&config["mcpServers"]);
    let (warnings, skill) = generate_skill(&sb);
    assert_eq!(warnings, Vec::<String>::new());

    assert!(
        skill.contains("`createItem` (MCP name `create_item`)"),
        "{skill}"
    );
    let mut call = shown_command(&skill, "call ");
    call.truncate(call.iter().position(|a| a == "--").unwrap() + 1);
    call.push("create_item".to_string());
    let out = run_shown(&sb, &call);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert!(out.stdout.contains("created"), "{}", out.stdout);

    if !require_node("the_commands_of_a_generated_skill_work_as_printed") {
        return;
    }
    let start = skill.find("/*! mcp-script").unwrap();
    let end = start + skill[start..].find("\n*/").unwrap() + 3;
    let header = skill[start..end]
        .replace("<name>", "triage")
        .replace("<what it does>", "Creates one item")
        .replace("<MCP tool name>", "create_item");
    let text = format!(
        "\u{feff}{header}\nimport {{ createItem }} from \"mcp:{ID}\";\n\
         console.log(await createItem({{}}));\n"
    )
    .replace('\n', "\r\n");
    let script = sb.script("script.ts", &text);

    let save: Vec<String> = shown_command(&skill, "run --save ")
        .into_iter()
        .map(|arg| match arg.as_str() {
            "<name>" => "triage".to_string(),
            "script.ts" => script.display().to_string(),
            _ => arg,
        })
        .collect();
    let out = run_shown(&sb, &save);
    assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);

    let out = run_shown(&sb, &shown_command(&skill, "scripts list "));
    assert!(out.stdout.contains("triage"), "{}", out.stdout);
    let out = sb.cli(&["scripts", "check", "--server", ID]);
    assert_eq!(out.code, Some(0), "{}", out.stdout);

    let saved: Vec<String> = shown_command(&skill, "run ~/")
        .into_iter()
        .map(|arg| {
            arg.replace('~', &sb.home.display().to_string())
                .replace("<name>", "triage")
        })
        .collect();
    let out = run_shown(&sb, &saved);
    assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);
    assert!(out.stdout.contains("created"), "{}", out.stdout);
}
