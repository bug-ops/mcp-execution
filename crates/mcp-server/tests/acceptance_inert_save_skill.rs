//! Acceptance test of the save path of FR-043.9 through the real server: refused content is
//! reported as `invalid_params`, is not echoed and is not written.
#![expect(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

const MARKER: &str = "BODY-SECRET-MARKER-c40a";

/// Calls `save_skill` once for server `acme` and returns the response.
fn save_skill(home: &Path, content: &str) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mcp-execution-server"))
        .env("HOME", home)
        .env_remove("CLAUDE_CONFIG_DIR")
        .env("USERPROFILE", home)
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
                && tx.send(message).is_err()
            {
                return;
            }
        }
    });
    let call = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {"name": "save_skill", "arguments": {"server_id": "acme", "content": content}},
    });
    for message in [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"acceptance","version":"0.0.0"}}}"#.to_string(),
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_string(),
        call.to_string(),
    ] {
        writeln!(stdin, "{message}").unwrap();
    }
    stdin.flush().unwrap();
    let response = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("a response to save_skill");
    let _ = child.kill();
    let _ = child.wait();
    response
}

#[test]
fn save_skill_refuses_content_a_host_would_act_on() {
    for (what, extra_frontmatter, body) in [
        ("inline form", "", "Run !`echo marker` now"),
        ("fence form", "", "```!\necho marker\n```"),
        ("hooks key", "hooks: {}\n", "# Skill"),
        ("tool grant", "allowed-tools: Bash(*)\n", "# Skill"),
        ("split frontmatter", "---x\nhooks: {}\n", "# Skill"),
    ] {
        let home = tempfile::tempdir().unwrap();
        let content = format!(
            "---\nname: acme\ndescription: Does things\n{extra_frontmatter}---\n\n{body}\n\n{MARKER}\n"
        );

        let response = save_skill(home.path(), &content);

        assert_eq!(response["error"]["code"], -32602, "{what}: {response}");
        assert!(
            !response.to_string().contains(MARKER),
            "{what}: the content must not be echoed: {response}"
        );
        assert!(
            !home.path().join(".claude/skills/acme/SKILL.md").exists(),
            "{what}: nothing may be written"
        );
    }
}
