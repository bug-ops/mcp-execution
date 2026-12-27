//! Held-out acceptance tests of #786 and #784.
//!
//! Requires the `test-fixtures` feature and Python 3.

#![cfg(all(unix, feature = "test-fixtures"))]
mod common;
mod host;

use common::{FIXTURE_BIN, WATCHDOG, require_python, run_with_watchdog};
use host::{Host, server};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy)]
enum Scope {
    Local,
    Project,
    User,
    McpJson,
}

impl Scope {
    const fn wire(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Project => "project",
            Self::User => "user",
            Self::McpJson => "mcp_json",
        }
    }
}

fn register(host: &Host, scopes: &[Scope]) {
    let root = host.project.display().to_string();
    let mut claude = json!({});
    for scope in scopes {
        let servers = json!({ "demo": host.entry(scope.wire()) });
        match scope {
            Scope::Local => claude["projects"][&root]["mcpServers"] = servers,
            Scope::Project => host.project_scope(&servers),
            Scope::User => claude["mcpServers"] = servers,
            Scope::McpJson => host.sb.write_mcp_json(&servers),
        }
    }
    host.write_claude_json(&claude);
}

#[test]
fn every_pair_of_scopes_follows_the_precedence_order() {
    use Scope::{Local, McpJson, Project, User};
    for (high, low) in [
        (Local, Project),
        (Local, User),
        (Local, McpJson),
        (Project, User),
        (Project, McpJson),
        (User, McpJson),
    ] {
        let host = Host::new();
        register(&host, &[high, low]);

        let list = host.list();
        let out = host.introspect("demo");

        let demo = server(&list, "demo");
        assert_eq!(demo["source"]["scope"], high.wire(), "{list}");
        assert_eq!(demo["shadows"][0]["scope"], low.wire(), "{list}");
        if matches!(high, Project) {
            assert_eq!(out.code, Some(1), "{high:?}/{low:?}: {}", out.stderr);
            assert!(host.started().is_empty(), "{:?}", host.started());
        } else {
            assert_eq!(out.code, Some(0), "{high:?}/{low:?}: {}", out.stderr);
            assert_eq!(host.started(), [high.wire()]);
        }
    }
}

#[test]
fn a_local_entry_keyed_by_a_subdirectory_is_not_used() {
    let host = Host::new();
    let sub = host.project.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let key = sub.display().to_string();
    host.write_claude_json(&json!({
        "projects": { key: { "mcpServers": { "demo": host.entry("sub") } } }
    }));

    let out = host.cli_in(&sub, &["introspect", "--from-config", "demo"]);

    assert_eq!(out.code, Some(1), "stderr: {}", out.stderr);
    assert!(out.stderr.contains(".claude.json"), "{}", out.stderr);
    assert_eq!(host.started(), [] as [std::string::String; 0]);
}

#[test]
fn a_forged_worktree_pointer_does_not_borrow_another_repository() {
    let host = Host::new();
    let victim = host.sb.root.join("victim");
    std::fs::create_dir_all(victim.join(".git")).unwrap();
    let forged = host.sb.root.join("forged");
    std::fs::create_dir_all(&forged).unwrap();
    std::fs::write(
        forged.join(".git"),
        format!("gitdir: {}\n", victim.join(".git").display()),
    )
    .unwrap();
    let key = victim.display().to_string();
    host.write_claude_json(&json!({
        "projects": { key: { "mcpServers": { "demo": host.entry("victim") } } }
    }));

    let out = host.cli_in(&forged, &["introspect", "--from-config", "demo"]);

    assert_eq!(out.code, Some(1), "stderr: {}", out.stderr);
    assert_eq!(host.started(), [] as [std::string::String; 0]);
    let real = host.cli_in(&victim, &["introspect", "--from-config", "demo"]);
    assert_eq!(real.code, Some(0), "stderr: {}", real.stderr);
}

#[test]
fn an_entry_rejected_by_local_project_settings_or_disabled_names_never_runs() {
    for case in ["settings.local.json", "settings.json", "disabledMcpServers"] {
        let host = Host::new();
        host.project_scope(&json!({ "demo": host.entry("project") }));
        if case == "disabledMcpServers" {
            let root = host.project.display().to_string();
            host.write_claude_json(&json!({
                "projects": { root: { "disabledMcpServers": ["demo"] } }
            }));
        } else {
            std::fs::create_dir_all(host.project.join(".claude")).unwrap();
            std::fs::write(
                host.project.join(".claude").join(case),
                json!({ "disabledMcpjsonServers": ["demo"] }).to_string(),
            )
            .unwrap();
        }

        let list = host.list();

        assert_eq!(
            server(&list, "demo")["status"],
            "rejected",
            "{case}: {list}"
        );
        assert!(host.started().is_empty(), "{case}");
    }
}

