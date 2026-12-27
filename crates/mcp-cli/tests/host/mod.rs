//! Shared setup of the host-source tests (#786): an isolated home with `.claude.json`, a project
//! directory with `.mcp.json`, entries that record their start, and a connection-counting server.
//!
//! `CLAUDE_CONFIG_DIR` is removed from every command, so no test reads the real host directory.

#![expect(
    dead_code,
    reason = "shared by several test crates; each uses a subset"
)]
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use crate::common::{CLI_BIN, FIXTURE_BIN, Out, Sandbox, WATCHDOG, run_with_watchdog};

const APPROVE_DRIVER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/approve_driver.py"
);

#[derive(Debug)]
pub struct Host {
    pub sb: Sandbox,
    pub project: PathBuf,
}

impl Host {
    pub fn new() -> Self {
        let sb = Sandbox::new();
        sb.write_mcp_json(&json!({}));
        let project = sb.root.join("project");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        Self { sb, project }
    }

    pub fn command_in(&self, dir: &Path) -> Command {
        let mut cmd = self.sb.command();
        cmd.env_remove("CLAUDE_CONFIG_DIR").current_dir(dir);
        cmd
    }

    pub fn cli_in(&self, dir: &Path, args: &[&str]) -> Out {
        run_with_watchdog(self.command_in(dir).args(args), None, WATCHDOG)
    }

    pub fn cli(&self, args: &[&str]) -> Out {
        self.cli_in(&self.project, args)
    }

    pub fn claude_json_path(&self) -> PathBuf {
        self.sb.home.join(".claude.json")
    }

    pub fn write_claude_json(&self, value: &Value) {
        std::fs::write(self.claude_json_path(), value.to_string()).unwrap();
    }

    /// Registers `servers` in user scope.
    pub fn user(&self, servers: &Value) {
        self.write_claude_json(&json!({ "mcpServers": servers }));
    }

    #[expect(clippy::unused_self, reason = "reads as part of the host it prepares")]
    pub fn write_mcp_file(&self, dir: &Path, servers: &Value) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join(".mcp.json"),
            json!({ "mcpServers": servers }).to_string(),
        )
        .unwrap();
    }

    /// Registers `servers` in the project `.mcp.json`.
    pub fn project_scope(&self, servers: &Value) {
        self.write_mcp_file(&self.project, servers);
    }

    fn started_log(&self) -> PathBuf {
        self.sb.root.join("started")
    }

    /// The tags of the processes started from [`Host::entry`], in order.
    pub fn started(&self) -> Vec<String> {
        std::fs::read_to_string(self.started_log())
            .map_or_default(|text| text.lines().map(str::to_string).collect())
    }

    pub fn start_script(&self) -> PathBuf {
        let script = self.sb.root.join("start.sh");
        std::fs::write(
            &script,
            format!(
                "echo \"$1\" >> '{}'\nexec '{FIXTURE_BIN}'\n",
                self.started_log().display()
            ),
        )
        .unwrap();
        script
    }

    /// A stdio entry that records `tag` when it is started and then serves the fixture tools.
    pub fn entry(&self, tag: &str) -> Value {
        json!({
            "command": "/bin/sh",
            "args": [self.start_script().display().to_string(), tag]
        })
    }

    pub fn list_in(&self, dir: &Path) -> Value {
        let out = self.cli_in(dir, &["server", "list"]);
        assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
        serde_json::from_str(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", out.stdout))
    }

    pub fn list(&self) -> Value {
        self.list_in(&self.project)
    }

    pub fn introspect(&self, name: &str) -> Out {
        self.cli(&["introspect", "--from-config", name])
    }

    pub fn approvals_file(&self) -> PathBuf {
        self.sb.state_root().join("approvals.json")
    }

    fn driver(&self, dir: &Path, name: &str, answer: &str) -> Command {
        let mut cmd = self.sb.command_for("python3");
        cmd.env_remove("CLAUDE_CONFIG_DIR").current_dir(dir).args([
            APPROVE_DRIVER,
            answer,
            CLI_BIN,
            "server",
            "approve",
            name,
        ]);
        cmd
    }

    /// Runs `server approve <name>` on a terminal; `stdout` holds the terminal text and `code`
    /// the exit code of the CLI.
    pub fn approve_in(&self, dir: &Path, name: &str, answer: &str) -> Out {
        finish(run_with_watchdog(
            &mut self.driver(dir, name, answer),
            None,
            WATCHDOG,
        ))
    }

    pub fn approve(&self, name: &str) -> Out {
        self.approve_in(&self.project, name, "y")
    }

    /// Like [`Host::approve`], but `file` is replaced by `content` while the prompt waits.
    pub fn approve_editing(&self, name: &str, file: &Path, content: &str) -> Out {
        let mut cmd = self.driver(&self.project, name, "y");
        cmd.env("EDIT_PATH", file).env("EDIT_CONTENT", content);
        finish(run_with_watchdog(&mut cmd, None, WATCHDOG))
    }
}

fn finish(mut out: Out) -> Out {
    let (text, code) = out
        .stdout
        .rsplit_once("DRIVER-EXIT ")
        .unwrap_or_else(|| panic!("no driver exit line: {} {}", out.stdout, out.stderr));
    out.code = code.trim().parse().ok();
    out.stdout = text.replace('\r', "");
    out
}

/// The `server list` entry named `id`.
pub fn server<'a>(list: &'a Value, id: &str) -> &'a Value {
    list["servers"]
        .as_array()
        .and_then(|servers| servers.iter().find(|s| s["id"] == id))
        .unwrap_or_else(|| panic!("no server {id} in {list}"))
}

/// A loopback server that records every request head and answers with a fixed response.
#[derive(Debug)]
pub struct Recorder {
    pub port: u16,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Recorder {
    pub fn answering(response: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut head = [0; 8192];
                let n = stream.read(&mut head).unwrap_or(0);
                seen.lock()
                    .expect("request log")
                    .push(String::from_utf8_lossy(&head[..n]).into_owned());
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self { port, requests }
    }

    pub fn new() -> Self {
        Self::answering(
            "HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
        )
    }

    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("request log").clone()
    }
}
