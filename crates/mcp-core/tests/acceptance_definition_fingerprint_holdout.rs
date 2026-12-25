//! Holdout acceptance tests of `DefinitionFingerprint` (#786, P1-AC3).

mod definition_support;

use definition_support::{args, digest, env, url};
use mcp_execution_core::ServerConfig;

#[test]
fn definition_fingerprint_holdout_masked_values_keep_the_digest() {
    let header = |name: &str, value: &str| {
        ServerConfig::builder()
            .http_transport("https://h/p".to_string())
            .header(name.to_string(), value.to_string())
            .build()
            .unwrap()
    };
    let pairs = [
        (env("OPENAI_APIKEY", "v1"), env("OPENAI_APIKEY", "v2")),
        (
            env("AWS_SECRET_ACCESS_KEY", "v1"),
            env("AWS_SECRET_ACCESS_KEY", "v2"),
        ),
        (env("MY_JWT", "v1"), env("MY_JWT", "v2")),
        (url("https://u:v1@h/p"), url("https://u:v2@h/p")),
        (url("https://h/p?sig=v1"), url("https://h/p?sig=v2")),
        (
            url("https://h/p?SIGNATURE=v1"),
            url("https://h/p?SIGNATURE=v2"),
        ),
        (url("https://h/p?v1"), url("https://h/p?v2")),
        (args(&["https://h?sig=v1"]), args(&["https://h?sig=v2"])),
        (header("X-Region", "eu"), header("X-Region", "us")),
    ];

    for (left, right) in pairs {
        assert_eq!(digest(&left), digest(&right), "{left:?} / {right:?}");
    }
    assert_ne!(digest(&header("X-A", "v")), digest(&header("X-B", "v")));
}

#[test]
fn definition_fingerprint_holdout_other_changes_alter_the_digest() {
    let cwd = |dir: &str| {
        ServerConfig::builder()
            .command("docker".to_string())
            .cwd(dir.into())
            .build()
            .unwrap()
    };
    let command = |name: &str| {
        ServerConfig::builder()
            .command(name.to_string())
            .build()
            .unwrap()
    };
    let sse = ServerConfig::builder()
        .sse_transport("https://h/p".to_string())
        .build()
        .unwrap();
    let root = std::env::temp_dir();
    let pairs = [
        (
            args(&["--disable-auth", "pkg-a"]),
            args(&["--disable-auth", "pkg-b"]),
        ),
        (
            args(&["--without-auth", "pkg-a"]),
            args(&["--without-auth", "pkg-b"]),
        ),
        (command("docker"), command("podman")),
        (cwd(root.to_str().unwrap()), command("docker")),
        (url("https://h/p"), sse),
        (
            url("https://h/p?token=v&region=eu"),
            url("https://h/p?token=v"),
        ),
    ];

    for (left, right) in pairs {
        assert_ne!(digest(&left), digest(&right), "{left:?} / {right:?}");
    }
}

#[test]
fn definition_fingerprint_holdout_masks_a_password_holding_a_question_mark() {
    let with = |secret: &str| url(&format!("https://u:{secret}?x=1@h/p?token={secret}"));

    assert_eq!(digest(&with("one")), digest(&with("two")));
}
