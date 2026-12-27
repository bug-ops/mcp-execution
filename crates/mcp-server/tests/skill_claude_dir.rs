//! `generate_skill` names the directory `CLAUDE_CONFIG_DIR` gives, and refuses one it cannot name
//! (#786).
//!
//! Unix only: the fake server is a `sh` script.

#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod sh_server;

use std::path::Path;

use serde_json::{Value, json};
use sh_server::{ONE_TOOL, Server, structured};

fn generate_skill(server: &mut Server) -> Value {
    server.tool("generate_skill", &json!({"server_id": "acme"}))
}

#[test]
fn the_skill_context_names_the_claude_config_dir() {
    let config = tempfile::tempdir().unwrap();
    let dir = config.path().to_str().unwrap();
    let mut server = Server::start_with(Some(config.path()));
    server.generate(ONE_TOOL);

    let result = structured(&generate_skill(&mut server));

    assert_eq!(result["claude_dir"], dir, "{result}");
    let hint = result["default_output_path_hint"].as_str().unwrap();
    assert!(hint.starts_with(dir), "{hint}");
    let prompt = result["generation_prompt"].as_str().unwrap();
    assert!(!prompt.contains("~/.claude/servers"), "{prompt}");
}

#[test]
fn a_claude_config_dir_that_cannot_be_named_is_refused() {
    let config = tempfile::tempdir().unwrap();
    let mut server = Server::start_with(Some(&config.path().join("it's")));
    server.generate(ONE_TOOL);

    let reply = generate_skill(&mut server);

    let message = reply["error"]["message"].as_str().unwrap();
    assert!(message.contains("CLAUDE_CONFIG_DIR"), "{message}");
    assert!(!message.contains("it's"), "{message}");
}

#[test]
fn a_relative_claude_config_dir_is_refused_with_a_custom_servers_dir() {
    let mut server = Server::start_with(Some(Path::new("SENTINEL-relative")));
    let servers = tempfile::tempdir().unwrap();
    std::fs::create_dir(servers.path().join("acme")).unwrap();

    let reply = server.tool(
        "generate_skill",
        &json!({"server_id": "acme", "servers_dir": servers.path()}),
    );

    let message = reply["error"]["message"].as_str().unwrap();
    assert!(message.contains("CLAUDE_CONFIG_DIR"), "{message}");
    assert!(!message.contains("SENTINEL"), "{message}");
}
