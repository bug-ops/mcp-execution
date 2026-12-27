//! Acceptance tests of server selection across the host sources (#786, ADR-786 D3, D9, D10;
//! FR-001, FR-002, FR-003, FR-006, FR-009, FR-010).
//!
//! Requires the `test-fixtures` feature.

#![cfg(all(unix, feature = "test-fixtures"))]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;
mod host;

use common::{WATCHDOG, run_with_watchdog};
use host::{Host, Recorder, server};
use serde_json::json;

#[test]
fn server_list_shows_a_user_scope_server_with_its_source() {
    let host = Host::new();
    host.user(&json!({ "demo": host.entry("user") }));

    let list = host.list();

    let demo = server(&list, "demo");
    assert_eq!(demo["status"], "available", "{list}");
    assert_eq!(demo["source"]["scope"], "user", "{list}");
    assert_eq!(demo["source"]["file"], "~/.claude.json", "{list}");
}

#[test]
fn introspect_selects_a_user_scope_server_by_name() {
    let host = Host::new();
    host.user(&json!({ "demo": host.entry("user") }));

    let out = host.introspect("demo");

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(host.started(), ["user"]);
}

#[test]
fn local_scope_is_keyed_by_the_project_root_and_outranks_user_scope() {
    let host = Host::new();
    let root = host.project.display().to_string();
    host.write_claude_json(&json!({
        "mcpServers": { "demo": host.entry("user") },
        "projects": { root: { "mcpServers": { "demo": host.entry("local") } } }
    }));
    let sub = host.project.join("sub");
    std::fs::create_dir_all(&sub).unwrap();

    let list = host.list_in(&sub);
    let out = host.cli_in(&sub, &["introspect", "--from-config", "demo"]);

    let demo = server(&list, "demo");
    assert_eq!(demo["source"]["scope"], "local", "{list}");
    assert_eq!(demo["shadows"][0]["scope"], "user", "{list}");
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(host.started(), ["local"]);
}

