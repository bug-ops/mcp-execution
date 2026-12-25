//! An error that exposes its cause as `source` does not repeat it in `Display` (#852).

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::error::Error;

use mcp_execution_skill::{OutputPathError, ScanError, TemplateError};

const CAUSE: &str = "the-underlying-cause";

fn io() -> std::io::Error {
    std::io::Error::other(CAUSE)
}

fn assert_cause_only_in_source(error: &dyn Error, display: &str) {
    assert_eq!(error.to_string(), display);
    assert_eq!(error.source().unwrap().to_string(), CAUSE);
}

#[test]
fn a_scan_io_error_keeps_its_cause_as_source_only() {
    assert_cause_only_in_source(
        &ScanError::from(io()),
        "failed to read the server directory or its metadata",
    );
}

#[test]
fn a_create_dir_error_keeps_its_cause_as_source_only() {
    let error = OutputPathError::CreateDir {
        path: "~/skills/acme".to_string(),
        source: io(),
    };

    assert_cause_only_in_source(&error, "failed to create directory ~/skills/acme");
}

#[test]
fn a_render_error_keeps_its_cause_as_source_only() {
    assert_cause_only_in_source(
        &TemplateError::RenderFailed(Box::new(io())),
        "template rendering failed",
    );
}

#[test]
fn a_skills_directory_error_keeps_its_cause_as_source_only() {
    assert_cause_only_in_source(
        &OutputPathError::from(io()),
        "failed to resolve skills directory",
    );
}
