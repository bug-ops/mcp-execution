//! Holdout acceptance tests of #909: a session id and a 401 challenge of a remote server are
//! bounded in every log line.
//!
//! Requires the `test-fixtures` feature (implied by `--all-features`).

#![cfg(feature = "test-fixtures")]

mod common;
#[expect(
    dead_code,
    reason = "shared by several test crates; each uses a subset"
)]
#[path = "../../mcp-introspector/tests/refusal_support/mod.rs"]
mod refusal_support;

use common::{Out, Sandbox};
use refusal_support::{Reply, Scripted};
use serde_json::json;

fn assert_bounded(out: &Out) {
    for line in out.stderr.lines() {
        let length = line.chars().count();
        assert!(length <= 2500, "a line of {length} characters");
    }
}

#[test]
fn introspect_oversized_401_challenge_is_bounded_and_still_requires_sign_in() {
    let server = Scripted::start(|_| {
        let challenge = format!(r#"Bearer realm="{}""#, "r".repeat(5000));
        Reply::challenges(401, &[challenge.as_bytes()])
    });

    let out = Sandbox::new().cli(&["introspect", "--http", &server.url]);

    assert_eq!(out.code, Some(3));
    assert!(out.stderr.to_lowercase().contains("sign-in required"));
    assert_bounded(&out);
}

#[test]
fn call_with_an_oversized_session_id_is_bounded() {
    let server = Scripted::start(|request| {
        if request.verb == "DELETE" {
            Reply::status(500)
        } else if request.rpc == "initialize" {
            Reply::normal(request).header("mcp-session-id", "i".repeat(5000))
        } else {
            Reply::normal(request)
        }
    });
    let sb = Sandbox::new();
    sb.write_mcp_json(&json!({"open": {"type": "http", "url": server.url}}));

    let out = sb.cli(&["call", "--from-config", "open", "--", "echo", "{}"]);

    assert_eq!(out.code, Some(0), "stderr length: {}", out.stderr.len());
    assert_bounded(&out);
}
