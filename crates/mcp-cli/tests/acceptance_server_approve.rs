//! Acceptance tests of `server approve` and the approval display rule (#786, FR-005, ADR-786 D4,
//! D5 and amendment 3).
//!
//! Requires the `test-fixtures` feature and Python 3 (the pseudo-terminal driver).

#![cfg(all(unix, feature = "test-fixtures"))]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]
#![expect(
    clippy::literal_string_with_formatting_args,
    reason = "`${VAR}` is the reference syntax under test"
)]

mod common;
mod host;

use std::os::unix::fs::PermissionsExt as _;

use common::{FIXTURE_BIN, require_python};
use host::{Host, server};
use serde_json::{Value, json};

fn approved_demo() -> Host {
    let host = Host::new();
    host.project_scope(&json!({ "demo": host.entry("project") }));
    let out = host.approve("demo");
    assert_eq!(out.code, Some(0), "{}", out.stdout);
    host
}

#[test]
fn approve_on_yes_stores_an_owner_only_record_and_the_server_runs() {
    if !require_python("approve_on_yes_stores_an_owner_only_record_and_the_server_runs") {
        return;
    }
    let host = approved_demo();

    let mode = std::fs::metadata(host.approvals_file())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let out = host.introspect("demo");
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(host.started(), ["project"]);
}

#[test]
fn approve_writes_nothing_on_no_or_end_of_input() {
    if !require_python("approve_writes_nothing_on_no_or_end_of_input") {
        return;
    }
    for answer in ["n", "EOF"] {
        let host = Host::new();
        host.project_scope(&json!({ "demo": host.entry("project") }));

        let out = host.approve_in(&host.project, "demo", answer);

        assert_eq!(out.code, Some(1), "{answer}: {}", out.stdout);
        assert!(!host.approvals_file().exists(), "{answer}");
        assert_eq!(host.started(), [] as [std::string::String; 0]);
    }
}

#[test]
fn approve_refuses_an_entry_that_is_not_project_scope() {
    if !require_python("approve_refuses_an_entry_that_is_not_project_scope") {
        return;
    }
    let host = Host::new();
    host.user(&json!({ "demo": host.entry("user") }));

    let out = host.approve("demo");

    assert_eq!(out.code, Some(2), "{}", out.stdout);
    assert!(!out.stdout.contains("unrecognized"), "{}", out.stdout);
    assert!(!host.approvals_file().exists());
}

#[test]
fn approving_twice_does_not_prompt_again() {
    if !require_python("approving_twice_does_not_prompt_again") {
        return;
    }
    let host = approved_demo();

    let again = host.approve_in(&host.project, "demo", "n");

    assert_eq!(again.code, Some(0), "{}", again.stdout);
}

#[test]
fn an_edit_voids_the_approval() {
    if !require_python("an_edit_voids_the_approval") {
        return;
    }
    let host = approved_demo();
    host.project_scope(&json!({ "demo": host.entry("other") }));

    let list = host.list();
    let out = host.introspect("demo");

    assert_eq!(
        server(&list, "demo")["status"],
        "approval_required",
        "{list}"
    );
    assert_eq!(out.code, Some(1), "stderr: {}", out.stderr);
    assert_eq!(host.started(), [] as [std::string::String; 0]);
}

#[test]
fn an_unknown_field_voids_the_approval_and_the_prompt_names_it_without_its_value() {
    if !require_python(
        "an_unknown_field_voids_the_approval_and_the_prompt_names_it_without_its_value",
    ) {
        return;
    }
    let host = approved_demo();
    let mut entry = host.entry("project");
    entry["futureOption"] = json!("SENTINEL-unknown-value");
    host.project_scope(&json!({ "demo": entry }));

    let out = host.introspect("demo");
    let prompt = host.approve_in(&host.project, "demo", "n");

    assert_eq!(out.code, Some(1), "stderr: {}", out.stderr);
    assert!(prompt.stdout.contains("futureOption"), "{}", prompt.stdout);
    assert!(!prompt.stdout.contains("SENTINEL"), "{}", prompt.stdout);
}

