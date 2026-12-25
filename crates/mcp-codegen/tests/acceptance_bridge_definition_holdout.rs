//! Holdout acceptance tests of the definition digest in the generated bridge (#786, P1-AC8).
//!
//! Requires `tsc` and Node.js.

#![expect(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod definition_bridge;
mod support;

use definition_bridge::sent_definitions;
use mcp_execution_core::provenance::DefinitionFingerprint;
use serde_json::json;
use support::test_config;

#[test]
fn special_server_ids_yield_a_valid_bridge() {
    for id in ["it's", "a.b:c_d"] {
        let Some(sent) = sent_definitions("special_server_ids_yield_a_valid_bridge", id, &[id])
        else {
            return;
        };

        let digest = DefinitionFingerprint::compute(&test_config());
        assert_eq!(sent, [json!(digest.as_str())], "{id}");
    }
}
