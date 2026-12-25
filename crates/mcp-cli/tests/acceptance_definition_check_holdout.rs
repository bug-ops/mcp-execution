//! Holdout acceptance tests of the call-time definition check (#786; P1-AC1, AC5, AC9).
//!
//! Requires the `test-fixtures` feature and Node.js 24.7+.

#![cfg(all(unix, feature = "test-fixtures"))]
mod common;
mod definition;

use common::{Sandbox, WATCHDOG, require_node, run_with_watchdog};
use definition::{call_echo, node_tool, redefined, register, started_entry, starts};
use serde_json::json;

#[test]
fn direct_tool_file_works_again_after_generate() {
    if !require_node("direct_tool_file_works_again_after_generate") {
        return;
    }
    let sb = redefined();
    assert_ne!(node_tool(&sb, &sb.servers).code, Some(0));

    sb.generate();
    let out = node_tool(&sb, &sb.servers);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
}

#[test]
fn call_refuses_after_an_environment_value_changes() {
    let sb = Sandbox::new();
    let mut entry = started_entry(&sb, "pkg-a");
    entry["env"]["LOG_LEVEL"] = json!("debug");
    register(&sb, &entry);
    sb.generate();
    entry["env"]["LOG_LEVEL"] = json!("info");
    register(&sb, &entry);
    let _ = std::fs::remove_file(definition::started_file(&sb));

    let out = call_echo(&sb, &[]);

    assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    assert_eq!(starts(&sb), 0);
}

#[test]
fn the_printed_generate_command_repairs_the_call() {
    let sb = Sandbox::new();
    let dir = sb.root.join("custom dir").display().to_string();
    register(&sb, &started_entry(&sb, "pkg-a"));
    let out = sb.cli(&[
        "generate",
        "--from-config",
        "fixture",
        "--servers-dir",
        &dir,
    ]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    register(&sb, &started_entry(&sb, "pkg-b"));
    let refused = call_echo(&sb, &["--servers-dir", &dir]);
    assert_eq!(refused.code, Some(2), "stderr: {}", refused.stderr);

    let start = refused
        .stderr
        .find("mcp-execution-cli generate")
        .expect("the message prints the command");
    let tail = &refused.stderr[start..];
    let mut end = tail.find(&dir).expect("the command names the directory") + dir.len();
    if tail[end..].starts_with(['\'', '"']) {
        end += 1;
    }
    let printed = tail[..end].replacen("mcp-execution-cli", "\"$CLI\"", 1);
    let mut shell = sb.command_for("/bin/sh");
    shell.env("CLI", common::CLI_BIN).args(["-c", &printed]);
    let out = run_with_watchdog(&mut shell, None, WATCHDOG);
    assert_eq!(out.code, Some(0), "{printed}: {}", out.stderr);

    let out = call_echo(&sb, &["--servers-dir", &dir]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
}

#[test]
fn skill_prompt_and_examples_carry_the_custom_directory() {
    if !require_node("skill_prompt_and_examples_carry_the_custom_directory") {
        return;
    }
    let sb = Sandbox::new();
    let custom = sb.root.join("custom dir");
    let dir = custom.display().to_string();
    let out = sb.cli(&[
        "generate",
        "--from-config",
        "fixture",
        "--servers-dir",
        &dir,
    ]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let scan = runtime
        .block_on(mcp_execution_skill::scan_tools_directory(
            &custom.join("fixture"),
        ))
        .unwrap();
    let text = mcp_execution_skill::ServersDirText::new(&custom).unwrap();

    let context = mcp_execution_skill::build_skill_context(
        &mcp_execution_core::ServerSlug::new("fixture").unwrap(),
        &scan.tools,
        None,
        None,
        Some(&text),
    );

    let wanted = format!("--servers-dir '{dir}'");
    assert!(!context.example_tools.is_empty());
    for example in &context.example_tools {
        assert!(
            example.cli_command.contains(&wanted),
            "{}",
            example.cli_command
        );
    }
}
