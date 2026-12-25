//! Acceptance tests of `DefinitionFingerprint` (#786, P1-AC3, ADR-786 section 5): which changes
//! of a server definition alter the digest recorded in a generated package, and which do not.

mod definition_support;

use definition_support::{args, digest, env, url};
use mcp_execution_core::ServerConfig;
use mcp_execution_core::provenance::{
    ConfigFingerprint, DefinitionFingerprint, GenerationProvenance, ToolDigest,
};

/// Pairs that differ only in text the rules mask: the digests must be equal.
#[test]
fn definition_fingerprint_rotating_a_masked_value_keeps_the_digest() {
    let pairs = [
        (env("API_KEY", "v1"), env("API_KEY", "v2")),
        (env("GITHUB_TOKEN", "v1"), env("GITHUB_TOKEN", "v2")),
        (env("apiKey", "v1"), env("apiKey", "v2")),
        (env("MYPASSWORD", "v1"), env("MYPASSWORD", "v2")),
        (env("DB_DSN", "v1"), env("DB_DSN", "v2")),
        (args(&["--api-key", "v1"]), args(&["--api-key", "v2"])),
        (args(&["--token=v1"]), args(&["--token=v2"])),
        (args(&["--env=TOKEN=v1"]), args(&["--env=TOKEN=v2"])),
        (
            args(&["Authorization: Bearer v1"]),
            args(&["Authorization: Bearer v2"]),
        ),
        (args(&["X-Pat:v1"]), args(&["X-Pat:v2"])),
        (args(&["https://u:v1@h"]), args(&["https://u:v2@h"])),
        (
            url("https://h/p?token=v1&region=eu"),
            url("https://h/p?token=v2&region=eu"),
        ),
        (url("https://h/p#v1"), url("https://h/p#v2")),
    ];

    for (left, right) in pairs {
        assert_eq!(digest(&left), digest(&right), "{left:?} / {right:?}");
    }
}

/// Changes that select another program, endpoint or option: the digests must differ.
#[test]
fn definition_fingerprint_changing_an_unmasked_value_changes_the_digest() {
    let pairs = [
        (args(&["pkg-a"]), args(&["pkg-b"])),
        (args(&["--no-auth", "pkg-a"]), args(&["--no-auth", "pkg-b"])),
        (
            args(&["--skip-auth", "pkg-a"]),
            args(&["--skip-auth", "pkg-b"]),
        ),
        (args(&["--keyspace", "a"]), args(&["--keyspace", "b"])),
        (args(&["--bypass", "a"]), args(&["--bypass", "b"])),
        (args(&["--token", "--a"]), args(&["--token", "--b"])),
        (args(&["host:8080"]), args(&["host:8081"])),
        (args(&["pkg-a", "pkg-b"]), args(&["pkg-b", "pkg-a"])),
        (env("LOG_LEVEL", "debug"), env("LOG_LEVEL", "info")),
        (env("LOG_LEVEL", "debug"), env("LOG_LEVEL", "")),
        (env("LOG_LEVEL", "x"), env("LOG_FORMAT", "x")),
        (url("https://a.example/p"), url("https://b.example/p")),
        (url("https://h/p"), url("https://h/q")),
        (url("https://h/p?region=eu"), url("https://h/p?region=us")),
    ];

    for (left, right) in pairs {
        assert_ne!(digest(&left), digest(&right), "{left:?} / {right:?}");
    }
}

/// The first text rule that applies decides: `KEY:` masks the rest before the URL rule sees it,
/// and a `flag=URL` keeps the host while masking the query credential.
#[test]
fn definition_fingerprint_applies_the_text_rules_in_order() {
    assert_eq!(
        digest(&args(&["KEY: https://u:p@h1"])),
        digest(&args(&["KEY: https://u:p@h2"]))
    );
    assert_eq!(
        digest(&args(&["--url=https://h?token=v1"])),
        digest(&args(&["--url=https://h?token=v2"]))
    );
    assert_ne!(
        digest(&args(&["--url=https://h1?token=v"])),
        digest(&args(&["--url=https://h2?token=v"]))
    );
}

/// Critic M5: the query is searched in the original URL, so an `@` in the query does not hide
/// the parameters after it from masking.
#[test]
fn definition_fingerprint_masks_the_query_after_an_at_sign_behind_the_host() {
    assert_eq!(
        digest(&url("https://h/p?email=a@b&token=x")),
        digest(&url("https://h/p?email=a@b&token=y"))
    );
}

#[test]
fn definition_fingerprint_ignores_timeouts_and_map_order() {
    let base = || ServerConfig::builder().command("docker".to_string());
    let plain = base()
        .env("A".into(), "1".into())
        .env("B".into(), "2".into())
        .build()
        .unwrap();
    let reordered = base()
        .env("B".into(), "2".into())
        .env("A".into(), "1".into())
        .connect_timeout(std::time::Duration::from_secs(7))
        .discover_timeout(std::time::Duration::from_secs(9))
        .build()
        .unwrap();

    assert_eq!(digest(&plain), digest(&reordered));
}

#[test]
fn definition_fingerprint_is_64_hex_and_not_the_config_fingerprint() {
    let config = args(&["pkg-a"]);
    let definition = DefinitionFingerprint::compute(&config);

    assert_eq!(definition.as_str().len(), 64);
    assert!(
        definition
            .as_str()
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    assert_ne!(
        definition.as_str(),
        ConfigFingerprint::compute(&config).as_str()
    );
}

#[test]
fn definition_fingerprint_deserialization_rejects_a_malformed_digest() {
    let good = DefinitionFingerprint::compute(&args(&["pkg-a"]));
    let wire = serde_json::to_string(&good).unwrap();
    assert_eq!(wire, format!("\"{}\"", good.as_str()));
    assert_eq!(
        serde_json::from_str::<DefinitionFingerprint>(&wire).unwrap(),
        good
    );

    for bad in ["\"\"", "\"abc\"", "\"ZZ\"", &wire.to_uppercase()] {
        assert!(
            serde_json::from_str::<DefinitionFingerprint>(bad).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn generation_provenance_capture_records_the_definition_and_new_does_not() {
    let config = args(&["pkg-a"]);
    let captured = GenerationProvenance::capture(&config, &[]);
    assert_eq!(
        captured.definition,
        Some(DefinitionFingerprint::compute(&config))
    );

    let bare = GenerationProvenance::new(
        jiff::Timestamp::UNIX_EPOCH,
        ConfigFingerprint::compute(&config),
        ToolDigest::compute(&[]),
    );
    assert_eq!(bare.definition, None);
    let wire = serde_json::to_value(&bare).unwrap();
    assert!(wire.get("definition").is_none(), "{wire}");
    let restored: GenerationProvenance = serde_json::from_value(wire).unwrap();
    assert_eq!(restored.definition, None);
}
