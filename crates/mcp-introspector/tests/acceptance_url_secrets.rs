//! Acceptance tests of #888: no `Display` or `Debug` of a returned error chain holds the request
//! URL, and neither does the debug log of a redirect.

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use mcp_execution_core::{ServerConfig, ServerId};
use mcp_execution_introspector::Introspector;

const SECRET: &str = "SENTINELsecret";

#[derive(Clone, Copy)]
enum OnToolsList {
    Drop,
    Hang,
    CutStream,
}

fn request(stream: &mut TcpStream) -> String {
    let mut seen = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let n = stream.read(&mut chunk).unwrap_or(0);
        seen.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&seen).into_owned();
        let complete = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
            let length = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|v| v.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            body.len() >= length
        });
        if n == 0 || complete {
            return text;
        }
    }
}

fn json_response(stream: &mut TcpStream, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn answer(mut stream: TcpStream, on_tools_list: OnToolsList) {
    let text = request(&mut stream);
    let body: serde_json::Value = text
        .split_once("\r\n\r\n")
        .and_then(|(_, body)| serde_json::from_str(body).ok())
        .unwrap_or_default();
    let id = body["id"].clone();
    match body["method"].as_str() {
        Some("initialize") => json_response(
            &mut stream,
            &serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "raw", "version": "1"}
            }})
            .to_string(),
        ),
        Some("tools/list") => match on_tools_list {
            OnToolsList::Drop => {}
            OnToolsList::Hang => std::thread::sleep(Duration::from_secs(20)),
            OnToolsList::CutStream => {
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n40\r\ndata: {",
                );
            }
        },
        Some(_) if !id.is_null() => json_response(
            &mut stream,
            &serde_json::json!({"jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": "method not found"}})
            .to_string(),
        ),
        _ => {
            let _ = stream.write_all(
                b"HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
        }
    }
}

fn serve(on_tools_list: OnToolsList) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || answer(stream, on_tools_list));
        }
    });
    port
}

async fn assert_chain_holds_no_secret(port: u16) {
    let url = format!("http://127.0.0.1:{port}/s/{SECRET}/mcp?token={SECRET}");
    let config = ServerConfig::builder()
        .http_transport(url)
        .connect_timeout(Duration::from_secs(3))
        .discover_timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let error = Introspector::new()
        .discover_server(ServerId::new("secret-server").unwrap(), &config)
        .await
        .unwrap_err();

    let mut current: Option<&dyn std::error::Error> = Some(&error);
    while let Some(error) = current {
        let shown = format!("{error} / {error:?}");
        assert!(!shown.contains(SECRET), "{shown}");
        current = error.source();
    }
    assert!(error.to_string().contains("secret-server"), "{error}");
}

#[tokio::test]
async fn a_refused_connection_names_no_url() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();

    assert_chain_holds_no_secret(port).await;
}

#[tokio::test]
async fn a_connection_dropped_after_the_handshake_names_no_url() {
    assert_chain_holds_no_secret(serve(OnToolsList::Drop)).await;
}

#[tokio::test]
async fn a_timeout_names_no_url() {
    assert_chain_holds_no_secret(serve(OnToolsList::Hang)).await;
}

#[tokio::test]
async fn a_stream_cut_in_the_middle_names_no_url() {
    assert_chain_holds_no_secret(serve(OnToolsList::CutStream)).await;
}
