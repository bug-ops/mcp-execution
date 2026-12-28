//! The warning of a failed `tools/call` carries no text of the failure (#927): the error repeats
//! argument values, which can hold secrets.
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

const SECRET: &str = "sk-live-SECRET1";

/// Makes one `tools/call` and returns the reply and all of standard error.
fn call(name: &str, arguments: &Value) -> (Value, String) {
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
            "clientInfo": {"name": "test", "version": "1"}}}),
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
    (reply, String::from_utf8_lossy(&output.stderr).into_owned())
}

/// The fields of the one `WARN` or `ERROR` line.
fn single_warning(stderr: &str) -> Value {
    let warnings: Vec<Value> = stderr
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|record| record["level"] == "WARN" || record["level"] == "ERROR")
        .collect();
    assert_eq!(warnings.len(), 1, "{stderr}");
    warnings[0]["fields"].clone()
}

#[test]
fn test_arguments_that_do_not_deserialize_log_one_warning_without_their_values() {
    let env = format!("API_TOKEN={SECRET}");

    let (reply, stderr) = call(
        "introspect_server",
        &json!({"server_id": "acme", "command": "node", "env": env}),
    );

    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(reply.to_string().contains(SECRET), "{reply}");
    let fields = single_warning(&stderr);
    assert_eq!(fields["tool"], "introspect_server", "{fields}");
    assert_eq!(fields["reason"], "error result", "{fields}");
    assert!(!stderr.contains(SECRET), "{stderr}");
}

#[test]
fn test_an_error_that_repeats_an_argument_is_logged_without_it() {
    let base_dir = if cfg!(windows) {
        format!(r"C:\{SECRET}")
    } else {
        format!("/{SECRET}")
    };

    let (reply, stderr) = call("list_generated_servers", &json!({"base_dir": base_dir}));

    assert!(reply.to_string().contains(SECRET), "{reply}");
    let fields = single_warning(&stderr);
    assert_eq!(fields["tool"], "list_generated_servers", "{fields}");
    assert_eq!(fields["code"], reply["error"]["code"], "{fields}");
    assert!(!stderr.contains(SECRET), "{stderr}");
}
