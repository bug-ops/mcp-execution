//! Acceptance test of the `run --help` note on recovering from keys left disabled by a killed
//! runner (#693).

#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::process::Command;

fn run_help() -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_mcp-execution-cli"))
        .args(["run", "--help"])
        .output()
        .expect("run the CLI");
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn run_help_names_stty_sane_for_keys_left_disabled() {
    let help = run_help();

    assert!(help.contains("stty sane"), "{help}");
}
