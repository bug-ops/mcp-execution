//! Acceptance tests of #904: a `Bearer` challenge outside the first readable `WWW-Authenticate`
//! line is still reported as "sign-in required" or "insufficient scope".

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

#[expect(
    dead_code,
    reason = "shared by several test crates; each uses a subset"
)]
mod refusal_support;

use std::time::Duration;

use mcp_execution_core::helper_protocol::ResultSource;
use mcp_execution_core::{Error, ServerConfig, ServerId, SignInReason, ToolName};
use mcp_execution_introspector::{CallTimeout, Introspector, ToolCall};
use refusal_support::{Reply, Scripted};

const BASIC: &[u8] = br#"Basic realm="files""#;
const BEARER: &[u8] = b"Bearer";

fn config(url: &str) -> ServerConfig {
    ServerConfig::builder()
        .http_transport(url.to_string())
        .build()
        .unwrap()
}

async fn discovery_error(config: &ServerConfig) -> Error {
    Introspector::new()
        .discover_server(ServerId::new("protected").unwrap(), config)
        .await
        .expect_err("the server rejects discovery")
}

/// A server that refuses every `rpc` request with `status` and these challenge lines.
fn refusing(rpc: &'static str, status: u16, challenges: &'static [&'static [u8]]) -> Scripted {
    Scripted::start(move |request| {
        if request.rpc == rpc {
            Reply::challenges(status, challenges)
        } else {
            Reply::normal(request)
        }
    })
}

#[tokio::test]
async fn discover_server_bearer_on_the_second_line_requires_sign_in() {
    let server = refusing("initialize", 401, &[BASIC, BEARER]);

    let error = discovery_error(&config(&server.url)).await;

    assert!(
        matches!(
            error,
            Error::SignInRequired {
                reason: SignInReason::NotSignedIn,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(server.count("initialize"), 2, "one extra send");
}

#[tokio::test]
async fn discover_server_bearer_with_latin_1_text_requires_sign_in() {
    let server = refusing("initialize", 401, &[b"Bearer realm=\"Soci\xe9t\xe9\""]);

    let error = discovery_error(&config(&server.url)).await;

    assert!(matches!(error, Error::SignInRequired { .. }), "{error:?}");
}

#[tokio::test]
async fn discover_server_insufficient_scope_on_the_second_line_names_the_scope() {
    let server = refusing(
        "tools/list",
        403,
        &[
            BASIC,
            br#"Bearer error="insufficient_scope", scope="files:read""#,
        ],
    );

    let error = discovery_error(&config(&server.url)).await;

    assert!(
        matches!(&error, Error::InsufficientScope { scope: Some(scope), .. } if scope == "files:read"),
        "{error:?}"
    );
}

#[tokio::test]
async fn connect_bearer_on_the_second_line_of_initialized_requires_sign_in() {
    let server = refusing("notifications/initialized", 401, &[BASIC, BEARER]);

    let error = Introspector::new()
        .connect(ServerId::new("protected").unwrap(), &config(&server.url))
        .await
        .map(drop)
        .expect_err("the server rejects the end of the handshake");

    assert!(matches!(error, Error::SignInRequired { .. }), "{error:?}");
}

#[tokio::test]
async fn discover_server_without_any_bearer_line_is_sent_once_more_only() {
    let server = refusing("initialize", 401, &[BASIC]);

    let error = discovery_error(&config(&server.url)).await;

    assert!(matches!(error, Error::ConnectionFailed { .. }), "{error:?}");
    assert_eq!(server.count("initialize"), 2);
}

/// Contract guard: a second `tools/call` could execute the tool twice. Passes before the change.
#[tokio::test]
async fn call_tool_ambiguous_refusal_is_never_sent_again() {
    let server = refusing("tools/call", 401, &[BASIC, BEARER]);
    let session = Introspector::new()
        .connect(ServerId::new("protected").unwrap(), &config(&server.url))
        .await
        .expect("the handshake is accepted");
    let tool = ToolName::new("echo").unwrap();
    let call = ToolCall::new(&tool, serde_json::Map::new(), ResultSource::Content);
    let timeout = CallTimeout::new(Duration::from_secs(20)).unwrap();

    session
        .call_tool(call, timeout)
        .await
        .expect_err("the server rejects the call");
    session.close().await;

    assert_eq!(server.count("tools/call"), 1);
}

#[tokio::test]
async fn discover_server_resend_answered_with_a_session_deletes_it_and_keeps_the_error() {
    let server = Scripted::start(|request| match (request.rpc.as_str(), request.earlier) {
        ("initialize", 0) => Reply::challenges(401, &[BASIC]),
        ("initialize", _) => Reply::normal(request).header("mcp-session-id", "resent-session"),
        _ => Reply::normal(request),
    });

    let error = discovery_error(&config(&server.url)).await;

    assert!(matches!(error, Error::ConnectionFailed { .. }), "{error:?}");
    assert_eq!(server.deletes(), 1, "{:?}", server.seen());
}
