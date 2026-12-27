//! A running server binary and a fake `sh` MCP server for it to introspect.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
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
pub const ONE_TOOL: &str = r#"[{"name":"echo","inputSchema":{"type":"object"}}]"#;

pub struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    pub home: tempfile::TempDir,
    next_id: u64,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    /// Starts the server with `CLAUDE_CONFIG_DIR` set to `config_dir`, or unset.
    pub fn start_with(config_dir: Option<&Path>) -> Self {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("fake.sh"), FAKE).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_mcp-execution-server"));
        command
            .env("HOME", home.path())
            .env_remove("CLAUDE_CONFIG_DIR");
        if let Some(dir) = config_dir {
            command.env("CLAUDE_CONFIG_DIR", dir);
        }
        let mut child = command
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

    pub fn tool(&mut self, name: &str, arguments: &Value) -> Value {
        self.request("tools/call", &json!({"name": name, "arguments": arguments}))
    }

    /// Introspects the fake server listing `tools` and saves the package with all of them.
    pub fn generate(&mut self, tools: &str) -> Value {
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
}

pub fn structured(reply: &Value) -> Value {
    let text = reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no tool result: {reply}"));
    // Server-reported data is wrapped in an untrusted-data block around the JSON.
    let json = &text[text.find('{').unwrap()..=text.rfind('}').unwrap()];
    serde_json::from_str(json).unwrap()
}