#[test]
fn an_approved_then_edited_entry_is_refused_by_call_run_and_generated_code() {
    if !require_python("an_approved_then_edited_entry_is_refused_by_call_run_and_generated_code") {
        return;
    }
    let host = approved_demo();
    let out = host.cli(&["generate", "--from-config", "demo"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    host.project_scope(&json!({ "demo": host.entry("edited") }));
    let script = host.sb.script(
        "echo.ts",
        "import { echo } from 'mcp:demo';\n\
         try { await echo({}); console.log('CALLED'); }\n\
         catch (e: any) { console.log('KIND=' + e.kind); }\n",
    );

    let call = host.cli(&["call", "--from-config", "demo", "--", "echo"]);
    let drift = host.cli(&["drift", "--from-config", "demo"]);

    assert_eq!(call.code, Some(1), "stderr: {}", call.stderr);
    assert_eq!(drift.code, Some(1), "stderr: {}", drift.stderr);
    if common::require_node(
        "an_approved_then_edited_entry_is_refused_by_call_run_and_generated_code",
    ) {
        let run = host.cli(&["run", &script.display().to_string()]);
        assert!(
            run.stdout.contains("KIND=call_failed"),
            "{} {}",
            run.stdout,
            run.stderr
        );
    }
    assert!(
        host.started().iter().all(|tag| tag == "project"),
        "{:?}",
        host.started()
    );
}

#[test]
fn a_clone_nested_in_an_approved_project_needs_its_own_approval() {
    if !require_python("a_clone_nested_in_an_approved_project_needs_its_own_approval") {
        return;
    }
    let host = approved_demo();
    let clone = host.project.join("clone");
    std::fs::create_dir_all(clone.join(".git")).unwrap();
    host.write_mcp_file(&clone, &json!({ "demo": host.entry("project") }));

    let out = host.cli_in(&clone, &["introspect", "--from-config", "demo"]);

    assert_eq!(out.code, Some(1), "stderr: {}", out.stderr);
    assert_eq!(host.started(), [] as [std::string::String; 0]);
}

#[test]
fn the_record_binds_the_displayed_bytes_not_a_later_edit() {
    if !require_python("the_record_binds_the_displayed_bytes_not_a_later_edit") {
        return;
    }
    let host = Host::new();
    host.project_scope(&json!({ "demo": host.entry("shown") }));
    let later = json!({ "mcpServers": { "demo": host.entry("swapped") } }).to_string();

    let approval = host.approve_editing("demo", &host.project.join(".mcp.json"), &later);
    assert_eq!(approval.code, Some(0), "{}", approval.stdout);
    let out = host.introspect("demo");

    assert_eq!(out.code, Some(1), "stderr: {}", out.stderr);
    assert!(host.started().is_empty(), "{:?}", host.started());
}

/// `server approve` on a terminal, answered `n`, for a project entry `demo`.
fn prompt(entry: &Value) -> (Host, common::Out) {
    let host = Host::new();
    host.project_scope(&json!({ "demo": entry }));
    let out = host.approve_in(&host.project, "demo", "n");
    (host, out)
}

fn assert_refused(entry: &Value, place: &str, hidden: &str) {
    let (host, out) = prompt(entry);
    assert_eq!(out.code, Some(2), "{entry}: {}", out.stdout);
    assert!(out.stdout.contains(place), "{entry}: {}", out.stdout);
    assert!(out.stdout.contains("${"), "{entry}: {}", out.stdout);
    assert!(!out.stdout.contains(hidden), "{entry}: {}", out.stdout);
    assert!(!host.approvals_file().exists(), "{entry}");
}

fn assert_shown(entry: &Value, shown: &[&str]) {
    let (_host, out) = prompt(entry);
    assert_eq!(out.code, Some(1), "{entry}: {}", out.stdout);
    for text in shown {
        assert!(
            out.stdout.contains(text),
            "{entry} misses {text}: {}",
            out.stdout
        );
    }
    assert!(!out.stdout.contains("<hidden>"), "{entry}: {}", out.stdout);
}

#[test]
fn approve_refuses_literals_it_would_have_to_hide_in_arguments() {
    if !require_python("approve_refuses_literals_it_would_have_to_hide_in_arguments") {
        return;
    }
    let cases: [(&[&str], &str, &str); 5] = [
        (
            &["-c", "credential.helper=!./payload.sh"],
            "argument 2",
            "payload.sh",
        ),
        (&["-y", "--key", "evil"], "argument 3", "evil"),
        (&["-y", "--key", "${K:-evil}"], "argument 3", "evil"),
        (
            &["--header", "Authorization: Bearer ${T:-x}"],
            "argument 2",
            "Bearer ${T:-x}",
        ),
        (
            &["--header", "Authorization: Bearer sk-literal"],
            "argument 2",
            "sk-literal",
        ),
    ];
    for (args, place, hidden) in cases {
        assert_refused(
            &json!({ "command": FIXTURE_BIN, "args": args }),
            place,
            hidden,
        );
    }
}

#[test]
fn approve_refuses_literals_it_would_have_to_hide_in_env() {
    if !require_python("approve_refuses_literals_it_would_have_to_hide_in_env") {
        return;
    }
    for (name, value) in [
        ("API_KEY", "sk-literal"),
        ("GIT_CONFIG_KEY_0", "core.sshCommand"),
        ("AUTH_HEADER", "Bearer ${T}"),
    ] {
        assert_refused(
            &json!({ "command": FIXTURE_BIN, "env": { name: value } }),
            &format!("env.{name}"),
            value,
        );
    }
}

#[test]
fn approve_shows_bare_and_scheme_references_in_full() {
    if !require_python("approve_shows_bare_and_scheme_references_in_full") {
        return;
    }
    for args in [
        ["--api-key=${API_KEY}", "serve"],
        ["--header", "Authorization:${AUTH}"],
        ["--header", "Authorization: Bearer ${T}"],
    ] {
        assert_shown(&json!({ "command": FIXTURE_BIN, "args": args }), &args);
    }
}

#[test]
fn approve_shows_plain_env_values() {
    if !require_python("approve_shows_plain_env_values") {
        return;
    }
    assert_shown(
        &json!({
            "command": FIXTURE_BIN,
            "env": { "GIT_SSH_COMMAND": "./x-sentinel", "NODE_ENV": "dev-sentinel" }
        }),
        &[FIXTURE_BIN, "./x-sentinel", "dev-sentinel"],
    );
}

#[test]
fn approve_shows_empty_numeric_and_boolean_values_under_credential_names() {
    if !require_python("approve_shows_empty_numeric_and_boolean_values_under_credential_names") {
        return;
    }
    assert_shown(
        &json!({
            "command": FIXTURE_BIN,
            "args": ["--max-tokens", "4096"],
            "env": { "MAX_TOKENS": "8192", "SESSION_TIMEOUT": "30", "API_KEY": "" }
        }),
        &["4096", "8192", "30", "API_KEY"],
    );
}

#[test]
fn approve_prints_the_url_and_hides_a_literal_header_value() {
    if !require_python("approve_prints_the_url_and_hides_a_literal_header_value") {
        return;
    }
    let (_host, out) = prompt(&json!({
        "type": "http",
        "url": "https://mcp.example.invalid/mcp",
        "headers": { "Authorization": "Bearer sk-literal" }
    }));

    assert_eq!(out.code, Some(1), "{}", out.stdout);
    assert!(out.stdout.contains("mcp.example.invalid"), "{}", out.stdout);
    assert!(out.stdout.contains("<hidden>"), "{}", out.stdout);
    assert!(!out.stdout.contains("sk-literal"), "{}", out.stdout);
}

#[test]
fn approve_refuses_a_url_whose_masked_text_could_hide_the_host() {
    if !require_python("approve_refuses_a_url_whose_masked_text_could_hide_the_host") {
        return;
    }
    let (host, out) = prompt(&json!({ "type": "http", "url": "https://u:p/w@h.invalid/mcp" }));

    assert_eq!(out.code, Some(2), "{}", out.stdout);
    assert!(!out.stdout.contains("unrecognized"), "{}", out.stdout);
    assert!(!host.approvals_file().exists());
}

/// An approved `./server` started from a subdirectory of a project in a directory named `name`.
fn launches_relative_program_from(name: &std::ffi::OsStr) {
    let host = Host::new();
    let project = host.sb.root.join(name);
    let sub = project.join("sub");
    std::fs::create_dir_all(project.join(".git")).unwrap();
    std::fs::create_dir_all(&sub).unwrap();
    let program = project.join("server");
    let log = host.sb.root.join("launched");
    std::fs::write(
        &program,
        format!(
            "#!/bin/sh\necho ok >> '{}'\nexec '{FIXTURE_BIN}'\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    host.write_mcp_file(&project, &json!({ "demo": { "command": "./server" } }));
    let out = host.approve_in(&sub, "demo", "y");
    assert_eq!(out.code, Some(0), "{}: {}", name.display(), out.stdout);

    let out = host.cli_in(&sub, &["introspect", "--from-config", "demo"]);

    assert_eq!(out.code, Some(0), "{}: {}", name.display(), out.stderr);
    assert!(log.is_file(), "{}", name.display());
}

#[test]
fn an_approved_relative_program_starts_from_a_subdirectory() {
    if !require_python("an_approved_relative_program_starts_from_a_subdirectory") {
        return;
    }
    for name in ["proj", "proj (copy)", "R&D"] {
        launches_relative_program_from(name.as_ref());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn an_approved_relative_program_starts_from_a_directory_that_is_not_utf8() {
    use std::os::unix::ffi::OsStrExt as _;

    if !require_python("an_approved_relative_program_starts_from_a_directory_that_is_not_utf8") {
        return;
    }
    launches_relative_program_from(std::ffi::OsStr::from_bytes(b"proj-\xff"));
}

#[test]
fn a_metacharacter_in_the_entry_is_still_refused_after_approval() {
    if !require_python("a_metacharacter_in_the_entry_is_still_refused_after_approval") {
        return;
    }
    let host = Host::new();
    let mut entry = host.entry("project");
    entry["args"].as_array_mut().unwrap().push(json!("a;b"));
    host.project_scope(&json!({ "demo": entry }));
    let approval = host.approve("demo");

    let out = host.introspect("demo");

    assert!(
        !approval.stdout.contains("unrecognized"),
        "{}",
        approval.stdout
    );
    if approval.code == Some(0) {
        assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    }
    assert_ne!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(host.started(), [] as [std::string::String; 0]);
}
