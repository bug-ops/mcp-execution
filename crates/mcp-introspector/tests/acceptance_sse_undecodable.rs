//! A reply in an SSE stream that does not decode fails its request at once and names the cause,
//! while other undecodable events are still skipped (#838). The client built by this project
//! keeps the redirect rules of the default one.

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::assert_matches;
use std::convert::Infallible;
use std::error::Error as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures_util::StreamExt as _;
use mcp_execution_core::helper_protocol::ResultSource;
use mcp_execution_core::{ServerConfig, ServerId, ToolName};
use mcp_execution_introspector::{CallTimeout, Introspector, ToolCall, ToolCallOutcome};
use serde_json::{Value, json};
use tokio::net::TcpListener;

/// What the server streams before and instead of a good `tools/list` reply.
#[derive(Clone, Copy)]
enum List {
    Truncated,
    TruncatedNotificationThenReply,
    NoiseThenReply,
}

/// An SSE response of `events` that is then kept open.
fn sse(events: &[String]) -> Response {
    let text = format!("{}\n\n", events.join("\n\n"));
    let stream = futures_util::stream::iter([Ok::<_, Infallible>(Bytes::from(text))])
        .chain(futures_util::stream::pending());
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(stream),
    )
        .into_response()
}

fn data(message: &str) -> String {
    format!("data: {message}")
}

fn reply(id: &Value, result: &Value) -> String {
    data(&json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string())
}

fn truncated_reply(id: &Value) -> String {
    data(&format!(
        r#"{{"jsonrpc":"2.0","id":{id},"result":{{"tools":"not-a-list""#
    ))
}

fn answer(list: List, request: &Value) -> Response {
    let id = &request["id"];
    let tools = json!({"tools": [{"name": "echo", "inputSchema": {"type": "object"}}]});
    match request["method"].as_str() {
        Some("initialize") => (
            [(header::CONTENT_TYPE, "application/json")],
            json!({"jsonrpc": "2.0", "id": id, "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "sse", "version": "1"},
            }})
            .to_string(),
        )
            .into_response(),
        Some("tools/list") => match list {
            List::Truncated => sse(&[truncated_reply(id)]),
            List::TruncatedNotificationThenReply => sse(&[
                data(r#"{"jsonrpc":"2.0","method":"notifications/message","params":{"error":"x""#),
                reply(id, &tools),
            ]),
            List::NoiseThenReply => sse(&[
                ": comment".to_string(),
                "event: ping\ndata: ping".to_string(),
                data("not json at all"),
                data(r#"{"level":"info"}"#),
                reply(id, &tools),
            ]),
        },
        Some("tools/call") if request["params"]["name"] == "broken" => sse(&[truncated_reply(id)]),
        Some("tools/call") => sse(&[reply(
            id,
            &json!({"content": [{"type": "text", "text": "ok"}]}),
        )]),
        _ => StatusCode::ACCEPTED.into_response(),
    }
}

async fn serve(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    url
}

async fn mcp_server(list: List) -> String {
    let handler =
        move |body: String| async move { answer(list, &serde_json::from_str(&body).unwrap()) };
    format!(
        "{}/mcp",
        serve(Router::new().route("/mcp", post(handler))).await
    )
}

fn config(url: String) -> ServerConfig {
    ServerConfig::builder()
        .http_transport(url)
        .connect_timeout(Duration::from_secs(5))
        .discover_timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

fn id() -> ServerId {
    ServerId::new("sse").unwrap()
}

fn chain(error: &mcp_execution_core::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

#[tokio::test]
async fn a_truncated_reply_fails_discovery_at_once_and_names_the_cause() {
    let config = config(mcp_server(List::Truncated).await);
    let started = Instant::now();

    let error = Introspector::new()
        .discover_server(id(), &config)
        .await
        .unwrap_err();

    assert!(started.elapsed() < Duration::from_secs(2), "{error}");
    let text = chain(&error);
    assert!(text.contains("could not be decoded"), "{text}");
}

#[tokio::test]
async fn a_truncated_tool_reply_is_an_rpc_error_and_the_session_goes_on() {
    let session = Introspector::new()
        .connect(id(), &config(mcp_server(List::NoiseThenReply).await))
        .await
        .unwrap();
    let timeout = CallTimeout::new(Duration::from_secs(5)).unwrap();
    let call = |tool| ToolCall::new(tool, serde_json::Map::new(), ResultSource::Content);
    let (broken, echo) = (
        ToolName::new("broken").unwrap(),
        ToolName::new("echo").unwrap(),
    );

    let failed = session.call_tool(call(&broken), timeout).await;
    let next = session.call_tool(call(&echo), timeout).await;

    assert_matches!(
        failed,
        Ok(ToolCallOutcome::RpcError { code: Some(-32700), server_text: Some(text) })
            if text.text.contains("could not be decoded")
    );
    assert_matches!(next, Ok(ToolCallOutcome::Value(_)));
}

/// Regression guard: already holds.
#[tokio::test]
async fn a_truncated_notification_with_a_nested_error_fails_nothing() {
    let config = config(mcp_server(List::TruncatedNotificationThenReply).await);

    let info = Introspector::new()
        .discover_server(id(), &config)
        .await
        .unwrap();

    assert_eq!(info.tools.len(), 1);
}

/// A server that redirects `/start` with `status`, and a counter of requests at the target.
async fn redirecting(status: StatusCode, cross_origin: bool) -> (String, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&hits);
    let target = post(move |body: String| {
        counted.fetch_add(1, Ordering::SeqCst);
        async move { answer(List::NoiseThenReply, &serde_json::from_str(&body).unwrap()) }
    });
    let location = if cross_origin {
        format!(
            "{}/mcp",
            serve(Router::new().route("/mcp", target.clone())).await
        )
    } else {
        "/mcp".to_string()
    };
    let start = post(move || async move { (status, [(header::LOCATION, location)]) });
    let url = serve(Router::new().route("/start", start).route("/mcp", target)).await;
    (format!("{url}/start"), hits)
}

/// Regression guard of the default client's rules: already holds.
#[tokio::test]
async fn only_same_origin_307_and_308_redirects_are_followed() {
    for status in [
        StatusCode::TEMPORARY_REDIRECT,
        StatusCode::PERMANENT_REDIRECT,
    ] {
        let (url, _hits) = redirecting(status, false).await;
        let info = Introspector::new()
            .discover_server(id(), &config(url))
            .await;
        assert!(info.is_ok(), "{status}: {info:?}");
    }
    for (status, cross_origin) in [
        (StatusCode::TEMPORARY_REDIRECT, true),
        (StatusCode::MOVED_PERMANENTLY, false),
        (StatusCode::FOUND, false),
        (StatusCode::SEE_OTHER, false),
    ] {
        let (url, hits) = redirecting(status, cross_origin).await;
        let result = Introspector::new()
            .discover_server(id(), &config(url))
            .await;
        assert!(result.is_err(), "{status}");
        assert_eq!(hits.load(Ordering::SeqCst), 0, "{status}");
    }
}
