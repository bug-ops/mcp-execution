//! Acceptance tests of the definition check in the helper's session pool (#786, P1-AC2), driven
//! over the `helper` command's stdio protocol.
//!
//! Requires the `test-fixtures` feature.

#![cfg(feature = "test-fixtures")]
mod common;
mod definition;
mod definition_client;

use common::Sandbox;
use definition::recorded_definition;
use definition_client::{Client, OTHER_DIGEST, inits, request};

fn generated() -> (Sandbox, String) {
    let sb = Sandbox::new();
    sb.generate();
    let digest = recorded_definition(&sb);
    sb.clear_fixture_log();
    (sb, digest)
}

#[test]
fn another_digest_fails_beside_an_open_session_which_keeps_serving() {
    let (sb, digest) = generated();
    let mut client = Client::start(&sb);
    assert_eq!(client.ask(&request(1, &digest))["value"]["n"], 1);

    let refused = client.ask(&request(2, OTHER_DIGEST));

    assert_eq!(refused["error"]["kind"], "call_failed", "{refused}");
    let message = refused.to_string();
    assert!(message.contains(definition::GENERATE_HINT), "{message}");
    assert!(message.contains("--servers-dir"), "{message}");
    assert_eq!(client.ask(&request(3, &digest))["value"]["n"], 3);
    assert_eq!(inits(&sb), 1);
}

#[test]
fn a_refused_first_request_starts_no_server() {
    let (sb, _) = generated();
    let mut client = Client::start(&sb);

    let refused = client.ask(&request(1, OTHER_DIGEST));

    assert_eq!(refused["error"]["kind"], "call_failed", "{refused}");
    assert!(sb.fixture_log().is_empty(), "{:?}", sb.fixture_log());
}

/// The refusals of one run must not pin the definition they were compared with (#873).
#[test]
fn a_restored_mcp_json_is_read_again_after_refused_requests() {
    let (sb, digest) = generated();
    let mut changed = sb.fixture_entry();
    changed["args"] = serde_json::json!([sb.marker(), "changed"]);
    sb.write_mcp_json(&serde_json::json!({ common::SERVER: changed }));
    let mut client = Client::start(&sb);
    client.send(&[request(1, &digest), request(2, &digest)]);
    for refused in [client.next(), client.next()] {
        assert_eq!(refused["error"]["kind"], "call_failed", "{refused}");
    }
    assert_eq!(inits(&sb), 0, "{:?}", sb.fixture_log());

    sb.write_mcp_json(&serde_json::json!({ common::SERVER: sb.fixture_entry() }));

    let answer = client.ask(&request(3, &digest));
    assert_eq!(answer["value"]["n"], 3, "{answer}");
}

#[test]
fn concurrent_wrong_then_correct_requests_start_one_server() {
    let (sb, digest) = generated();

    definition_client::concurrent(&sb, &digest, [OTHER_DIGEST, &digest]);
}