// macOS cannot resolve the working directory below an unsearchable one.
#[cfg(target_os = "linux")]
#[test]
fn an_unsearchable_parent_directory_does_not_block_a_user_scope_name() {
    let host = Host::new();
    host.user(&json!({ "demo": host.entry("user") }));
    let parent = host.sb.root.join("closed");
    let inside = parent.join("inside");
    std::fs::create_dir_all(inside.join(".git")).unwrap();
    let mut cmd = host.sb.command_for("/bin/sh");
    cmd.env_remove("CLAUDE_CONFIG_DIR")
        .current_dir(&inside)
        .args([
            "-c",
            "chmod 000 \"$1\" || exit 9; /bin/pwd -P >/dev/null 2>&1 || { chmod 700 \"$1\"; exit 9; }; \
             \"$2\" introspect --from-config demo; code=$?; chmod 700 \"$1\"; exit $code",
            "sh",
        ])
        .arg(&parent)
        .arg(common::CLI_BIN);

    let out = run_with_watchdog(&mut cmd, None, WATCHDOG);

    if out.code == Some(9) {
        return;
    }
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(host.started(), ["user"]);
}

#[test]
fn a_validation_failure_after_substitution_prints_no_value() {
    let host = Host::new();
    host.user(&json!({ "demo": { "command": FIXTURE_BIN, "args": ["${BAD}"] } }));
    let mut cmd = host.command_in(&host.project);
    cmd.env("BAD", "SENTINEL;value")
        .env("RUST_LOG", "debug")
        .args(["introspect", "--from-config", "demo"]);

    let out = run_with_watchdog(&mut cmd, None, WATCHDOG);

    assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    assert!(out.stderr.contains("BAD"), "{}", out.stderr);
    let printed = format!("{}{}", out.stdout, out.stderr);
    assert!(!printed.contains("SENTINEL"), "{printed}");
}

fn prompt(entry: &Value) -> common::Out {
    let host = Host::new();
    host.project_scope(&json!({ "demo": entry }));
    host.approve_in(&host.project, "demo", "n")
}

#[test]
fn approve_refuses_fragments_and_joined_references() {
    if !require_python("approve_refuses_fragments_and_joined_references") {
        return;
    }
    for (entry, place) in [
        (
            json!({ "command": FIXTURE_BIN, "args": ["git+https://h.invalid/r#main"] }),
            "argument 1",
        ),
        (
            json!({ "command": FIXTURE_BIN, "env": { "API_KEY": "${A}:${B}" } }),
            "env.API_KEY",
        ),
    ] {
        let out = prompt(&entry);

        assert_eq!(out.code, Some(2), "{entry}: {}", out.stdout);
        assert!(out.stdout.contains(place), "{entry}: {}", out.stdout);
    }
}

#[test]
fn approve_shows_fragment_references_booleans_and_basic_headers() {
    if !require_python("approve_shows_fragment_references_booleans_and_basic_headers") {
        return;
    }
    for (entry, shown) in [
        (
            json!({ "command": FIXTURE_BIN, "args": ["git+https://h.invalid/r#${REF}"] }),
            "r#${REF}",
        ),
        (
            json!({ "command": FIXTURE_BIN, "env": { "AUTH_ENABLED": "true" } }),
            "true",
        ),
        (
            json!({
                "type": "http",
                "url": "https://h.invalid/mcp",
                "headers": { "Authorization": "Basic ${T}" }
            }),
            "Basic ${T}",
        ),
    ] {
        let out = prompt(&entry);

        assert_eq!(out.code, Some(1), "{entry}: {}", out.stdout);
        assert!(out.stdout.contains(shown), "{entry}: {}", out.stdout);
        assert!(!out.stdout.contains("<hidden>"), "{entry}: {}", out.stdout);
    }
}

#[test]
fn a_repeated_skills_cursor_ends_the_listing() {
    if !require_python("a_repeated_skills_cursor_ends_the_listing") {
        return;
    }
    let host = Host::new();
    let fake = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/skills_mcp_server.py"
    );
    host.sb.write_mcp_json(&json!({
        "fake": { "command": "python3", "args": [fake, "cursor_loop"] }
    }));

    let out = host.introspect("fake");

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let report: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(report["skills"]["status"], "listed", "{report}");
    assert!(report["skills"]["skills"].as_array().unwrap().len() <= 2);
}

