//! Holdout of #926: the deletion of a failed handshake carries the headers of the session's later
//! requests.

#[expect(
    dead_code,
    reason = "shared by several test crates; each uses a subset"
)]
mod refusal_support;

use mcp_execution_core::{ServerConfig, ServerId};
use mcp_execution_introspector::Introspector;
use refusal_support::{Reply, Scripted};

#[tokio::test]
async fn deletion_after_a_failed_handshake_carries_the_session_headers() {
    let server = Scripted::start(|request| {
        if request.rpc == "notifications/initialized" {
            Reply::status(500)
        } else if request.rpc == "initialize" {
            Reply::normal(request).header("mcp-session-id", "session-926")
        } else {
            Reply::normal(request)
        }
    });
    let config = ServerConfig::builder()
        .http_transport(server.url.clone())
        .header("Authorization".to_string(), "Bearer token".to_string())
        .header("X-Tenant".to_string(), "acme".to_string())
        .build()
        .unwrap();

    Introspector::new()
        .discover_server(ServerId::new("broken").unwrap(), &config)
        .await
        .unwrap_err();

    let deletions: Vec<_> = server
        .seen()
        .into_iter()
        .filter(|request| request.verb == "DELETE")
        .collect();
    assert_eq!(deletions.len(), 1);
    let deletion = &deletions[0];
    assert_eq!(deletion.header("authorization"), Some("Bearer token"));
    assert_eq!(deletion.header("x-tenant"), Some("acme"));
    assert_eq!(deletion.header("mcp-protocol-version"), Some("2025-06-18"));
}
