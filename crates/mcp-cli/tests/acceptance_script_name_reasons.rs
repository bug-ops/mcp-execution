//! Acceptance tests of #712: a rejected saved-script name states the device-name rule, and
//! `scripts check` says why a file is invalid.
//!
//! Requires the `test-fixtures` feature.

#![cfg(feature = "test-fixtures")]

mod common;

use common::{Sandbox, script_text};
use serde_json::Value;

fn check(sb: &Sandbox, format: &str) -> common::Out {
    let skills = sb.skills.display().to_string();
    sb.cli(&[
        "--format",
        format,
        "scripts",
        "check",
        "--server",
        "fixture",
        "--skills-dir",
        &skills,
    ])
}

#[test]
fn run_save_with_a_device_name_states_the_rule() {
    let sb = Sandbox::new();
    let script = sb.script("s.ts", "export {};\n").display().to_string();

    let out = sb.cli(&["run", &script, "--save", "nul"]);

    assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    assert!(
        out.stderr.to_lowercase().contains("device name"),
        "{}",
        out.stderr
    );
}

#[test]
fn scripts_check_json_gives_each_invalid_file_a_reason_code() {
    let sb = Sandbox::new();
    sb.generate();
    sb.saved_script("fixture", "Upper", &script_text("upper", "d", &[], ""));
    sb.saved_script("fixture", "headerless", "export {};\n");
    sb.saved_script(
        "fixture",
        "oversize",
        &script_text("oversize", "d", &[], &"/".repeat(70 * 1024)),
    );

    let out = check(&sb, "json");

    assert_eq!(out.code, Some(5), "stderr: {}", out.stderr);
    let report: Value = serde_json::from_str(&out.stdout).unwrap();
    let mut found: Vec<(&str, &str)> = report["invalid_scripts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["file"].as_str().unwrap_or_default(),
                entry["reason"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    found.sort_unstable();
    assert_eq!(
        found,
        [
            ("Upper.ts", "invalid_name"),
            ("headerless.ts", "invalid_header"),
            ("oversize.ts", "unreadable"),
        ],
        "{}",
        out.stdout
    );
}

// Windows cannot create a file named after a device.
#[cfg(unix)]
#[test]
fn scripts_check_text_reports_a_device_named_file_by_the_name_rule() {
    let sb = Sandbox::new();
    sb.generate();
    sb.saved_script("fixture", "nul", &script_text("nul", "d", &[], ""));

    let out = check(&sb, "text");

    assert_eq!(out.code, Some(5), "stderr: {}", out.stderr);
    let line = out
        .stdout
        .lines()
        .find(|line| line.starts_with("nul.ts: "))
        .unwrap_or_else(|| panic!("{}", out.stdout));
    assert!(line.to_lowercase().contains("device name"), "{line}");
    assert!(!line.contains("invalid header"), "{line}");
}
