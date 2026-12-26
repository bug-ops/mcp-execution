//! Golden vectors pinning the `definition-fingerprint:v1` digest input (#786, ADR-786 section 5.5).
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
fn definition_fingerprint_matches_the_reference_values() {
    assert_eq!(
        digest(&stdio(
            "npx",
            &["-y", "pkg-a", "--token", "t0"],
            &[("LOG_LEVEL", "debug"), ("API_KEY", "k")]
        )),
        "497e8f6a540edc120695c8fae4a8aed18a70b7cf76f0d15653acb0536ff302e6"
    );
    assert_eq!(
        digest(
            &ServerConfig::builder()
                .command("node".to_string())
                .arg("--url=https://u:p@h/p?token=x".to_string())
                .env("EMPTY".to_string(), String::new())
                .cwd("/srv/app".into())
                .build()
                .unwrap()
        ),
        "184044b44ed0454c187c968d3824572b2c6b20c4313bbaa8034063dfc917c5bc"
    );
    assert_eq!(
        digest(
            &ServerConfig::builder()
                .http_transport("https://example.com/mcp?email=a@b&token=x&region=eu".to_string())
                .header("X-Pat".to_string(), "v".to_string())
                .header("Authorization".to_string(), "v".to_string())
                .build()
                .unwrap()
        ),
        "ae106daad17022fdee95ec172c3eca479a07671cd137654033b1738424f9885f"
    );
}

#[test]
fn definition_fingerprint_golden_field_and_text_rules() {
    assert_eq!(
        digest(&stdio(
            "docker",
            &[],
            &[
                ("API_KEY", "v"),
                ("LOG_LEVEL", "debug"),
                ("EMPTY", ""),
                ("TOKEN", "")
            ]
        )),
        "40cd59cd4411d9bfb8a7397332b63388d69833383f84c750361a54f065df1d88"
    );
    assert_eq!(
        digest(&stdio(
            "docker",
            &["--api-key=v", "--env=TOKEN=v", "--region=eu", "TOKEN="],
            &[]
        )),
        "ced3a97c562012600d1355e77c9afc92c2fa05a18dc072bf8d2c9e3537569b81"
    );
    assert_eq!(
        digest(&stdio(
            "docker",
            &["Authorization: Bearer v", "X-Pat:v", "host:8080"],
            &[]
        )),
        "c72fca6337819f7c29d1cedbc42133b2c99605926e4cb09e85eef9e6becc09e9"
    );
    assert_eq!(
        digest(&stdio(
            "docker",
            &["--token", "v", "--skip-auth", "pkg-a", "--token", "--x"],
            &[]
        )),
        "4c087c768b864c8cc6aa9718b307b89e711423deb621bd947e22d310290bca0c"
    );
}

#[test]
fn definition_fingerprint_golden_url_query_and_userinfo() {
    assert_eq!(
        digest(
            &ServerConfig::builder()
                .sse_transport("https://h/p?sig=x&region=eu&bare&&a=?token=y".to_string())
                .build()
                .unwrap()
        ),
        "ce56705b31392c28060dbfc22d276275e07b1ae28fd3a5bc1f46bdbee2f08ad7"
    );
    assert_eq!(
        digest(&definition_support::url("https://u:p?x=1@h/p?token=s")),
        "936ce39351288bb44fbf7bea719ee591c3d5944f6d8f8ad97f521ae580cbce9f"
    );
}

#[test]
fn definition_fingerprint_golden_pinned_source_and_overlapping_ranges() {
    assert_eq!(
        digest(&stdio(
            "uvx",
            &["--from", "git+https://github.com/good/repo@v1", "srv"],
            &[]
        )),
        "2f76777f56f80490ffea83eba5bad8ce1a0502fcaf16e1dc1017098dda113343"
    );
    // The userinfo range and the `token` value range overlap and give one marker.
    assert_eq!(
        digest(&definition_support::url("https://u:p?token=1@h/p")),
        "6b2c0af8851713a8edf39ba18e6212bc41201ae74a42cbbb0a511184ad742fd2"
    );
}

#[test]
fn definition_fingerprint_golden_url_inside_json() {
    assert_eq!(
        digest(&stdio(
            "npx",
            &["srv"],
            &[(
                "CONFIG",
                r#"{"url":"https://api.good.example","from":"bot@corp.com"}"#
            )]
        )),
        "1e641a2d13b4f101c7c53ae6c3034db7654c84992829b891ccf6f25b32bf86f1"
    );
}

/// #872: an endpoint URL and an image reference under a credential name enter the digest.
#[test]
fn definition_fingerprint_golden_endpoint_and_image_under_a_credential_name() {
    assert_eq!(
        digest(&stdio(
            "docker",
            &["auth-mcp:1.0", "--auth-url", "https://h.example/t?token=x"],
            &[("AUTH_URL", "https://h.example")]
        )),
        "8adf62cfa97690b364991c4e686fa4d862b594d651fb011bf4bab173eadea37a"
    );
}
