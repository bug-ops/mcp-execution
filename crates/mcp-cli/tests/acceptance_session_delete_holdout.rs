//! Holdout acceptance tests of #907: the remaining refusals of a session deletion.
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

use common::Sandbox;
use refusal_support::{Reply, Scripted};
use serde_json::json;

fn run_quietly(answer: Reply, args: &[&str]) {
    let server = Scripted::start(move |request| {
        if request.verb == "DELETE" {
            answer.clone()
        } else if request.rpc == "initialize" {
            Reply::normal(request).header("mcp-session-id", "SENTINELsession")
        } else {
            Reply::normal(request)
        }
    });
    let sb = Sandbox::new();
    sb.write_mcp_json(&json!({"open": {"type": "http", "url": server.url}}));

    let out = sb.cli(args);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(server.deletes(), 1, "{:?}", server.seen());
    assert!(!out.stderr.contains("ERROR"), "{}", out.stderr);
    assert!(
        !out.stderr
            .lines()
            .any(|line| line.contains("WARN") && line.contains("rmcp")),
        "{}",
        out.stderr
    );
    assert!(!out.stderr.contains("SENTINELsession"), "{}", out.stderr);
}

#[test]
fn call_with_session_deletion_answered_401_is_quiet() {
    run_quietly(
        Reply::challenges(401, &[b"Bearer"]),
        &["call", "--from-config", "open", "--", "echo", "{}"],
    );
}

#[test]
fn introspect_with_session_deletion_answered_401_is_quiet() {
    run_quietly(
        Reply::challenges(401, &[b"Bearer"]),
        &["introspect", "--from-config", "open"],
    );
}

#[test]
fn introspect_with_session_deletion_answered_404_is_quiet() {
    run_quietly(Reply::status(404), &["introspect", "--from-config", "open"]);
}
