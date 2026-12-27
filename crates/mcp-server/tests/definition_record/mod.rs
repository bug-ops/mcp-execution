//! Makes a package through the server's two tools over stdio and reads the definition it recorded.
//!
//! The introspected server is a second `mcp-execution-server`, so the tests need no other binary.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use mcp_execution_core::ServerConfig;
use mcp_execution_core::metadata::read_server_metadata;
use mcp_execution_core::provenance::DefinitionFingerprint;
use serde_json::{Value, json};

const SERVER_BIN: &str = env!("CARGO_BIN_EXE_mcp-execution-server");

/// The arguments the tests pass to the introspected server.
const ARGS: [&str; 2] = ["--log-format", "text"];

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn response(lines: &Receiver<Value>, id: u64) -> Value {
    loop {
        let message = lines
            .recv_timeout(Duration::from_secs(60))
            .expect("a response from the server");
        if message["id"] == id {
            assert_ne!(message["result"]["isError"], true, "{message}");
            return message;
        }
    }
}

/// The session id of an introspection result, which arrives inside an untrusted-data block.
fn session_id(message: &Value) -> String {
    let text = message["result"]["content"][0]["text"].as_str().unwrap();
    let (_, tail) = text
        .split_once("\"session_id\": \"")
        .unwrap_or_else(|| panic!("no session id: {message}"));
    tail.split('"').next().unwrap().to_string()
}

/// The definition recorded by a package saved through `introspect_server` with the environment
/// `env`.
pub fn recorded(env: &Value) -> DefinitionFingerprint {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(SERVER_BIN)
        .env("HOME", home.path())
        .env_remove("CLAUDE_CONFIG_DIR")
        .env("USERPROFILE", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn mcp-execution-server");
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
        json!({"server_id": "fixture", "command": SERVER_BIN, "args": ARGS, "env": env}),
    ));
    let session = session_id(&response(&lines, 2));
    send(call(
        3,
        "save_categorized_tools",
        json!({"session_id": session, "categorized_tools": []}),
    ));
    let _ = response(&lines, 3);

    let package = home.path().join(".claude").join("servers").join("fixture");
    read_server_metadata(&package)
        .unwrap()
        .provenance
        .definition
        .expect("_meta.json records provenance.definition")
}

/// The digest a call computes for an `mcp.json` entry of the same command and arguments, with
/// the environment `env` and the working directory `cwd`.
pub fn entry(env: &[(&str, &str)], cwd: Option<&Path>) -> DefinitionFingerprint {
    let mut builder = ServerConfig::builder()
        .command(SERVER_BIN.to_string())
        .args(ARGS.iter().map(ToString::to_string).collect());
    for (name, value) in env {
        builder = builder.env((*name).to_string(), (*value).to_string());
    }
    if let Some(cwd) = cwd {
        builder = builder.cwd(cwd.to_path_buf());
    }
    DefinitionFingerprint::compute(&builder.build().unwrap())
}
