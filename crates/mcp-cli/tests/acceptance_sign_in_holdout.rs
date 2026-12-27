//! Holdout acceptance tests of #787, first step, through the CLI.
//!
//! Requires the `test-fixtures` feature (implied by `--all-features`).

#![cfg(feature = "test-fixtures")]

mod common;
#[path = "../../mcp-introspector/tests/sign_in_support/mod.rs"]
mod sign_in_support;

use common::Sandbox;
use serde_json::json;
use sign_in_support::{Protected, RejectFrom, Rejection};

#[test]
fn introspect_with_a_rejected_authorization_header_stays_a_connection_failure() {
    let sb = Sandbox::new();
    let server = Protected::start(RejectFrom::Initialize, Rejection::unauthorized("Bearer"));

    let out = sb.cli(&[
        "introspect",
        "--http",
        &server.url,
        "--header",
        "Authorization=Bearer SENTINELtoken",
    ]);

    assert_eq!(out.code, Some(3), "stderr: {}", out.stderr);
    let stderr = out.stderr.to_lowercase();
    assert!(stderr.contains("connection failed"), "{}", out.stderr);
    assert!(!stderr.contains("sign-in required"), "{}", out.stderr);
    assert!(!out.stderr.contains("SENTINELtoken"), "{}", out.stderr);
}

#[test]
fn server_validate_names_the_missing_scope() {
    let sb = Sandbox::new();
    let server = Protected::start(
        RejectFrom::ListTools,
        Rejection::forbidden(r#"Bearer error="insufficient_scope", scope="files:write""#),
    );
    sb.write_mcp_json(&json!({"vault": {"type": "http", "url": server.url}}));

    let out = sb.cli(&["server", "validate", "vault"]);

    assert_ne!(out.code, Some(0), "stdout: {}", out.stdout);
    assert!(out.stdout.contains("files:write"), "{}", out.stdout);
}

#[test]
fn call_drift_and_generate_print_no_generic_line_above_a_scope_error() {
    let sb = Sandbox::new();
    sb.write_mcp_json(&json!({"vault": sb.fixture_entry()}));
    sb.generate_server("vault");
    let server = Protected::start(
        RejectFrom::Initialize,
        Rejection::forbidden(r#"Bearer error="insufficient_scope", scope="files:write""#),
    );
    sb.write_mcp_json(&json!({"vault": {"type": "http", "url": server.url}}));
    let servers = sb.servers.display().to_string();

    // `call` has no package here: with one it refuses the changed definition before it connects.
    let bare = Sandbox::new();
    bare.write_mcp_json(&json!({"vault": {"type": "http", "url": server.url}}));

    for (sb, args) in [
        (
            &bare,
            &["call", "--from-config", "vault", "--", "echo", "{}"][..],
        ),
        (
            &sb,
            &["drift", "--from-config", "vault", "--servers-dir", &servers][..],
        ),
        (
            &sb,
            &[
                "generate",
                "--from-config",
                "vault",
                "--servers-dir",
                &servers,
            ][..],
        ),
    ] {
        let out = sb.cli(args);

        assert_eq!(out.code, Some(3), "{args:?}: {}", out.stderr);
        assert!(
            out.stderr.contains(r#""files:write""#),
            "{args:?}: {}",
            out.stderr
        );
        let stderr = out.stderr.to_lowercase();
        assert!(!stderr.contains("connection failed"), "{}", out.stderr);
        assert!(
            !stderr.contains("failed to connect to server"),
            "{}",
            out.stderr
        );
    }
}
