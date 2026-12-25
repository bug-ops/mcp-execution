//! Processes a wrapped stdio server started are stopped with it: after a connect timeout, a normal
//! close and a signal (#853). A background process of a `tsc` that exits normally is left alone.
//!
//! Unix only: signals and process groups.

#![cfg(all(feature = "test-fixtures", unix))]
mod common;

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use common::{
    FIXTURE_BIN, KillOnDrop, Sandbox, assert_gone, is_alive, require_node, send_signal,
    wait_for_exit, wait_for_pid,
};
use serde_json::json;

const GONE_WITHIN: Duration = Duration::from_secs(5);
/// A background child that holds none of the server's pipes.
const LINGER: &str = "sleep 30 </dev/null >/dev/null 2>&1 &\necho $! > \"$1\"\n";

/// Kills the recorded process so that a failing test leaks nothing.
struct Reap(PathBuf);

impl Drop for Reap {
    fn drop(&mut self) {
        if let Ok(pid) = std::fs::read_to_string(&self.0) {
            send_signal("KILL", pid.trim());
        }
    }
}

fn wrapper(sb: &Sandbox, tail: &str) -> (PathBuf, Reap) {
    let script = sb.script("wrapper.sh", &format!("{LINGER}{tail}\n"));
    (script, Reap(sb.root.join("grandchild.pid")))
}

fn grandchild(reap: &Reap) -> u32 {
    wait_for_pid(&reap.0, Duration::from_secs(60), "no grandchild pid")
}

#[test]
fn a_connect_timeout_stops_the_whole_server_tree() {
    let sb = Sandbox::new();
    let (script, reap) = wrapper(&sb, "wait");

    let out = sb.cli(&[
        "introspect",
        "sh",
        &format!("--arg={}", script.display()),
        &format!("--arg={}", reap.0.display()),
        "--connect-timeout-secs",
        "1",
    ]);

    assert_eq!(out.code, Some(4), "{}", out.stderr);
    assert_gone(grandchild(&reap), GONE_WITHIN, "the server's child");
}

#[test]
fn a_normal_close_stops_what_the_server_left_behind() {
    let sb = Sandbox::new();
    let (script, reap) = wrapper(&sb, "exec \"$2\"");

    let out = sb.cli(&[
        "introspect",
        "sh",
        &format!("--arg={}", script.display()),
        &format!("--arg={}", reap.0.display()),
        &format!("--arg={FIXTURE_BIN}"),
    ]);

    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_gone(grandchild(&reap), GONE_WITHIN, "the server's child");
}

#[test]
fn sigterm_and_sigint_stop_the_whole_server_tree() {
    for (signal, code) in [("TERM", 143), ("INT", 130)] {
        let sb = Sandbox::new();
        let (script, reap) = wrapper(&sb, "wait");
        let mut cli = KillOnDrop(
            sb.command()
                .args(["introspect", "sh"])
                .arg(format!("--arg={}", script.display()))
                .arg(format!("--arg={}", reap.0.display()))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let pid = grandchild(&reap);

        send_signal(signal, &cli.0.id().to_string());

        assert_eq!(
            wait_for_exit(&mut cli.0, Duration::from_secs(10), "the CLI did not exit"),
            Some(code)
        );
        assert_gone(pid, GONE_WITHIN, "the server's child");
    }
}

/// Regression guard: already holds.
#[test]
fn a_background_process_of_a_tsc_that_exits_normally_survives() {
    if !require_node("a_background_process_of_a_tsc_that_exits_normally_survives") {
        return;
    }
    let sb = Sandbox::new();
    let reap = Reap(sb.root.join("tsc-child.pid"));
    let shim_dir = sb.root.join("shim");
    std::fs::create_dir_all(&shim_dir).unwrap();
    let shim = shim_dir.join("tsc");
    std::fs::write(
        &shim,
        format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'Version 5.9.0'; exit 0; fi\n\
             /bin/sleep 30 </dev/null >/dev/null 2>&1 &\necho $! > '{}'\nexit 0\n",
            reap.0.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(std::iter::once(shim_dir).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    let script = sb.script("typed.ts", "console.log('ran');\nexport {};\n");

    let out = common::run_with_watchdog(
        sb.command()
            .arg("run")
            .arg(script)
            .arg("--servers-dir")
            .arg(&sb.servers)
            .arg("--typecheck")
            .env("PATH", path),
        None,
        common::WATCHDOG,
    );

    let pid = grandchild(&reap);
    assert!(is_alive(pid), "{}{}", out.stdout, out.stderr);
}

/// Registers a wrapped fixture server as `wrapped`.
fn register_wrapped(sb: &Sandbox) -> Reap {
    let (script, reap) = wrapper(sb, "exec \"$2\"");
    sb.write_mcp_json(&json!({ "wrapped": {
        "command": "sh",
        "args": [script.display().to_string(), reap.0.display().to_string(), FIXTURE_BIN],
    }}));
    reap
}

#[test]
fn call_stops_what_its_server_left_behind() {
    let sb = Sandbox::new();
    let reap = register_wrapped(&sb);

    let out = sb.cli(&["call", "--from-config", "wrapped", "--", "echo"]);

    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_gone(grandchild(&reap), GONE_WITHIN, "the server's child");
}

#[test]
fn a_helper_stops_what_its_server_left_behind_at_end_of_input() {
    let sb = Sandbox::new();
    let reap = register_wrapped(&sb);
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
    let call = json!({
        "id": 1, "server": "wrapped", "tool": "echo", "arguments": {}, "result": "content"
    });
    writeln!(stdin, "{}\n{call}", json!({"v": 1})).unwrap();
    // Greeting and reply: a call still in flight at end of input is dropped.
    let mut replies = BufReader::new(helper.0.stdout.take().unwrap()).lines();
    for _ in 0..2 {
        replies.next().unwrap().unwrap();
    }
    drop(stdin);

    assert_eq!(
        wait_for_exit(
            &mut helper.0,
            Duration::from_secs(10),
            "the helper did not exit"
        ),
        Some(0)
    );
    assert_gone(grandchild(&reap), GONE_WITHIN, "the server's child");
}
