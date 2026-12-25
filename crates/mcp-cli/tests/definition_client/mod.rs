//! A client of the `helper` command that sends requests carrying a definition digest.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::{Value, json};

use crate::common::{KillOnDrop, Sandbox};

pub const OTHER_DIGEST: &str = "0000000000000000000000000000000000000000000000000000000000000000";

pub fn request(id: u64, definition: &str) -> Value {
    json!({
        "id": id, "server": "fixture", "tool": "echo", "arguments": {"n": id},
        "result": "content", "definition": definition
    })
}

pub fn inits(sb: &Sandbox) -> usize {
    sb.fixture_log().join("\n").matches("initialize").count()
}

pub struct Client {
    _child: KillOnDrop,
    stdin: ChildStdin,
    lines: Receiver<Value>,
}

impl Client {
    pub fn start(sb: &Sandbox) -> Self {
        let mut child = sb
            .command()
            .arg("helper")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn helper");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(serde_json::from_str(&line).unwrap()).is_err() {
                    break;
                }
            }
        });
        let mut client = Self {
            _child: KillOnDrop(child),
            stdin,
            lines,
        };
        assert_eq!(client.ask(&json!({"v": 1})), json!({"v": 1}));
        client
    }

    /// Writes all `requests` in one write, so they are in flight together.
    pub fn send(&mut self, requests: &[Value]) {
        let lines: Vec<String> = requests.iter().map(Value::to_string).collect();
        let text = lines.join("\n") + "\n";
        self.stdin.write_all(text.as_bytes()).unwrap();
        self.stdin.flush().unwrap();
    }

    pub fn next(&self) -> Value {
        self.lines
            .recv_timeout(Duration::from_secs(20))
            .expect("a protocol line")
    }

    pub fn ask(&mut self, line: &Value) -> Value {
        self.send(std::slice::from_ref(line));
        self.next()
    }
}

/// Two first requests with the digests `order`, then a correct one: one failure, one result,
/// exactly one server start, and the later request reuses that session.
pub fn concurrent(sb: &Sandbox, correct: &str, order: [&str; 2]) {
    let mut client = Client::start(sb);
    client.send(&[request(1, order[0]), request(2, order[1])]);
    let answers = [client.next(), client.next()];

    for answer in &answers {
        let id = answer["id"].as_u64().unwrap();
        let sent = order[usize::try_from(id - 1).unwrap()];
        if sent == correct {
            assert_eq!(answer["value"]["n"], id, "{answer}");
        } else {
            assert_eq!(answer["error"]["kind"], "call_failed", "{answer}");
        }
    }
    assert_eq!(client.ask(&request(3, correct))["value"]["n"], 3);
    assert_eq!(inits(sb), 1, "{:?}", sb.fixture_log());
}

// Each test crate uses a subset; naming every item keeps `dead_code` quiet without a suppression.
const _: () = {
    let _ = (
        OTHER_DIGEST,
        request,
        inits,
        Client::start,
        Client::send,
        Client::next,
        Client::ask,
        concurrent,
    );
};
