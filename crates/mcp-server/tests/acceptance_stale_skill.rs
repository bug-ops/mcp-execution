//! `save_categorized_tools` warns about a `SKILL.md` that outlived every tool of its server
//! (#851), and a skill scan error names its cause once (#852).
//!
//! Unix only: the fake server is a `sh` script.

#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod sh_server;

use std::os::unix::fs::PermissionsExt as _;

use serde_json::json;
use sh_server::{ONE_TOOL, Server};

fn write_skill(server: &Server) {
    let dir = server.home.path().join(".claude/skills/acme");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), "---\nname: acme\n---\n").unwrap();
}

#[test]
fn a_skill_that_outlived_every_tool_is_named_in_the_warnings() {
    let mut server = Server::start_with(None);
    server.generate(ONE_TOOL);
    write_skill(&server);

    let result = server.generate("[]");

    let warnings = result["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{result}");
    assert!(
        warnings[0].as_str().unwrap().contains("SKILL.md"),
        "{result}"
    );
}

#[test]
fn without_a_skill_file_the_warnings_are_empty() {
    let mut server = Server::start_with(None);
    server.generate(ONE_TOOL);

    let result = server.generate("[]");

    assert_eq!(result["warnings"], json!([]), "{result}");
}

/// Regression guard: already holds.
#[test]
fn an_unreadable_sidecar_error_names_the_cause_once() {
    let mut server = Server::start_with(None);
    server.generate(ONE_TOOL);
    let meta = server.home.path().join(".claude/servers/acme/_meta.json");
    std::fs::set_permissions(&meta, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&meta).is_ok() {
        return; // root reads everything
    }

    let reply = server.tool("generate_skill", &json!({"server_id": "acme"}));

    let message = reply["error"]["message"].as_str().unwrap();
    assert_eq!(message.matches("Permission denied").count(), 1, "{message}");
}

#[test]
fn a_skill_of_a_server_with_tools_is_not_reported() {
    let mut server = Server::start_with(None);
    server.generate(ONE_TOOL);
    write_skill(&server);

    let result = server.generate(ONE_TOOL);

    assert_eq!(result["warnings"], json!([]), "{result}");
}
