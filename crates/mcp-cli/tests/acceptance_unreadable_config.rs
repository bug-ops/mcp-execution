//! A configuration directory that cannot be read is an error naming the path, not an empty list
//! (#819).

#![cfg(all(unix, feature = "test-fixtures"))]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;

use std::os::unix::fs::PermissionsExt as _;

use common::Sandbox;

fn set_mode(path: &std::path::Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn server_list_reports_an_unreadable_configuration_directory() {
    let sb = Sandbox::new();
    let claude = sb.home.join(".claude");
    set_mode(&claude, 0o000);
    // Permission bits do not restrict root.
    if std::fs::read_dir(&claude).is_ok() {
        return;
    }

    let out = sb.cli(&["--format", "json", "server", "list"]);
    set_mode(&claude, 0o755);

    assert_eq!(out.code, Some(1), "{}{}", out.stdout, out.stderr);
    assert!(out.stdout.is_empty(), "{}", out.stdout);
    assert!(out.stderr.contains("mcp.json"), "{}", out.stderr);
}

#[test]
fn server_list_warns_about_an_unreadable_source_next_to_the_entries_it_could_read() {
    let sb = Sandbox::new();
    std::fs::write(
        sb.home.join(".claude.json"),
        serde_json::json!({"mcpServers": {"demo": {"command": "no-such-program"}}}).to_string(),
    )
    .unwrap();
    let claude = sb.home.join(".claude");
    set_mode(&claude, 0o000);
    if std::fs::read_dir(&claude).is_ok() {
        return;
    }

    let out = sb.cli(&["--format", "json", "server", "list"]);
    set_mode(&claude, 0o755);

    assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);
    assert!(out.stdout.contains("\"demo\""), "{}", out.stdout);
    assert_eq!(out.stderr.matches("mcp.json").count(), 1, "{}", out.stderr);
}
