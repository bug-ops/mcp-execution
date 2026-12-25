//! Shared setup of the call-time definition check tests (#786): a package whose server definition
//! can be edited afterwards, and a wrapper that records every process start.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::common::{FIXTURE_BIN, Out, Sandbox, WATCHDOG, run_with_watchdog};

/// The command every mismatch message must give.
pub const GENERATE_HINT: &str = "generate --from-config fixture";

/// File that gains one line per process started from [`started_entry`].
pub fn started_file(sb: &Sandbox) -> PathBuf {
    sb.root.join("started")
}

pub fn starts(sb: &Sandbox) -> usize {
    std::fs::read_to_string(started_file(sb)).map_or(0, |s| s.lines().count())
}

/// A stdio entry that records its start and then runs the fixture; `package` stands for the
/// package name in `npx <package>`.
pub fn started_entry(sb: &Sandbox, package: &str) -> Value {
    let script = sb.root.join("start.sh");
    std::fs::write(
        &script,
        format!(
            "echo started >> '{}'\nexec '{FIXTURE_BIN}'\n",
            started_file(sb).display()
        ),
    )
    .unwrap();
    json!({
        "command": "/bin/sh",
        "args": [script.display().to_string(), package],
        "env": { "MCP_FIXTURE_LOG": sb.log.display().to_string() }
    })
}

pub fn register(sb: &Sandbox, entry: &Value) {
    sb.write_mcp_json(&json!({ "fixture": entry }));
}

/// A sandbox whose package was generated from `npx pkg-a`, and then redefined as `pkg-b`.
pub fn redefined() -> Sandbox {
    let sb = Sandbox::new();
    register(&sb, &started_entry(&sb, "pkg-a"));
    sb.generate();
    register(&sb, &started_entry(&sb, "pkg-b"));
    let _ = std::fs::remove_file(started_file(&sb));
    sb.clear_fixture_log();
    sb
}

pub fn call_echo(sb: &Sandbox, extra: &[&str]) -> Out {
    let mut args = vec!["call", "--from-config", "fixture"];
    args.extend_from_slice(extra);
    args.extend(["--", "echo", r#"{"a":1}"#]);
    sb.cli(&args)
}

/// Runs a generated tool file directly with `node`, outside `run`.
pub fn node_tool(sb: &Sandbox, servers_dir: &Path) -> Out {
    let mut cmd = sb.command_for("node");
    cmd.arg(servers_dir.join("fixture").join("echo.ts"))
        .arg(r#"{"a":1}"#);
    run_with_watchdog(&mut cmd, None, WATCHDOG)
}

pub fn run_echo(sb: &Sandbox) -> Out {
    let script = sb.script(
        "echo.ts",
        "import { echo } from 'mcp:fixture';\n\
         try { console.log('OK=' + JSON.stringify(await echo({ a: 1 }))); }\n\
         catch (e: any) { console.log('KIND=' + e.kind + ' ' + e.message); }\n",
    );
    sb.run_script(&script, &[])
}

pub fn meta_text(servers_dir: &Path) -> String {
    std::fs::read_to_string(servers_dir.join("fixture").join("_meta.json")).unwrap()
}

/// The recorded definition digest; fails when `generate` recorded none.
pub fn recorded_definition(sb: &Sandbox) -> String {
    let meta: Value = serde_json::from_str(&meta_text(&sb.servers)).unwrap();
    meta["provenance"]["definition"]
        .as_str()
        .expect("_meta.json records provenance.definition")
        .to_string()
}

/// Turns the package into one that recorded no definition.
pub fn forget_definition(sb: &Sandbox) {
    let _ = recorded_definition(sb);
    sb.edit_meta("fixture", |meta| {
        meta["provenance"]
            .as_object_mut()
            .unwrap()
            .remove("definition");
    });
}

// Each test crate uses a subset; naming every item keeps `dead_code` quiet without a suppression.
const _: () = {
    let _ = (
        GENERATE_HINT,
        started_file,
        starts,
        started_entry,
        register,
        redefined,
        call_echo,
        node_tool,
        run_echo,
        meta_text,
        recorded_definition,
        forget_definition,
    );
};
