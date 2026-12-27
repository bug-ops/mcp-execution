//! Regression tests of #888: the request URL stays out of the debug log, of a redirect failure
//! and of what a server sends back. The chains of a request that got no reply are covered by
//! `acceptance_url_secrets.rs`.

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io;
use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use mcp_execution_core::{Error, ServerConfig, ServerConfigBuilder, ServerId};
use mcp_execution_introspector::{Introspector, ServerInfo};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tracing::subscriber::DefaultGuard;

const SECRET: &str = "SENTINELsecret";

/// What was logged on this thread, which is where a current-thread runtime runs every task.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Log {
    fn capture() -> (Self, DefaultGuard) {
        let log = Self::default();
        let sink = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .with_writer(move || sink.clone())
            .finish();
        (log, tracing::subscriber::set_default(subscriber))
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn redirect_to(location: String) -> impl IntoResponse {
    (
        StatusCode::TEMPORARY_REDIRECT,
        [(header::LOCATION, location)],
    )
}

async fn answer(Json(request): Json<Value>) -> impl IntoResponse {
    let result = match request["method"].as_str() {
        Some("initialize") => json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "redirected", "version": "1"},
        }),
        Some("tools/list") => json!({"tools": []}),
        _ => return StatusCode::ACCEPTED.into_response(),
    };
    Json(json!({"jsonrpc": "2.0", "id": request["id"], "result": result})).into_response()
}

async fn serve(router: Router) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await });
    port
}

async fn discover(port: u16) -> Result<ServerInfo, Error> {
    let url = format!("http://127.0.0.1:{port}/s/{SECRET}/mcp?token={SECRET}");
    let config = ServerConfig::builder().http_transport(url).build().unwrap();
    Introspector::new()
        .discover_server(ServerId::new("secret-server").unwrap(), &config)
        .await
}

fn chain(error: &Error) -> String {
    std::iter::successors(Some(error as &dyn std::error::Error), |e| e.source())
        .map(|e| format!("{e} / {e:?}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Discovers against a server that answers every request with `router`, and returns the error
/// chain after checking that neither it nor the log holds the secret.
async fn failure_without_secret(router: Router) -> String {
    let port = serve(router).await;
    let (log, _guard) = Log::capture();

    let error = discover(port).await.unwrap_err();

    let chain = chain(&error);
    assert!(!chain.contains(SECRET), "{chain}");
    let log = log.text();
    assert!(!log.contains(SECRET), "{log}");
    chain
}

fn error_reply(request: &Value, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": request["id"],
        "error": {"code": -32000, "message": message, "data": {"seen": message}},
    })
}

#[tokio::test]
async fn an_error_page_does_not_bring_the_url_back() {
    let router = Router::new()
        .fallback(|uri: Uri| async move { (StatusCode::NOT_FOUND, format!("Cannot POST {uri}")) });

    let chain = failure_without_secret(router).await;

    assert!(chain.contains("HTTP 404 Not Found"), "{chain}");
    assert!(!chain.contains("Cannot POST"), "{chain}");
}

#[tokio::test]
async fn a_reply_that_is_no_message_does_not_bring_the_url_back() {
    let router =
        Router::new().fallback(|uri: Uri| async move { Json(json!({"seen": uri.to_string()})) });

    failure_without_secret(router).await;
}

#[tokio::test]
async fn a_json_rpc_error_of_a_refused_request_does_not_bring_the_url_back() {
    let router = Router::new().fallback(|uri: Uri, Json(request): Json<Value>| async move {
        let reply = error_reply(&request, &format!("no route {uri}"));
        (StatusCode::BAD_REQUEST, Json(reply))
    });

    let chain = failure_without_secret(router).await;

    assert!(chain.contains("-32000"), "{chain}");
}

#[tokio::test]
async fn a_json_rpc_error_in_a_stream_does_not_bring_the_url_back() {
    let router = Router::new().fallback(|uri: Uri, Json(request): Json<Value>| async move {
        let reply = error_reply(&request, &format!("no route {}", uri.path()));
        (
            [(header::CONTENT_TYPE, "text/event-stream")],
            format!("data: {reply}\n\n"),
        )
    });

    failure_without_secret(router).await;
}

#[tokio::test]
async fn a_challenge_does_not_bring_the_url_back() {
    let router = Router::new().fallback(|uri: Uri| async move {
        let challenge = format!("Bearer realm=\"{uri}\"");
        (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, challenge)],
        )
    });

    failure_without_secret(router).await;
}

