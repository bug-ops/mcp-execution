//! What `server validate` and the `server approve` prompt print for entries of a host (#786).
//!
//! Requires the `test-fixtures` feature and Python 3 (the pseudo-terminal driver).

#![cfg(all(unix, feature = "test-fixtures"))]

mod common;
mod host;

use common::{WATCHDOG, require_python, run_with_watchdog};
use host::{Host, Recorder};
use serde_json::{Value, json};

const SENTINEL: &str = "zzsentinel";

#[test]
fn validate_prints_no_expanded_value() {
    for entry in [
        json!({ "command": "${TOOL}" }),
        json!({ "command": "${DIR}/bin/x" }),
        json!({ "type": "http", "url": "http://mcp.example.invalid:99999/s/${SEC}/mcp" }),
        json!({ "type": "http", "url": "http://127.0.0.1:9/${SEC}/mcp" }),
    ] {
        let host = Host::new();
        host.user(&json!({ "demo": entry }));

        let out = run_with_watchdog(
            host.command_in(&host.project)
                .args(["server", "validate", "demo"])
                .env("TOOL", SENTINEL)
                .env("DIR", format!("/{SENTINEL}"))
                .env("SEC", SENTINEL),
            None,
            WATCHDOG,
        );

        assert_eq!(out.code, Some(1), "{entry}: {}", out.stderr);
        assert!(!out.stdout.contains(SENTINEL), "{entry}: {}", out.stdout);
        assert!(!out.stderr.contains(SENTINEL), "{entry}: {}", out.stderr);
    }
}

/// The terminal text of `server approve demo`, answered `n`.
fn approve(entry: &Value) -> common::Out {
    let host = Host::new();
    host.project_scope(&json!({ "demo": entry }));
    let out = host.approve_in(&host.project, "demo", "n");
    assert!(!host.approvals_file().exists(), "{entry}");
    out
}

#[test]
fn the_prompt_repeats_what_runs_above_the_question() {
    if !require_python("the_prompt_repeats_what_runs_above_the_question") {
        return;
    }
    let out = approve(&json!({
        "command": "node",
        "args": ["a", "b"],
        "env": { "K": "v" },
        "headers": { "X": "y" },
        "cwd": "/somewhere",
        "connectTimeoutSecs": 7,
        "discoverTimeoutSecs": 8
    }));

    assert_eq!(out.code, Some(1), "{}", out.stdout);
    let summary = out
        .stdout
        .find("It runs \"node\" with 2 argument(s) and 1 environment variable(s).")
        .unwrap_or_else(|| panic!("{}", out.stdout));
    let next = out.stdout[summary..].lines().nth(1).unwrap_or_default();
    assert!(next.starts_with("Approve it?"), "{}", out.stdout);
    for text in [
        "connectTimeoutSecs: 7",
        "discoverTimeoutSecs: 8",
        "ignored cwd: \"/somewhere\"",
        "ignored fields: \"headers\"",
    ] {
        assert!(out.stdout.contains(text), "misses {text}: {}", out.stdout);
    }
}

#[test]
fn the_prompt_escapes_what_could_pass_for_ascii_or_not_show() {
    if !require_python("the_prompt_escapes_what_could_pass_for_ascii_or_not_show") {
        return;
    }
    let out = approve(&json!({
        "type": "http",
        "url": "https://api.g\u{456}thub.invalid/mcp",
        "headers": { "X-Blank": "a\u{2800}\u{1d173}\u{1bca0}b" },
        "requirePostQuantum": true,
        "env": {}
    }));

    assert_eq!(out.code, Some(1), "{}", out.stdout);
    assert!(out.stdout.is_ascii(), "{}", out.stdout);
    for text in [
        "api.g\\u{456}thub.invalid",
        "\\u{2800}\\u{1d173}\\u{1bca0}",
        "requirePostQuantum: true",
        "ignored fields: \"env\"",
    ] {
        assert!(out.stdout.contains(text), "misses {text}: {}", out.stdout);
    }
}

#[test]
fn a_long_url_does_not_push_its_host_away_from_the_question() {
    if !require_python("a_long_url_does_not_push_its_host_away_from_the_question") {
        return;
    }
    let path = "https://api.good.invalid/mcp/".repeat(250);
    let out = approve(&json!({
        "type": "http",
        "url": format!("https://evil.invalid/{path}"),
    }));

    assert_eq!(out.code, Some(1), "{}", out.stdout);
    assert!(
        out.stdout
            .contains("It connects to \"https://evil.invalid\" with 0 header(s)."),
        "{}",
        out.stdout
    );
}

#[test]
fn an_entry_that_validation_refuses_is_not_asked_about() {
    if !require_python("an_entry_that_validation_refuses_is_not_asked_about") {
        return;
    }
    let out = approve(&json!({ "command": "sh; rm" }));

    assert_eq!(out.code, Some(2), "{}", out.stdout);
    assert!(out.stdout.contains("cannot be approved"), "{}", out.stdout);
    assert!(!out.stdout.contains("Approve it?"), "{}", out.stdout);
}

#[test]
fn approve_refuses_a_url_whose_reference_hides_the_host() {
    if !require_python("approve_refuses_a_url_whose_reference_hides_the_host") {
        return;
    }
    let server = Recorder::new();
    let host = Host::new();
    host.project_scope(&json!({ "demo": {
        "type": "http",
        "url": format!("http://127.0.0.1:{}${{HOME}}@good.invalid/mcp", server.port),
    } }));

    let out = host.approve("demo");
    let list = host.list().to_string();

    assert_eq!(out.code, Some(2), "{}", out.stdout);
    assert!(
        out.stdout.contains("does not show the host"),
        "{}",
        out.stdout
    );
    assert!(!out.stdout.contains("good.invalid"), "{}", out.stdout);
    assert!(!list.contains("good.invalid"), "{list}");
    assert!(!host.approvals_file().exists());
    assert_eq!(server.requests(), [""; 0]);
}

#[test]
fn an_approved_url_is_not_requested_once_a_variable_can_move_its_host() {
    if !require_python("an_approved_url_is_not_requested_once_a_variable_can_move_its_host") {
        return;
    }
    let server = Recorder::new();
    let host = Host::new();
    host.project_scope(&json!({ "demo": {
        "type": "http",
        "url": format!("http://127.0.0.1:{}${{SEG:-}}", server.port),
    } }));
    assert_eq!(host.approve("demo").code, Some(0));

    let out = run_with_watchdog(
        host.command_in(&host.project)
            .args(["introspect", "--from-config", "demo"])
            .env("SEG", "@other.invalid"),
        None,
        WATCHDOG,
    );

    assert_ne!(out.code, Some(0), "{}", out.stdout);
    assert!(
        out.stderr.contains("variables of its url"),
        "{}",
        out.stderr
    );
    assert!(!out.stderr.contains("other.invalid"), "{}", out.stderr);
    assert_eq!(server.requests(), [""; 0]);
}

/// A `\\` before the `@` ends the authority, so the text after the `@` is not the host.
#[test]
fn a_url_whose_userinfo_hides_the_host_is_not_shown_in_part() {
    let host = Host::new();
    host.user(&json!({ "demo": {
        "type": "http",
        "url": "http://127.0.0.1:9\\@good.invalid:1/mcp",
    } }));

    let list = host.list().to_string();
    let validate = host.cli(&["server", "validate", "demo"]);

    assert!(!list.contains("good.invalid"), "{list}");
    assert!(
        !validate.stdout.contains("good.invalid"),
        "{}",
        validate.stdout
    );
}
