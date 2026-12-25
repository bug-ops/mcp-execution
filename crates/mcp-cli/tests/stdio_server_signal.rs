//! A CLI command interrupted or terminated while connected to a stdio server stops that server
//! before it exits (#802). The deaf server here neither answers nor reads its input, so closing
//! the pipes alone would leave it running. A `helper` still lets a connected server finish after
//! its input is closed, because the generated bridge ends it with SIGTERM on every normal exit.
//!
//! Unix only: signals.

#![cfg(all(feature = "test-fixtures", unix))]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use common::{
    FIXTURE_BIN, KillOnDrop, Sandbox, assert_gone, send_signal, wait_for_exit, wait_for_pid,
};
use serde_json::{Map, Value, json};

const START_WITHIN: Duration = Duration::from_secs(60);
const EXIT_WITHIN: Duration = Duration::from_secs(10);
const GONE_WITHIN: Duration = Duration::from_secs(5);

/// A `sh` script that records its pid and then ignores its standard input. It ends on its own
/// after a minute, so a failing test leaks nothing for longer.
struct DeafServer {
    script: PathBuf,
    pid_file: PathBuf,
}

impl DeafServer {
    fn new(dir: &Path) -> Self {
        let script = dir.join("deaf_server.sh");
        std::fs::write(&script, "echo $$ > \"$1\"\nexec sleep 60\n").unwrap();
        Self {
            script,
            pid_file: dir.join("server.pid"),
        }
    }

    fn args(&self) -> [String; 2] {
        [
            self.script.display().to_string(),
            self.pid_file.display().to_string(),
        ]
    }
}

/// Waits for the server to start, signals only the CLI process and checks that both are gone.
fn signal_and_expect_server_stopped(
    mut cli: KillOnDrop,
    server: &DeafServer,
    signal: &str,
    code: i32,
) {
    let pid = wait_for_pid(&server.pid_file, START_WITHIN, "the server never started");
    send_signal(signal, &cli.0.id().to_string());
    assert_eq!(
        wait_for_exit(&mut cli.0, EXIT_WITHIN, "the CLI did not exit"),
        Some(code)
    );
    assert_gone(pid, GONE_WITHIN, "the stdio server");
}

