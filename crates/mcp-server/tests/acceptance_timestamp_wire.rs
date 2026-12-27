//! Acceptance tests of the `chrono` to `jiff` replacement (#734) on the server surface: the
//! result schemas stay as they were and timestamps are written as RFC 3339 with `Z`, without
//! trailing zeros in the fraction.
//!
//! The tests assert on JSON only, so they compile with either date library.

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use mcp_execution_server::types::{GeneratedServerInfo, IntrospectServerResult};
use serde_json::{Value, json};

fn required(schema: &Value) -> Vec<&str> {
    schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect()
}

#[test]
fn expires_at_schema_is_a_required_date_time_string() {
    let schema = serde_json::to_value(schemars::schema_for!(IntrospectServerResult)).unwrap();

    let property = &schema["properties"]["expires_at"];

    assert_eq!(property["type"], "string", "{property}");
    assert_eq!(property["format"], "date-time", "{property}");
    assert!(required(&schema).contains(&"expires_at"), "{schema}");
}

#[test]
fn generated_at_schema_is_an_optional_nullable_date_time() {
    let schema = serde_json::to_value(schemars::schema_for!(GeneratedServerInfo)).unwrap();

    let property = &schema["properties"]["generated_at"];

    assert_eq!(property["type"], json!(["string", "null"]), "{property}");
    assert_eq!(property["format"], "date-time", "{property}");
    assert!(!required(&schema).contains(&"generated_at"), "{schema}");
}

#[test]
fn generated_server_info_rewrites_a_padded_fraction_without_trailing_zeros() {
    let loaded: GeneratedServerInfo = serde_json::from_value(json!({
        "id": "github", "tool_count": 1,
        "generated_at": "2026-11-29T10:00:00.500Z", "output_dir": "d",
    }))
    .unwrap();

    let saved = serde_json::to_value(loaded).unwrap();

    assert_eq!(saved["generated_at"], "2026-11-29T10:00:00.5Z");
}

mod listing {
    #![expect(
        clippy::expect_used,
        reason = "test, bench and example code may panic on failure"
    )]

    use super::{Value, json};
    use mcp_execution_core::metadata::{
        METADATA_FILE_NAME, METADATA_SCHEMA_VERSION, ServerMetadata,
    };
    use mcp_execution_core::provenance::{ConfigFingerprint, GenerationProvenance, ToolDigest};
    use mcp_execution_core::{ServerConfig, ServerId};
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"acceptance","version":"0.0.0"}}}"#;
    const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    const CALL: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_generated_servers","arguments":{}}}"#;

    fn list_generated_servers(home: &Path) -> Value {
        let mut child = Command::new(env!("CARGO_BIN_EXE_mcp-execution-server"))
            .env("HOME", home)
            .env_remove("CLAUDE_CONFIG_DIR")
            .env("USERPROFILE", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn mcp-execution-server");

        let mut stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(message) = serde_json::from_str::<Value>(&line)
                    && message["id"] == 2
                {
                    let _ = tx.send(message);
                    return;
                }
            }
        });
        for line in [INITIALIZE, INITIALIZED, CALL] {
            writeln!(stdin, "{line}").expect("write request");
        }
        stdin.flush().expect("flush");

        let response = rx.recv_timeout(Duration::from_secs(30));
        let _ = child.kill();
        let _ = child.wait();
        let response = response.expect("a response to the tool call");
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        serde_json::from_str(text).expect("listing JSON")
    }

    #[test]
    fn list_generated_servers_writes_the_recorded_time_without_trailing_zeros() {
        let home = tempfile::tempdir().unwrap();
        let server = home.path().join(".claude").join("servers").join("github");
        std::fs::create_dir_all(&server).unwrap();
        std::fs::write(server.join("tool.ts"), "export {};\n").unwrap();
        let config = ServerConfig::builder()
            .command("docker".to_string())
            .build()
            .unwrap();
        let metadata = ServerMetadata::new(
            METADATA_SCHEMA_VERSION,
            ServerId::new("github").unwrap(),
            "GitHub".to_string(),
            "1.0.0".to_string(),
            vec![],
            GenerationProvenance::new(
                "2026-01-02T03:04:05.500Z".parse().unwrap(),
                ConfigFingerprint::compute(&config),
                ToolDigest::compute(&[]),
            ),
        );
        std::fs::write(
            server.join(METADATA_FILE_NAME),
            serde_json::to_string(&metadata).unwrap(),
        )
        .unwrap();

        let listing = list_generated_servers(home.path());

        assert_eq!(
            listing["servers"][0]["generated_at"],
            json!("2026-01-02T03:04:05.5Z"),
            "{listing}"
        );
    }
}
