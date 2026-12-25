//! Diagnostic logs written to a redirected standard error carry no color codes (#843).

use std::process::{Command, Stdio};

#[test]
fn redirected_logs_are_plain_text() {
    let home = tempfile::tempdir().unwrap();
    // The closed input ends the server right after it has logged its start.
    let output = Command::new(env!("CARGO_BIN_EXE_mcp-execution"))
        .env("HOME", home.path())
        .env_remove("NO_COLOR")
        .env_remove("RUST_LOG")
        .env_remove("MCP_EXECUTION_LOG_FORMAT")
        .stdin(Stdio::null())
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Starting mcp-execution"), "{stderr}");
    assert!(!stderr.contains('\u{1b}'), "color codes: {stderr:?}");
}
