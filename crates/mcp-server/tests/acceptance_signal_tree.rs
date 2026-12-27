//! Every stop signal ends the server with `128+n` and leaves no process of the server it was
//! introspecting; SIGHUP and SIGQUIT inherited as ignored stay ignored (#853, #855).
//!
//! Unix only: signals.

#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const SERVER_BIN: &str = env!("CARGO_BIN_EXE_mcp-execution-server");
const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"acceptance","version":"0.0.0"}}}"#;
const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
const EXIT_WITHIN: Duration = Duration::from_secs(10);
/// A deaf server behind a wrapper: it ignores SIGHUP and never answers.
const DEAF: &str = "trap '' HUP\nsleep 30 </dev/null >/dev/null 2>&1 &\necho $! > \"$1\"\nwait\n";

fn until<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + EXIT_WITHIN;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn kill(signal: &str, pid: &str) -> bool {
    Command::new("kill")
        .args(["-s", signal, pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// The server under test and the pid file of the grandchild; both are killed on drop.
struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    pid_file: PathBuf,
    home: tempfile::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Ok(pid) = std::fs::read_to_string(&self.pid_file) {
            kill("KILL", pid.trim());
        }
    }
}

impl Server {
    /// Starts the server with the signals in `ignored` set to `SIG_IGN`.
    fn start(ignored: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("deaf.sh"), DEAF).unwrap();
        let mut child = Command::new("perl")
            .args([
                "-e",
                "$SIG{$_} = 'IGNORE' for split ' ', shift; exec @ARGV or die",
                ignored,
                SERVER_BIN,
            ])
            .env("HOME", home.path())
            .env_remove("CLAUDE_CONFIG_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        writeln!(stdin, "{INITIALIZE}\n{INITIALIZED}").unwrap();
        stdout.read_line(&mut String::new()).unwrap();
        Self {
            pid_file: home.path().join("grandchild.pid"),
            child,
            stdin,
            stdout,
            home,
        }
    }

    fn path(&self, name: &str) -> String {
        self.home.path().join(name).display().to_string()
    }

    /// Starts an introspection that never completes and returns the grandchild's pid.
    fn introspect_deaf(&mut self) -> String {
        let call = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": "introspect_server",
            "arguments": {
                "server_id": "deaf",
                "command": "sh",
                "args": [self.path("deaf.sh"), self.pid_file.display().to_string()],
            },
        }});
        writeln!(self.stdin, "{call}").unwrap();
        let pid_file = self.pid_file.clone();
        until("the stdio server never started", || {
            std::fs::read_to_string(&pid_file)
                .ok()
                .map(|text| text.trim().to_string())
                .filter(|text| !text.is_empty())
        })
    }

    fn signal(&self, signal: &str) {
        assert!(kill(signal, &self.child.id().to_string()));
    }

    fn assert_exits(&mut self, code: i32) {
        let status = until("the server did not exit", || self.child.try_wait().unwrap());
        assert_eq!(status.code(), Some(code), "{status:?}");
    }

    fn answers(&mut self, id: u64) {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": "tools/list"});
        writeln!(self.stdin, "{request}").unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], id, "{reply}");
    }
}

fn assert_tree_stopped(signal: &str, code: i32) {
    let mut server = Server::start("");
    let grandchild = server.introspect_deaf();

    server.signal(signal);

    server.assert_exits(code);
    until("a process of the introspected server survived", || {
        (!kill("0", &grandchild)).then_some(())
    });
}

#[test]
fn sighup_exits_129_and_stops_the_tree() {
    assert_tree_stopped("HUP", 129);
}

#[test]
fn sigquit_exits_131_and_stops_the_tree() {
    assert_tree_stopped("QUIT", 131);
}

#[test]
fn sigterm_exits_143_and_stops_the_tree() {
    assert_tree_stopped("TERM", 143);
}

fn assert_stays_ignored(signal: &str) {
    let mut server = Server::start(signal);
    server.answers(5);

    server.signal(signal);
    std::thread::sleep(Duration::from_secs(1));

    server.answers(6);
    server.signal("TERM");
    server.assert_exits(143);
}

/// Regression guard: already holds.
#[test]
fn an_inherited_ignored_sighup_stays_ignored() {
    assert_stays_ignored("HUP");
}

#[test]
fn sigterm_stops_the_tree_while_standard_error_is_full() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("deaf.sh"), DEAF).unwrap();
    let pid_file = home.path().join("grandchild.pid");
    let (_unread, stderr) = std::io::pipe().unwrap();
    let mut child = Command::new(SERVER_BIN)
        .env("HOME", home.path())
        .env_remove("CLAUDE_CONFIG_DIR")
        .env("RUST_LOG", "trace")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let call = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
        "name": "introspect_server",
        "arguments": {
            "server_id": "deaf",
            "command": "sh",
            "args": [home.path().join("deaf.sh"), &pid_file],
        },
    }});
    writeln!(stdin, "{INITIALIZE}\n{INITIALIZED}\n{call}").unwrap();
    let grandchild = until("the stdio server never started", || {
        std::fs::read_to_string(&pid_file)
            .ok()
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty())
    });
    let flood = std::thread::spawn(move || while writeln!(stdin, "not json").is_ok() {});
    std::thread::sleep(Duration::from_secs(2));

    assert!(kill("TERM", &child.id().to_string()));

    let status = until("SIGTERM did not end the server", || {
        child.try_wait().unwrap()
    });
    flood.join().unwrap();
    let stopped = !kill("0", &grandchild);
    kill("KILL", &grandchild);
    assert_eq!(status.code(), Some(143));
    assert!(stopped, "a process of the introspected server survived");
}

#[test]
fn sigint_exits_130_and_stops_the_tree() {
    assert_tree_stopped("INT", 130);
}

/// Regression guard: already holds.
#[test]
fn an_inherited_ignored_sigquit_stays_ignored() {
    assert_stays_ignored("QUIT");
}
