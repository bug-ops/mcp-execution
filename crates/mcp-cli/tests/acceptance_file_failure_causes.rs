//! Acceptance tests of #887: `call` and `run --save` name the cause of a file failure once.
//!
//! Requires the `test-fixtures` feature; the `run` case also needs Node.js.

#![cfg(all(unix, feature = "test-fixtures"))]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use common::{Out, Sandbox, WATCHDOG, require_node, run_with_watchdog, script_text};

/// Like `Sandbox::cli`, without the caller's `CLAUDE_CONFIG_DIR`.
fn cli(sb: &Sandbox, args: &[&str]) -> Out {
    let mut cmd = sb.command();
    cmd.env_remove("CLAUDE_CONFIG_DIR").args(args);
    run_with_watchdog(&mut cmd, None, WATCHDOG)
}

fn mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Permission bits do not stop root.
fn ignores_permissions(path: &Path) -> bool {
    std::fs::File::open(path).is_ok()
}

fn assert_cause_once(out: &Out, prefix: &str) {
    let line = out
        .stderr
        .lines()
        .chain(out.stdout.lines())
        .find(|l| l.contains(prefix))
        .unwrap_or_else(|| panic!("no line with {prefix:?}: {} {}", out.stdout, out.stderr));
    assert_eq!(line.matches("Permission denied").count(), 1, "{line}");
}

#[test]
fn call_names_why_the_metadata_sidecar_cannot_be_read() {
    let sb = Sandbox::new();
    let generated = cli(&sb, &["generate", "--from-config", "fixture"]);
    assert_eq!(generated.code, Some(0), "{}", generated.stderr);
    let meta = sb.servers.join("fixture").join("_meta.json");
    mode(&meta, 0o000);
    if ignores_permissions(&meta) {
        return;
    }

    let out = cli(&sb, &["call", "--from-config", "fixture", "--", "echo"]);

    assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    assert_cause_once(&out, "cannot use _meta.json of 'fixture'");
}

#[test]
fn run_save_names_why_the_script_cannot_be_saved() {
    if !require_node("run_save_names_why_the_script_cannot_be_saved") {
        return;
    }
    let sb = Sandbox::new();
    let generated = cli(&sb, &["generate", "--from-config", "fixture"]);
    assert_eq!(generated.code, Some(0), "{}", generated.stderr);
    let text = script_text(
        "recipe",
        "d",
        &["fixture/echo"],
        "import { echo } from 'mcp:fixture';\nawait echo({});",
    );
    let script = sb.script("recipe.ts", &text);
    mode(&sb.skills, 0o500);
    if std::fs::create_dir(sb.skills.join("probe")).is_ok() {
        return;
    }

    let script = script.display().to_string();
    let servers = sb.servers.display().to_string();
    let out = cli(
        &sb,
        &[
            "run",
            &script,
            "--servers-dir",
            &servers,
            "--save",
            "recipe",
        ],
    );
    mode(&sb.skills, 0o700);

    assert_eq!(out.code, Some(1), "stdout: {} {}", out.stdout, out.stderr);
    assert_cause_once(&out, "script succeeded; save failed: ");
}
