//! SIGTERM and SIGINT stop the server together with the stdio server it is introspecting
//! (#802). That server neither answers nor reads its input, so closing the pipes alone would
//! leave it running.
//!
//! Unix only: signals.

#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;

const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"acceptance","version":"0.0.0"}}}"#;
const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

const START_WITHIN: Duration = Duration::from_secs(60);
const EXIT_WITHIN: Duration = Duration::from_secs(10);

/// Kills the server under test when a failing assertion unwinds.
struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn until<T>(within: Duration, what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + within;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn kill(args: &[&str]) -> bool {
    Command::new("kill")
        .args(args)
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

fn signal_during_introspection(signal: &str, code: i32) {
    let home = tempfile::tempdir().unwrap();
    let script = home.path().join("deaf_server.sh");
    let pid_file = home.path().join("server.pid");
    // Ends on its own after a minute, so a failing test leaks nothing for longer.
    std::fs::write(&script, "echo $$ > \"$1\"\nexec sleep 60\n").unwrap();

    let mut server = KillOnDrop(
        Command::new(env!("CARGO_BIN_EXE_mcp-execution-server"))
            .env("HOME", home.path())
            .env_remove("CLAUDE_CONFIG_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let call = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "introspect_server",
            "arguments": {
                "server_id": "deaf",
                "command": "sh",
                "args": [script.display().to_string(), pid_file.display().to_string()],
            },
        },
    });
    // Held open so that only the signal can end the server.
    let mut stdin = server.0.stdin.take().unwrap();
    writeln!(stdin, "{INITIALIZE}\n{INITIALIZED}\n{call}").unwrap();
    stdin.flush().unwrap();

    let pid = until(START_WITHIN, "the stdio server never started", || {
        std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
    });
    assert!(kill(&["-s", signal, &server.0.id().to_string()]));
    let status = until(EXIT_WITHIN, "the server did not exit", || {
        server.0.try_wait().unwrap()
    });
    assert_eq!(status.code(), Some(code));
    until(EXIT_WITHIN, "the stdio server is still alive", || {
        (!kill(&["-0", &pid.to_string()])).then_some(())
    });
}

#[test]
fn sigterm_stops_the_introspected_server() {
    signal_during_introspection("TERM", 143);
}

#[test]
fn sigint_stops_the_introspected_server() {
    signal_during_introspection("INT", 130);
}

/// A host that stops reading standard error leaves the only worker stuck in a log write, and the
/// signal must still end the server.
#[test]
fn sigterm_ends_a_server_blocked_on_a_full_stderr_pipe() {
    let home = tempfile::tempdir().unwrap();
    let mut server = KillOnDrop(
        Command::new(env!("CARGO_BIN_EXE_mcp-execution-server"))
            .env("HOME", home.path())
            .env_remove("CLAUDE_CONFIG_DIR")
            .env("TOKIO_WORKER_THREADS", "1")
            .env_remove("RUST_LOG")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let unread_stderr = server.0.stderr.take().unwrap();
    let mut stdin = server.0.stdin.take().unwrap();
    writeln!(stdin, "{INITIALIZE}\n{INITIALIZED}").unwrap();
    let mut replies = BufReader::new(server.0.stdout.take().unwrap());
    replies.read_line(&mut String::new()).unwrap();
    // Each bad line is logged, far more than a pipe holds. The write ends when the server does.
    let flood = std::thread::spawn(move || while writeln!(stdin, "not json").is_ok() {});
    std::thread::sleep(Duration::from_secs(1));

    assert!(kill(&["-s", "TERM", &server.0.id().to_string()]));
    let status = until(EXIT_WITHIN, "SIGTERM did not end the server", || {
        server.0.try_wait().unwrap()
    });
    assert_eq!(status.code(), Some(143));
    flood.join().unwrap();
    drop(unread_stderr);
}
