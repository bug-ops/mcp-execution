//! Acceptance tests of the `chrono` to `jiff` replacement (#734): the wire form of
//! `provenance.generated_at` and the absence of `chrono` from the workspace.
//!
//! The tests assert on JSON strings only, so they compile with either date library.

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use mcp_execution_core::ServerConfig;
use mcp_execution_core::provenance::GenerationProvenance;
use serde_json::{Value, json};
use std::path::Path;

fn captured() -> Value {
    let config = ServerConfig::builder()
        .command("docker".to_string())
        .build()
        .unwrap();
    serde_json::to_value(GenerationProvenance::capture(&config, &[])).unwrap()
}

/// `generated_at` after a load and a save of a record carrying `written`.
fn reserialized(written: &str) -> String {
    let mut record = captured();
    record["generated_at"] = json!(written);
    let loaded: GenerationProvenance = serde_json::from_value(record).unwrap();
    serde_json::to_value(loaded).unwrap()["generated_at"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn generated_at_of_a_capture_is_rfc_3339_utc_with_z() {
    let record = captured();

    let written = record["generated_at"].as_str().unwrap();

    assert_eq!(written.as_bytes()[10], b'T', "{written}");
    assert!(written.ends_with('Z'), "{written}");
}

#[test]
fn generated_at_drops_trailing_zeros_of_the_fraction() {
    for (loaded, saved) in [
        ("2026-11-29T10:00:00.500Z", "2026-11-29T10:00:00.5Z"),
        (
            "2026-11-29T10:00:00.123456700Z",
            "2026-11-29T10:00:00.1234567Z",
        ),
    ] {
        assert_eq!(reserialized(loaded), saved);
    }
}

#[test]
fn generated_at_accepts_other_rfc_3339_forms_and_saves_utc() {
    for (loaded, saved) in [
        ("2026-11-29T10:00:00Z", "2026-11-29T10:00:00Z"),
        ("2026-11-29T12:00:00+02:00", "2026-11-29T10:00:00Z"),
        ("2026-11-29T10:00:00.000Z", "2026-11-29T10:00:00Z"),
    ] {
        assert_eq!(reserialized(loaded), saved);
    }
}

fn workspace_file(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn lockfile_holds_no_chrono_package() {
    let lock = workspace_file("Cargo.lock");

    let found = lock.lines().any(|line| line == r#"name = "chrono""#);

    assert!(!found, "chrono is still in Cargo.lock");
}

#[test]
fn deny_config_no_longer_ignores_the_chrono_advisory() {
    let deny = workspace_file("deny.toml");

    assert!(!deny.contains("RUSTSEC-2026-0543"));
}
