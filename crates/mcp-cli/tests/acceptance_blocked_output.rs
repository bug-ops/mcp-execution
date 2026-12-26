//! A stop signal ends `run` and `setup` although their standard output or standard error is a
//! full pipe that nobody reads (#854).
//!
//! Unix only: signals.

#![cfg(all(feature = "test-fixtures", unix))]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;

use std::io::{PipeReader, Read as _};
use std::os::unix::fs::PermissionsExt as _;
use std::process::{Command, Stdio};
use std::time::Duration;

use common::{
    KillOnDrop, SERVER, Sandbox, echo_call_script, require_node, send_signal, wait_for_exit,
    wait_for_pid,
};

const EXIT_WITHIN: Duration = Duration::from_secs(3);
/// Time for the command to reach the write that blocks.
const BLOCKED_AFTER: Duration = Duration::from_secs(4);

/// A pipe already filled to capacity, as a stream for a child, and its unread end.
fn full_pipe() -> (PipeReader, Stdio) {
    let (reader, writer) = std::io::pipe().unwrap();
    let mut filler = KillOnDrop(
        Command::new("cat")
            .arg("/dev/zero")
            .stdout(writer.try_clone().unwrap())
            .spawn()
            .unwrap(),
    );
    std::thread::sleep(Duration::from_millis(500));
    let _ = filler.0.kill();
    let _ = filler.0.wait();
    (reader, Stdio::from(writer))
}

#[derive(Clone, Copy, Debug)]
enum Full {
    Stdout,
    Stderr,
}

/// Starts `cmd` with one stream full, waits until it is blocked, signals it and checks the exit.
fn assert_signal_ends(mut cmd: Command, full: Full, signal: &str, code: i32) {
    let (_unread, pipe) = full_pipe();
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    match full {
        Full::Stdout => cmd.stdout(pipe),
        Full::Stderr => cmd.stderr(pipe),
    };
    let mut child = KillOnDrop(cmd.spawn().unwrap());
    std::thread::sleep(BLOCKED_AFTER);
    assert!(
        child.0.try_wait().unwrap().is_none(),
        "the command ended before the signal, so nothing was blocked"
    );

    send_signal(signal, &child.0.id().to_string());

    assert_eq!(
        wait_for_exit(
            &mut child.0,
            EXIT_WITHIN,
            "the signal did not end the command"
        ),
        Some(code)
    );
}

fn run_command(sb: &Sandbox, body: &str, format: &str) -> Command {
    let script = sb.script("blocked.ts", body);
    let mut cmd = sb.command();
    cmd.args(["--format", format, "run"])
        .arg(script)
        .arg("--servers-dir")
        .arg(&sb.servers);
    cmd
}

const QUICK: &str = "console.log('done');\nexport {};\n";
const IDLE: &str = "setInterval(() => {}, 1000);\nexport {};\n";

#[test]
fn sigterm_ends_run_blocked_writing_the_json_report() {
    if !require_node("sigterm_ends_run_blocked_writing_the_json_report") {
        return;
    }
    let sb = Sandbox::new();
    assert_signal_ends(run_command(&sb, QUICK, "json"), Full::Stdout, "TERM", 143);
}

#[test]
fn sigterm_ends_run_blocked_writing_the_text_output() {
    if !require_node("sigterm_ends_run_blocked_writing_the_text_output") {
        return;
    }
    let sb = Sandbox::new();
    assert_signal_ends(run_command(&sb, QUICK, "text"), Full::Stdout, "TERM", 143);
}

/// Regression guard: already holds.
#[test]
fn sigterm_ends_run_blocked_writing_the_cancel_notice_to_stderr() {
    if !require_node("sigterm_ends_run_blocked_writing_the_cancel_notice_to_stderr") {
        return;
    }
    let sb = Sandbox::new();
    assert_signal_ends(run_command(&sb, IDLE, "text"), Full::Stderr, "TERM", 143);
}

#[test]
fn sigterm_ends_setup_blocked_writing_to_stdout() {
    if !require_node("sigterm_ends_setup_blocked_writing_to_stdout") {
        return;
    }
    let sb = Sandbox::new();
    let mut cmd = sb.command();
    cmd.arg("setup");
    assert_signal_ends(cmd, Full::Stdout, "TERM", 143);
}

