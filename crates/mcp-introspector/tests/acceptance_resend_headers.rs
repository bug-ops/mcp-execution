//! Acceptance tests of #904: the message sent once more is the refused one, with the same
//! headers and body, so a server answers it as it answered the first.

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use mcp_execution_core::{Error, ServerConfig, ServerId};
use mcp_execution_introspector::Introspector;
use serde_json::{Value, json};

/// One `POST` as received: its header lines, lowercased and sorted, and its body.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Post {
    headers: Vec<String>,
    body: String,
}

fn serve(stream: TcpStream, refused: &str, log: &Mutex<Vec<Post>>) {
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    let mut headers = Vec::new();
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
            break;
        }
        let line = line.trim().to_ascii_lowercase();
        if let Some(value) = line.strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
        headers.push(line);
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let message: Value = serde_json::from_slice(&body).unwrap_or_default();
    let method = message["method"].as_str().unwrap_or_default();
    if method == refused {
        headers.sort();
        let body = String::from_utf8(body).unwrap();
        log.lock().unwrap().push(Post { headers, body });
    }

    let (status, extra, reply) = if method == refused {
        (
            401,
            "www-authenticate: Basic\r\nwww-authenticate: Bearer\r\n",
            String::new(),
        )
    } else if !first.starts_with("POST") {
        (405, "", String::new())
    } else if method == "initialize" {
        let reply = json!({"jsonrpc": "2.0", "id": message["id"], "result": {
            "protocolVersion": "2025-06-18",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "strict", "version": "1"},
        }});
        (
            200,
            "content-type: application/json\r\nmcp-session-id: session-7\r\n",
            reply.to_string(),
        )
    } else {
        (202, "", String::new())
    };
    let response = format!(
        "HTTP/1.1 {status} Scripted\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{reply}",
        reply.len()
    );
    let _ = reader.into_inner().write_all(response.as_bytes());
}

/// The two sends of the refused `method`, against a server that issues a session id.
async fn sends_of(method: &'static str) -> Vec<Post> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let log = Arc::<Mutex<Vec<Post>>>::default();
    let seen = Arc::clone(&log);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let log = Arc::clone(&log);
            std::thread::spawn(move || serve(stream, method, &log));
        }
    });
    let config = ServerConfig::builder()
        .http_transport(url)
        .header("X-Api-Key".to_string(), "key-1".to_string())
        .build()
        .unwrap();

    let error = Introspector::new()
        .discover_server(ServerId::new("strict").unwrap(), &config)
        .await
        .map(drop)
        .unwrap_err();

    assert!(matches!(error, Error::SignInRequired { .. }), "{error:?}");
    seen.lock().unwrap().clone()
}

fn assert_same_twice(sends: &[Post], headers: &[&str]) {
    assert_eq!(sends.len(), 2, "{sends:?}");
    assert_eq!(sends[0], sends[1]);
    for header in headers {
        assert!(
            sends[1].headers.iter().any(|line| line.starts_with(header)),
            "{header}: {:?}",
            sends[1].headers
        );
    }
}

#[tokio::test]
async fn resend_of_initialize_repeats_headers_and_body() {
    let sends = sends_of("initialize").await;

    assert_same_twice(&sends, &["accept:", "content-type:", "x-api-key: key-1"]);
}

#[tokio::test]
async fn resend_of_tools_list_repeats_the_session_and_headers() {
    let sends = sends_of("tools/list").await;

    assert_same_twice(
        &sends,
        &[
            "accept:",
            "mcp-protocol-version:",
            "mcp-session-id: session-7",
            "x-api-key: key-1",
        ],
    );
}
