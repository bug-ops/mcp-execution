//! Makes the fixture package through the `mcp-execution` server's two tools over stdio.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::Stdio;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::{Value, json};

use crate::common::{CLI_BIN, FIXTURE_BIN, KillOnDrop, Sandbox};

const TOOLS: [&str; 9] = [
    "echo",
    "structured",
    "empty",
    "error",
    "large",
    "slow",
    "list_items",
    "create_item",
    "delete_item",
];

fn environment(sb: &Sandbox, env: &Value) -> Value {
    let mut env = env.clone();
    env["MCP_FIXTURE_LOG"] = json!(sb.log.display().to_string());
    env
}

/// The `mcp.json` entry the server call should match, with `env` added to the log path.
pub fn entry(sb: &Sandbox, env: &Value) -> Value {
    json!({
        "command": FIXTURE_BIN,
        "args": [sb.marker()],
        "env": environment(sb, env)
    })
}

fn response(lines: &Receiver<Value>, id: u64) -> Value {
    loop {
        let message = lines
            .recv_timeout(Duration::from_secs(60))
            .expect("a response from the server");
        if message["id"] == id {
            return message;
        }
    }
}

/// The text of a successful tool result.
fn content(message: &Value) -> &str {
    assert_ne!(message["result"]["isError"], true, "{message}");
    message["result"]["content"][0]["text"].as_str().unwrap()
}

/// The session id of an introspection result, which arrives inside an untrusted-data block.
fn session_id(message: &Value) -> String {
    let (_, tail) = content(message)
        .split_once("\"session_id\": \"")
        .unwrap_or_else(|| panic!("no session id: {message}"));
    tail.split('"').next().unwrap().to_string()
}

/// A sandbox whose `fixture` package was saved by `introspect_server` and
/// `save_categorized_tools` with the environment `env`.
pub fn saved_by_server(env: &Value) -> Sandbox {
    let sb = Sandbox::new();
    let server = Path::new(CLI_BIN).with_file_name("mcp-execution");
    assert!(
        server.is_file(),
        "build the workspace: {} is missing",
        server.display()
    );
    let mut child = sb
        .command_for(server.to_str().unwrap())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn mcp-execution");
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let _child = KillOnDrop(child);
    let (sender, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(message) = serde_json::from_str(&line)
                && sender.send(message).is_err()
            {
                break;
            }
        }
    });
    let mut send = |message: Value| writeln!(stdin, "{message}").unwrap();
    let call = |id: u64, name: &str, arguments: Value| {
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
               "params": {"name": name, "arguments": arguments}})
    };

    send(
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": {"name": "acceptance", "version": "0.0.0"}}}),
    );
    let _ = response(&lines, 1);
    send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    send(call(
        2,
        "introspect_server",
        json!({"server_id": "fixture", "command": FIXTURE_BIN, "args": [sb.marker()],
               "env": environment(&sb, env)}),
    ));
    let session = session_id(&response(&lines, 2));
    let categorized: Vec<Value> = TOOLS
        .iter()
        .map(|name| {
            json!({"name": name, "category": "c", "keywords": "k", "short_description": "d"})
        })
        .collect();
    send(call(
        3,
        "save_categorized_tools",
        json!({"session_id": session, "categorized_tools": categorized}),
    ));
    let _ = content(&response(&lines, 3));
    assert!(sb.servers.join("fixture").join("_meta.json").is_file());
    sb.clear_fixture_log();
    sb
}

// Each test crate uses a subset; naming every item keeps `dead_code` quiet without a suppression.
const _: () = {
    let _ = (entry, saved_by_server);
};
