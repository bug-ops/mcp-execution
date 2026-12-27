//! Acceptance tests of #907: a session that the server refuses to delete, or never answers for,
//! leaves a successful command successful and quiet.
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

const SESSION: &str = "SENTINELsession";

fn deleting_with(answer: Reply) -> (Sandbox, Scripted) {
    let server = Scripted::start(move |request| {
        if request.verb == "DELETE" {
            answer.clone()
        } else if request.rpc == "initialize" {
            Reply::normal(request).header("mcp-session-id", SESSION)
        } else {
            Reply::normal(request)
        }
    });
    let sb = Sandbox::new();
    sb.write_mcp_json(&json!({"open": {"type": "http", "url": server.url}}));
    (sb, server)
}

fn assert_quiet_success(out: &Out, server: &Scripted) {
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
    assert!(!out.stderr.contains(SESSION), "{}", out.stderr);
}

fn call_is_quiet(answer: Reply) {
    let (sb, server) = deleting_with(answer);

    let out = sb.cli(&["call", "--from-config", "open", "--", "echo", "{}"]);

    assert_quiet_success(&out, &server);
}

fn introspect_is_quiet(answer: Reply) {
    let (sb, server) = deleting_with(answer);

    let out = sb.cli(&["introspect", "--from-config", "open"]);

    assert_quiet_success(&out, &server);
}

#[test]
fn call_with_session_deletion_answered_404_is_quiet() {
    call_is_quiet(Reply::status(404));
}

#[test]
fn call_with_session_deletion_answered_500_is_quiet() {
    call_is_quiet(Reply::status(500));
}

#[test]
fn call_with_session_deletion_never_answered_is_quiet() {
    call_is_quiet(Reply::Stall);
}

#[test]
fn introspect_with_session_deletion_answered_500_is_quiet() {
    introspect_is_quiet(Reply::status(500));
}

#[test]
fn introspect_with_session_deletion_never_answered_is_quiet() {
    introspect_is_quiet(Reply::Stall);
}
