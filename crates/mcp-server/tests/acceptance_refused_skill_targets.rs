//! Acceptance tests of `save_skill` targets that are never written: a FIFO (#934) and a path
//! spelled as a directory (#939). Both must be answered, not waited on.

#![expect(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

const CONTENT: &str = "---\nname: acme\ndescription: Does acme things\n---\n\n# Skill\n";

/// The response of one `save_skill` call, or `None` when none came in time.
fn save_skill(home: &Path, arguments: &Value) -> Option<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mcp-execution-server"))
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env_remove("CLAUDE_CONFIG_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn mcp-execution-server");
    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(message) = serde_json::from_str::<Value>(&line)
                && message["id"] == 2
            {
                let _ = tx.send(message);
                return;
            }
        }
    });
    for message in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "acceptance", "version": "0.0.0"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "save_skill", "arguments": arguments}}),
    ] {
        writeln!(stdin, "{message}").unwrap();
    }
    stdin.flush().unwrap();
    let response = rx.recv_timeout(Duration::from_secs(20)).ok();
    let _ = child.kill();
    let _ = child.wait();
    response
}

fn skill_dir(home: &Path) -> PathBuf {
    home.join(".claude").join("skills").join("acme")
}

#[cfg(unix)]
#[test]
fn test_save_skill_overwrite_of_a_fifo_is_answered_with_an_error() {
    let home = tempfile::tempdir().unwrap();
    let dir = skill_dir(home.path());
    std::fs::create_dir_all(&dir).unwrap();
    let status = Command::new("mkfifo")
        .arg(dir.join("SKILL.md"))
        .status()
        .unwrap();
    assert!(status.success());

    let arguments = json!({"server_id": "acme", "content": CONTENT, "overwrite": true});
    let response = save_skill(home.path(), &arguments).expect("the call is answered");

    assert_eq!(response["error"]["code"], -32602, "{response}");
    assert_eq!(
        response["error"]["message"], "Failed to write file: not a regular file",
        "{response}"
    );
}

#[test]
fn test_save_skill_output_path_spelled_as_a_directory_is_invalid_params() {
    for spelling in ["notes/", "notes/."] {
        let home = tempfile::tempdir().unwrap();
        let arguments = json!({
            "server_id": "acme", "content": CONTENT, "output_path": spelling,
        });

        let response = save_skill(home.path(), &arguments).expect("the call is answered");

        assert_eq!(response["error"]["code"], -32602, "{spelling}: {response}");
        assert!(!skill_dir(home.path()).join("notes").exists(), "{spelling}");
    }
}
