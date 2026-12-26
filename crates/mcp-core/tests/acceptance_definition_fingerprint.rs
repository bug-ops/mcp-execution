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

/// Section 5.4 step 1: an `@` after a well-formed authority is part of the path, so another host
/// of a pinned source is another definition.
#[test]
fn definition_fingerprint_keeps_the_host_before_a_later_at_sign() {
    // `url` fields take only `http` and `https`, so the pinned Git source is an argument.
    let source = |host: &str| args(&[&format!("git+https://{host}/repo@v1")]);
    assert_ne!(
        digest(&source("github.com/good")),
        digest(&source("evil.example/bad"))
    );

    let pairs = [
        ("https://h:8080/@s/p", "https://h2:8080/@s/p"),
        ("https://[::1]/@s", "https://[::2]/@s"),
        ("https://u:p@h/r@v1", "https://u:p@h2/r@v1"),
    ];
    for (left, right) in pairs {
        assert_ne!(digest(&url(left)), digest(&url(right)), "{left} / {right}");
        assert_ne!(
            digest(&args(&[left])),
            digest(&args(&[right])),
            "{left} / {right}"
        );
    }
}

/// A password with a raw delimiter, or behind a nested `://`, stays masked.
#[test]
fn definition_fingerprint_masks_a_password_that_cuts_the_authority() {
    for template in [
        "https://u:SECRET/w@h",
        "https://me@corp.example:SECRET/w@h",
        "https://h/?to=https://u:SECRET@h2",
        "https://h/p?email=a@b&token=SECRET",
    ] {
        let with = |secret: &str| url(&template.replace("SECRET", secret));
        assert_eq!(digest(&with("one")), digest(&with("two")), "{template}");
    }
}

#[test]
fn definition_fingerprint_masks_after_a_short_scheme_and_beside_an_ipv6_host() {
    let digest_of = |argument: &str| digest(&definition_support::args(&[argument]));

    assert_eq!(digest_of("ws://h/p?token=a"), digest_of("ws://h/p?token=b"));
    assert_ne!(digest_of("ws://h/p?page=1"), digest_of("ws://h/p?page=2"));
    assert_ne!(
        digest_of("https://u:p@[::1]/good@v1"),
        digest_of("https://u:p@[::1]/bad@v1")
    );
}

#[test]
fn definition_fingerprint_keeps_the_host_of_a_url_inside_json_quotes_and_lists() {
    let digest_of = |value: String| digest(&env("CONFIG", &value));

    for template in [
        r#"{"url":"https://HOST","from":"b@c"}"#,
        r#"{"url":"https://HOST:8443","from":"b@c"}"#,
        r#"{\"url\":\"https://HOST\",\"from\":\"b@c\"}"#,
        r#"{\"url\":\"https://HOST:8443\",\"from\":\"b@c\"}"#,
        "{'url':'https://HOST','from':'b@c'}",
        r#"{"msg":"see https://HOST","from":"b@c"}"#,
        "url=https://HOST,from=b@c",
        "url=https://HOST;from=b@c",
        "https://HOST:443,https://u:p@b",
        r#"{"url":"https://u:pw@HOST","from":"b@c"}"#,
    ] {
        assert_ne!(
            digest_of(template.replace("HOST", "good.example")),
            digest_of(template.replace("HOST", "evil.example")),
            "{template}"
        );
    }
}

#[test]
fn definition_fingerprint_masks_a_password_holding_quotes_and_separators() {
    let digest_of = |value: String| digest(&env("CONFIG", &value));

    for template in [
        r#"{"url":"https://u:SECRET@h","from":"b@c"}"#,
        r#"{"url":"https://u:p\"SECRET@h","from":"b@c"}"#,
        r#"{"url":"https://u:p/SECRET@h","from":"b@c"}"#,
        "https://us,er:SECRET@h",
        "https://to'SECRET@h",
        r#"https://u:p"SECRET@h"#,
        "https://${U}:SECRET@h",
    ] {
        assert_eq!(
            digest_of(template.replace("SECRET", "first")),
            digest_of(template.replace("SECRET", "second")),
            "{template}"
        );
    }
}

