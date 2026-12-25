//! `--require-post-quantum` and the `requirePostQuantum` key reach the wire: the `ClientHello`
//! lists only hybrid groups, a failed handshake exits 3 without a second attempt, and the option
//! is refused where it cannot apply (#837).

#![cfg(feature = "test-fixtures")]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;

use std::io::Read as _;
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Out, SERVER, Sandbox};
use serde_json::json;

/// `X25519MLKEM768`, `SecP256r1MLKEM768` and `SecP384r1MLKEM1024`.
const HYBRID: [u16; 3] = [0x11ec, 0x11eb, 0x11ed];
const SUPPORTED_GROUPS: u16 = 0x000a;
const FLAG: &str = "--require-post-quantum";

/// Accepts connections, keeps the first record of each and then closes it.
fn recording_listener() -> (String, Arc<Mutex<Vec<Vec<u8>>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let records = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&records);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let record = read_record(&mut stream).unwrap_or_default();
            seen.lock().unwrap().push(record);
        }
    });
    (address, records)
}

/// The body of the first TLS handshake record of `stream`.
fn read_record(stream: &mut impl std::io::Read) -> Option<Vec<u8>> {
    let mut header = [0u8; 5];
    stream.read_exact(&mut header).ok()?;
    let length = u16::from_be_bytes([header[3], header[4]]);
    let mut record = Vec::new();
    stream
        .take(u64::from(length))
        .read_to_end(&mut record)
        .ok()?;
    (header[0] == 0x16 && record.len() == usize::from(length)).then_some(record)
}

/// The groups of the `supported_groups` extension of a `ClientHello` handshake message.
fn offered_groups(hello: &[u8]) -> Vec<u16> {
    let number = |at: usize| usize::from(u16::from_be_bytes([hello[at], hello[at + 1]]));
    // Handshake header, version and random; then the three variable-length fields.
    let mut at = 4 + 2 + 32;
    at += 1 + usize::from(hello[at]);
    at += 2 + number(at);
    at += 1 + usize::from(hello[at]);
    let end = at + 2 + number(at);
    at += 2;
    while at < end {
        let (kind, len) = (number(at), number(at + 2));
        if kind == usize::from(SUPPORTED_GROUPS) {
            return hello[at + 6..at + 4 + len]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_be_bytes(*pair))
                .collect();
        }
        at += 4 + len;
    }
    Vec::new()
}

/// The single strict handshake a failed command must have made.
fn assert_one_hybrid_only_attempt(out: &Out, records: &Mutex<Vec<Vec<u8>>>) {
    assert_eq!(out.code, Some(3), "{}{}", out.stdout, out.stderr);
    let records = records.lock().unwrap();
    assert_eq!(records.len(), 1, "no second attempt is allowed");
    let mut groups = offered_groups(&records[0]);
    groups.sort_unstable();
    let mut hybrid = HYBRID.to_vec();
    hybrid.sort_unstable();
    assert_eq!(groups, hybrid);
}

#[test]
fn the_flag_offers_only_hybrid_groups_and_fails_without_a_retry() {
    let sb = Sandbox::new();
    let (address, records) = recording_listener();
    let url = format!("https://{address}/mcp");

    let out = sb.cli(&["introspect", "--http", &url, FLAG]);

    assert_one_hybrid_only_attempt(&out, &records);
}

#[test]
fn the_mcp_json_key_offers_only_hybrid_groups() {
    let sb = Sandbox::new();
    let (address, records) = recording_listener();
    sb.write_mcp_json(&json!({ "strict": {
        "type": "http",
        "url": format!("https://{address}/mcp"),
        "requirePostQuantum": true,
    }}));

    let out = sb.cli(&["generate", "--from-config", "strict"]);

    assert_one_hybrid_only_attempt(&out, &records);
}

/// Regression guard: already holds.
#[test]
fn without_the_flag_classical_groups_are_still_offered() {
    let sb = Sandbox::new();
    let (address, records) = recording_listener();
    let url = format!("https://{address}/mcp");

    let _ = sb.cli(&["introspect", "--http", &url]);

    let records = records.lock().unwrap();
    let groups = offered_groups(&records[0]);
    assert_eq!(groups.first(), Some(&HYBRID[0]), "{groups:04x?}");
    assert!(
        groups.iter().any(|group| !HYBRID.contains(group)),
        "{groups:04x?}"
    );
}

#[test]
fn the_flag_with_a_plain_http_url_exits_2_without_connecting() {
    let sb = Sandbox::new();
    let (address, records) = recording_listener();
    let url = format!("http://{address}/mcp");

    let out = sb.cli(&["introspect", "--http", &url, FLAG]);

    assert_eq!(out.code, Some(2), "{}", out.stderr);
    assert!(
        !out.stderr.contains("unexpected argument"),
        "{}",
        out.stderr
    );
    assert!(records.lock().unwrap().is_empty());
}

#[test]
fn the_flag_is_refused_with_a_server_command_and_with_from_config() {
    let sb = Sandbox::new();
    for args in [
        vec!["introspect", "some-server", FLAG],
        vec!["generate", "--from-config", SERVER, FLAG],
    ] {
        let out = sb.cli(&args);
        assert_eq!(out.code, Some(2), "{args:?}: {}", out.stderr);
        assert!(
            out.stderr.contains("cannot be used with") || out.stderr.contains("required"),
            "{args:?}: {}",
            out.stderr
        );
    }
}

#[test]
fn the_key_on_a_stdio_entry_is_an_entry_error() {
    let sb = Sandbox::new();
    let mut entry = sb.fixture_entry();
    entry["requirePostQuantum"] = json!(true);
    sb.write_mcp_json(&json!({ SERVER: entry }));

    let out = sb.cli(&["generate", "--from-config", SERVER]);

    assert_ne!(out.code, Some(0), "{}", out.stdout);
    assert!(out.stderr.contains("requirePostQuantum"), "{}", out.stderr);
}

#[test]
fn the_sse_flag_with_a_plain_http_url_exits_2() {
    let sb = Sandbox::new();
    let (address, records) = recording_listener();

    let out = sb.cli(&[
        "introspect",
        "--sse",
        &format!("http://{address}/mcp"),
        "--require-post-quantum",
    ]);

    assert_eq!(out.code, Some(2), "{}", out.stderr);
    assert!(
        !out.stderr.contains("unexpected argument"),
        "{}",
        out.stderr
    );
    assert!(records.lock().unwrap().is_empty());
}

#[test]
fn a_strict_entry_with_a_plain_http_url_never_connects() {
    let sb = Sandbox::new();
    let (address, records) = recording_listener();
    sb.write_mcp_json(&json!({ "strict": {
        "type": "sse",
        "url": format!("http://{address}/mcp"),
        "requirePostQuantum": true,
    }}));

    for args in [
        vec!["generate", "--from-config", "strict"],
        vec!["server", "validate", "strict"],
    ] {
        let out = sb.cli(&args);
        assert_ne!(out.code, Some(0), "{args:?}: {}", out.stdout);
    }
    assert!(records.lock().unwrap().is_empty());
}

/// Regression guard: already holds.
#[test]
fn the_default_entry_still_reaches_a_plain_http_server() {
    let sb = Sandbox::new();
    let (_server, url) = common::spawn_http_fixture(None);
    sb.write_mcp_json(&json!({ "plain": {
        "type": "http", "url": url, "requirePostQuantum": false,
    }}));

    let out = sb.cli(&["generate", "--from-config", "plain"]);

    assert_eq!(out.code, Some(0), "{}", out.stderr);
}
