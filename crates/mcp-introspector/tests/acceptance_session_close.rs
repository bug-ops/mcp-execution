//! Acceptance tests of #907: discovery closes its HTTP client before it returns, so the server's
//! session is deleted and no shutdown races the end of the runtime.
//!
//! The runtime of `#[tokio::test]` has one thread, so a dropped client cannot send its `DELETE`
//! between the return of the discovery and the assertion.

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

#[expect(
    dead_code,
    reason = "shared by several test crates; each uses a subset"
)]
mod refusal_support;

use std::time::{Duration, Instant};

use mcp_execution_core::{ServerConfig, ServerId};
use mcp_execution_introspector::Introspector;
use refusal_support::{Reply, Request, Scripted};

fn with_session(request: &Request) -> Reply {
    if request.rpc == "initialize" {
        Reply::normal(request).header("mcp-session-id", "session-1")
    } else {
        Reply::normal(request)
    }
}

async fn discover(server: &Scripted) -> mcp_execution_core::Result<()> {
    let config = ServerConfig::builder()
        .http_transport(server.url.clone())
        .build()
        .unwrap();
    Introspector::new()
        .discover_server(ServerId::new("open").unwrap(), &config)
        .await
        .map(drop)
}

#[tokio::test]
async fn discover_server_deletes_the_session_before_it_returns() {
    let server = Scripted::start(with_session);

    discover(&server).await.unwrap();

    assert_eq!(server.deletes(), 1, "{:?}", server.seen());
}

#[tokio::test]
async fn discover_server_failing_listing_deletes_the_session_before_it_returns() {
    let server = Scripted::start(|request| {
        if request.rpc == "tools/list" {
            Reply::status(500)
        } else {
            with_session(request)
        }
    });

    discover(&server).await.unwrap_err();

    assert_eq!(server.deletes(), 1, "{:?}", server.seen());
}

#[tokio::test]
async fn discover_server_unanswered_session_deletion_is_bounded() {
    let server = Scripted::start(|request| {
        if request.verb == "DELETE" {
            Reply::Stall
        } else {
            with_session(request)
        }
    });
    let started = Instant::now();

    discover(&server).await.unwrap();

    assert_eq!(server.deletes(), 1, "{:?}", server.seen());
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}
