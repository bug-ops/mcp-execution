//! `kill_spawned_processes` stops every live server tree and refuses later spawns (#853, #855).
//! The registry is process-wide, so this file holds one test.
//!
//! Unix only: process groups.

#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use mcp_execution_core::{ServerConfig, ServerId};
use mcp_execution_introspector::{Introspector, kill_spawned_processes};

const SERVER: &str = r#"sleep 30 </dev/null >/dev/null 2>&1 &
echo $! > "$1"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"sh","version":"1"}}}\n' "$id" ;;
  esac
done
"#;

fn alive(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[tokio::test]
async fn kill_spawned_processes_stops_live_trees_and_refuses_new_ones() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("server.sh");
    let pid_file = dir.path().join("grandchild.pid");
    std::fs::write(&script, SERVER).unwrap();
    let config = ServerConfig::builder()
        .command("sh".to_string())
        .arg(script.display().to_string())
        .arg(pid_file.display().to_string())
        .build()
        .unwrap();
    let id = ServerId::new("sh").unwrap();
    let session = Introspector::new()
        .connect(id.clone(), &config)
        .await
        .unwrap();
    let pid = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .to_string();
    assert!(alive(&pid));

    kill_spawned_processes();
    kill_spawned_processes();

    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(&pid) {
        assert!(Instant::now() < deadline, "process {pid} survived");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(Introspector::new().connect(id, &config).await.is_err());
    drop(session);
}
