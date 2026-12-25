//! `save_categorized_tools` warns about a `SKILL.md` that outlived every tool of its server
//! (#851), and a skill scan error names its cause once (#852).
//!
//! Unix only: the fake server is a `sh` script.

#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

/// Lists the tools found in the file `$1`.
const FAKE: &str = r#"while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"sh","version":"1"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":%s}}\n' "$id" "$(cat "$1")" ;;
  esac
done
"#;
const ONE_TOOL: &str = r#"[{"name":"echo","inputSchema":{"type":"object"}}]"#;

struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    home: tempfile::TempDir,
    next_id: u64,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start() -> Self {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("fake.sh"), FAKE).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_mcp-execution"))
            .env("HOME", home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut server = Self {
            stdin: child.stdin.take().unwrap(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
            home,
            next_id: 1,
        };
        server.request(
            "initialize",
            &json!({"protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "acceptance", "version": "0.0.0"}}),
        );
        writeln!(
            server.stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        server
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.stdin, "{request}").unwrap();
        loop {
            let mut line = String::new();
            assert_ne!(
                self.stdout.read_line(&mut line).unwrap(),
                0,
                "server closed"
            );
            let reply: Value = serde_json::from_str(&line).unwrap();
            if reply["id"] == id {
                return reply;
            }
        }
    }

    fn tool(&mut self, name: &str, arguments: &Value) -> Value {
        self.request("tools/call", &json!({"name": name, "arguments": arguments}))
    }

    /// Introspects the fake server listing `tools` and saves the package with all of them.
    fn generate(&mut self, tools: &str) -> Value {
        std::fs::write(self.home.path().join("tools.json"), tools).unwrap();
        let script = self.home.path().join("fake.sh");
        let list = self.home.path().join("tools.json");
        let found = self.tool(
            "introspect_server",
            &json!({"server_id": "acme", "command": "sh", "args": [script, list]}),
        );
        let found = structured(&found);
        let categorized: Vec<Value> = found["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| {
                json!({"name": tool["name"], "category": "misc", "keywords": "k",
                       "short_description": "d"})
            })
            .collect();
        let saved = self.tool(
            "save_categorized_tools",
            &json!({"session_id": found["session_id"], "categorized_tools": categorized}),
        );
        structured(&saved)
    }

    fn write_skill(&self) {
        let dir = self.home.path().join(".claude/skills/acme");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "---\nname: acme\n---\n").unwrap();
    }
}

fn structured(reply: &Value) -> Value {
    let text = reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no tool result: {reply}"));
    // Server-reported data is wrapped in an untrusted-data block around the JSON.
    let json = &text[text.find('{').unwrap()..=text.rfind('}').unwrap()];
    serde_json::from_str(json).unwrap()
}

#[test]
fn a_skill_that_outlived_every_tool_is_named_in_the_warnings() {
    let mut server = Server::start();
    server.generate(ONE_TOOL);
    server.write_skill();

    let result = server.generate("[]");

    let warnings = result["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{result}");
    assert!(
        warnings[0].as_str().unwrap().contains("SKILL.md"),
        "{result}"
    );
}

#[test]
fn without_a_skill_file_the_warnings_are_empty() {
    let mut server = Server::start();
    server.generate(ONE_TOOL);

    let result = server.generate("[]");

    assert_eq!(result["warnings"], json!([]), "{result}");
}

/// Regression guard: already holds.
#[test]
fn an_unreadable_sidecar_error_names_the_cause_once() {
    let mut server = Server::start();
    server.generate(ONE_TOOL);
    let meta = server.home.path().join(".claude/servers/acme/_meta.json");
    std::fs::set_permissions(&meta, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&meta).is_ok() {
        return; // root reads everything
    }

    let reply = server.tool("generate_skill", &json!({"server_id": "acme"}));

    let message = reply["error"]["message"].as_str().unwrap();
    assert_eq!(message.matches("Permission denied").count(), 1, "{message}");
}

#[test]
fn a_skill_of_a_server_with_tools_is_not_reported() {
    let mut server = Server::start();
    server.generate(ONE_TOOL);
    server.write_skill();

    let result = server.generate(ONE_TOOL);

    assert_eq!(result["warnings"], json!([]), "{result}");
}
