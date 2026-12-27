//! Acceptance tests of #787, first step: a remote server that rejects a request with an OAuth
//! challenge is reported as "sign-in required" or "insufficient scope" (FR-001), and a
//! rejection of the user's own `Authorization` header stays an ordinary error (FR-008).

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

mod sign_in_support;

use std::error::Error as _;
use std::time::Duration;

use mcp_execution_core::helper_protocol::ResultSource;
use mcp_execution_core::{Error, ServerConfig, ServerId, SignInReason, ToolName};
use mcp_execution_introspector::{CallTimeout, Introspector, ToolCall};
use sign_in_support::{Protected, RejectFrom, Rejection};

const BEARER: &str = r#"Bearer resource_metadata="http://127.0.0.1:1/.well-known/x""#;

fn id() -> ServerId {
    ServerId::new("protected").unwrap()
}

fn config(url: &str, headers: &[(&str, &str)]) -> ServerConfig {
    headers
        .iter()
        .fold(
            ServerConfig::builder().http_transport(url.to_string()),
            |builder, (name, value)| builder.header((*name).to_string(), (*value).to_string()),
        )
        .build()
        .unwrap()
}

async fn discovery_error(url: &str, headers: &[(&str, &str)]) -> Error {
    Introspector::new()
        .discover_server(id(), &config(url, headers))
        .await
        .expect_err("the server rejects discovery")
}

async fn call_error(url: &str, headers: &[(&str, &str)]) -> Error {
    let session = Introspector::new()
        .connect(id(), &config(url, headers))
        .await
        .expect("the handshake is accepted");
    let tool = ToolName::new("echo").unwrap();
    let call = ToolCall::new(&tool, serde_json::Map::new(), ResultSource::Content);
    let timeout = CallTimeout::new(Duration::from_secs(20)).unwrap();
    let error = session
        .call_tool(call, timeout)
        .await
        .expect_err("the server rejects the call");
    session.close().await;
    error
}

/// Every `Display` and `Debug` text of the chain.
fn whole_chain(error: &Error) -> String {
    let mut text = format!("{error} {error:?}");
    let mut source = error.source();
    while let Some(cause) = source {
        text = format!("{text} {cause} {cause:?}");
        source = cause.source();
    }
    text
}

