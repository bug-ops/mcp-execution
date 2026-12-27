//! Discovery fails at once, naming the cause, when the reply to its request is dropped
//! (issue #834). Stray non-JSON output on stdout is still skipped.

#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use mcp_execution_core::{Error, ResourceKind, ServerConfig, ServerId};
use mcp_execution_introspector::{Introspector, ServerInfo, ServerSkills};
use std::assert_matches;
use std::error::Error as _;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

const SERVER: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"sh","version":"1"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf 'log line on stdout\n{"level":"info","id":1,"result":"not a reply"}\n'
      printf '{"jsonrpc":"2.0","id":%s,"result":' "$id"
      cat "$0.result"
      printf '}\n' ;;
    *)
      [ -z "$id" ] || printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"no"}}\n' "$id" ;;
  esac
done
"#;

/// Writes the shell server `source` into `dir` and returns the config that runs it.
fn script_config(dir: &Path, source: &str) -> ServerConfig {
    let script = dir.join("server.sh");
    std::fs::write(&script, source).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    ServerConfig::builder()
        .command(script.to_str().unwrap().to_string())
        .discover_timeout(Duration::from_secs(60))
        .build()
        .unwrap()
}

/// Discovers a server that answers `tools/list` with `result`.
async fn discover(result: &str) -> (mcp_execution_core::Result<ServerInfo>, Duration) {
    let dir = tempfile::tempdir().unwrap();
    let config = script_config(dir.path(), SERVER);
    std::fs::write(dir.path().join("server.sh.result"), result).unwrap();

    let started = Instant::now();
    let outcome = Introspector::new()
        .discover_server(ServerId::new("sh").unwrap(), &config)
        .await;
    (outcome, started.elapsed())
}

fn tool_list(tool_body: &str) -> String {
    format!(r#"{{"tools":[{{"name":"echo",{tool_body}}}]}}"#)
}

#[tokio::test]
async fn stray_output_is_skipped() {
    let (outcome, _) = discover(&tool_list(r#""inputSchema":{"type":"object"}"#)).await;

    assert_eq!(outcome.unwrap().tools.len(), 1);
}

#[tokio::test]
async fn a_reply_nested_too_deeply_to_decode_fails_at_once() {
    let nested = format!("{}1{}", r#"{"a":"#.repeat(200), "}".repeat(200));
    let (outcome, elapsed) = discover(&tool_list(&format!(r#""inputSchema":{nested}"#))).await;

    let error = outcome.unwrap_err();
    assert_matches!(error, Error::ConnectionFailed { .. });
    let cause = error.source().unwrap().to_string();
    assert!(cause.contains("recursion limit"), "{cause}");
    assert!(elapsed < Duration::from_secs(30), "{elapsed:?}");
}

#[tokio::test]
async fn a_reply_over_the_line_cap_fails_at_once() {
    let description = "d".repeat(5 * 1024 * 1024);
    let (outcome, elapsed) = discover(&tool_list(&format!(
        r#""description":"{description}","inputSchema":{{"type":"object"}}"#
    )))
    .await;

    assert_matches!(
        outcome,
        Err(Error::ResourceLimitExceeded {
            resource: ResourceKind::ResponseLine { .. },
            ..
        })
    );
    assert!(elapsed < Duration::from_secs(30), "{elapsed:?}");
}

/// `connect` reports the dropped handshake reply like discovery does, not the transport failure
/// it causes.
#[tokio::test]
async fn a_handshake_reply_over_the_line_cap_fails_connect_with_the_cause() {
    let dir = tempfile::tempdir().unwrap();
    let config = script_config(
        dir.path(),
        "#!/bin/sh\nread -r line\nhead -c 5000000 /dev/zero | tr '\\0' d\necho\ncat >/dev/null\n",
    );

    let outcome = Introspector::new()
        .connect(ServerId::new("sh").unwrap(), &config)
        .await;

    assert_matches!(
        outcome.map(|_| ()),
        Err(Error::ResourceLimitExceeded {
            resource: ResourceKind::ResponseLine { .. },
            ..
        })
    );
}

const SKILLS_SERVER: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{},"extensions":{"io.modelcontextprotocol/skills":{}}},"serverInfo":{"name":"sh","version":"1"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"echo","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *'"method":"skills/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":' "$id"
      cat "$0.result"
      printf '}\n' ;;
  esac
done
"#;

#[tokio::test]
async fn a_dropped_skills_reply_keeps_the_tools_and_names_the_cause() {
    let dir = tempfile::tempdir().unwrap();
    let config = script_config(dir.path(), SKILLS_SERVER);
    let nested = format!("{}1{}", r#"{"a":"#.repeat(200), "}".repeat(200));
    std::fs::write(dir.path().join("server.sh.result"), nested).unwrap();

    let found = Introspector::new()
        .discover_with_skills(ServerId::new("sh").unwrap(), &config)
        .await
        .unwrap();

    assert_eq!(found.discovery.info.tools.len(), 1);
    assert_matches!(
        found.skills,
        ServerSkills::Unavailable { reason } if reason.contains("recursion limit")
    );
}
