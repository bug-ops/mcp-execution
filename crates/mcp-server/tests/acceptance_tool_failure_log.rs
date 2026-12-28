//! Acceptance tests of #927: under the default filter a failed `tools/call` leaves exactly one
//! bounded `WARN` line, and a successful one leaves none.
//!
//! Drives the real binary over stdio with `--log-format json`.

#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

/// Longest a logged text of a client may be, with room for the line around it.
const LINE_BOUND: usize = 4096;

/// Makes one `tools/call` and returns the reply and the `WARN` and `ERROR` lines of standard error.
fn call(name: &str, arguments: &Value) -> (Value, Vec<String>) {
    let home = tempfile::tempdir().expect("temp home");
    let mut child = Command::new(env!("CARGO_BIN_EXE_mcp-execution-server"))
        .args(["--log-format", "json"])
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("RUST_LOG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mcp-execution-server");
    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let (sender, replies) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(message) = serde_json::from_str::<Value>(&line)
                && message["id"] == 2
            {
                let _ = sender.send(message);
            }
        }
    });
    for message in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "acceptance", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}}),
    ] {
        writeln!(stdin, "{message}").expect("write request");
    }
    let reply = replies
        .recv_timeout(Duration::from_secs(60))
        .expect("a reply to tools/call");
    drop(stdin);
    let output = child.wait_with_output().expect("server exit");
    let warnings = String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter(|line| {
            serde_json::from_str::<Value>(line)
                .is_ok_and(|record| record["level"] == "WARN" || record["level"] == "ERROR")
        })
        .map(str::to_owned)
        .collect();
    (reply, warnings)
}

/// The one warning of a failed call, checked against the reply.
fn single_warning(name: &str, arguments: &Value) -> Value {
    let (reply, warnings) = call(name, arguments);
    assert!(reply["error"].is_object(), "the call must fail: {reply}");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].len() < LINE_BOUND, "{}", warnings[0].len());
    let record: Value = serde_json::from_str(&warnings[0]).expect("JSON");
    assert_eq!(record["level"], "WARN", "{record}");
    assert_eq!(
        record["fields"]["code"].to_string().trim_matches('"'),
        reply["error"]["code"].to_string(),
        "{record}"
    );
    assert!(record["fields"]["message"].is_string(), "{record}");
    record
}

#[test]
fn test_call_tool_failing_known_tool_logs_one_warning() {
    let record = single_warning(
        "save_skill",
        &json!({"server_id": "acme", "content": "no frontmatter"}),
    );

    assert_eq!(record["fields"]["tool"], "save_skill", "{record}");
}

#[test]
fn test_call_tool_unknown_tool_logs_one_warning() {
    let record = single_warning("no_such_tool", &json!({}));

    assert_eq!(record["fields"]["tool"], "no_such_tool", "{record}");
}

#[test]
fn test_call_tool_unknown_tool_name_is_bounded_and_without_control_characters() {
    let hostile = format!("bad\u{1b}[31m\nforged\u{202e}{}", "x".repeat(20_000));

    let record = single_warning(&hostile, &json!({}));

    for field in ["tool", "message"] {
        let text = record["fields"][field].as_str().expect("a text field");
        assert!(
            !text.chars().any(|c| c.is_control() || c == '\u{202e}'),
            "{field}: {text:?}"
        );
    }
}

#[test]
fn test_call_tool_success_logs_no_warning() {
    let (reply, warnings) = call("list_generated_servers", &json!({}));

    assert!(reply["error"].is_null(), "{reply}");
    assert!(warnings.is_empty(), "{warnings:?}");
}
