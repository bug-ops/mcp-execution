//! Acceptance tests of #909: server text that `rmcp`'s service layer logs is bounded too.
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
use refusal_support::{Reply, Request, Scripted};
use serde_json::json;

const LONGEST_LINE: usize = 2500;

fn assert_bounded_success(out: &Out) {
    assert_eq!(out.code, Some(0), "stderr of {} bytes", out.stderr.len());
    for line in out.stderr.lines() {
        let length = line.chars().count();
        assert!(
            length <= LONGEST_LINE,
            "a line of {length} characters: {}",
            line.chars().take(200).collect::<String>()
        );
    }
}

/// A server that sends a request with an unknown, very long method before its reply to `rpc`.
fn asking_before(rpc: &'static str) -> Scripted {
    Scripted::start(move |request: &Request| {
        // The client's rejection of that request.
        if request.verb == "POST" && request.rpc.is_empty() {
            return Reply::status(202);
        }
        let Reply::Send { body, .. } = Reply::normal(request) else {
            return Reply::Stall;
        };
        if request.rpc != rpc {
            return Reply::normal(request);
        }
        let ask = json!({"jsonrpc": "2.0", "id": 900, "method": "m".repeat(5000)});
        Reply::Send {
            status: 200,
            headers: vec![("content-type", b"text/event-stream".to_vec())],
            body: format!("data: {ask}\n\ndata: {body}\n\n"),
        }
    })
}

fn run(server: &Scripted, args: &[&str]) -> Out {
    let sb = Sandbox::new();
    sb.write_mcp_json(&json!({"open": {"type": "http", "url": server.url}}));
    sb.cli(args)
}

#[test]
fn introspect_with_oversized_instructions_is_bounded() {
    let server = Scripted::start(|request| {
        if request.rpc != "initialize" {
            return Reply::normal(request);
        }
        let reply = json!({"jsonrpc": "2.0", "id": request.id, "result": {
            "protocolVersion": "2025-06-18",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "verbose", "version": "1"},
            "instructions": "i".repeat(3_000_000),
        }});
        Reply::Send {
            status: 200,
            headers: vec![("content-type", b"application/json".to_vec())],
            body: reply.to_string(),
        }
    });

    let out = run(&server, &["introspect", "--from-config", "open"]);

    assert_bounded_success(&out);
}

#[test]
fn call_with_a_long_unknown_request_method_is_bounded() {
    let server = asking_before("tools/call");

    let out = run(
        &server,
        &["call", "--from-config", "open", "--", "echo", "{}"],
    );

    assert_bounded_success(&out);
}

#[test]
fn introspect_with_a_long_unknown_request_method_is_bounded() {
    let server = asking_before("tools/list");

    let out = run(&server, &["introspect", "--from-config", "open"]);

    assert_bounded_success(&out);
}