fn spawn(cmd: &mut Command) -> KillOnDrop {
    KillOnDrop(
        cmd.stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

fn interrupted_introspect(signal: &str, code: i32) {
    let sb = Sandbox::new();
    let server = DeafServer::new(&sb.root);
    let [script, pid_file] = server.args();
    let cli = spawn(sb.command().args([
        "introspect",
        "sh",
        &format!("--arg={script}"),
        &format!("--arg={pid_file}"),
    ]));
    signal_and_expect_server_stopped(cli, &server, signal, code);
}

#[test]
fn sigterm_during_introspect_stops_the_stdio_server() {
    interrupted_introspect("TERM", 143);
}

#[test]
fn sigint_during_introspect_stops_the_stdio_server() {
    interrupted_introspect("INT", 130);
}

fn register_deaf_server(sb: &Sandbox) -> DeafServer {
    let server = DeafServer::new(&sb.root);
    sb.write_mcp_json(&json!({ "deaf": { "command": "sh", "args": server.args() } }));
    server
}

#[test]
fn sigterm_during_call_stops_the_stdio_server() {
    let sb = Sandbox::new();
    let server = register_deaf_server(&sb);
    let cli = spawn(
        sb.command()
            .args(["call", "--from-config", "deaf", "--", "echo"]),
    );
    signal_and_expect_server_stopped(cli, &server, "TERM", 143);
}

#[test]
fn sigterm_during_a_helper_call_stops_the_stdio_server() {
    let sb = Sandbox::new();
    let server = register_deaf_server(&sb);
    let mut helper = spawn(sb.command().arg("helper").stdin(Stdio::piped()));
    let mut stdin = helper.0.stdin.take().unwrap();
    let call = json!({
        "id": 1, "server": "deaf", "tool": "echo", "arguments": {}, "result": "content"
    });
    writeln!(stdin, "{}\n{call}", json!({"v": 1})).unwrap();
    stdin.flush().unwrap();
    signal_and_expect_server_stopped(helper, &server, "TERM", 143);
    drop(stdin);
}

/// Registers one server per marker, named `wrapped-<n>`: each runs `body` after the fixture
/// server inside it has ended at the end of its input.
fn register_wrapped_servers(sb: &Sandbox, body: &str, markers: &[PathBuf]) {
    let script = sb.root.join("wrapped_server.sh");
    std::fs::write(&script, format!("\"$1\"\n{body}\n")).unwrap();
    let servers: Map<String, Value> = markers
        .iter()
        .enumerate()
        .map(|(n, marker)| {
            let entry = json!({
                "command": "sh",
                "args": [script.display().to_string(), FIXTURE_BIN, marker.display().to_string()],
                "env": { "MCP_FIXTURE_LOG": sb.log.display().to_string() },
            });
            (format!("wrapped-{n}"), entry)
        })
        .collect();
    sb.write_mcp_json(&Value::Object(servers));
}

/// Connects a `helper` to one wrapped server per marker and makes one call on each, so every
/// session is open and idle.
fn connected_helper(sb: &Sandbox, body: &str, markers: &[PathBuf]) -> (KillOnDrop, ChildStdin) {
    register_wrapped_servers(sb, body, markers);
    let mut helper = KillOnDrop(
        sb.command()
            .arg("helper")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut stdin = helper.0.stdin.take().unwrap();
    writeln!(stdin, "{}", json!({"v": 1})).unwrap();
    for n in 0..markers.len() {
        let call = json!({
            "id": n + 1, "server": format!("wrapped-{n}"), "tool": "echo", "arguments": {},
            "result": "content"
        });
        writeln!(stdin, "{call}").unwrap();
    }
    stdin.flush().unwrap();
    let mut replies = BufReader::new(helper.0.stdout.take().unwrap()).lines();
    for _ in 0..=markers.len() {
        replies.next().unwrap().unwrap();
    }
    (helper, stdin)
}

/// Writes the marker a moment after the server ended, as a server's own cleanup would.
const CLEANUP: &str = "sleep 0.2\necho done > \"$2\"";
/// Records the pid and stays alive although the input has ended.
const OUTLIVE: &str = "echo $$ > \"$2\"\nexec sleep 60";

#[test]
fn sigterm_lets_a_helper_server_finish_after_its_input_closes() {
    let sb = Sandbox::new();
    let marker = sb.root.join("cleaned");
    let (mut helper, stdin) = connected_helper(&sb, CLEANUP, std::slice::from_ref(&marker));
    send_signal("TERM", &helper.0.id().to_string());
    assert_eq!(
        wait_for_exit(&mut helper.0, EXIT_WITHIN, "the helper did not exit"),
        Some(143)
    );
    assert!(marker.exists(), "the server was killed during its cleanup");
    drop(stdin);
}

#[test]
fn end_of_input_lets_a_helper_server_finish() {
    let sb = Sandbox::new();
    let marker = sb.root.join("cleaned");
    let (mut helper, stdin) = connected_helper(&sb, CLEANUP, std::slice::from_ref(&marker));
    drop(stdin);
    assert_eq!(
        wait_for_exit(&mut helper.0, EXIT_WITHIN, "the helper did not exit"),
        Some(0)
    );
    assert!(marker.exists(), "the server was killed during its cleanup");
}

#[test]
fn sigterm_kills_a_helper_server_that_outlives_its_input() {
    let sb = Sandbox::new();
    let pid_file = sb.root.join("server.pid");
    let (mut helper, stdin) = connected_helper(&sb, OUTLIVE, std::slice::from_ref(&pid_file));
    send_signal("TERM", &helper.0.id().to_string());
    assert_eq!(
        wait_for_exit(&mut helper.0, EXIT_WITHIN, "the helper did not exit"),
        Some(143)
    );
    let pid = wait_for_pid(
        &pid_file,
        GONE_WITHIN,
        "the server never outlived its input",
    );
    assert_gone(pid, GONE_WITHIN, "the stdio server");
    drop(stdin);
}

/// Several servers that ignore the end of their input share one grace period.
#[test]
fn the_helper_grace_does_not_add_up_over_sessions() {
    const SERVERS: usize = 8;
    let sb = Sandbox::new();
    let pid_files: Vec<PathBuf> = (0..SERVERS)
        .map(|n| sb.root.join(format!("server-{n}.pid")))
        .collect();
    let (mut helper, stdin) = connected_helper(&sb, OUTLIVE, &pid_files);
    send_signal("TERM", &helper.0.id().to_string());
    let signalled = Instant::now();
    assert_eq!(
        wait_for_exit(&mut helper.0, EXIT_WITHIN, "the helper did not exit"),
        Some(143)
    );
    // One second each would be `SERVERS` seconds; together they are one.
    let elapsed = signalled.elapsed();
    assert!(elapsed < Duration::from_secs(4), "took {elapsed:?}");
    for pid_file in &pid_files {
        let pid = wait_for_pid(pid_file, GONE_WITHIN, "a server never outlived its input");
        assert_gone(pid, GONE_WITHIN, "the stdio server");
    }
    drop(stdin);
}

/// Only `helper` waits for its servers; `call` still ends them at once.
#[test]
fn call_does_not_wait_for_its_server_after_closing_its_input() {
    let sb = Sandbox::new();
    let marker = sb.root.join("cleaned");
    register_wrapped_servers(
        &sb,
        "sleep 0.5\necho done > \"$2\"",
        std::slice::from_ref(&marker),
    );
    let output = sb
        .command()
        .args(["call", "--from-config", "wrapped-0", "--", "echo"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(!marker.exists(), "call waited for the server");
}

/// With one worker and nobody reading its output the command is stuck in a write, and the signal
/// must still end it.
#[test]
fn sigterm_ends_a_command_blocked_on_a_full_stdout_pipe() {
    let sb = Sandbox::new();
    // Far more output than a pipe holds.
    let servers: Map<String, Value> = (0..3000)
        .map(|n| {
            (
                format!("absent-{n}"),
                json!({ "command": "/nonexistent/server" }),
            )
        })
        .collect();
    sb.write_mcp_json(&Value::Object(servers));
    let mut cli = KillOnDrop(
        sb.command()
            .args(["--format", "json", "server", "list"])
            .env("TOKIO_WORKER_THREADS", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    // One byte shows the output has started; the rest is never read.
    let mut stdout = cli.0.stdout.take().unwrap();
    stdout.read_exact(&mut [0]).unwrap();
    send_signal("TERM", &cli.0.id().to_string());
    assert_eq!(
        wait_for_exit(&mut cli.0, EXIT_WITHIN, "SIGTERM did not end the CLI"),
        Some(143)
    );
    drop(stdout);
}
