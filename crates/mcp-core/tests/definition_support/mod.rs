//! Builders of one-difference server definitions for the `DefinitionFingerprint` tests.

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use mcp_execution_core::ServerConfig;
use mcp_execution_core::provenance::DefinitionFingerprint;

/// A stdio definition with the given arguments.
pub fn args(args: &[&str]) -> ServerConfig {
    ServerConfig::builder()
        .command("docker".to_string())
        .args(args.iter().map(ToString::to_string).collect())
        .build()
        .unwrap()
}

/// A stdio definition with one environment entry.
pub fn env(name: &str, value: &str) -> ServerConfig {
    ServerConfig::builder()
        .command("docker".to_string())
        .env(name.to_string(), value.to_string())
        .build()
        .unwrap()
}

/// An HTTP definition of `url`.
pub fn url(url: &str) -> ServerConfig {
    ServerConfig::builder()
        .http_transport(url.to_string())
        .build()
        .unwrap()
}

pub fn digest(config: &ServerConfig) -> String {
    DefinitionFingerprint::compute(config).as_str().to_string()
}

// Each test crate uses a subset; naming every item keeps `dead_code` quiet without a suppression.
const _: () = {
    let _ = (args, env, url, digest);
};
