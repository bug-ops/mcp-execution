//! The `generate` command that `setup` suggests works for a server configured in `mcp.json`
//! (#857), and the step that configures the server comes before it.

#![cfg(feature = "test-fixtures")]
mod common;

use common::{SERVER, Sandbox, require_node};

/// The arguments of every `generate` command `setup` prints, with `<server>` replaced.
fn suggested_generate_commands(stdout: &str) -> Vec<Vec<String>> {
    stdout
        .lines()
        .filter_map(|line| line.split_once("mcp-execution-cli "))
        .map(|(_, args)| {
            args.trim()
                .trim_end_matches('\'')
                .replace("<server>", SERVER)
        })
        .filter(|args| args.starts_with("generate"))
        .map(|args| args.split_whitespace().map(str::to_string).collect())
        .collect()
}

#[test]
fn every_generate_command_of_setup_exits_zero_for_a_configured_server() {
    if !require_node("every_generate_command_of_setup_exits_zero_for_a_configured_server") {
        return;
    }
    let sb = Sandbox::new();
    let setup = sb.cli(&["setup"]);
    assert_eq!(setup.code, Some(0), "{}", setup.stderr);
    let commands = suggested_generate_commands(&setup.stdout);
    assert!(!commands.is_empty(), "{}", setup.stdout);

    for command in commands {
        let args: Vec<&str> = command.iter().map(String::as_str).collect();
        let out = sb.cli(&args);
        assert_eq!(out.code, Some(0), "{args:?}: {}", out.stderr);
    }
}

#[test]
fn setup_lists_the_configuration_step_before_the_generate_step() {
    if !require_node("setup_lists_the_configuration_step_before_the_generate_step") {
        return;
    }
    let setup = Sandbox::new().cli(&["setup"]);
    let (_, steps) = setup.stdout.split_once("Next steps:").unwrap();

    let configure = steps.find("mcp.json").unwrap();
    let generate = steps.find("mcp-execution-cli generate").unwrap();
    assert!(configure < generate, "{steps}");
}

#[cfg(unix)]
#[test]
fn the_missing_servers_directory_hint_is_a_working_command() {
    if !require_node("the_missing_servers_directory_hint_is_a_working_command") {
        return;
    }
    let sb = Sandbox::new();
    std::fs::remove_dir_all(&sb.servers).unwrap();

    let setup = sb.cli(&["setup"]);
    assert_eq!(setup.code, Some(0), "{}", setup.stderr);
    let (_, hint) = setup
        .stdout
        .split_once("No servers directory found")
        .unwrap();
    let line = hint.lines().nth(1).unwrap();
    let (_, command) = line.split_once("mcp-execution-cli ").unwrap();
    let command = command.trim().replace("<server>", SERVER);
    let args: Vec<&str> = command.split_whitespace().collect();

    let out = sb.cli(&args);
    assert_eq!(out.code, Some(0), "{args:?}: {}", out.stderr);
}
