//! A stdio server may log to standard error on a terminal with `stty tostop`, although it is not
//! in the terminal's foreground process group. Without `tostop` it keeps the terminal itself.
//!
//! The CLI runs as the foreground job on a pseudo-terminal created by `fixtures/pty_driver.py`
//! (Python 3 is needed).
//!
//! Unix only: terminals.

#![cfg(all(feature = "test-fixtures", unix))]

mod common;

use common::{
    CLI_BIN, FIXTURE_BIN, SERVER, Sandbox, WATCHDOG, echo_call_script, require_node,
    require_python, run_with_watchdog,
};
use serde_json::json;

const DRIVER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/pty_driver.py");

/// Logs what its standard error is, then serves as the fixture server.
const LOGGING_SERVER: &str =
    "if [ -t 2 ]; then echo log-to-a-tty >&2; else echo log-to-a-pipe >&2; fi\nexec \"$1\"\n";

/// A sandbox whose [`SERVER`] logs before it serves.
fn sandbox(test: &str) -> Option<Sandbox> {
    require_python(test).then(|| {
        let sb = Sandbox::new();
        let script = sb.script("logging.sh", LOGGING_SERVER);
        sb.write_mcp_json(&json!({ SERVER: {
            "command": "sh",
            "args": [script.display().to_string(), FIXTURE_BIN],
        }}));
        sb
    })
}

/// The arguments of a `run` of a script that calls one tool of [`SERVER`].
fn run_echo_call(sb: &Sandbox) -> String {
    let script = sb.script("call.mts", &echo_call_script(sb));
    format!(
        "run '{}' --servers-dir '{}' --timeout 30",
        script.display(),
        sb.servers.display()
    )
}

/// Runs the CLI with `args` as the foreground job on a new terminal, after `setup`, and returns
/// what the terminal showed.
///
/// The driver's job control gives the CLI a process group that is not orphaned, as in an
/// interactive shell: the kernel stops such a group with `SIGTTOU`, while an orphaned one only
/// gets `EIO`.
fn on_terminal(sb: &Sandbox, setup: &str, args: &str) -> String {
    let job = format!("{setup}; exec '{CLI_BIN}' {args}");
    let mut cmd = sb.command_for("python3");
    cmd.args(["-I", DRIVER, "--job", &job]);
    let out = run_with_watchdog(&mut cmd, None, WATCHDOG);
    assert_eq!(out.code, Some(0), "pty driver failed: {}", out.stderr);
    assert!(out.stdout.contains("DRIVER-EXIT 0"), "{}", out.stdout);
    out.stdout
}

#[test]
fn a_server_that_logs_on_a_tostop_terminal_is_introspected_and_its_log_shown() {
    let Some(sb) = sandbox("a_server_that_logs_on_a_tostop_terminal") else {
        return;
    };

    let shown = on_terminal(&sb, "stty tostop", "introspect --from-config fixture");

    assert!(shown.contains("log-to-a-pipe"), "{shown}");
}

/// The runner is a background group while the script holds the terminal, so forwarding the
/// server's log must not stop it.
#[test]
fn a_script_calls_a_logging_server_on_a_tostop_terminal() {
    let test = "a_script_calls_a_logging_server_on_a_tostop_terminal";
    let Some(sb) = sandbox(test).filter(|_| require_node(test)) else {
        return;
    };
    sb.generate();

    let shown = on_terminal(&sb, "stty tostop", &run_echo_call(&sb));

    assert!(shown.contains("log-to-a-pipe"), "{shown}");
}

/// The unrecognized field makes the runner itself log a warning while the script holds the
/// terminal (#868).
#[test]
fn a_runner_that_logs_while_the_script_holds_a_tostop_terminal_is_not_stopped() {
    let test = "a_runner_that_logs_on_a_tostop_terminal";
    if !require_python(test) || !require_node(test) {
        return;
    }
    let sb = Sandbox::new();
    sb.generate();
    let mut entry = sb.fixture_entry();
    entry["unknownField"] = 1.into();
    sb.write_mcp_json(&json!({ SERVER: entry }));

    let shown = on_terminal(&sb, "stty tostop", &run_echo_call(&sb));

    assert!(shown.contains("unknownField"), "{shown}");
}

#[test]
fn without_tostop_the_server_keeps_the_terminal_as_its_standard_error() {
    let Some(sb) = sandbox("without_tostop_the_server_keeps_the_terminal") else {
        return;
    };

    let shown = on_terminal(&sb, "stty -tostop", "introspect --from-config fixture");

    assert!(shown.contains("log-to-a-tty"), "{shown}");
}