#[test]
fn user_scope_outranks_mcp_json() {
    let host = Host::new();
    host.sb
        .write_mcp_json(&json!({ "demo": host.entry("mcp-json") }));
    host.user(&json!({ "demo": host.entry("user") }));

    let list = host.list();
    let out = host.introspect("demo");

    assert_eq!(
        server(&list, "demo")["shadows"][0]["scope"],
        "mcp_json",
        "{list}"
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(host.started(), ["user"]);
}

#[test]
fn an_unapproved_project_entry_is_listed_with_the_approve_command() {
    let host = Host::new();
    host.project_scope(&json!({ "demo": host.entry("project") }));

    let list = host.list();

    let demo = server(&list, "demo");
    assert_eq!(demo["status"], "approval_required", "{list}");
    assert_eq!(demo["source"]["scope"], "project", "{list}");
    assert!(
        demo["command"]
            .as_str()
            .is_some_and(|c| c.contains("server approve demo"))
            || demo["hint"]
                .as_str()
                .is_some_and(|c| c.contains("server approve demo")),
        "{list}"
    );
    assert_eq!(host.started(), [] as [std::string::String; 0]);
}

#[test]
fn an_unapproved_project_entry_does_not_fall_back_to_user_scope() {
    let host = Host::new();
    host.user(&json!({ "demo": host.entry("user") }));
    host.project_scope(&json!({ "demo": host.entry("project") }));

    let out = host.introspect("demo");

    assert_eq!(out.code, Some(1), "stderr: {}", out.stderr);
    assert!(out.stderr.contains("server approve"), "{}", out.stderr);
    assert!(host.started().is_empty(), "{:?}", host.started());
}

#[test]
fn an_unapproved_stdio_entry_is_never_started() {
    let host = Host::new();
    host.project_scope(&json!({ "demo": host.entry("project") }));

    for args in [
        &["server", "list"][..],
        &["server", "info", "demo"],
        &["server", "validate", "demo"],
        &["introspect", "--from-config", "demo"],
        &["generate", "--from-config", "demo"],
        &["drift", "--from-config", "demo"],
        &["call", "--from-config", "demo", "--", "echo"],
    ] {
        let out = host.cli(args);
        assert!(host.started().is_empty(), "{args:?} started the server");
        if args[1] == "list" {
            let list: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
            assert_eq!(
                server(&list, "demo")["status"],
                "approval_required",
                "{list}"
            );
        } else {
            assert_eq!(out.code, Some(1), "{args:?}: {}", out.stderr);
        }
    }
}

#[test]
fn an_unapproved_http_entry_receives_no_request() {
    let host = Host::new();
    let recorder = Recorder::new();
    let url = format!("http://127.0.0.1:{}/mcp", recorder.port);
    host.project_scope(&json!({ "demo": { "type": "http", "url": url } }));

    let list = host.list();
    for args in [
        &["server", "info", "demo"][..],
        &["server", "validate", "demo"],
        &["introspect", "--from-config", "demo"],
        &["generate", "--from-config", "demo"],
    ] {
        let _ = host.cli(args);
    }

    assert_eq!(
        server(&list, "demo")["status"],
        "approval_required",
        "{list}"
    );
    assert!(recorder.requests().is_empty(), "{:?}", recorder.requests());
}

#[test]
fn info_and_validate_report_an_unapproved_entry_without_starting_it() {
    let host = Host::new();
    host.project_scope(&json!({ "demo": host.entry("project") }));

    let info = host.cli(&["server", "info", "demo"]);
    let validate = host.cli(&["server", "validate", "demo"]);

    assert_eq!(info.code, Some(1), "{}", info.stderr);
    assert!(info.stdout.contains("not_launchable"), "{}", info.stdout);
    assert_eq!(validate.code, Some(1), "{}", validate.stderr);
    let report: serde_json::Value = serde_json::from_str(&validate.stdout).unwrap();
    assert_eq!(report["valid"], false, "{report}");
    assert_eq!(host.started(), [] as [std::string::String; 0]);
}

#[test]
fn an_entry_rejected_in_user_settings_never_runs() {
    let host = Host::new();
    host.project_scope(&json!({ "demo": host.entry("project") }));
    std::fs::write(
        host.sb.home.join(".claude").join("settings.json"),
        json!({ "disabledMcpjsonServers": ["demo"] }).to_string(),
    )
    .unwrap();

    let list = host.list();
    let out = host.introspect("demo");

    assert_eq!(server(&list, "demo")["status"], "rejected", "{list}");
    assert_eq!(out.code, Some(1), "stderr: {}", out.stderr);
    assert_eq!(host.started(), [] as [std::string::String; 0]);
}

#[test]
fn a_broken_mcp_file_blocks_the_name_in_lower_scopes() {
    let host = Host::new();
    host.user(&json!({ "demo": host.entry("user") }));
    std::fs::write(host.project.join(".mcp.json"), "{not json").unwrap();

    let list = host.list();
    let out = host.introspect("demo");

    assert_eq!(server(&list, "demo")["status"], "blocked", "{list}");
    let sources = list["sources"].as_array().unwrap();
    assert!(
        sources
            .iter()
            .any(|s| s["scope"] == "project" && s["state"] == "unreadable"),
        "{list}"
    );
    assert_eq!(out.code, Some(1), "stderr: {}", out.stderr);
    assert!(out.stderr.contains(".mcp.json"), "{}", out.stderr);
    assert_eq!(host.started(), [] as [std::string::String; 0]);
}

#[test]
fn a_relative_claude_config_dir_fails_without_printing_its_value() {
    let host = Host::new();
    let mut cmd = host.command_in(&host.project);
    cmd.env("CLAUDE_CONFIG_DIR", "SENTINEL-relative")
        .args(["server", "list"]);

    let out = run_with_watchdog(&mut cmd, None, WATCHDOG);

    assert_ne!(out.code, Some(0), "stdout: {}", out.stdout);
    assert!(out.stderr.contains("CLAUDE_CONFIG_DIR"), "{}", out.stderr);
    let printed = format!("{}{}", out.stdout, out.stderr);
    assert!(!printed.contains("SENTINEL-relative"), "{printed}");
}

/// Makes `<root>/main` a checkout with the linked worktree `<root>/linked`.
fn worktree(host: &Host) -> (std::path::PathBuf, std::path::PathBuf) {
    let main = host.sb.root.join("main");
    let linked = host.sb.root.join("linked");
    let gitdir = main.join(".git").join("worktrees").join("linked");
    std::fs::create_dir_all(&gitdir).unwrap();
    std::fs::create_dir_all(&linked).unwrap();
    std::fs::write(gitdir.join("commondir"), "../..\n").unwrap();
    std::fs::write(
        gitdir.join("gitdir"),
        format!("{}\n", linked.join(".git").display()),
    )
    .unwrap();
    std::fs::write(
        linked.join(".git"),
        format!("gitdir: {}\n", gitdir.display()),
    )
    .unwrap();
    (main, linked)
}

#[test]
fn a_linked_worktree_uses_the_local_scope_of_the_main_checkout() {
    let host = Host::new();
    let (main, linked) = worktree(&host);
    let key = main.display().to_string();
    host.write_claude_json(&json!({
        "projects": { key: { "mcpServers": { "demo": host.entry("main") } } }
    }));

    let out = host.cli_in(&linked, &["introspect", "--from-config", "demo"]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(host.started(), ["main"]);
}

#[test]
fn server_list_names_the_read_sources() {
    let host = Host::new();
    host.user(&json!({}));

    let list = host.list();

    assert!(
        list["sources"].as_array().is_some_and(|s| s
            .iter()
            .any(|s| s["scope"] == "user" && s["state"] == "read")),
        "{list}"
    );
}
