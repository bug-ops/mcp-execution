//! The oracle process and the proptest driver shared by all operations.

mod env_name;
mod masking;
mod provenance;

#[cfg(unix)]
mod confinement;

use std::cell::RefCell;
use std::io::{BufRead as _, BufReader, Write as _};
use std::ops::Range;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use proptest::prelude::Strategy;
use proptest::test_runner::{Config, TestCaseError, TestRunner};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

struct Pipes {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

/// One oracle process answering JSON Lines.
pub struct Oracle(RefCell<Pipes>);

impl Oracle {
    /// Starts the oracle at `FORMAL_ORACLE`, or else at the path `lake build` leaves it.
    pub fn start() -> Self {
        let path = std::env::var_os("FORMAL_ORACLE").map_or_else(
            || {
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../formal/.lake/build/bin/oracle")
            },
            PathBuf::from,
        );
        let mut child = Command::new(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap_or_else(|error| panic!("cannot start {}: {error}", path.display()));
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        Self(RefCell::new(Pipes {
            child,
            stdin,
            stdout,
        }))
    }

    /// The result of `op` on `input`; panics when the oracle refuses the request.
    pub fn call(&self, op: &str, input: &Value) -> Value {
        let mut pipes = self.0.borrow_mut();
        let request = json!({"op": op, "input": input});
        writeln!(pipes.stdin, "{request}").expect("write request");
        pipes.stdin.flush().expect("flush request");
        let mut line = String::new();
        pipes.stdout.read_line(&mut line).expect("read reply");
        drop(pipes);
        let mut reply: Value =
            serde_json::from_str(&line).unwrap_or_else(|error| panic!("{op}: {error}: {line}"));
        reply.get_mut("ok").map_or_else(
            || panic!("{op}: oracle refused {request}: {line}"),
            Value::take,
        )
    }
}

impl Drop for Oracle {
    fn drop(&mut self) {
        let pipes = self.0.get_mut();
        let _ = pipes.child.kill();
        let _ = pipes.child.wait();
    }
}

/// Runs `test` on `PROPTEST_CASES` generated values and reports the shrunk counterexample.
pub fn check<S: Strategy>(strategy: &S, test: impl Fn(S::Value) -> Result<(), TestCaseError>) {
    let mut runner = TestRunner::new(Config {
        failure_persistence: None,
        ..Config::default()
    });
    if let Err(error) = runner.run(strategy, test) {
        panic!("{error}");
    }
}

/// Lowercase hex, the form of every byte string of the oracle protocol.
pub fn hex(bytes: impl AsRef<[u8]>) -> String {
    mcp_execution_core::lower_hex(bytes.as_ref())
}

/// The bytes of a hex string from an oracle reply.
pub fn unhex(value: &Value) -> Vec<u8> {
    let text = value.as_str().expect("hex string");
    text.as_bytes()
        .chunks(2)
        .map(|pair| {
            let pair = std::str::from_utf8(pair).expect("ascii");
            u8::from_str_radix(pair, 16).expect("hex digit")
        })
        .collect()
}

/// SHA-256 of a preimage the oracle returned as hex, in hex.
pub fn sha256_of(preimage: &Value) -> String {
    hex(Sha256::digest(unhex(preimage)))
}

/// The pieces of `text` whose credential ranges are `ranges`.
pub fn pieces(text: &str, ranges: Vec<Range<usize>>) -> Vec<Value> {
    let mut pieces = Vec::new();
    let mut at = 0;
    let kept = |part: &str| json!(["kept", hex(part)]);
    for range in ranges {
        if range.start > at {
            pieces.push(kept(&text[at..range.start]));
        }
        pieces.push(json!(["marker"]));
        at = range.end;
    }
    if at < text.len() {
        pieces.push(kept(&text[at..]));
    }
    pieces
}
