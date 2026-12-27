//! Acceptance tests of #787, first step, through the CLI: a protected server is reported as
//! "sign-in required" with the server-error exit code, not as a generic connection failure.
//!
//! Requires the `test-fixtures` feature (implied by `--all-features`).

#![cfg(feature = "test-fixtures")]

mod common;
#[path = "../../mcp-introspector/tests/sign_in_support/mod.rs"]
mod sign_in_support;

use common::{Out, Sandbox};
use serde_json::json;
use sign_in_support::{Protected, RejectFrom, Rejection};

/// Neither generic wording stands above a sign-in or a scope error.
fn assert_no_generic_line(out: &Out) {
    let stderr = out.stderr.to_lowercase();
    assert!(!stderr.contains("connection failed"), "{}", out.stderr);
    assert!(
        !stderr.contains("failed to connect to server"),
        "{}",
        out.stderr
    );
}

fn assert_sign_in_required(out: &Out) {
    assert_eq!(out.code, Some(3), "stderr: {}", out.stderr);
    let stderr = out.stderr.to_lowercase();
    assert!(stderr.contains("sign-in required"), "{}", out.stderr);
    assert!(out.stderr.contains("Authorization"), "{}", out.stderr);
    assert_no_generic_line(out);
    assert!(out.stdout.trim().is_empty(), "stdout: {}", out.stdout);
}

fn protected_entry(sb: &Sandbox, from: RejectFrom) -> Protected {
    let server = Protected::start(from, Rejection::unauthorized("Bearer"));
    sb.add_http_server("vault", &server.url);
    server
}

#[test]
fn introspect_http_protected_server_reports_sign_in_required() {
    let sb = Sandbox::new();
    let server = Protected::start(RejectFrom::Initialize, Rejection::unauthorized("Bearer"));

    let out = sb.cli(&["introspect", "--http", &server.url]);

    assert_sign_in_required(&out);
}

#[test]
fn call_from_config_reports_sign_in_required_naming_the_server() {
    let sb = Sandbox::new();
    let server = protected_entry(&sb, RejectFrom::CallTool);

    let out = sb.cli(&["call", "--from-config", "vault", "--", "echo", "{}"]);

    assert_sign_in_required(&out);
    assert!(out.stderr.contains("vault"), "{}", out.stderr);
    assert_eq!(server.count("tools/call"), 1);
}

#[test]
fn generate_from_config_protected_server_writes_nothing() {
    let sb = Sandbox::new();
    let _server = protected_entry(&sb, RejectFrom::ListTools);
    let servers = sb.servers.display().to_string();

    let out = sb.cli(&[
        "generate",
        "--from-config",
        "vault",
        "--servers-dir",
        &servers,
    ]);

    assert_sign_in_required(&out);
    assert!(!sb.servers.join("vault").exists());
}

#[test]
fn introspect_http_insufficient_scope_names_the_scope_and_exits_3() {
    let sb = Sandbox::new();
    let server = Protected::start(
        RejectFrom::ListTools,
        Rejection::forbidden(r#"Bearer error="insufficient_scope", scope="files:write""#),
    );
    sb.write_mcp_json(&json!({"vault": {"type": "http", "url": server.url}}));

    let out = sb.cli(&["introspect", "--from-config", "vault"]);

    assert_eq!(out.code, Some(3), "stderr: {}", out.stderr);
    assert!(out.stderr.contains(r#""files:write""#), "{}", out.stderr);
    assert!(out.stderr.contains("vault"), "{}", out.stderr);
    assert_no_generic_line(&out);
}

#[test]
fn server_validate_reports_sign_in_required() {
    let sb = Sandbox::new();
    let _server = protected_entry(&sb, RejectFrom::Initialize);

    let out = sb.cli(&["server", "validate", "vault"]);

    assert_ne!(out.code, Some(0), "stdout: {}", out.stdout);
    let stdout = out.stdout.to_lowercase();
    assert!(stdout.contains("sign-in required"), "{}", out.stdout);
    assert!(out.stdout.contains("Authorization"), "{}", out.stdout);
    assert!(!stdout.contains("failed to respond"), "{}", out.stdout);
}

#[test]
fn call_rejected_at_the_handshake_reports_sign_in_required() {
    let sb = Sandbox::new();
    let _server = protected_entry(&sb, RejectFrom::Initialize);

    let out = sb.cli(&["call", "--from-config", "vault", "--", "echo", "{}"]);

    assert_sign_in_required(&out);
}

#[test]
fn drift_of_a_protected_server_reports_sign_in_required() {
    let sb = Sandbox::new();
    sb.write_mcp_json(&json!({"vault": sb.fixture_entry()}));
    sb.generate_server("vault");
    let _server = protected_entry(&sb, RejectFrom::Initialize);
    let servers = sb.servers.display().to_string();

    let out = sb.cli(&["drift", "--from-config", "vault", "--servers-dir", &servers]);

    assert_sign_in_required(&out);
}
