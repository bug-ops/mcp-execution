//! Holdout acceptance tests of packages made through the MCP server (#786, P1-AC7).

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
fn an_empty_value_does_not_match_a_set_one() {
    assert_ne!(
        recorded(&json!({"LOG_LEVEL": ""})),
        entry(&[("LOG_LEVEL", "debug")], None)
    );
}

#[test]
fn an_entry_with_cwd_does_not_match() {
    let made = recorded(&json!({}));

    assert_eq!(made, entry(&[], None));
    assert_ne!(made, entry(&[], Some(&std::env::temp_dir())));
}
