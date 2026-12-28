//! Holdout test of a nested directory spelling for `save_skill` (#939) with `overwrite`.

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

#[test]
fn test_save_skill_overwrite_of_a_directory_spelling_keeps_the_file() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join(".claude/skills/acme/sub");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("notes"), "kept").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_mcp-execution-server"))
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env_remove("CLAUDE_CONFIG_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn mcp-execution-server");
    let mut stdin = child.stdin.take().expect("stdin");
    let content = "---\nname: sub\ndescription: Does acme things\n---\n\n# Skill\n";
    for message in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "acceptance", "version": "0.0.0"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": "save_skill", "arguments": {"server_id": "acme", "content": content,
            "output_path": "sub/notes/", "overwrite": true}}}),
    ] {
        writeln!(stdin, "{message}").unwrap();
    }
    stdin.flush().unwrap();
    let response = BufReader::new(child.stdout.take().expect("stdout"))
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str::<Value>(&line).ok())
        .find(|message| message["id"] == 2)
        .expect("a response");
    let _ = child.kill();
    let _ = child.wait();

    assert_eq!(response["error"]["code"], -32602, "{response}");
    assert_eq!(std::fs::read_to_string(dir.join("notes")).unwrap(), "kept");
}
