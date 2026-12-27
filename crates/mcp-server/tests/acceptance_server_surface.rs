//! Acceptance tests of the server surface over stdio: executable name (#880), tool titles and
//! annotations (#882), prerequisite wording (#881), served skill (#784) and the default output
//! directory under `CLAUDE_CONFIG_DIR` (#786).
//!
//! The server runs with `HOME` in a temporary directory and without the caller's
//! `CLAUDE_CONFIG_DIR`. Python 3 runs the scripted server the prerequisite test introspects.

#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

/// The binary under its new name, else under the old one so that only the name test depends on the
/// rename.
const BIN: Option<&str> = match option_env!("CARGO_BIN_EXE_mcp-execution-server") {
    Some(path) => Some(path),
    None => option_env!("CARGO_BIN_EXE_mcp-execution"),
};

const FAKE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../mcp-cli/tests/fixtures/skills_mcp_server.py"
);

const SKILL_URI: &str = "skill://generate-tool-sdk/SKILL.md";

struct Server {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<String>,
    next: u64,
    init: Value,
    home: tempfile::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start() -> Self {
        Self::start_with(None)
    }

    fn start_with(config_dir: Option<PathBuf>) -> Self {
        let home = tempfile::tempdir().unwrap();
        let mut cmd = Command::new(BIN.expect("the server binary"));
        cmd.env("HOME", home.path())
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("RUST_LOG")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(dir) = config_dir {
            cmd.env("CLAUDE_CONFIG_DIR", dir);
        }
        let mut child = cmd.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let mut server = Self {
            child,
            stdin,
            lines,
            next: 0,
            init: Value::Null,
            home,
        };
        server.init = server.request(
            "initialize",
            &json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "1" }
            }),
        )["result"]
            .clone();
        server.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        server
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").unwrap();
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(60))
                .unwrap_or_else(|e| panic!("no answer to {method}: {e}"));
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["id"] == id {
                return message;
            }
        }
    }

    /// Introspects the scripted server as `id` and saves its one tool.
    fn generate(&mut self, id: &str) -> Value {
        let answer = self.request(
            "tools/call",
            &json!({ "name": "introspect_server", "arguments": {
                "server_id": id, "command": "python3", "args": [FAKE, "none"]
            } }),
        );
        let text = answer["result"]["content"][0]["text"].as_str().unwrap();
        // The JSON sits inside an `<untrusted-data>` wrapper.
        let report = &text[text.find('{').unwrap()..=text.rfind('}').unwrap()];
        let session = serde_json::from_str::<Value>(report).unwrap()["session_id"].clone();
        self.request(
            "tools/call",
            &json!({ "name": "save_categorized_tools", "arguments": {
                "session_id": session,
                "categorized_tools": [{
                    "name": "echo", "category": "test", "keywords": "echo",
                    "short_description": "Echoes"
                }]
            } }),
        )
    }
}

#[test]
fn the_installed_executable_is_named_after_the_crate() {
    let Some(path) = option_env!("CARGO_BIN_EXE_mcp-execution-server") else {
        panic!("the crate must build a binary named mcp-execution-server");
    };

    let out = Command::new(path).arg("--version").output().unwrap();

    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.starts_with("mcp-execution-server "), "{text}");
}

#[test]
fn every_tool_has_a_title_and_the_agreed_annotations() {
    let expected = [
        ("introspect_server", false, true, true),
        ("save_categorized_tools", false, true, false),
        ("list_generated_servers", true, false, false),
        ("generate_skill", true, false, false),
        ("save_skill", false, true, false),
    ];
    let mut server = Server::start();

    let tools = server.request("tools/list", &json!({}))["result"]["tools"].clone();

    assert_eq!(tools.as_array().unwrap().len(), expected.len(), "{tools}");
    for (name, read_only, destructive, open_world) in expected {
        let tool = tools
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("no tool {name}"));
        let hints = &tool["annotations"];
        assert!(
            tool["title"].is_string() || hints["title"].is_string(),
            "{name}: {tool}"
        );
        assert_eq!(hints["readOnlyHint"], read_only, "{name}");
        assert_eq!(hints["destructiveHint"], destructive, "{name}");
        assert_eq!(hints["openWorldHint"], open_world, "{name}");
    }
}

