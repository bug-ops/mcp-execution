//! Held-out acceptance test of the served skill (#784): it passes the SDK's structural rules.

#![cfg(unix)]
use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

const BIN: Option<&str> = match option_env!("CARGO_BIN_EXE_mcp-execution-server") {
    Some(path) => Some(path),
    None => option_env!("CARGO_BIN_EXE_mcp-execution"),
};

#[test]
fn the_listed_skill_passes_the_sdk_validation() {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(BIN.unwrap())
        .env("HOME", home.path())
        .env_remove("CLAUDE_CONFIG_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for message in [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": { "name": "test", "version": "1" } } }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "skills/list", "params": {} }),
    ] {
        writeln!(stdin, "{message}").unwrap();
    }
    let answer = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map_while(Result::ok)
        .map(|line| serde_json::from_str::<Value>(&line).unwrap())
        .find(|message| message["id"] == 2)
        .unwrap();
    drop(stdin);
    let _ = child.wait();

    let skill: rmcp::model::Skill =
        serde_json::from_value(answer["result"]["skills"][0].clone()).unwrap();

    skill.validate().unwrap();
}
