//! The call-time definition check for a server of a host and a package that recorded no
//! definition (#786, ADR-786 D7).
//!
//! Requires the `test-fixtures` feature.

#![cfg(all(unix, feature = "test-fixtures"))]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;
mod definition;

use common::Sandbox;
use definition::{call_echo, forget_definition, register, started_entry, started_file, starts};
use serde_json::{Value, json};

/// A package without a recorded definition, made from the `mcp.json` entry for `pkg-a`, while
/// the user scope of Claude Code registers the same name for `package`.
fn registered_in_the_host_as(package: &str) -> Sandbox {
    let sb = Sandbox::new();
    register(&sb, &started_entry(&sb, "pkg-a"));
    sb.generate();
    forget_definition(&sb);
    let host: Value = json!({ "mcpServers": { "fixture": started_entry(&sb, package) } });
    std::fs::write(sb.home.join(".claude.json"), host.to_string()).unwrap();
    let _ = std::fs::remove_file(started_file(&sb));
    sb.clear_fixture_log();
    sb
}

#[test]
fn a_host_entry_that_differs_from_mcp_json_is_refused_and_starts_nothing() {
    let sb = registered_in_the_host_as("pkg-b");

    let out = call_echo(&sb, &[]);

    assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    assert_eq!(starts(&sb), 0);
    assert!(sb.fixture_log().is_empty(), "{:?}", sb.fixture_log());
}

#[test]
fn a_host_entry_equal_to_mcp_json_is_called() {
    let sb = registered_in_the_host_as("pkg-a");

    let out = call_echo(&sb, &[]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(starts(&sb), 1);
}