#[test]
fn a_symlinked_mcp_file_is_refused() {
    let host = Host::new();
    let other = host.sb.root.join("other");
    host.write_mcp_file(&other, &json!({ "demo": host.entry("linked") }));
    std::os::unix::fs::symlink(other.join(".mcp.json"), host.project.join(".mcp.json")).unwrap();

    // With no entry at all, the listing itself fails and names the file.
    let empty = host.cli(&["server", "list"]);
    assert_eq!(empty.code, Some(1), "{} {}", empty.stdout, empty.stderr);
    assert!(empty.stderr.contains(".mcp.json"), "{}", empty.stderr);

    host.user(&json!({ "demo": host.entry("user") }));
    let list = host.list();
    let out = host.introspect("demo");

    let sources = list["sources"].as_array().unwrap();
    assert!(
        sources
            .iter()
            .any(|s| s["scope"] == "project" && s["state"] == "unreadable"),
        "{list}"
    );
    assert_eq!(server(&list, "demo")["status"], "blocked", "{list}");
    assert_eq!(out.code, Some(1), "stderr: {}", out.stderr);
    assert!(out.stderr.contains(".mcp.json"), "{}", out.stderr);
    assert_eq!(host.started(), [] as [std::string::String; 0]);
}

#[test]
fn an_unsupported_entry_does_not_hide_the_others() {
    let host = Host::new();
    host.user(&json!({
        "socket": { "type": "ws", "url": "ws://127.0.0.1:1/x" },
        "helper": { "type": "http", "url": "http://127.0.0.1:1/x", "headersHelper": "./h.sh" },
        "demo": host.entry("user")
    }));

    let list = host.list();

    assert_eq!(server(&list, "socket")["status"], "unsupported", "{list}");
    assert_eq!(server(&list, "helper")["status"], "unsupported", "{list}");
    assert_eq!(server(&list, "demo")["status"], "available", "{list}");
}

#[test]
fn an_unknown_name_reports_every_location_searched() {
    let host = Host::new();

    let out = host.introspect("nowhere");

    assert_eq!(out.code, Some(1), "stderr: {}", out.stderr);
    for location in [".claude.json", ".mcp.json", "mcp.json"] {
        assert!(out.stderr.contains(location), "{location}: {}", out.stderr);
    }
}

#[test]
fn a_user_entry_disabled_in_the_host_stays_usable() {
    let host = Host::new();
    let root = host.project.display().to_string();
    host.write_claude_json(&json!({
        "mcpServers": { "demo": host.entry("user") },
        "projects": { root: { "disabledMcpServers": ["demo"] } }
    }));

    let out = host.introspect("demo");

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(host.started(), ["user"]);
}

#[test]
fn claude_config_dir_moves_the_host_state_and_the_default_servers_dir() {
    let host = Host::new();
    let config = host.sb.root.join("cfg");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join(".claude.json"),
        json!({ "mcpServers": { "demo": host.entry("relocated") } }).to_string(),
    )
    .unwrap();
    let mut cmd = host.command_in(&host.project);
    cmd.env("CLAUDE_CONFIG_DIR", &config)
        .args(["generate", "--from-config", "demo"]);

    let out: common::Out = run_with_watchdog(&mut cmd, None, WATCHDOG);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(host.started(), ["relocated"]);
    assert!(
        config
            .join("servers")
            .join("demo")
            .join("_meta.json")
            .is_file()
    );
    assert!(!host.sb.servers.join("demo").exists());
}

#[test]
fn concurrent_approvals_of_two_names_both_survive() {
    if !require_python("concurrent_approvals_of_two_names_both_survive") {
        return;
    }
    let host = Host::new();
    host.project_scope(&json!({ "one": host.entry("one"), "two": host.entry("two") }));

    std::thread::scope(|scope| {
        let first = scope.spawn(|| host.approve("one"));
        let second = scope.spawn(|| host.approve("two"));
        assert_eq!(first.join().unwrap().code, Some(0));
        assert_eq!(second.join().unwrap().code, Some(0));
    });

    let list = host.list();
    assert_eq!(server(&list, "one")["status"], "available", "{list}");
    assert_eq!(server(&list, "two")["status"], "available", "{list}");
}

#[test]
fn approve_without_a_terminal_exits_2_and_writes_nothing() {
    let host = Host::new();
    host.project_scope(&json!({ "demo": host.entry("project") }));

    let out = host.cli(&["server", "approve", "demo"]);

    assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    assert!(out.stderr.contains("terminal"), "{}", out.stderr);
    assert!(!host.approvals_file().exists());
    assert_eq!(host.started(), [] as [std::string::String; 0]);
}
