//! `setup` reports the servers of every source the registry reads, by name and source only, and
//! starts none of them (#893).
//!
//! Requires the `test-fixtures` feature.

#![cfg(all(unix, feature = "test-fixtures"))]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;
mod host;

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use common::{CLI_BIN, Out, WATCHDOG, require_node, run_with_watchdog};
use host::{Host, Recorder};
use serde_json::{Value, json};

const MARKER: &str = "dummy-value-never-printed";

fn setup(host: &Host, format: &str) -> Out {
    host.cli(&["--format", format, "setup"])
}

fn report(out: &Out) -> Value {
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    serde_json::from_str(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", out.stdout))
}

#[test]
fn setup_reports_a_server_registered_only_under_claude_config_dir() {
    if !require_node("setup_reports_a_server_registered_only_under_claude_config_dir") {
        return;
    }
    let host = Host::new();
    let claude = host.sb.root.join("claude-config");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(
        claude.join(".claude.json"),
        json!({ "mcpServers": { "demo": host.entry("user") } }).to_string(),
    )
    .unwrap();
    let run = |format: &str| {
        let mut cmd = host.command_in(&host.project);
        cmd.env("CLAUDE_CONFIG_DIR", &claude)
            .args(["--format", format, "setup"]);
        run_with_watchdog(&mut cmd, None, WATCHDOG)
    };

    let result = report(&run("json"));
    let pretty = run("pretty");

    assert_eq!(result["servers"][0]["id"], "demo", "{result}");
    assert_eq!(result["servers"][0]["source"]["scope"], "user", "{result}");
    assert!(
        pretty.stdout.contains("demo (user scope, "),
        "{}",
        pretty.stdout
    );
    assert!(
        !pretty.stdout.contains("No MCP server"),
        "{}",
        pretty.stdout
    );
    assert!(!pretty.stdout.contains("docker"), "{}", pretty.stdout);
    assert!(host.started().is_empty(), "{:?}", host.started());
}

#[test]
fn setup_names_an_unapproved_project_server_without_starting_it() {
    if !require_node("setup_names_an_unapproved_project_server_without_starting_it") {
        return;
    }
    let host = Host::new();
    host.project_scope(&json!({ "demo": host.entry("project") }));

    let result = report(&setup(&host, "json"));

    assert_eq!(result["servers"][0]["id"], "demo", "{result}");
    assert_eq!(
        result["servers"][0]["source"]["scope"], "project",
        "{result}"
    );
    assert!(host.started().is_empty(), "{:?}", host.started());
}

#[test]
fn setup_prints_no_part_of_a_definition_and_contacts_no_server() {
    if !require_node("setup_prints_no_part_of_a_definition_and_contacts_no_server") {
        return;
    }
    let host = Host::new();
    let recorder = Recorder::new();
    let mut stdio = host.entry(MARKER);
    stdio["env"] = json!({ "API_TOKEN": MARKER, "FROM_HOST": "${SETUP_TEST_VALUE}" });
    host.user(&json!({
        "stdio": stdio,
        "remote": {
            "type": "http",
            "url": format!("https://127.0.0.1:{}/{MARKER}?key={MARKER}", recorder.port),
            "headers": { "Authorization": format!("Bearer {MARKER}") }
        }
    }));

    for format in ["json", "text", "pretty"] {
        let mut cmd = host.command_in(&host.project);
        cmd.env("SETUP_TEST_VALUE", MARKER)
            .args(["--verbose", "--format", format, "setup"]);
        let out = run_with_watchdog(&mut cmd, None, WATCHDOG);

        assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
        assert!(out.stdout.contains("remote"), "{}", out.stdout);
        assert!(!out.stdout.contains(MARKER), "{}", out.stdout);
        assert!(!out.stderr.contains(MARKER), "{}", out.stderr);
        assert!(!out.stdout.contains("start.sh"), "{}", out.stdout);
    }
    assert!(host.started().is_empty(), "{:?}", host.started());
    assert!(recorder.requests().is_empty(), "{:?}", recorder.requests());
}

/// A `.ts` file of a generated package that is not executable yet.
fn plain_tool(host: &Host) -> PathBuf {
    let tool = host.sb.servers.join("demo").join("tool.ts");
    std::fs::create_dir_all(tool.parent().unwrap()).unwrap();
    std::fs::write(&tool, "").unwrap();
    set_mode(&tool, 0o644);
    tool
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn setup_completes_every_check_when_a_broken_source_leaves_no_server() {
    if !require_node("setup_completes_every_check_when_a_broken_source_leaves_no_server") {
        return;
    }
    for broken in [
        "project/.mcp.json",
        "home/.claude/mcp.json",
        "home/.claude.json",
    ] {
        for format in ["pretty", "json"] {
            let host = Host::new();
            std::fs::write(host.sb.root.join(broken), "{").unwrap();
            let tool = plain_tool(&host);

            let out = setup(&host, format);

            assert_eq!(out.code, Some(0), "{broken}: {}{}", out.stdout, out.stderr);
            assert_eq!(mode(&tool), 0o755, "{broken}: {}", out.stdout);
            assert!(!out.stdout.contains("No MCP server"), "{}", out.stdout);
            if format == "json" {
                let result = report(&out);
                assert_eq!(result["servers"], json!([]), "{result}");
                assert_eq!(result["files_made_executable"], 1, "{result}");
                assert!(result["runtime"]["version"].is_string(), "{result}");
                assert!(
                    result["warnings"][0].as_str().unwrap().contains(".json"),
                    "{result}"
                );
            } else {
                for line in [
                    "Node.js",
                    "\u{26a0} failed to parse MCP config",
                    "could not all be determined",
                    "Runtime setup finished with warnings",
                    "Made 1 TypeScript file executable",
                    "Helper binary found",
                ] {
                    assert!(out.stdout.contains(line), "{broken}: {}", out.stdout);
                }
            }
        }
    }
}

#[test]
fn setup_warns_about_a_broken_source_next_to_the_servers_it_could_read() {
    if !require_node("setup_warns_about_a_broken_source_next_to_the_servers_it_could_read") {
        return;
    }
    let host = Host::new();
    std::fs::write(host.project.join(".mcp.json"), "{").unwrap();
    host.user(&json!({ "demo": host.entry("user") }));

    let result = report(&setup(&host, "json"));

    assert_eq!(result["servers"][0]["id"], "demo", "{result}");
    assert!(
        result["warnings"][0]
            .as_str()
            .unwrap()
            .contains(".mcp.json"),
        "{result}"
    );
    assert!(
        result["sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|source| source["scope"] == "project" && source["state"] == "unreadable"),
        "{result}"
    );
}

#[test]
fn setup_completes_in_a_working_directory_that_no_longer_exists() {
    if !require_node("setup_completes_in_a_working_directory_that_no_longer_exists") {
        return;
    }
    let host = Host::new();
    let gone = host.sb.root.join("gone");
    std::fs::create_dir(&gone).unwrap();
    let mut cmd = host.sb.command_for("/bin/sh");
    cmd.current_dir(&gone).args([
        "-c",
        "rmdir \"$PWD\" && exec \"$0\" --format json setup",
        CLI_BIN,
    ]);

    let result = report(&run_with_watchdog(&mut cmd, None, WATCHDOG));

    assert!(
        result["warnings"][0]
            .as_str()
            .unwrap()
            .contains("working directory"),
        "{result}"
    );
}

// Linux and macOS differ in what fails first below a directory without the search bit: the
// project source or the working directory. Either way the servers are not determined.
#[test]
fn setup_does_not_claim_no_server_when_the_working_directory_cannot_be_searched() {
    if !require_node("setup_does_not_claim_no_server_when_the_working_directory_cannot_be_searched")
    {
        return;
    }
    let host = Host::new();
    let locked = host.sb.root.join("locked");
    std::fs::create_dir(&locked).unwrap();
    let mut cmd = host.sb.command_for("/bin/sh");
    cmd.current_dir(&locked)
        .args(["-c", "chmod 600 . && exec \"$0\" setup", CLI_BIN]);

    let out = run_with_watchdog(&mut cmd, None, WATCHDOG);
    // Permission bits do not restrict root.
    let restricted = std::fs::metadata(locked.join(".mcp.json"))
        .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied);
    set_mode(&locked, 0o755);
    if !restricted {
        return;
    }

    assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);
    assert!(!out.stdout.contains("No MCP server"), "{}", out.stdout);
    assert!(
        out.stdout.contains("could not all be determined"),
        "{}",
        out.stdout
    );
}

#[test]
fn setup_still_fails_when_mcp_json_cannot_be_inspected() {
    if !require_node("setup_still_fails_when_mcp_json_cannot_be_inspected") {
        return;
    }
    let host = Host::new();
    let claude = host.sb.home.join(".claude");
    set_mode(&claude, 0o000);
    // Permission bits do not restrict root.
    if std::fs::read_dir(&claude).is_ok() {
        return;
    }

    let out = setup(&host, "json");
    set_mode(&claude, 0o755);

    assert_eq!(out.code, Some(1), "{}{}", out.stdout, out.stderr);
    assert!(out.stderr.contains("mcp.json"), "{}", out.stderr);
}

#[test]
fn setup_without_a_server_anywhere_shows_how_to_configure_one() {
    if !require_node("setup_without_a_server_anywhere_shows_how_to_configure_one") {
        return;
    }
    let host = Host::new();

    let result = report(&setup(&host, "json"));
    let pretty = setup(&host, "pretty");

    assert_eq!(result["servers"], json!([]), "{result}");
    assert!(
        pretty.stdout.contains("No MCP server is configured"),
        "{}",
        pretty.stdout
    );
}
