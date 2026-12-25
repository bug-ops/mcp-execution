//! Acceptance tests of packages made through the MCP server (#786, P1-AC7): the recorded
//! definition equals that of the `mcp.json` entry when command, arguments, environment names and
//! unmasked values are equal. That a call compares the two is covered by the CLI tests.

#![cfg(unix)]
#![expect(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod definition_record;

use definition_record::{entry, recorded};
use serde_json::json;

#[test]
fn a_server_made_package_matches_although_a_credential_value_differs() {
    let made = recorded(&json!({"API_KEY": "agent-value", "LOG_LEVEL": "debug"}));

    let registered = entry(&[("API_KEY", "entry-value"), ("LOG_LEVEL", "debug")], None);

    assert_eq!(made, registered);
}

#[test]
fn a_server_made_package_with_another_unmasked_value_does_not_match() {
    let made = recorded(&json!({"LOG_LEVEL": "info"}));

    assert_ne!(made, entry(&[("LOG_LEVEL", "debug")], None));
}

#[test]
fn a_missing_environment_name_does_not_match() {
    assert_ne!(recorded(&json!({})), entry(&[("LOG_LEVEL", "debug")], None));
}
