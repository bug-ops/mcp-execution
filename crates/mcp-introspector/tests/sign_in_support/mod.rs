//! A loopback MCP server over plain HTTP that rejects from a chosen request on, shared by the
//! sign-in acceptance tests of this crate and of the CLI.

#![expect(
    dead_code,
    reason = "shared by several test crates; each uses a subset"
)]
#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

/// The first request the server rejects. A request before it is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectFrom {
    Initialize,
    /// The `notifications/initialized` that ends the handshake.
    Initialized,
    ListTools,
    CallTool,
}

/// What a rejected request is answered with.
#[derive(Debug, Clone)]
pub struct Rejection {
    status: u16,
    challenge: Option<String>,
}

impl Rejection {
    /// 401 with `challenge` as `WWW-Authenticate`.
    pub fn unauthorized(challenge: &str) -> Self {
        Self {
            status: 401,
            challenge: Some(challenge.to_string()),
        }
    }

    /// 403 with `challenge` as `WWW-Authenticate`.
    pub fn forbidden(challenge: &str) -> Self {
        Self {
            status: 403,
            challenge: Some(challenge.to_string()),
        }
    }

    /// `status` without a challenge.
    pub const fn unchallenged(status: u16) -> Self {
        Self {
            status,
            challenge: None,
        }
    }
}

/// One request the server received.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub authorization: Option<String>,
}

/// The running server.
#[derive(Debug)]
pub struct Protected {
    /// `http://127.0.0.1:<port>/mcp`
    pub url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Protected {
    /// Starts the server; its thread lasts as long as the test process.
    pub fn start(from: RejectFrom, rejection: Rejection) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let url = format!(
            "http://{}/mcp",
            listener.local_addr().expect("local address")
        );
        let seen = Arc::<Mutex<Vec<Seen>>>::default();
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (log, rejection) = (Arc::clone(&log), rejection.clone());
                std::thread::spawn(move || serve(stream, from, &rejection, &log));
            }
        });
        Self { url, seen }
    }

    /// Every request received so far.
    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().expect("request log").clone()
    }

    /// How many requests of the JSON-RPC `method` arrived.
    pub fn count(&self, method: &str) -> usize {
        self.seen().iter().filter(|s| s.method == method).count()
    }

    /// The URL with `user_info` (`name:password`) before the host.
    pub fn url_with_user_info(&self, user_info: &str) -> String {
        self.url.replacen("://", &format!("://{user_info}@"), 1)
    }
}

fn serve(stream: TcpStream, from: RejectFrom, rejection: &Rejection, log: &Mutex<Vec<Seen>>) {
    let mut reader = BufReader::new(stream);
    let mut length = 0;
    let mut authorization = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            } else if name.eq_ignore_ascii_case("authorization") {
                authorization = Some(value.trim().to_string());
            }
        }
    }
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let method = request["method"].as_str().unwrap_or_default().to_string();
    log.lock().expect("request log").push(Seen {
        method: method.clone(),
        authorization,
    });

    let rejected = match from {
        RejectFrom::Initialize => true,
        RejectFrom::Initialized => method == "notifications/initialized",
        RejectFrom::ListTools => method == "tools/list",
        RejectFrom::CallTool => method == "tools/call",
    };
    let response = if rejected {
        let challenge = rejection
            .challenge
            .as_ref()
            .map_or_default(|c| format!("www-authenticate: {c}\r\n"));
        format!(
            "HTTP/1.1 {} Rejected\r\n{challenge}content-length: 0\r\nconnection: close\r\n\r\n",
            rejection.status
        )
    } else {
        answer(&method, &request["id"])
    };
    let _ = reader.into_inner().write_all(response.as_bytes());
}

fn answer(method: &str, id: &Value) -> String {
    if id.is_null() {
        return "HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            .to_string();
    }
    let reply = match method {
        "initialize" => json!({"jsonrpc": "2.0", "id": id, "result": {
            "protocolVersion": "2025-06-18",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "protected", "version": "1"},
        }}),
        "tools/list" => json!({"jsonrpc": "2.0", "id": id, "result": {
            "tools": [{"name": "echo", "inputSchema": {"type": "object"}}],
        }}),
        _ => json!({"jsonrpc": "2.0", "id": id, "error": {
            "code": -32601, "message": "method not found",
        }}),
    }
    .to_string();
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n{reply}",
        reply.len()
    )
}
