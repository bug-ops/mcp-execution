//! Acceptance tests of count wording in command output (#731): a server with exactly one tool is
//! reported as `1 tool` by the `stats` report and by the discovery and skill log lines, and in
//! the generated `index.ts`.

#![cfg(feature = "test-fixtures")]

mod common;

use common::{Out, Sandbox, require_node, run_with_watchdog};
use serde_json::json;

/// A stdio MCP server with exactly one tool; the shared fixture server has a fixed larger set.
const ONE_TOOL_SERVER: &str = r"
const lines = require('node:readline').createInterface({ input: process.stdin });
lines.on('line', (line) => {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined) return;
  const reply = (body) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, ...body }) + '\n');
  if (method === 'initialize') {
    reply({ result: { protocolVersion: params.protocolVersion, capabilities: { tools: {} },
      serverInfo: { name: 'one', version: '1.0.0' } } });
  } else if (method === 'tools/list') {
    reply({ result: { tools: [{ name: 'only_tool', description: 'The only tool',
      inputSchema: { type: 'object' } }] } });
  } else {
    reply({ error: { code: -32601, message: 'method not found' } });
  }
});
";

fn one_tool_sandbox(test: &str) -> Option<Sandbox> {
    if !require_node(test) {
        return None;
    }
    let sb = Sandbox::new();
    let server = sb.script("one-tool.cjs", ONE_TOOL_SERVER);
    sb.write_mcp_json(&json!({
        "one": { "command": "node", "args": [server.display().to_string()] }
    }));
    Some(sb)
}

fn logged(sb: &Sandbox, args: &[&str]) -> Out {
    let out = run_with_watchdog(
        sb.command()
            .env("RUST_LOG", "info")
            .env("NO_COLOR", "1")
            .args(args),
        None,
        common::WATCHDOG,
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    out
}

/// Everything the command logged, whichever stream it went to.
fn log_of(out: &Out) -> String {
    format!("{}{}", out.stdout, out.stderr)
}

fn assert_singular(log: &str, expected: &str) {
    assert!(log.contains(expected), "missing {expected:?}: {log}");
    assert!(!log.contains("1 tools"), "{log}");
}

fn generate(sb: &Sandbox) -> Out {
    let servers = sb.servers.display().to_string();
    logged(
        sb,
        &[
            "generate",
            "--from-config",
            "one",
            "--servers-dir",
            &servers,
        ],
    )
}

fn stats(sb: &Sandbox) -> Out {
    let servers = sb.servers.display().to_string();
    logged(sb, &["stats", "one", "--servers-dir", &servers])
}

#[test]
fn generate_logs_and_writes_one_tool_in_the_singular() {
    let Some(sb) = one_tool_sandbox("generate_logs_and_writes_one_tool_in_the_singular") else {
        return;
    };

    let out = generate(&sb);

    let log = log_of(&out);
    assert_singular(&log, "Discovered 1 tool from server");
    assert_singular(&log, "Successfully discovered 1 tool");
    let index = std::fs::read_to_string(sb.servers.join("one").join("index.ts")).unwrap();
    assert_singular(&index, "This server provides 1 tool:");
}

#[test]
fn introspect_logs_one_tool_in_the_singular() {
    let Some(sb) = one_tool_sandbox("introspect_logs_one_tool_in_the_singular") else {
        return;
    };

    let out = logged(&sb, &["introspect", "--from-config", "one"]);

    assert_singular(&log_of(&out), "Successfully discovered 1 tool from server");
}

#[test]
fn stats_first_line_names_one_tool_in_the_singular() {
    let Some(sb) = one_tool_sandbox("stats_first_line_names_one_tool_in_the_singular") else {
        return;
    };
    generate(&sb);

    let out = stats(&sb);

    assert!(
        out.stdout.contains("Context cost of 'one' (1 tool)\n"),
        "{}",
        out.stdout
    );
}

#[test]
fn stats_first_line_keeps_the_plural_for_zero_and_two() {
    let Some(sb) = one_tool_sandbox("stats_first_line_keeps_the_plural_for_zero_and_two") else {
        return;
    };
    generate(&sb);
    let mut second = serde_json::Value::Null;
    sb.edit_meta("one", |meta| {
        second = meta["tools"][0].clone();
        meta["tools"] = json!([]);
    });

    let none = stats(&sb);
    assert!(none.stdout.contains("(0 tools)\n"), "{}", none.stdout);

    sb.edit_meta("one", |meta| {
        let mut first = second.clone();
        first["name"] = json!("other_tool");
        first["typescript_name"] = json!("otherTool");
        meta["tools"] = json!([second, first]);
    });

    let two = stats(&sb);
    assert!(two.stdout.contains("(2 tools)\n"), "{}", two.stdout);
}

#[test]
fn skill_logs_one_tool_in_the_singular() {
    let Some(sb) = one_tool_sandbox("skill_logs_one_tool_in_the_singular") else {
        return;
    };
    generate(&sb);
    let servers = sb.servers.display().to_string();

    let out = logged(
        &sb,
        &["skill", "--server", "one", "--servers-dir", &servers],
    );

    assert_singular(&log_of(&out), "bytes, 1 tool)");
}
