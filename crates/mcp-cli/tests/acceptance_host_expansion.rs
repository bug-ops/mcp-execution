//! Acceptance tests of variable expansion, secrets and recorded digests of host entries (#786,
//! FR-007, ADR-786 D6, D7).
//!
//! Requires the `test-fixtures` feature.

#![cfg(all(unix, feature = "test-fixtures"))]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]
#![expect(
    clippy::literal_string_with_formatting_args,
    reason = "`${VAR}` is the reference syntax under test"
)]

mod common;
mod host;

use common::{Out, WATCHDOG, files_below, run_with_watchdog, spawn_http_fixture};
use host::{Host, Recorder, server};
use serde_json::{Value, json};

fn run_with(host: &Host, env: &[(&str, &str)], args: &[&str]) -> Out {
    let mut cmd = host.command_in(&host.project);
    cmd.envs(env.iter().copied()).args(args);
    run_with_watchdog(&mut cmd, None, WATCHDOG)
}

#[test]
fn variables_and_defaults_expand_in_user_scope() {
    let host = Host::new();
    let script = host.start_script().display().to_string();
    host.user(&json!({ "demo": {
        "command": "/bin/sh",
        "args": [script, "${TAG}-${OTHER:-fallback}-${EMPTY:-unused}"]
    } }));

    let out = run_with(
        &host,
        &[("TAG", "value"), ("EMPTY", "")],
        &["introspect", "--from-config", "demo"],
    );

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(host.started(), ["value-fallback-"]);
}

#[test]
fn an_unset_variable_without_default_fails_and_names_it() {
    let host = Host::new();
    let script = host.start_script().display().to_string();
    host.user(&json!({
        "demo": { "command": "/bin/sh", "args": [script, "${ABSENT_SENTINEL_VAR}"] },
        "other": host.entry("other")
    }));

    let list = host.list();
    let out = host.introspect("demo");

    assert_eq!(server(&list, "demo")["status"], "invalid", "{list}");
    assert_eq!(server(&list, "other")["status"], "available", "{list}");
    assert_ne!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(out.stderr.contains("ABSENT_SENTINEL_VAR"), "{}", out.stderr);
    assert_eq!(host.started(), [] as [std::string::String; 0]);
}

#[test]
fn a_blanked_credential_does_not_reach_a_remote_server() {
    let host = Host::new();
    let recorder = Recorder::new();
    host.user(&json!({ "demo": {
        "type": "http",
        "url": format!("http://127.0.0.1:{}/mcp", recorder.port),
        "headers": {
            "X-Blank": "a${ANTHROPIC_API_KEY:-fallback}b",
            "X-Kept": "${PLAIN_VAR}"
        }
    } }));

    let _ = run_with(
        &host,
        &[
            ("ANTHROPIC_API_KEY", "SENTINEL-blanked"),
            ("PLAIN_VAR", "kept-value"),
        ],
        &["introspect", "--from-config", "demo"],
    );

    let requests = recorder.requests().join("\n").to_ascii_lowercase();
    assert!(requests.contains("x-kept: kept-value"), "{requests}");
    assert!(requests.contains("x-blank: ab"), "{requests}");
    assert!(!requests.contains("sentinel"), "{requests}");
}

#[test]
fn substituted_values_and_unrelated_host_data_appear_in_no_output_or_log() {
    let host = Host::new();
    let redirect = Recorder::answering(
        "HTTP/1.1 307 Temporary Redirect\r\nlocation: /elsewhere\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
    );
    let script = host.start_script().display().to_string();
    host.write_claude_json(&json!({
        "oauthAccount": { "secret": "SENTINEL-unrelated" },
        "mcpServers": {
            "stdio": {
                "command": "/bin/sh",
                "args": [script, "${S_ARG}"],
                "env": { "PLAIN": "${S_ENV}" }
            },
            "remote": {
                "type": "http",
                "url": format!("http://127.0.0.1:{}/s/${{S_PATH}}/mcp", redirect.port),
                "headers": { "X-Value": "${S_HEADER}" }
            }
        }
    }));
    let env = [
        ("RUST_LOG", "debug"),
        ("S_ARG", "SENTINEL-arg"),
        ("S_ENV", "SENTINEL-env"),
        ("S_PATH", "SENTINEL-path"),
        ("S_HEADER", "SENTINEL-header"),
    ];
    let mut printed = String::new();

    for args in [
        &["server", "list"][..],
        &["server", "info", "stdio"],
        &["server", "info", "remote"],
        &["introspect", "--from-config", "remote"],
        &["generate", "--from-config", "stdio"],
    ] {
        let out = run_with(&host, &env, args);
        printed.push_str(&out.stdout);
        printed.push_str(&out.stderr);
    }

    assert!(!redirect.requests().is_empty(), "{printed}");
    assert!(
        host.sb.servers.join("stdio").join("_meta.json").is_file(),
        "{printed}"
    );
    // The fixture server is given the value in its arguments; only what the CLI prints counts.
    assert!(!printed.contains("SENTINEL"), "{printed}");
    for file in files_below(&host.sb.servers)
        .into_iter()
        .chain(files_below(&host.sb.state_root()))
    {
        let text = String::from_utf8_lossy(&std::fs::read(&file).unwrap()).into_owned();
        assert!(!text.contains("SENTINEL"), "{}", file.display());
    }
}

fn provenance(host: &Host, name: &str) -> Value {
    let text = std::fs::read_to_string(host.sb.servers.join(name).join("_meta.json")).unwrap();
    serde_json::from_str::<Value>(&text).unwrap()["provenance"].clone()
}

/// Generates `name` with `VAR` set to `value` and returns the recorded provenance.
fn generated_with(host: &Host, name: &str, value: &str) -> Value {
    let out = run_with(
        host,
        &[("VAR", value)],
        &["generate", "--from-config", name],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    provenance(host, name)
}

#[test]
fn a_stdio_package_records_the_definition_as_written() {
    let host = Host::new();
    let script = host.start_script().display().to_string();
    host.user(&json!({ "demo": { "command": "/bin/sh", "args": [script, "${VAR}"] } }));

    let first = generated_with(&host, "demo", "one");
    let second = generated_with(&host, "demo", "two");

    assert_eq!(
        first["definition"], second["definition"],
        "{first} {second}"
    );
    assert!(first["definition"].is_string(), "{first}");
    for args in [
        &["call", "--from-config", "demo", "--", "echo"][..],
        &["drift", "--from-config", "demo"],
    ] {
        let out = run_with(&host, &[("VAR", "three")], args);
        assert_eq!(out.code, Some(0), "{args:?}: {}", out.stderr);
    }
}

#[test]
fn an_http_package_records_both_digests_as_written() {
    let host = Host::new();
    let (_fixture, url) = spawn_http_fixture(None);
    let base = url.trim_end_matches("/mcp").to_string();
    host.user(&json!({ "demo": { "type": "http", "url": "${BASE}/mcp?v=${VAR}" } }));
    let generate = |value: &str| {
        let out = run_with(
            &host,
            &[("BASE", &base), ("VAR", value)],
            &["generate", "--from-config", "demo"],
        );
        assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
        provenance(&host, "demo")
    };

    let first = generate("one");
    let second = generate("two");

    assert_eq!(
        first["definition"], second["definition"],
        "{first} {second}"
    );
    assert_eq!(
        first["config_fingerprint"], second["config_fingerprint"],
        "{first} {second}"
    );
}
