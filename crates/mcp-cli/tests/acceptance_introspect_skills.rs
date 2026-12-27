//! Acceptance tests of the skills listing of `introspect` (#784, client side): the `skills` field,
//! its bounds and its failure modes.
//!
//! Requires the `test-fixtures` feature (shared harness) and Python 3 (the scripted server).

#![cfg(all(unix, feature = "test-fixtures"))]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;

use common::{Out, Sandbox, WATCHDOG, require_python, run_with_watchdog};
use serde_json::{Value, json};

const FAKE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/skills_mcp_server.py"
);

/// Like `Sandbox::cli`, without the caller's `CLAUDE_CONFIG_DIR`.
fn cli(sb: &Sandbox, args: &[&str]) -> Out {
    let mut cmd = sb.command();
    cmd.env_remove("CLAUDE_CONFIG_DIR").args(args);
    run_with_watchdog(&mut cmd, None, WATCHDOG)
}

fn sandbox(mode: &str) -> Sandbox {
    let sb = Sandbox::new();
    let log = sb.root.join("methods").display().to_string();
    sb.write_mcp_json(&json!({
        "fake": { "command": "python3", "args": [FAKE, mode, log], "discoverTimeout": 5000 }
    }));
    sb
}

fn methods(sb: &Sandbox) -> Vec<String> {
    std::fs::read_to_string(sb.root.join("methods"))
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

fn introspect(mode: &str) -> (Sandbox, Value, Out) {
    let sb = sandbox(mode);
    let out = cli(&sb, &["introspect", "--from-config", "fake"]);
    assert_eq!(out.code, Some(0), "{mode}: {}", out.stderr);
    let report = serde_json::from_str(&out.stdout).unwrap();
    (sb, report, out)
}

#[test]
fn introspect_reports_not_offered_without_asking_for_skills() {
    if !require_python("introspect_reports_not_offered_without_asking_for_skills") {
        return;
    }
    let (sb, report, _) = introspect("none");

    assert_eq!(
        report["skills"],
        json!({ "status": "not_offered" }),
        "{report}"
    );
    assert!(!methods(&sb).iter().any(|m| m.starts_with("skills/")));
}

#[test]
fn introspect_lists_skill_names_and_descriptions_over_all_pages() {
    if !require_python("introspect_lists_skill_names_and_descriptions_over_all_pages") {
        return;
    }
    let (sb, report, _) = introspect("listed");

    assert_eq!(
        report["skills"],
        json!({
            "status": "listed",
            "skills": [
                { "name": "first", "description": "The first skill" },
                { "name": "second", "description": "The second skill" }
            ],
            "truncated": false
        }),
        "{report}"
    );
    assert!(
        !methods(&sb)
            .iter()
            .any(|m| m == "skills/get" || m == "resources/read")
    );
}

#[test]
fn introspect_caps_the_listing_at_100_skills() {
    if !require_python("introspect_caps_the_listing_at_100_skills") {
        return;
    }
    let (_sb, report, _) = introspect("many");

    assert_eq!(report["skills"]["truncated"], true, "{report}");
    assert_eq!(report["skills"]["skills"].as_array().unwrap().len(), 100);
}

#[test]
fn introspect_keeps_the_tools_when_the_skills_listing_fails() {
    if !require_python("introspect_keeps_the_tools_when_the_skills_listing_fails") {
        return;
    }
    for mode in ["error", "malformed", "timeout"] {
        let (_sb, report, out) = introspect(mode);

        assert_eq!(
            report["skills"]["status"], "unavailable",
            "{mode}: {report}"
        );
        assert!(report["skills"]["reason"].is_string(), "{mode}: {report}");
        assert!(out.stdout.contains("echo"), "{mode}: {}", out.stdout);
    }
}

#[test]
fn introspect_bounds_and_sanitizes_skill_text() {
    if !require_python("introspect_bounds_and_sanitizes_skill_text") {
        return;
    }
    let (_sb, report, _) = introspect("hostile");

    let skill = &report["skills"]["skills"][0];
    let name = skill["name"].as_str().unwrap();
    let description = skill["description"].as_str().unwrap();
    assert!(name.chars().count() <= 64, "{name}");
    assert!(description.chars().count() <= 1024);
    for hostile in ['\u{1b}', '\u{202e}', '\u{200b}'] {
        assert!(
            !description.contains(hostile),
            "{hostile:?} in {description:?}"
        );
    }
}
