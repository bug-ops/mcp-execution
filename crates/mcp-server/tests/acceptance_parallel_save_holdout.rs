//! Holdout of #913: parallel `save_categorized_tools` calls of one server all succeed.
//!
//! Python 3 runs the scripted server that is introspected.

#![cfg(unix)]
#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

const FAKE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../mcp-cli/tests/fixtures/skills_mcp_server.py"
);

fn send(stdin: &mut ChildStdin, message: &Value) {
    writeln!(stdin, "{message}").expect("write");
}

fn reply(lines: &mpsc::Receiver<Value>) -> Value {
    lines.recv_timeout(Duration::from_secs(30)).expect("reply")
}

#[test]
fn parallel_saves_of_one_server_all_succeed() {
    const CALLS: u64 = 8;
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_mcp-execution-server"))
        .env("HOME", home.path())
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("RUST_LOG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (sender, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let message: Value = serde_json::from_str(&line).unwrap();
            if message.get("id").is_some() && sender.send(message).is_err() {
                break;
            }
        }
    });
    send(
        &mut stdin,
        &json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": {"name": "test", "version": "1"}}}),
    );
    reply(&lines);
    send(
        &mut stdin,
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    );

    let sessions: Vec<Value> = (1..=CALLS)
        .map(|id| {
            send(
                &mut stdin,
                &json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": {"name": "introspect_server", "arguments": {
                    "server_id": "acme", "command": "python3", "args": [FAKE, "none"]}}}),
            );
            let answer = reply(&lines);
            let text = answer["result"]["content"][0]["text"].as_str().unwrap();
            let report = &text[text.find('{').unwrap()..=text.rfind('}').unwrap()];
            serde_json::from_str::<Value>(report).unwrap()["session_id"].clone()
        })
        .collect();
    for (id, session) in (100..).zip(&sessions) {
        send(
            &mut stdin,
            &json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": "save_categorized_tools", "arguments": {
                "session_id": session,
                "categorized_tools": [{"name": "echo", "category": "test",
                    "keywords": "echo", "short_description": "Echoes"}]}}}),
        );
    }
    let answers: Vec<Value> = (0..CALLS).map(|_| reply(&lines)).collect();
    let _ = child.kill();
    let _ = child.wait();

    for answer in answers {
        assert!(answer["error"].is_null(), "{answer}");
        assert_ne!(answer["result"]["isError"], true, "{answer}");
    }
    assert!(home.path().join(".claude/servers/acme/index.ts").is_file());
}
