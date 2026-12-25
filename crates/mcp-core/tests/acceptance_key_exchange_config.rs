//! The key-exchange policy of a `ServerConfig`: hybrid-preferred by default, and hybrid-required
//! only for an `https` URL, whether built or deserialized (#837).

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test, bench and example code may panic on failure"
)]

use std::assert_matches;

use mcp_execution_core::provenance::GenerationProvenance;
use mcp_execution_core::{Error, KeyExchangePolicy, ServerConfig, Transport};

fn policy(config: &ServerConfig) -> KeyExchangePolicy {
    match config.transport() {
        Transport::Http { key_exchange, .. } | Transport::Sse { key_exchange, .. } => *key_exchange,
        other => panic!("not an HTTP transport: {other:?}"),
    }
}

fn strict_https() -> ServerConfig {
    ServerConfig::builder()
        .http_transport("https://example.com/mcp".to_string())
        .key_exchange(KeyExchangePolicy::RequireHybrid)
        .build()
        .unwrap()
}

#[test]
fn the_default_policy_prefers_hybrid() {
    let config = ServerConfig::builder()
        .http_transport("http://example.com/mcp".to_string())
        .build()
        .unwrap();

    assert_eq!(policy(&config), KeyExchangePolicy::PreferHybrid);
    assert_eq!(
        KeyExchangePolicy::default(),
        KeyExchangePolicy::PreferHybrid
    );
}

#[test]
fn a_strict_https_config_keeps_its_policy_through_serde() {
    let config = strict_https();
    let json = serde_json::to_string(&config).unwrap();
    assert!(json.contains("require-hybrid"), "{json}");

    let decoded: ServerConfig = serde_json::from_str(&json).unwrap();

    assert_eq!(policy(&decoded), KeyExchangePolicy::RequireHybrid);
}

#[test]
fn strict_with_a_plain_http_url_is_a_validation_error() {
    let result = ServerConfig::builder()
        .http_transport("http://example.com/mcp".to_string())
        .key_exchange(KeyExchangePolicy::RequireHybrid)
        .build();

    assert_matches!(result, Err(Error::ValidationError { field, .. }) if field == "key_exchange");
}

#[test]
fn strict_with_stdio_is_a_validation_error() {
    let result = ServerConfig::builder()
        .command("docker".to_string())
        .key_exchange(KeyExchangePolicy::RequireHybrid)
        .build();

    assert_matches!(result, Err(Error::ValidationError { field, .. }) if field == "key_exchange");
}

#[test]
fn a_serialized_config_without_the_policy_gets_the_default() {
    let json = serde_json::to_string(&strict_https()).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
    value.as_object_mut().unwrap().remove("key_exchange");

    let decoded: ServerConfig = serde_json::from_value(value).unwrap();

    assert_eq!(policy(&decoded), KeyExchangePolicy::PreferHybrid);
}

fn https(policy: KeyExchangePolicy) -> ServerConfig {
    ServerConfig::builder()
        .sse_transport("https://example.com/mcp".to_string())
        .key_exchange(policy)
        .build()
        .unwrap()
}

#[test]
fn deserialize_refuses_a_strict_plain_http_url() {
    let json = serde_json::to_string(&https(KeyExchangePolicy::RequireHybrid))
        .unwrap()
        .replace("https://", "http://");

    assert!(
        serde_json::from_str::<ServerConfig>(&json).is_err(),
        "{json}"
    );
}

#[test]
fn the_policy_does_not_change_the_config_fingerprint() {
    let fingerprint =
        |policy| GenerationProvenance::capture(&https(policy), &[]).config_fingerprint;

    assert_eq!(
        fingerprint(KeyExchangePolicy::PreferHybrid),
        fingerprint(KeyExchangePolicy::RequireHybrid)
    );
}
