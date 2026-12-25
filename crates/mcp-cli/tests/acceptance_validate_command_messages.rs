//! `server validate` says that a command given as a path does not exist or is not executable,
//! and blames `PATH` only for a bare name (#856).

#![cfg(feature = "test-fixtures")]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;

use common::Sandbox;
use serde_json::{Value, json};

const NOT_A_FILE: &str = "does not exist or is not an executable file";

/// The `message` of `server validate` for an entry running `command`, which must exit 1.
fn message_for(sb: &Sandbox, command: &str) -> String {
    sb.write_mcp_json(&json!({ "broken": { "command": command } }));
    let out = sb.cli(&["--format", "json", "server", "validate", "broken"]);
    assert_eq!(out.code, Some(1), "{}{}", out.stdout, out.stderr);
    let result: Value = serde_json::from_str(&out.stdout).unwrap();
    result["message"].as_str().unwrap().to_string()
}

fn assert_names_the_file(message: &str) {
    assert!(message.contains(NOT_A_FILE), "{message}");
    assert!(!message.contains("PATH"), "{message}");
}

#[test]
fn a_missing_absolute_command_is_reported_as_a_missing_file() {
    let sb = Sandbox::new();
    let message = message_for(&sb, "/nonexistent/x");

    assert_names_the_file(&message);
    assert!(message.contains("/nonexistent/x"), "{message}");
}

#[test]
fn a_directory_as_command_is_reported_as_not_executable() {
    let sb = Sandbox::new();
    let dir = sb.root.join("a-directory");
    std::fs::create_dir_all(&dir).unwrap();

    assert_names_the_file(&message_for(&sb, dir.to_str().unwrap()));
}

/// Regression guard: already holds.
#[test]
fn a_bare_name_is_still_reported_as_not_found_in_path() {
    let sb = Sandbox::new();
    let message = message_for(&sb, "surely-no-such-program-856");

    assert!(message.contains("not found in PATH"), "{message}");
}

#[test]
fn a_missing_command_under_home_is_not_printed_raw() {
    let sb = Sandbox::new();
    let command = sb.home.join("tools").join("absent");
    let message = message_for(&sb, command.to_str().unwrap());

    assert_names_the_file(&message);
    assert!(!message.contains(sb.home.to_str().unwrap()), "{message}");
}

#[cfg(unix)]
#[test]
fn non_executable_and_relative_paths_never_mention_path() {
    let sb = Sandbox::new();
    let plain = sb.script("plain-file", "not a program");
    for command in [plain.to_str().unwrap(), "./no/such/server"] {
        sb.write_mcp_json(&json!({ "broken": { "command": command } }));
        let out = sb.cli(&["--format", "json", "server", "validate", "broken"]);
        assert_eq!(out.code, Some(1), "{}", out.stderr);
        let result: Value = serde_json::from_str(&out.stdout).unwrap();
        let message = result["message"].as_str().unwrap();
        assert!(
            message.contains("does not exist or is not an executable file"),
            "{command}: {message}"
        );
        assert!(!message.contains("PATH"), "{command}: {message}");
    }
}