#[test]
fn sigterm_ends_setup_blocked_writing_its_error_to_stderr() {
    let sb = Sandbox::new();
    let empty = sb.root.join("empty-path");
    std::fs::create_dir_all(&empty).unwrap();
    let mut cmd = sb.command();
    cmd.arg("setup").env("PATH", empty);
    assert_signal_ends(cmd, Full::Stderr, "TERM", 143);
}

#[test]
fn sigint_ends_run_blocked_on_a_full_stdout_with_130() {
    if !require_node("sigint_ends_run_blocked_on_a_full_stdout_with_130") {
        return;
    }
    let sb = Sandbox::new();
    let script = sb.script("quick.ts", "console.log('done');\nexport {};\n");
    let (_unread, pipe) = full_pipe();
    let mut child = KillOnDrop(
        sb.command()
            .args(["--format", "json", "run"])
            .arg(script)
            .arg("--servers-dir")
            .arg(&sb.servers)
            .stdout(pipe)
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    std::thread::sleep(Duration::from_secs(4));

    send_signal("INT", &child.0.id().to_string());

    assert_eq!(
        wait_for_exit(
            &mut child.0,
            Duration::from_secs(3),
            "SIGINT did not end run"
        ),
        Some(130)
    );
}

#[test]
fn sigterm_ends_setup_with_a_hanging_probe_and_a_full_stderr() {
    let sb = Sandbox::new();
    let bin = sb.root.join("fakebin");
    std::fs::create_dir_all(&bin).unwrap();
    let pid_file = sb.root.join("probe.pid");
    let bun = bin.join("bun");
    std::fs::write(
        &bun,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 60\n",
            pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bun, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (_unread, pipe) = full_pipe();
    let mut child = KillOnDrop(
        sb.command()
            .arg("setup")
            .env("PATH", &bin)
            .stdout(Stdio::null())
            .stderr(pipe)
            .spawn()
            .unwrap(),
    );
    wait_for_pid(
        &pid_file,
        Duration::from_secs(30),
        "the probe did not start",
    );

    send_signal("TERM", &child.0.id().to_string());

    assert_eq!(
        wait_for_exit(&mut child.0, Duration::from_secs(3), "setup did not stop"),
        Some(143)
    );
}

/// The unrecognized field makes the runner log a warning while it serves the script's call, and
/// the warning can never be written (#863).
#[test]
fn sigterm_ends_run_whose_log_line_cannot_be_written_to_stderr() {
    let test = "sigterm_ends_run_whose_log_line_cannot_be_written_to_stderr";
    if !require_node(test) {
        return;
    }
    let sb = Sandbox::new();
    sb.generate();
    let mut entry = sb.fixture_entry();
    entry["unknownField"] = 1.into();
    sb.write_mcp_json(&serde_json::json!({ SERVER: entry }));
    let body = format!("{}setInterval(() => {{}}, 1000);\n", echo_call_script(&sb));

    assert_signal_ends(run_command(&sb, &body, "text"), Full::Stderr, "TERM", 143);
}

/// Regression guard: already holds.
#[test]
fn run_without_a_signal_delivers_the_whole_report_to_a_slow_reader() {
    if !require_node("run_without_a_signal_delivers_the_whole_report_to_a_slow_reader") {
        return;
    }
    let sb = Sandbox::new();
    let script = sb.script(
        "big.ts",
        "console.log('x'.repeat(400000));\nconsole.log('LAST-LINE');\nexport {};\n",
    );
    let mut child = KillOnDrop(
        sb.command()
            .arg("run")
            .arg(script)
            .arg("--servers-dir")
            .arg(&sb.servers)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    std::thread::sleep(Duration::from_secs(3));
    let mut stdout = String::new();
    child
        .0
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();

    assert_eq!(
        wait_for_exit(&mut child.0, Duration::from_secs(30), "run did not end"),
        Some(0)
    );
    let token = common::anchored(&stdout).token.to_string();
    let last = stdout.lines().last().unwrap();
    assert!(last.contains(&token), "the trailer is missing: {last}");
}
