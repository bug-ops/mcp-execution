//! The library stops the whole process tree of a stdio server when discovery ends and when a
//! session is closed or dropped (#853).
//!
//! Unix only: process groups.

#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use mcp_execution_core::{ServerConfig, ServerId};
use mcp_execution_introspector::Introspector;

/// Leaves a child behind that holds none of the pipes, then serves MCP.
const SERVER: &str = r#"sleep 30 </dev/null >/dev/null 2>&1 &
echo $! > "$1"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"sh","version":"1"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[]}}\n' "$id" ;;
  esac
done
"#;

fn config(dir: &Path) -> (ServerConfig, PathBuf) {
    let script = dir.join("server.sh");
    let pid_file = dir.join("grandchild.pid");
    std::fs::write(&script, SERVER).unwrap();
    let config = ServerConfig::builder()
        .command("sh".to_string())
        .arg(script.display().to_string())
        .arg(pid_file.display().to_string())
        .build()
        .unwrap();
    (config, pid_file)
}

fn id() -> ServerId {
    ServerId::new("sh").unwrap()
}

fn kill(signal: &str, pid: &str) -> bool {
    Command::new("kill")
        .args(["-s", signal, pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// Fails, after killing it, if the recorded process is still alive after a few seconds.
fn assert_grandchild_gone(pid_file: &Path) {
    let pid = std::fs::read_to_string(pid_file)
        .unwrap()
        .trim()
        .to_string();
    let deadline = Instant::now() + Duration::from_secs(5);
    while kill("0", &pid) {
        if Instant::now() >= deadline {
            kill("KILL", &pid);
            panic!("process {pid} started by the server is still alive");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[tokio::test]
async fn discovery_leaves_no_process_of_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let (config, pid_file) = config(dir.path());

    Introspector::new()
        .discover_server(id(), &config)
        .await
        .unwrap();

    assert_grandchild_gone(&pid_file);
}

#[tokio::test]
async fn closing_a_session_stops_the_server_tree() {
    let dir = tempfile::tempdir().unwrap();
    let (config, pid_file) = config(dir.path());
    let session = Introspector::new().connect(id(), &config).await.unwrap();

    session.close().await;

    assert_grandchild_gone(&pid_file);
}

#[tokio::test]
async fn dropping_a_session_stops_the_server_tree() {
    let dir = tempfile::tempdir().unwrap();
    let (config, pid_file) = config(dir.path());
    let session = Introspector::new().connect(id(), &config).await.unwrap();

    drop(session);

    assert_grandchild_gone(&pid_file);
}
