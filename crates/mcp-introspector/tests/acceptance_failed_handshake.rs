//! Acceptance tests of #926: a handshake that fails after the server assigned a session deletes
//! that session once, within a bound, and reports the same error as before.

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

#[expect(
    dead_code,
    reason = "shared by several test crates; each uses a subset"
)]
mod refusal_support;

use std::assert_matches;
use std::time::{Duration, Instant};

use mcp_execution_core::{Error, ServerConfig, ServerId};
use mcp_execution_introspector::Introspector;
use refusal_support::{Reply, Request, Scripted};

const SESSION: &str = "session-926";

fn with_session(request: &Request) -> Reply {
    if request.rpc == "initialize" {
        Reply::normal(request).header("mcp-session-id", SESSION)
    } else {
        Reply::normal(request)
    }
}

async fn discover(server: &Scripted) -> mcp_execution_core::Result<()> {
    let config = ServerConfig::builder()
        .http_transport(server.url.clone())
        .connect_timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    Introspector::new()
        .discover_server(ServerId::new("broken").unwrap(), &config)
        .await
        .map(drop)
}

fn deleted_sessions(server: &Scripted) -> Vec<Option<String>> {
    server
        .seen()
        .iter()
        .filter(|request| request.verb == "DELETE")
        .map(|request| request.header("mcp-session-id").map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn failed_handshake_deletes_the_assigned_session_once() {
    let server = Scripted::start(|request| {
        if request.rpc == "notifications/initialized" {
            Reply::status(500)
        } else {
            with_session(request)
        }
    });

    let error = discover(&server).await.unwrap_err();

    assert_matches!(error, Error::ConnectionFailed { .. });
    assert_eq!(
        deleted_sessions(&server),
        [Some(SESSION.to_owned())],
        "{:?}",
        server.seen()
    );
}

#[tokio::test]
async fn timed_out_handshake_deletes_the_assigned_session_once() {
    let server = Scripted::start(|request| {
        if request.rpc == "notifications/initialized" {
            Reply::Stall
        } else {
            with_session(request)
        }
    });

    let error = discover(&server).await.unwrap_err();

    assert_matches!(error, Error::Timeout { .. });
    assert_eq!(deleted_sessions(&server), [Some(SESSION.to_owned())]);
}

#[tokio::test]
async fn failed_handshake_with_an_unanswered_deletion_is_bounded() {
    let server = Scripted::start(|request| {
        if request.rpc == "notifications/initialized" {
            Reply::status(500)
        } else if request.verb == "DELETE" {
            Reply::Stall
        } else {
            with_session(request)
        }
    });
    let started = Instant::now();

    let error = discover(&server).await.unwrap_err();

    assert_matches!(error, Error::ConnectionFailed { .. });
    assert_eq!(server.deletes(), 1, "{:?}", server.seen());
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn failed_handshake_without_a_session_sends_no_deletion() {
    let server = Scripted::start(|request| {
        if request.rpc == "notifications/initialized" {
            Reply::status(500)
        } else {
            Reply::normal(request)
        }
    });

    discover(&server).await.unwrap_err();

    assert_eq!(server.deletes(), 0, "{:?}", server.seen());
}
