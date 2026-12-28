//! A scripted loopback MCP server over plain HTTP: the test decides the whole answer to every
//! request, and every request is recorded. Shared by the acceptance tests of #904, #907 and #909
//! in this crate and in the CLI.

#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

/// One request the server received.
#[derive(Debug, Clone)]
pub struct Request {
    /// `POST`, `GET` or `DELETE`.
    pub verb: String,
    /// The JSON-RPC method; empty without a body.
    pub rpc: String,
    /// The JSON-RPC id; null for a notification.
    pub id: Value,
    /// How many requests with the same verb and JSON-RPC method arrived before this one.
    pub earlier: usize,
    /// The header lines, with lowercased names.
    pub headers: Vec<(String, String)>,
}

impl Request {
    /// The value of the header `name`, given in lowercase.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header == name)
            .map(|(_, value)| value.as_str())
    }
}

/// The answer to one request.
#[derive(Debug, Clone)]
pub enum Reply {
    Send {
        status: u16,
        /// Header values are bytes, so that a test can send obsolete text.
        headers: Vec<(&'static str, Vec<u8>)>,
        body: String,
    },
    /// Nothing is ever answered.
    Stall,
}

impl Reply {
    /// An empty answer with `status`.
    pub const fn status(status: u16) -> Self {
        Self::Send {
            status,
            headers: Vec::new(),
            body: String::new(),
        }
    }

    /// This answer with one more header line.
    #[must_use]
    pub fn header(mut self, name: &'static str, value: impl Into<Vec<u8>>) -> Self {
        if let Self::Send { headers, .. } = &mut self {
            headers.push((name, value.into()));
        }
        self
    }

    /// `status` with one `WWW-Authenticate` line per challenge, in order.
    pub fn challenges(status: u16, challenges: &[&[u8]]) -> Self {
        challenges
            .iter()
            .fold(Self::status(status), |reply, challenge| {
                reply.header("www-authenticate", challenge.to_vec())
            })
    }

    /// The answer of a server without authentication that offers the one tool `echo`.
    pub fn normal(request: &Request) -> Self {
        if request.verb != "POST" {
            return Self::status(if request.verb == "DELETE" { 200 } else { 405 });
        }
        if request.id.is_null() {
            return Self::status(202);
        }
        let id = &request.id;
        let body = match request.rpc.as_str() {
            "initialize" => json!({"jsonrpc": "2.0", "id": id, "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "scripted", "version": "1"},
            }}),
            "tools/list" => json!({"jsonrpc": "2.0", "id": id, "result": {
                "tools": [{"name": "echo", "inputSchema": {"type": "object"}}],
            }}),
            "tools/call" => json!({"jsonrpc": "2.0", "id": id, "result": {
                "content": [{"type": "text", "text": "ok"}],
            }}),
            _ => json!({"jsonrpc": "2.0", "id": id, "error": {
                "code": -32601, "message": "method not found",
            }}),
        };
        Self::Send {
            status: 200,
            headers: vec![("content-type", b"application/json".to_vec())],
            body: body.to_string(),
        }
    }
}

/// The running server.
#[derive(Debug)]
pub struct Scripted {
    /// `http://127.0.0.1:<port>/mcp`
    pub url: String,
    seen: Arc<Mutex<Vec<Request>>>,
}

type Script = dyn Fn(&Request) -> Reply + Send + Sync;

impl Scripted {
    /// Starts the server; its thread lasts as long as the test process.
    pub fn start(script: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let url = format!(
            "http://{}/mcp",
            listener.local_addr().expect("local address")
        );
        let seen = Arc::<Mutex<Vec<Request>>>::default();
        let log = Arc::clone(&seen);
        let script: Arc<Script> = Arc::new(script);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (log, script) = (Arc::clone(&log), Arc::clone(&script));
                std::thread::spawn(move || serve(stream, &*script, &log));
            }
        });
        Self { url, seen }
    }

    /// Every request received so far.
    pub fn seen(&self) -> Vec<Request> {
        self.seen.lock().expect("request log").clone()
    }

    /// How many requests of the JSON-RPC method arrived.
    pub fn count(&self, rpc: &str) -> usize {
        self.seen().iter().filter(|r| r.rpc == rpc).count()
    }

    /// How many `DELETE` requests arrived.
    pub fn deletes(&self) -> usize {
        self.seen().iter().filter(|r| r.verb == "DELETE").count()
    }
}

fn serve(stream: TcpStream, script: &Script, log: &Mutex<Vec<Request>>) {
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    if reader.read_line(&mut first).unwrap_or(0) == 0 {
        return;
    }
    let verb = first.split(' ').next().unwrap_or_default().to_string();
    let mut request = Request {
        verb,
        rpc: String::new(),
        id: Value::Null,
        earlier: 0,
        headers: Vec::new(),
    };
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let header = (name.to_ascii_lowercase(), value.trim().to_string());
            request.headers.push(header);
        }
    }
    let length = request
        .header("content-length")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let message: Value = serde_json::from_slice(&body).unwrap_or_default();
    request.rpc = message["method"].as_str().unwrap_or_default().to_string();
    request.id = message["id"].clone();
    {
        let mut log = log.lock().expect("request log");
        request.earlier = log
            .iter()
            .filter(|r| r.verb == request.verb && r.rpc == request.rpc)
            .count();
        log.push(request.clone());
    }
    match script(&request) {
        Reply::Stall => std::thread::sleep(Duration::from_secs(90)),
        Reply::Send {
            status,
            headers,
            body,
        } => {
            let mut response = format!("HTTP/1.1 {status} Scripted\r\n").into_bytes();
            for (name, value) in headers {
                response.extend_from_slice(name.as_bytes());
                response.extend_from_slice(b": ");
                response.extend_from_slice(&value);
                response.extend_from_slice(b"\r\n");
            }
            response.extend_from_slice(
                format!(
                    "content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
            let _ = reader.into_inner().write_all(&response);
        }
    }
}
