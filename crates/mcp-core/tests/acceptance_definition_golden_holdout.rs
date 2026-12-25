//! Holdout golden vectors pinning the `definition-fingerprint:v1` digest input (#786, ADR-786 section 5.5).
//! The values were computed by a separate script written from that section, not by this crate; a
//! change to any of them is a breaking change to the digests recorded in generated packages.

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod definition_support;

use definition_support::digest;
use mcp_execution_core::ServerConfig;

fn stdio(command: &str, args: &[&str], env: &[(&str, &str)]) -> ServerConfig {
    let mut builder = ServerConfig::builder()
        .command(command.to_string())
        .args(args.iter().map(ToString::to_string).collect());
    for (name, value) in env {
        builder = builder.env((*name).to_string(), (*value).to_string());
    }
    builder.build().unwrap()
}

#[test]
fn definition_fingerprint_holdout_golden_prose_url_fragment_and_empty_ranges() {
    assert_eq!(
        digest(&stdio(
            "docker",
            &["see https://u:p@h/p#f now", "pkg-a"],
            &[]
        )),
        "32ffe675865b62c49f7eda6bd36b106f4308cd3d5aded5c043b72af3bb4cc07e"
    );
    assert_eq!(
        digest(&definition_support::url("https://h/p#f?token=x")),
        "df1319e5e53ee9ae027a435c45b84744e4f0214c67b79e50aeb1a96e3688546a"
    );
    assert_eq!(
        digest(&definition_support::url("https://@h/p?token=#")),
        "e61a1b26f9259669aa2691b7d91570025fa8234d23ee664ea30b355316420392"
    );
}
