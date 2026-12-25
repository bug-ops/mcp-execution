//! `generate` for a server without tools prints a result and replaces the earlier package
//! (#792), and warns when `call` and `run` have no `mcp.json` entry to start it from (#791).

#![cfg(feature = "test-fixtures")]

mod common;

use common::{FIXTURE_BIN, SERVER, Sandbox};
use serde_json::{Value, json};

#[test]
fn a_server_without_tools_replaces_the_earlier_package() {
    let sb = Sandbox::new();
    let out = sb.cli(&["generate", "--from-config", SERVER]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let tool_file = sb.servers.join(SERVER).join("createItem.ts");
    assert!(tool_file.is_file());

    let mut entry = sb.fixture_entry();
    entry["env"]["MCP_FIXTURE_NO_TOOLS"] = json!("1");
    sb.write_mcp_json(&json!({ SERVER: entry }));

    for dry_run in [true, false] {
        let mut args = vec!["--format", "json", "generate", "--from-config", SERVER];
        if dry_run {
            args.push("--dry-run");
        }
        let out = sb.cli(&args);
        assert_eq!(out.code, Some(0), "{}", out.stderr);
        let result: Value = serde_json::from_str(&out.stdout).unwrap();
        assert_eq!(result["server_id"], SERVER);
        assert_eq!(tool_file.exists(), dry_run);
    }

    let index = std::fs::read_to_string(sb.servers.join(SERVER).join("index.ts")).unwrap();
    assert!(!index.contains("import {"), "{index}");
    let out = sb.cli(&["drift", "--from-config", SERVER]);
    assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);
    let out = sb.cli(&["skill", "--server", SERVER]);
    assert_eq!(out.code, Some(1), "{}", out.stderr);
    assert!(out.stderr.contains("listed none"), "{}", out.stderr);
}

#[test]
fn generate_warns_when_mcp_json_has_no_entry_for_the_server() {
    let sb = Sandbox::new();
    let out = sb.cli(&["generate", FIXTURE_BIN, "--name", "manual1"]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert!(
        out.stderr.contains(r#"{"mcpServers":{"manual1""#),
        "{}",
        out.stderr
    );

    let out = sb.cli(&["generate", "--from-config", SERVER]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert!(!out.stderr.contains("mcpServers"), "{}", out.stderr);
}

#[test]
fn a_server_without_tools_names_the_skill_file_that_is_now_stale() {
    let sb = Sandbox::new();
    for args in [
        ["generate", "--from-config", SERVER],
        ["skill", "--server", SERVER],
    ] {
        let out = sb.cli(&args);
        assert_eq!(out.code, Some(0), "{}", out.stderr);
        assert!(!out.stderr.contains("stale"), "{}", out.stderr);
    }

    let mut entry = sb.fixture_entry();
    entry["env"]["MCP_FIXTURE_NO_TOOLS"] = json!("1");
    sb.write_mcp_json(&json!({ SERVER: entry }));

    let out = sb.cli(&["generate", "--from-config", SERVER]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert!(out.stderr.contains("stale"), "{}", out.stderr);
    assert!(out.stderr.contains("SKILL.md"), "{}", out.stderr);
}
