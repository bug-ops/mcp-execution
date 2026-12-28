//! Holdout acceptance tests of #904: the resend is bounded, and a stalled one keeps the original
//! error.

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod refusal_support;

use std::time::Duration;

use mcp_execution_core::{Error, ServerConfig, ServerId};
use mcp_execution_introspector::Introspector;
use refusal_support::{Reply, Scripted};

const BASIC: &[u8] = br#"Basic realm="files""#;

async fn discovery_error(server: &Scripted, connect_timeout: Duration) -> Error {
    let config = ServerConfig::builder()
        .http_transport(server.url.clone())
        .connect_timeout(connect_timeout)
        .build()
        .unwrap();
    Introspector::new()
        .discover_server(ServerId::new("protected").unwrap(), &config)
        .await
        .map(drop)
        .unwrap_err()
}

#[tokio::test]
async fn discover_server_stalled_resend_keeps_the_original_error() {
    let server = Scripted::start(|request| match (request.rpc.as_str(), request.earlier) {
        ("initialize", 0) => Reply::challenges(401, &[BASIC]),
        ("initialize", _) => Reply::Stall,
        _ => Reply::normal(request),
    });

    let error = discovery_error(&server, Duration::from_secs(8)).await;

    assert!(matches!(error, Error::ConnectionFailed { .. }), "{error:?}");
    assert_eq!(server.count("initialize"), 2);
}

/// The resend and the deletion of its session share one bound.
#[tokio::test]
async fn discover_server_stalled_session_deletion_of_a_resend_keeps_the_original_error() {
    let server = Scripted::start(|request| {
        match (request.verb.as_str(), request.rpc.as_str(), request.earlier) {
            ("DELETE", ..) => Reply::Stall,
            (_, "initialize", 0) => Reply::challenges(401, &[BASIC]),
            (_, "initialize", _) => Reply::normal(request).header("mcp-session-id", "s"),
            _ => Reply::normal(request),
        }
    });

    let error = discovery_error(&server, Duration::from_secs(1)).await;

    assert!(matches!(error, Error::ConnectionFailed { .. }), "{error:?}");
    assert_eq!(server.deletes(), 1);
}

/// Contract guard: with a credential of the user nothing is sent again. Passes before the change.
#[tokio::test]
async fn discover_server_with_authorization_header_is_sent_once() {
    let server = Scripted::start(|request| {
        if request.rpc == "initialize" {
            Reply::challenges(401, &[BASIC, b"Bearer"])
        } else {
            Reply::normal(request)
        }
    });
    let config = ServerConfig::builder()
        .http_transport(server.url.clone())
        .header("Authorization".to_string(), "Bearer mine".to_string())
        .build()
        .unwrap();

    let error = Introspector::new()
        .discover_server(ServerId::new("protected").unwrap(), &config)
        .await
        .map(drop)
        .unwrap_err();

    assert!(matches!(error, Error::ConnectionFailed { .. }), "{error:?}");
    assert_eq!(server.count("initialize"), 1);
}
