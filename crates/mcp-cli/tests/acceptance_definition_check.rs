//! Acceptance tests of the call-time definition check (#786, FR-004; P1-AC1, AC4, AC5, AC6,
//! AC9): a package refuses to call a server whose definition changed since `generate`.
//!
//! Requires the `test-fixtures` feature and Node.js 24.7+.

#![cfg(all(unix, feature = "test-fixtures"))]
mod common;
mod definition;
mod definition_client;

use common::{Out, Sandbox, files_below, require_node, run_with_watchdog, spawn_http_fixture};
use definition::{
    GENERATE_HINT, call_echo, forget_definition, node_tool, recorded_definition, redefined,
    register, run_echo, started_entry, starts,
};
use serde_json::json;

fn assert_call_refused(sb: &Sandbox, out: &Out) {
    assert_eq!(
        out.code,
        Some(2),
        "stdout: {} stderr: {}",
        out.stdout,
        out.stderr
    );
    assert!(out.stderr.contains(GENERATE_HINT), "{}", out.stderr);
    assert_eq!(starts(sb), 0, "no process may start");
    assert!(sb.fixture_log().is_empty(), "{:?}", sb.fixture_log());
}

#[test]
fn call_refuses_a_redefined_server_and_works_again_after_generate() {
    let sb = redefined();

    let out = call_echo(&sb, &[]);
    assert_call_refused(&sb, &out);

    sb.generate();
    let out = call_echo(&sb, &[]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
}

#[test]
fn run_refuses_a_redefined_server_and_works_again_after_generate() {
    if !require_node("run_refuses_a_redefined_server_and_works_again_after_generate") {
        return;
    }
    let sb = redefined();

    let out = run_echo(&sb);
    assert!(
        out.stdout.contains("KIND=call_failed"),
        "{} {}",
        out.stdout,
        out.stderr
    );
    assert!(out.stdout.contains(GENERATE_HINT), "{}", out.stdout);
    assert_eq!(starts(&sb), 0, "no process may start");

    sb.generate();
    let out = run_echo(&sb);
    assert!(
        out.stdout.contains(r#"OK={"a":1}"#),
        "{} {}",
        out.stdout,
        out.stderr
    );
}

#[test]
fn drift_prefers_the_definition_over_the_argument_count() {
    let sb = redefined();

    let out = sb.cli(&["drift", "--from-config", "fixture"]);

    assert_eq!(
        out.code,
        Some(5),
        "stdout: {} stderr: {}",
        out.stdout,
        out.stderr
    );
}

#[test]
fn package_without_a_definition_keeps_working_and_drift_is_unchanged() {
    let sb = redefined();
    forget_definition(&sb);

    let out = call_echo(&sb, &[]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let drift = sb.cli(&["drift", "--from-config", "fixture"]);
    assert_eq!(
        drift.code,
        Some(0),
        "stdout: {} stderr: {}",
        drift.stdout,
        drift.stderr
    );
}

#[test]
fn call_refuses_a_sidecar_it_cannot_parse_and_starts_nothing() {
    let sb = redefined();
    std::fs::write(sb.servers.join("fixture").join("_meta.json"), "{not json").unwrap();

    let out = call_echo(&sb, &[]);

    assert_eq!(
        out.code,
        Some(2),
        "stdout: {} stderr: {}",
        out.stdout,
        out.stderr
    );
    assert_eq!(starts(&sb), 0);
}

#[test]
fn call_with_servers_dir_checks_the_package_there_and_names_it() {
    let sb = Sandbox::new();
    let custom = sb.root.join("custom dir");
    let dir = custom.display().to_string();
    register(&sb, &started_entry(&sb, "pkg-a"));
    let out = sb.cli(&[
        "generate",
        "--from-config",
        "fixture",
        "--servers-dir",
        &dir,
    ]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);

    let out = call_echo(&sb, &["--servers-dir", &dir]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);

    register(&sb, &started_entry(&sb, "pkg-b"));
    let _ = std::fs::remove_file(definition::started_file(&sb));
    sb.clear_fixture_log();
    let out = call_echo(&sb, &["--servers-dir", &dir]);
    assert_call_refused(&sb, &out);
    assert!(out.stderr.contains("--servers-dir"), "{}", out.stderr);
    assert!(out.stderr.contains(&dir), "{}", out.stderr);
}

#[test]
fn call_refuses_a_given_servers_dir_without_the_package() {
    let sb = Sandbox::new();
    register(&sb, &started_entry(&sb, "pkg-a"));
    sb.generate();
    register(&sb, &started_entry(&sb, "pkg-b"));
    let _ = std::fs::remove_file(definition::started_file(&sb));
    sb.clear_fixture_log();
    let empty = sb.root.join("empty");
    std::fs::create_dir_all(empty.join("fixture")).unwrap();

    for dir in [sb.root.join("servrs"), empty] {
        let out = call_echo(&sb, &["--servers-dir", &dir.display().to_string()]);

        assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
        assert!(out.stderr.contains("_meta.json"), "{}", out.stderr);
        assert_eq!(starts(&sb), 0, "no process may start");
    }
}

#[test]
fn call_says_that_no_package_can_exist_under_a_name_that_is_not_a_slug() {
    let sb = Sandbox::new();
    sb.write_mcp_json(&serde_json::json!({ "Not_A_Slug": started_entry(&sb, "pkg-a") }));
    let dir = sb.servers.display().to_string();

    let out = sb.cli(&[
        "call",
        "--from-config",
        "Not_A_Slug",
        "--servers-dir",
        &dir,
        "--",
        "echo",
    ]);

    assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("no package can exist"),
        "{}",
        out.stderr
    );
    assert!(
        !out.stderr.contains("generate the package"),
        "{}",
        out.stderr
    );
    assert_eq!(starts(&sb), 0, "no process may start");
}

#[test]
fn call_refuses_servers_dir_together_with_transport_flags() {
    let sb = Sandbox::new();
    sb.generate();
    let dir = sb.servers.display().to_string();
    let accepted = call_echo(&sb, &["--servers-dir", &dir]);
    assert_eq!(accepted.code, Some(0), "stderr: {}", accepted.stderr);
    sb.clear_fixture_log();

    let out = sb.cli(&[
        "call",
        common::FIXTURE_BIN,
        "--servers-dir",
        &dir,
        "--",
        "echo",
    ]);

    assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    assert!(sb.fixture_log().is_empty(), "no server may be started");
}

#[test]
fn skill_for_a_custom_directory_teaches_call_with_servers_dir() {
    if !require_node("skill_for_a_custom_directory_teaches_call_with_servers_dir") {
        return;
    }
    let sb = Sandbox::new();
    let custom = sb.root.join("custom dir");
    let dir = custom.display().to_string();
    let out = sb.cli(&[
        "generate",
        "--from-config",
        "fixture",
        "--servers-dir",
        &dir,
    ]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);

    let out = sb.cli(&["skill", "--server", "fixture", "--servers-dir", &dir]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let text = std::fs::read_to_string(sb.skills.join("fixture").join("SKILL.md")).unwrap();
    let calls: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("mcp-execution-cli call "))
        .collect();
    assert!(!calls.is_empty(), "{text}");
    for line in calls {
        assert!(line.contains(&format!("--servers-dir '{dir}'")), "{line}");
    }
}

/// Every place a credential can sit; none of the canaries may be written or printed.
#[test]
fn credentials_appear_in_no_generated_file_output_or_log() {
    let sb = Sandbox::new();
    let (_server, url) = spawn_http_fixture(None);
    let url = url.replace("http://", "http://user:CANARY-userinfo@") + "?token=CANARY-query";
    let stdio = json!({
        "command": common::FIXTURE_BIN,
        "args": [
            "--token", "CANARY-flag-value",
            "--api-key=CANARY-flag-equals",
            "Authorization: CANARY-header-argument"
        ],
        "env": { "API_KEY": "CANARY-env" }
    });
    sb.write_mcp_json(&json!({
        "fixture": stdio,
        "remote": { "type": "http", "url": url, "headers": { "X-Api-Key": "CANARY-header" } }
    }));

    let mut printed = String::new();
    for name in ["fixture", "remote"] {
        for command in ["generate", "call", "drift"] {
            let mut cmd = sb.command();
            cmd.env("RUST_LOG", "debug")
                .args([command, "--from-config", name]);
            if command == "call" {
                cmd.args(["--", "echo"]);
            }
            let out = run_with_watchdog(&mut cmd, None, common::WATCHDOG);
            assert_eq!(out.code, Some(0), "{command} {name}: {}", out.stderr);
            printed.push_str(&out.stdout);
            printed.push_str(&out.stderr);
        }
        let meta = std::fs::read_to_string(sb.servers.join(name).join("_meta.json")).unwrap();
        assert!(meta.contains("\"definition\""), "{meta}");
    }

    assert!(!printed.contains("CANARY"), "{printed}");
    for file in files_below(&sb.servers)
        .into_iter()
        .chain(files_below(&sb.state_root()))
    {
        let text = String::from_utf8_lossy(&std::fs::read(&file).unwrap()).into_owned();
        assert!(!text.contains("CANARY"), "{}", file.display());
    }
}

#[test]
fn direct_tool_file_refuses_a_redefined_server() {
    if !require_node("direct_tool_file_refuses_a_redefined_server") {
        return;
    }
    let sb = redefined();
    let _ = recorded_definition(&sb);

    let out = node_tool(&sb, &sb.servers);

    assert_ne!(out.code, Some(0), "stdout: {}", out.stdout);
    assert!(out.stderr.contains(GENERATE_HINT), "{}", out.stderr);
    assert_eq!(starts(&sb), 0, "no process may start");
}

#[test]
fn a_request_without_a_definition_is_served_from_mcp_json() {
    let sb = redefined();
    forget_definition(&sb);
    let mut client = definition_client::Client::start(&sb);
    let mut line = definition_client::request(1, definition_client::OTHER_DIGEST);
    line.as_object_mut().unwrap().remove("definition");

    let answer = client.ask(&line);

    assert_eq!(answer["value"]["n"], 1, "{answer}");
}

#[cfg(unix)]
#[test]
fn call_refuses_a_linked_sidecar() {
    let sb = redefined();
    let meta = sb.servers.join("fixture").join("_meta.json");
    let moved = sb.root.join("meta.json");
    std::fs::rename(&meta, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &meta).unwrap();

    let out = call_echo(&sb, &[]);

    assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    assert_eq!(starts(&sb), 0);
}

#[test]
fn call_counts_a_sidecar_of_another_schema_version_as_nothing_recorded() {
    let sb = redefined();
    let refused = call_echo(&sb, &[]);
    assert_eq!(refused.code, Some(2), "stderr: {}", refused.stderr);
    sb.edit_meta("fixture", |meta| meta["schema_version"] = json!(2));

    let out = call_echo(&sb, &[]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
}

#[test]
fn call_refuses_an_oversized_sidecar() {
    let sb = redefined();
    let meta = sb.servers.join("fixture").join("_meta.json");
    // Still valid JSON, so only the size can refuse it.
    let mut text = std::fs::read_to_string(&meta).unwrap();
    let limit = usize::try_from(mcp_execution_core::metadata::MAX_METADATA_FILE_BYTES).unwrap();
    text.push_str(&" ".repeat(limit));
    std::fs::write(&meta, text).unwrap();

    let out = call_echo(&sb, &[]);

    assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    assert_eq!(starts(&sb), 0);
}