/// #872: under a credential name an endpoint URL and an image reference are not credentials.
#[test]
fn definition_fingerprint_changing_an_endpoint_or_an_image_under_a_credential_name_changes_it() {
    let pairs = [
        (
            env("AUTH_URL", "https://good.example"),
            env("AUTH_URL", "https://evil.example"),
        ),
        (
            env("TOKEN_ENDPOINT", "https://good.example/t"),
            env("TOKEN_ENDPOINT", "https://evil.example/t"),
        ),
        (
            args(&["--auth-url", "https://good.example"]),
            args(&["--auth-url", "https://evil.example"]),
        ),
        (
            args(&["--auth-url=https://good.example"]),
            args(&["--auth-url=https://evil.example"]),
        ),
        (
            args(&["X-Auth-Url:https://good.example"]),
            args(&["X-Auth-Url:https://evil.example"]),
        ),
        (
            args(&["Auth-Url: https://good.example"]),
            args(&["Auth-Url: https://evil.example"]),
        ),
        (
            url("https://h/p?auth_url=https://good.example"),
            url("https://h/p?auth_url=https://evil.example"),
        ),
        (args(&["session-manager:v1"]), args(&["session-manager:v2"])),
        (args(&["auth-mcp:1.0"]), args(&["auth-mcp:6.6.6"])),
        (args(&["auth-mcp:latest"]), args(&["auth-mcp:1.0-alpine"])),
        (args(&["auth-mcp:edge"]), args(&["auth-mcp:stable"])),
        (args(&["auth-mcp:7"]), args(&["auth-mcp:8"])),
        (args(&["auth-mcp:1.0rc1"]), args(&["auth-mcp:1.0rc2"])),
        (
            args(&["auth-mcp:2024-11-01"]),
            args(&["auth-mcp:2024-11-02"]),
        ),
        (
            args(&["auth-mcp:sha-abc123"]),
            args(&["auth-mcp:sha-def456"]),
        ),
        (
            args(&["auth-registry:5000/good:1"]),
            args(&["auth-registry:5000/evil:1"]),
        ),
    ];

    for (left, right) in pairs {
        assert_ne!(digest(&left), digest(&right), "{left:?} / {right:?}");
    }
}

/// #872: what is not an endpoint URL, or not an image reference, stays masked.
#[test]
fn definition_fingerprint_keeps_masking_secrets_under_a_credential_name() {
    let pairs = [
        (
            env("AUTH_URL", "https://u:v1@h"),
            env("AUTH_URL", "https://u:v2@h"),
        ),
        (
            env("AUTH_URL", "https://u:p/v1@h"),
            env("AUTH_URL", "https://u:p/v2@h"),
        ),
        (
            env("AUTH_URL", "https://h/p?token=v1"),
            env("AUTH_URL", "https://h/p?token=v2"),
        ),
        (env("TOKEN", "v1 https://h"), env("TOKEN", "v2 https://h")),
        (args(&["x-api-key:sk-v1"]), args(&["x-api-key:sk-v2"])),
        (
            args(&["x-api-key:12345678-abcd"]),
            args(&["x-api-key:87654321-dcba"]),
        ),
        (args(&["password:123456"]), args(&["password:654321"])),
        (args(&["password:12.34"]), args(&["password:56.78"])),
        (
            args(&["x-api-key:v2-abc123"]),
            args(&["x-api-key:v2-def456"]),
        ),
        (
            args(&["x-api-key:12345/0123abcd"]),
            args(&["x-api-key:12345/4567ef01"]),
        ),
        (
            args(&["session-id:1700000000.12345678"]),
            args(&["session-id:1700000001.87654321"]),
        ),
        (
            args(&["auth-token:v1-0123456789abcdef"]),
            args(&["auth-token:v1-fedcba9876543210"]),
        ),
        (args(&["X-Pat:1.0"]), args(&["X-Pat:2.0"])),
        (
            args(&["auth-token:v4.public.one"]),
            args(&["auth-token:v4.public.two"]),
        ),
    ];

    for (left, right) in pairs {
        assert_eq!(digest(&left), digest(&right), "{left:?} / {right:?}");
    }
}
