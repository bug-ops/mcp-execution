//! A standard output whose reader is gone ends a command with an error, not a panic (#866).

#![cfg(feature = "test-fixtures")]
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;

use std::io::Read as _;
use std::process::{Command, Stdio};

use common::{KillOnDrop, SERVER, Sandbox, WATCHDOG, wait_for_exit};

/// A pipe end whose reader is already gone, so the first write of the child fails.
fn closed_pipe() -> Stdio {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    Stdio::from(writer)
}

/// Runs `cmd` with a closed standard output; returns its exit code and standard error.
fn run_closed(mut cmd: Command) -> (Option<i32>, String) {
    let mut child = KillOnDrop(
        cmd.stdout(closed_pipe())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let code = wait_for_exit(&mut child.0, WATCHDOG, "the command did not end");
    let mut stderr = String::new();
    child
        .0
        .stderr
        .take()
        .expect("piped stderr")
        .read_to_string(&mut stderr)
        .unwrap();
    (code, stderr)
}

fn assert_write_error(args: &[&str]) {
    let sb = Sandbox::new();
    let mut cmd = sb.command();
    cmd.args(args);

    let (code, stderr) = run_closed(cmd);

    assert!(!stderr.contains("panicked"), "{args:?}: {stderr}");
    assert_eq!(code, Some(1), "{args:?}: {stderr}");
    assert!(
        stderr.contains("failed to write to standard output"),
        "{args:?}: {stderr}"
    );
}

#[test]
fn setup_reports_a_closed_stdout() {
    assert_write_error(&["setup"]);
}

#[test]
fn server_list_reports_a_closed_stdout() {
    assert_write_error(&["server", "list"]);
}

#[test]
fn introspect_reports_a_closed_stdout() {
    assert_write_error(&["introspect", "--from-config", SERVER]);
}

#[test]
fn generate_dry_run_reports_a_closed_stdout() {
    assert_write_error(&["generate", "--from-config", SERVER, "--dry-run"]);
}

#[test]
fn completions_reports_a_closed_stdout() {
    assert_write_error(&["completions", "bash"]);
}

#[test]
fn call_reports_a_closed_stdout() {
    assert_write_error(&["call", "--from-config", SERVER, "--", "echo", r#"{"a":1}"#]);
}

#[test]
fn call_reports_a_closed_stdout_for_spilled_output() {
    let large = format!(r#"{{"text":"{}"}}"#, "x".repeat(32 * 1024));
    assert_write_error(&["call", "--from-config", SERVER, "--", "echo", &large]);
}

#[test]
fn call_tool_error_keeps_its_exit_code_with_a_closed_stderr() {
    let sb = Sandbox::new();
    let mut cmd = sb.command();
    cmd.args(["call", "--from-config", SERVER, "--", "error"])
        .stdout(Stdio::null())
        .stderr(closed_pipe());
    let mut child = KillOnDrop(cmd.spawn().unwrap());

    assert_eq!(
        wait_for_exit(&mut child.0, WATCHDOG, "the command did not end"),
        Some(3)
    );
}

#[test]
fn catalog_still_succeeds_with_a_closed_stdout() {
    let sb = Sandbox::new();
    let mut cmd = sb.command();
    cmd.args(["catalog", "--server", SERVER]);

    let (code, stderr) = run_closed(cmd);

    assert_eq!(code, Some(0), "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
}

#[test]
fn closed_stdout_and_stderr_end_with_the_error_code() {
    let sb = Sandbox::new();
    let mut cmd = sb.command();
    cmd.args(["server", "list"])
        .stdout(closed_pipe())
        .stderr(closed_pipe());
    let mut child = KillOnDrop(cmd.spawn().unwrap());

    assert_eq!(
        wait_for_exit(&mut child.0, WATCHDOG, "the command did not end"),
        Some(1)
    );
}
