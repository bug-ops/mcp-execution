//! Holdout acceptance tests of the definition check in the session pool (#786, P1-AC2).

#![cfg(feature = "test-fixtures")]

mod common;
mod definition;
mod definition_client;

use common::Sandbox;
use definition::recorded_definition;
use definition_client::OTHER_DIGEST;

#[test]
fn concurrent_correct_then_wrong_requests_start_one_server() {
    let sb = Sandbox::new();
    sb.generate();
    let digest = recorded_definition(&sb);
    sb.clear_fixture_log();

    definition_client::concurrent(&sb, &digest, [&digest, OTHER_DIGEST]);
}
