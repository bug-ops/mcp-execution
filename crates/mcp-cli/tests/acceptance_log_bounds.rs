//! Acceptance tests of #909: text of a remote server is bounded in every log line.
//!
//! Requires the `test-fixtures` feature (implied by `--all-features`).

#![cfg(feature = "test-fixtures")]

mod common;
#[expect(
    dead_code,
    reason = "shared by several test crates; each uses a subset"
)]
#[path = "../../mcp-introspector/tests/refusal_support/mod.rs"]
mod refusal_support;

use common::{Out, Sandbox};
use refusal_support::{Reply, Scripted};

const LONGEST_LINE: usize = 2500;
const SERVER_TEXT: usize = 5000;

fn introspect(server: &Scripted) -> Out {
    Sandbox::new().cli(&["introspect", "--http", &server.url])
}

fn assert_bounded(out: &Out) {
    for line in out.stderr.lines() {
        let length = line.chars().count();
        assert!(
            length <= LONGEST_LINE,
            "a line of {length} characters: {}",
            line.chars().take(200).collect::<String>()
        );
    }
}

fn scope_challenge() -> Vec<u8> {
    format!(
        r#"Bearer error="insufficient_scope", scope="{}""#,
        "s".repeat(SERVER_TEXT)
    )
    .into_bytes()
}

#[test]
fn introspect_oversized_scope_is_bounded_and_still_reported() {
    let server = Scripted::start(|_| Reply::challenges(403, &[&scope_challenge()]));

    let out = introspect(&server);

    assert_eq!(out.code, Some(3), "stderr: {}", out.stderr.len());
    assert!(
        out.stderr.to_lowercase().contains("insufficient scope"),
        "{}",
        out.stderr.chars().take(400).collect::<String>()
    );
    assert_bounded(&out);
}

#[test]
fn introspect_oversized_content_type_is_bounded() {
    let server = Scripted::start(|_| {
        Reply::status(200).header("content-type", format!("text/{}", "c".repeat(SERVER_TEXT)))
    });

    let out = introspect(&server);

    assert_eq!(out.code, Some(3));
    assert_bounded(&out);
}
