//! Acceptance tests of the definition digest in the generated bridge (#786, P1-AC8): it is sent
//! only for the package's own server id, and any id `ServerId` accepts yields a valid bridge.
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
fn bridge_sends_the_definition_only_for_its_own_server() {
    let Some(sent) = sent_definitions(
        "bridge_sends_the_definition_only_for_its_own_server",
        "github",
        &["github", "other"],
    ) else {
        return;
    };

    let digest = DefinitionFingerprint::compute(&test_config());
    assert_eq!(sent, [json!(digest.as_str()), json!(null)]);
}
