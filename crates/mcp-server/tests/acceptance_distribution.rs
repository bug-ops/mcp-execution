//! Acceptance tests of the registry entry (#883), the plugin folder (#885) and the distribution
//! decision (#884): the repository files a release publishes.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test, bench and example code may panic on failure"
)]

use std::path::PathBuf;

use serde_json::Value;

const NAME: &str = "io.github.bug-ops/mcp-execution";

fn text(path: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn json(path: &str) -> Value {
    serde_json::from_str(&text(path)).unwrap()
}

#[test]
fn server_json_describes_the_cargo_package_at_the_workspace_version() {
    let server = json("server.json");

    assert_eq!(server["name"], NAME);
    assert!(server["$schema"].as_str().unwrap().contains("2025-12-11"));
    let description = server["description"].as_str().unwrap();
    assert!(description.chars().count() <= 100, "{description}");
    assert!(description.contains("CLI"), "{description}");
    assert_eq!(server["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(server["repository"]["source"], "github");
    assert_eq!(server["repository"]["subfolder"], "crates/mcp-server");
    let packages = server["packages"].as_array().unwrap();
    assert_eq!(packages.len(), 1);
    assert_eq!(packages[0]["registryType"], "cargo");
    assert_eq!(packages[0]["identifier"], "mcp-execution-server");
    assert_eq!(packages[0]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(packages[0]["transport"]["type"], "stdio");
}

#[test]
fn the_crate_readme_carries_the_visible_marker_and_the_prerequisites() {
    let readme = text("crates/mcp-server/README.md");

    let marker = format!("mcp-name: {NAME}");
    let line = readme
        .lines()
        .find(|l| l.contains(&marker))
        .unwrap_or_else(|| panic!("no marker line"));
    assert!(!line.contains("<!--"), "{line}");
    assert!(
        readme.contains("cargo install --locked mcp-execution-server mcp-execution-cli"),
        "install command"
    );
    assert!(readme.contains("1.100"), "Rust version");
}

#[test]
fn the_plugin_starts_the_installed_server_at_the_same_version() {
    let manifest = json("plugins/mcp-execution/.claude-plugin/plugin.json");
    let mcp = json("plugins/mcp-execution/.mcp.json");

    assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
    let servers = mcp["mcpServers"].as_object().unwrap();
    assert_eq!(servers.len(), 1);
    assert_eq!(
        servers.values().next().unwrap()["command"],
        "mcp-execution-server"
    );
    let readme = text("plugins/mcp-execution/README.md");
    assert!(readme.split_whitespace().count() >= 40);
    assert!(readme.contains("mcp-execution-cli"));
}

#[test]
fn the_plugin_skill_is_a_copy_of_the_served_skill() {
    let served = text("crates/mcp-server/skills/generate-tool-sdk/SKILL.md");
    let copy = text("plugins/mcp-execution/skills/generate-tool-sdk/SKILL.md");

    assert_eq!(copy, served);
}

#[test]
fn the_distribution_decision_is_recorded_and_indexed() {
    let adr = text("specs/decisions/ADR-884-distribution-channels.md");

    assert!(adr.contains("npm"));
    assert!(text("specs/README.md").contains("ADR-884"));
}
