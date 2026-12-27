//! A server that repeats a value it was given must not make the CLI print it (#786, ADR-786 D6).
//!
//! Requires the `test-fixtures` feature and Python 3 (the server is a script).

#![cfg(all(unix, feature = "test-fixtures"))]

mod common;
mod host;

use common::{Out, WATCHDOG, require_python, run_with_watchdog};
use host::Host;
use serde_json::json;

const SENTINEL: &str = "zzsentinel-token";

/// A stdio server that repeats `TOKEN` where `argv[1]` says: in the answer to `initialize` or to
/// `tools/list` or `skills/list`, or in the failure of a tool call. Skills are declared only for
/// `skills/list`.
const ECHOING_SERVER: &str = r#"
import json, os, sys

mode, token = sys.argv[1], os.environ["TOKEN"]
failure = {"code": -32000, "message": "bad token " + token, "data": {"seen": token}}
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message:
        continue
    method, reply = message["method"], {"jsonrpc": "2.0", "id": message["id"]}
    if method == mode:
        reply["error"] = failure
    elif method == "initialize":
        reply["result"] = {
            "protocolVersion": message["params"]["protocolVersion"],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "echoing", "version": "1"},
        }
        if mode == "skills/list":
            reply["result"]["capabilities"] |= {
                "resources": {}, "extensions": {"io.modelcontextprotocol/skills": {}}
            }
    elif method == "tools/list":
        reply["result"] = {"tools": [{"name": "t", "inputSchema": {"type": "object"}}]}
    elif mode == "tool":
        reply["result"] = {"isError": True, "content": [{"type": "text", "text": failure["message"]}]}
    else:
        reply["error"] = failure
    print(json.dumps(reply), flush=True)
"#;

fn run(mode: &str, args: &[&str]) -> Out {
    run_with_value(SENTINEL, mode, args)
}

fn run_with_value(value: &str, mode: &str, args: &[&str]) -> Out {
    let host = Host::new();
    let script = host.sb.root.join("echoing.py");
    std::fs::write(&script, ECHOING_SERVER).unwrap_or_else(|e| panic!("{e}"));
    host.user(&json!({ "demo": {
        "command": "python3",
        "args": [script.display().to_string(), mode],
        "env": { "TOKEN": "${SEC}" }
    } }));
    run_with_watchdog(
        host.command_in(&host.project)
            .arg("--verbose")
            .args(args)
            .env("SEC", value),
        None,
        WATCHDOG,
    )
}

#[test]
fn a_value_the_server_repeats_is_shown_as_its_reference() {
    if !require_python("a_value_the_server_repeats_is_shown_as_its_reference") {
        return;
    }
    let commands: [&[&str]; 4] = [
        &["server", "info", "demo"],
        &["server", "validate", "demo"],
        &["introspect", "--from-config", "demo"],
        &["generate", "--from-config", "demo"],
    ];
    let call: &[&str] = &["call", "--from-config", "demo", "--", "t", "{}"];
    let cases = commands
        .iter()
        .flat_map(|args| [("initialize", *args), ("tools/list", *args)])
        .chain([("initialize", call), ("tool", call), ("rpc", call)]);

    for (mode, args) in cases {
        let out = run(mode, args);

        assert_ne!(out.code, Some(0), "{mode} {args:?}: {}", out.stdout);
        for (stream, text) in [("stdout", &out.stdout), ("stderr", &out.stderr)] {
            assert!(!text.contains(SENTINEL), "{mode} {args:?} {stream}: {text}");
        }
    }
}

#[test]
fn the_error_of_a_call_names_the_variable() {
    if !require_python("the_error_of_a_call_names_the_variable") {
        return;
    }
    for mode in ["tool", "rpc"] {
        let out = run(mode, &["call", "--from-config", "demo", "--", "t", "{}"]);

        assert!(
            out.stderr.contains("bad token ${SEC}"),
            "{mode}: {}",
            out.stderr
        );
    }
}

#[test]
fn the_reason_of_a_failed_skill_listing_names_the_variable() {
    if !require_python("the_reason_of_a_failed_skill_listing_names_the_variable") {
        return;
    }

    let out = run(
        "skills/list",
        &["introspect", "--from-config", "demo", "--format", "json"],
    );

    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert!(out.stdout.contains("bad token ${SEC}"), "{}", out.stdout);
    for (stream, text) in [("stdout", &out.stdout), ("stderr", &out.stderr)] {
        assert!(!text.contains(SENTINEL), "{stream}: {text}");
    }
}

/// A key of several lines reaches the CLI with its line breaks and tabs turned into spaces.
#[test]
fn a_value_of_several_lines_is_shown_as_its_reference() {
    if !require_python("a_value_of_several_lines_is_shown_as_its_reference") {
        return;
    }
    let key = format!("{SENTINEL}-1\n{SENTINEL}-2\t{SENTINEL}-3\n");
    let introspect: &[&str] = &["introspect", "--from-config", "demo", "--format", "json"];
    let call: &[&str] = &["call", "--from-config", "demo", "--", "t", "{}"];

    for (mode, args) in [("skills/list", introspect), ("tool", call), ("rpc", call)] {
        let out = run_with_value(&key, mode, args);

        for (stream, text) in [("stdout", &out.stdout), ("stderr", &out.stderr)] {
            assert!(!text.contains(SENTINEL), "{mode} {stream}: {text}");
        }
        assert!(
            format!("{}{}", out.stdout, out.stderr).contains("bad token ${SEC}"),
            "{mode}: {}{}",
            out.stdout,
            out.stderr
        );
    }
}
