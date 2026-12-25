//! Acceptance tests of packages made through the MCP server (#786, P1-AC7): they match the
//! `mcp.json` entry when command, arguments, environment names and unmasked values are equal.
//!
//! Drives the `mcp-execution` server binary built next to the CLI, so build the whole workspace.
//! Requires the `test-fixtures` feature.

#![cfg(all(unix, feature = "test-fixtures"))]
mod common;
mod definition;
mod definition_server;

use definition::{GENERATE_HINT, call_echo, recorded_definition};
use definition_server::{entry, saved_by_server};
use serde_json::json;

#[test]
fn a_server_made_package_matches_although_a_credential_value_differs() {
    let sb = saved_by_server(&json!({"API_KEY": "agent-value", "LOG_LEVEL": "debug"}));
    sb.write_mcp_json(&json!({
        "fixture": entry(&sb, &json!({"API_KEY": "entry-value", "LOG_LEVEL": "debug"}))
    }));
    let _ = recorded_definition(&sb);

    let out = call_echo(&sb, &[]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
}

#[test]
fn a_server_made_package_with_another_unmasked_value_is_refused() {
    let sb = saved_by_server(&json!({"LOG_LEVEL": "info"}));
    sb.write_mcp_json(&json!({"fixture": entry(&sb, &json!({"LOG_LEVEL": "debug"}))}));

    let out = call_echo(&sb, &[]);

    assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    assert!(out.stderr.contains(GENERATE_HINT), "{}", out.stderr);
}

#[test]
fn a_missing_environment_name_does_not_match() {
    let sb = saved_by_server(&json!({}));
    sb.write_mcp_json(&json!({"fixture": entry(&sb, &json!({"LOG_LEVEL": "debug"}))}));

    let out = call_echo(&sb, &[]);

    assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    assert!(out.stderr.contains(GENERATE_HINT), "{}", out.stderr);
}
