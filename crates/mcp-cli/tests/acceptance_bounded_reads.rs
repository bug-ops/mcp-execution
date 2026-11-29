//! Behaviour the shared bounded reader (#730) must keep in `run --save` and `--policy`: a
//! symlinked script or policy file is followed on purpose, an oversized one or a non-file is
//! refused with the same message before any call, and a FIFO is never opened.
//!
//! Unix only: the tests create links and FIFOs.

#![cfg(all(unix, feature = "test-fixtures"))]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;

use common::{Out, Sandbox, files_below, require_node, script_text};
use serde_json::json;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

const BODY: &str = "import { listItems } from 'mcp:fixture';\nawait listItems({});";
const MAX_SCRIPT_BYTES: usize = 1024 * 1024;
const MAX_POLICY_BYTES: usize = 64 * 1024;

fn prepared(test: &str) -> Option<Sandbox> {
    if !require_node(test) {
        return None;
    }
    let sb = Sandbox::new();
    sb.generate();
    sb.clear_fixture_log();
    Some(sb)
}

fn recipe(sb: &Sandbox) -> PathBuf {
    let text = script_text("recipe", "d", &["fixture/list_items"], BODY);
    sb.script("recipe-source.ts", &text)
}

fn link(sb: &Sandbox, name: &str, target: &Path) -> PathBuf {
    let path = sb.root.join(name);
    symlink(target, &path).unwrap();
    path
}

fn fifo(sb: &Sandbox, name: &str) -> PathBuf {
    let path = sb.root.join(name);
    assert!(
        Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    path
}

/// A policy that reads `list_items`, padded with trailing blanks to `bytes` bytes.
fn policy(sb: &Sandbox, name: &str, bytes: usize) -> PathBuf {
    let mut text = json!({"version": 1, "reads": ["fixture/list_items"]}).to_string();
    text.push_str(&" ".repeat(bytes.saturating_sub(text.len())));
    sb.script(name, &text)
}

fn dry_run(sb: &Sandbox, policy: &Path) -> Out {
    let script = sb.script("dry.ts", BODY);
    sb.run_script(
        &script,
        &["--dry-run", "--policy", &policy.display().to_string()],
    )
}

fn assert_refused(sb: &Sandbox, out: &Out, reason: &str) {
    assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    assert!(out.stderr.contains(reason), "stderr: {}", out.stderr);
    assert!(sb.fixture_log().is_empty(), "no call may be made");
}

fn listed(sb: &Sandbox) -> bool {
    sb.fixture_log().iter().any(|l| l == "call list_items")
}

#[test]
fn save_follows_a_symlinked_script() {
    let Some(sb) = prepared("save_follows_a_symlinked_script") else {
        return;
    };
    let target = recipe(&sb);
    let script = link(&sb, "linked.ts", &target);

    let out = sb.run_script(&script, &["--save", "recipe"]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let saved = files_below(&sb.skills);
    let saved = saved
        .iter()
        .find(|path| path.ends_with("recipe.ts"))
        .unwrap_or_else(|| panic!("nothing saved: {saved:?}"));
    assert_eq!(
        std::fs::read(saved).unwrap(),
        std::fs::read(target).unwrap()
    );
}

#[test]
fn save_refuses_a_symlink_to_an_oversized_script() {
    let Some(sb) = prepared("save_refuses_a_symlink_to_an_oversized_script") else {
        return;
    };
    let target = sb.script("big-source.ts", &"x".repeat(MAX_SCRIPT_BYTES + 1));
    let script = link(&sb, "big.ts", &target);

    let out = sb.run_script(&script, &["--save", "big"]);

    assert_refused(&sb, &out, "script exceeds 1048576 bytes");
    assert!(files_below(&sb.skills).is_empty(), "nothing may be saved");
}

#[test]
fn save_refuses_a_fifo_script_without_opening_it() {
    let Some(sb) = prepared("save_refuses_a_fifo_script_without_opening_it") else {
        return;
    };
    let script = fifo(&sb, "pipe.ts");

    let out = sb.run_script(&script, &["--save", "pipe"]);

    assert_refused(&sb, &out, "is not a file");
}

#[test]
fn dry_run_follows_a_symlinked_policy() {
    let Some(sb) = prepared("dry_run_follows_a_symlinked_policy") else {
        return;
    };
    let target = policy(&sb, "policy-target.json", 0);
    let linked = link(&sb, "policy.json", &target);

    let out = dry_run(&sb, &linked);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(listed(&sb), "log: {:?}", sb.fixture_log());
}

#[test]
fn dry_run_accepts_a_policy_of_exactly_the_size_limit() {
    let Some(sb) = prepared("dry_run_accepts_a_policy_of_exactly_the_size_limit") else {
        return;
    };
    let policy = policy(&sb, "policy.json", MAX_POLICY_BYTES);

    let out = dry_run(&sb, &policy);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(listed(&sb), "log: {:?}", sb.fixture_log());
}

#[test]
fn dry_run_refuses_a_policy_over_the_size_limit_and_a_fifo() {
    let Some(sb) = prepared("dry_run_refuses_a_policy_over_the_size_limit_and_a_fifo") else {
        return;
    };
    let oversized = policy(&sb, "oversized.json", MAX_POLICY_BYTES + 1);
    for path in [oversized, fifo(&sb, "pipe.json")] {
        let out = dry_run(&sb, &path);

        assert_refused(&sb, &out, "is not a regular file within the size limit");
    }
}