fn assert_not_signed_in(error: &Error) {
    assert!(
        matches!(
            error,
            Error::SignInRequired { server, reason: SignInReason::NotSignedIn, .. }
                if *server == id()
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn discover_server_bearer_challenge_at_initialize_requires_sign_in() {
    let server = Protected::start(RejectFrom::Initialize, Rejection::unauthorized(BEARER));

    let error = discovery_error(&server.url, &[]).await;

    assert_not_signed_in(&error);
}

#[tokio::test]
async fn discover_server_bearer_challenge_on_tools_list_requires_sign_in() {
    let server = Protected::start(RejectFrom::ListTools, Rejection::unauthorized(BEARER));

    let error = discovery_error(&server.url, &[]).await;

    assert_not_signed_in(&error);
}

#[tokio::test]
async fn connect_bearer_challenge_requires_sign_in() {
    let server = Protected::start(RejectFrom::Initialize, Rejection::unauthorized(BEARER));

    let error = Introspector::new()
        .connect(id(), &config(&server.url, &[]))
        .await
        .map(drop)
        .expect_err("the server rejects the handshake");

    assert_not_signed_in(&error);
}

#[tokio::test]
async fn discover_server_bearer_challenge_on_initialized_requires_sign_in() {
    let server = Protected::start(RejectFrom::Initialized, Rejection::unauthorized(BEARER));

    let error = discovery_error(&server.url, &[]).await;

    assert_not_signed_in(&error);
    assert_eq!(server.count("notifications/initialized"), 1);
}

#[tokio::test]
async fn connect_bearer_challenge_on_initialized_requires_sign_in() {
    let server = Protected::start(RejectFrom::Initialized, Rejection::unauthorized(BEARER));

    let error = Introspector::new()
        .connect(id(), &config(&server.url, &[]))
        .await
        .map(drop)
        .expect_err("the server rejects the end of the handshake");

    assert_not_signed_in(&error);
}

#[tokio::test]
async fn insufficient_scope_on_initialized_names_the_scope() {
    let challenge = r#"Bearer error="insufficient_scope", scope="files:read""#;
    let server = Protected::start(RejectFrom::Initialized, Rejection::forbidden(challenge));

    let discovery = discovery_error(&server.url, &[]).await;
    let connection = Introspector::new()
        .connect(id(), &config(&server.url, &[]))
        .await
        .map(drop)
        .expect_err("the server rejects the end of the handshake");

    for error in [discovery, connection] {
        assert!(
            matches!(&error, Error::InsufficientScope { scope: Some(scope), .. } if scope == "files:read"),
            "{error:?}"
        );
    }
}

#[tokio::test]
async fn call_tool_bearer_challenge_requires_sign_in_and_is_sent_once() {
    let server = Protected::start(RejectFrom::CallTool, Rejection::unauthorized(BEARER));

    let error = call_error(&server.url, &[]).await;

    assert_not_signed_in(&error);
    assert_eq!(server.count("tools/call"), 1);
}

#[tokio::test]
async fn sign_in_required_display_names_the_server_and_the_header_to_set() {
    let server = Protected::start(RejectFrom::Initialize, Rejection::unauthorized(BEARER));

    // The helper pool prints `Display` alone, so it has to be complete by itself.
    let text = discovery_error(&server.url, &[]).await.to_string();

    assert!(text.to_lowercase().contains("sign-in required"), "{text}");
    assert!(text.contains("protected"), "{text}");
    assert!(text.contains("Authorization"), "{text}");
    assert!(!text.contains("auth login"), "no such command yet: {text}");
}

#[tokio::test]
async fn sign_in_required_carries_no_text_of_the_challenge() {
    let challenge = r#"Bearer realm="SENTINELrealm", error_description="SENTINELtext""#;
    let server = Protected::start(RejectFrom::Initialize, Rejection::unauthorized(challenge));

    let error = discovery_error(&server.url, &[]).await;

    assert_not_signed_in(&error);
    assert!(!whole_chain(&error).contains("SENTINEL"), "{error:?}");
}

#[tokio::test]
async fn sign_in_required_holds_nothing_of_the_url_query() {
    let server = Protected::start(RejectFrom::Initialize, Rejection::unauthorized(BEARER));
    let url = format!("{}?token=SENTINELquery", server.url);

    let error = discovery_error(&url, &[]).await;

    assert_not_signed_in(&error);
    assert!(!whole_chain(&error).contains("SENTINELquery"), "{error:?}");
}

#[tokio::test]
async fn a_header_other_than_authorization_still_requires_sign_in() {
    let server = Protected::start(RejectFrom::Initialize, Rejection::unauthorized(BEARER));

    let error = discovery_error(&server.url, &[("X-Trace", "1")]).await;

    assert_not_signed_in(&error);
}

#[tokio::test]
async fn a_rejected_authorization_header_is_a_connection_failure() {
    let server = Protected::start(RejectFrom::Initialize, Rejection::unauthorized(BEARER));

    let error = discovery_error(&server.url, &[("Authorization", "Bearer mine")]).await;

    assert!(matches!(error, Error::ConnectionFailed { .. }), "{error:?}");
    let seen = server.seen();
    assert!(!seen.is_empty());
    assert!(
        seen.iter()
            .all(|s| s.authorization.as_deref() == Some("Bearer mine")),
        "{seen:?}"
    );
}

#[tokio::test]
async fn a_rejected_authorization_header_on_a_call_is_a_connection_failure() {
    let server = Protected::start(RejectFrom::CallTool, Rejection::unauthorized(BEARER));

    let error = call_error(&server.url, &[("Authorization", "Bearer mine")]).await;

    assert!(matches!(error, Error::ConnectionFailed { .. }), "{error:?}");
    assert_eq!(server.count("tools/call"), 1);
}

#[tokio::test]
async fn a_challenge_of_another_scheme_is_a_connection_failure() {
    let server = Protected::start(
        RejectFrom::Initialize,
        Rejection::unauthorized(r#"Basic realm="files""#),
    );

    let error = discovery_error(&server.url, &[]).await;

    assert!(matches!(error, Error::ConnectionFailed { .. }), "{error:?}");
}

#[tokio::test]
async fn a_401_without_a_challenge_is_a_connection_failure() {
    let server = Protected::start(RejectFrom::Initialize, Rejection::unchallenged(401));

    let error = discovery_error(&server.url, &[]).await;

    assert!(matches!(error, Error::ConnectionFailed { .. }), "{error:?}");
}

#[tokio::test]
async fn discover_server_insufficient_scope_names_the_scope() {
    let challenge = r#"Bearer error="insufficient_scope", scope="files:read files:write""#;
    let server = Protected::start(RejectFrom::ListTools, Rejection::forbidden(challenge));

    let error = discovery_error(&server.url, &[]).await;

    assert!(
        matches!(
            &error,
            Error::InsufficientScope { server, scope: Some(scope), .. }
                if *server == id() && scope == "files:read files:write"
        ),
        "{error:?}"
    );
    let text = error.to_string();
    assert!(text.contains("protected"), "{text}");
    assert!(
        text.contains(r#"it requires: "files:read files:write""#),
        "{text}"
    );
}

#[tokio::test]
async fn call_tool_insufficient_scope_is_reported_and_sent_once() {
    let challenge = r#"Bearer error="insufficient_scope", scope="files:write""#;
    let server = Protected::start(RejectFrom::CallTool, Rejection::forbidden(challenge));

    let error = call_error(&server.url, &[]).await;

    assert!(
        matches!(&error, Error::InsufficientScope { scope: Some(scope), .. } if scope == "files:write"),
        "{error:?}"
    );
    assert_eq!(server.count("tools/call"), 1);
}

#[tokio::test]
async fn insufficient_scope_with_an_authorization_header_is_a_connection_failure() {
    let challenge = r#"Bearer error="insufficient_scope", scope="files:write""#;
    let server = Protected::start(RejectFrom::ListTools, Rejection::forbidden(challenge));

    let error = discovery_error(&server.url, &[("Authorization", "Bearer mine")]).await;

    assert!(matches!(error, Error::ConnectionFailed { .. }), "{error:?}");
}