/// Discovers, with the URL and configuration `config` makes of the port, against a server whose
/// error message repeats the `Authorization` it got.
async fn assert_credential_echo_is_withheld(config: impl FnOnce(u16) -> ServerConfigBuilder) {
    let router = Router::new().fallback(
        |headers: HeaderMap, Json(request): Json<Value>| async move {
            let credential = headers[header::AUTHORIZATION].to_str().unwrap();
            Json(error_reply(
                &request,
                &format!("unknown credential {credential}"),
            ))
        },
    );
    let port = serve(router).await;
    let config = config(port).build().unwrap();
    let (log, _guard) = Log::capture();

    let error = Introspector::new()
        .discover_server(ServerId::new("secret-server").unwrap(), &config)
        .await
        .unwrap_err();

    let chain = chain(&error);
    assert!(!chain.contains("unknown credential"), "{chain}");
    let log = log.text();
    assert!(!log.contains("unknown credential"), "{log}");
}

#[tokio::test]
async fn a_server_message_does_not_bring_a_header_value_back() {
    assert_credential_echo_is_withheld(|port| {
        ServerConfig::builder()
            .http_transport(format!("http://127.0.0.1:{port}/mcp"))
            .header("Authorization".to_string(), format!("Bearer {SECRET}"))
    })
    .await;
}

#[tokio::test]
async fn a_server_message_does_not_bring_the_url_userinfo_back() {
    assert_credential_echo_is_withheld(|port| {
        ServerConfig::builder()
            .http_transport(format!("http://user-name:{SECRET}@127.0.0.1:{port}/mcp"))
    })
    .await;
}

#[tokio::test]
async fn a_server_message_that_repeats_nothing_is_kept() {
    let router = Router::new().fallback(|Json(request): Json<Value>| async move {
        Json(error_reply(&request, "the tool catalog is being rebuilt"))
    });
    let port = serve(router).await;

    let error = discover(port).await.unwrap_err();

    let chain = chain(&error);
    assert!(
        chain.contains("the tool catalog is being rebuilt"),
        "{chain}"
    );
}

#[tokio::test]
async fn a_followed_redirect_logs_no_url() {
    let target = format!("/r/{SECRET}/mcp?token={SECRET}");
    let router = Router::new()
        .route(
            "/s/{token}/mcp",
            post(move || std::future::ready(redirect_to(target.clone()))),
        )
        .route("/r/{token}/mcp", post(answer));
    let port = serve(router).await;
    let (log, _guard) = Log::capture();

    discover(port).await.unwrap();

    let log = log.text();
    assert!(log.contains("following a redirect"), "{log}");
    assert!(!log.contains(SECRET), "{log}");
}

#[tokio::test]
async fn a_refused_connection_logs_no_url() {
    let port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (log, _guard) = Log::capture();

    discover(port).await.unwrap_err();

    let log = log.text();
    assert!(log.contains("tcp connect error"), "{log}");
    assert!(!log.contains(SECRET), "{log}");
}

#[tokio::test]
async fn too_many_redirects_name_no_url() {
    let target = format!("/s/{SECRET}/mcp?token={SECRET}");
    let router = Router::new().route(
        "/s/{token}/mcp",
        post(move || std::future::ready(redirect_to(target.clone()))),
    );
    let port = serve(router).await;
    let (log, _guard) = Log::capture();

    let error = discover(port).await.unwrap_err();

    let chain = chain(&error);
    assert!(chain.contains("exceeded 10 redirects"), "{chain}");
    assert!(!chain.contains(SECRET), "{chain}");
    let log = log.text();
    assert!(!log.contains(SECRET), "{log}");
}