#[test]
fn server_info_has_a_title_and_a_website_and_no_text_names_a_vendor_assistant() {
    let mut server = Server::start();

    let tools = server.request("tools/list", &json!({}))["result"]["tools"].clone();

    let info = &server.init["serverInfo"];
    assert!(info["title"].is_string(), "{info}");
    assert!(info["websiteUrl"].is_string(), "{info}");
    let mut texts = vec![server.init["instructions"].as_str().unwrap().to_string()];
    texts.extend(
        tools
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["description"].as_str().unwrap_or_default().to_string()),
    );
    for text in texts {
        // `~/.claude/...` paths and `CLAUDE_CONFIG_DIR` are file names, not the assistant.
        assert!(!text.contains("Claude"), "{text}");
    }
}

#[test]
fn instructions_name_the_cli_and_a_script_runtime() {
    let server = Server::start();

    let text = server.init["instructions"].as_str().unwrap();

    assert!(text.contains("mcp-execution-cli"), "{text}");
    assert!(
        ["Node", "Bun", "Deno", "runtime"]
            .iter()
            .any(|w| text.contains(w)),
        "{text}"
    );
}

#[test]
fn the_save_result_names_the_prerequisite() {
    let mut server = Server::start();

    let answer = server.generate("demo");

    let text = answer["result"]["content"].to_string();
    assert!(text.contains("mcp-execution-cli"), "{answer}");
}

#[test]
fn generated_packages_go_under_claude_config_dir() {
    let config = tempfile::tempdir().unwrap();
    let mut server = Server::start_with(Some(config.path().to_path_buf()));

    let answer = server.generate("demo");

    assert!(
        config
            .path()
            .join("servers")
            .join("demo")
            .join("_meta.json")
            .is_file(),
        "{answer}"
    );
    assert!(!server.home.path().join(".claude").join("servers").exists());
}

#[test]
fn the_skill_is_declared_listed_read_and_fetched_consistently() {
    let mut server = Server::start();
    let capabilities = server.init["capabilities"].clone();

    let listed = server.request("skills/list", &json!({}));
    let got = server.request("skills/get", &json!({ "uri": SKILL_URI }));
    let resources = server.request("resources/list", &json!({}));
    let read = server.request("resources/read", &json!({ "uri": SKILL_URI }));

    assert!(capabilities["tools"].is_object(), "{capabilities}");
    assert!(capabilities["resources"].is_object(), "{capabilities}");
    assert!(
        capabilities["extensions"]["io.modelcontextprotocol/skills"].is_object(),
        "{capabilities}"
    );
    let skills = listed["result"]["skills"].as_array().unwrap();
    assert_eq!(skills.len(), 1, "{listed}");
    assert_eq!(skills[0]["uri"], SKILL_URI);
    assert_eq!(skills[0]["frontmatter"]["name"], "generate-tool-sdk");
    assert_eq!(got["result"]["skill"], skills[0], "{got}");
    assert!(
        resources["result"]["resources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["uri"] == SKILL_URI),
        "{resources}"
    );
    let file = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/skills/generate-tool-sdk/SKILL.md"
    ))
    .unwrap();
    assert_eq!(read["result"]["contents"][0]["text"], file, "{read}");
    let digest = skills[0]["resources"][0]["digest"].as_str().unwrap();
    assert!(
        digest.starts_with("sha256:") && digest.len() == 71,
        "{digest}"
    );
}

#[test]
fn an_unknown_skill_uri_is_invalid_params() {
    let mut server = Server::start();

    for method in ["skills/get", "resources/read"] {
        let answer = server.request(method, &json!({ "uri": "skill://nope/SKILL.md" }));

        assert_eq!(answer["error"]["code"], -32602, "{method}: {answer}");
    }
}
