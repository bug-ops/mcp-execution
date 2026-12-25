//! Renders a package for a server id and records the `definition` of each request its bridge sends.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use mcp_execution_codegen::package::PackageGenerator;
use mcp_execution_core::ServerId;
use serde_json::{Value, json};

use crate::support::{compile_and_run_bridge_harness, create_test_server_info, test_config};

/// A helper channel that answers each request with its own `definition` field, or `null`.
const CHANNEL: &str = r"
const { Duplex } = require('node:stream');
let buffered = '';
const channel = new Duplex({
  read() {},
  write(chunk, _encoding, callback) {
    buffered += chunk.toString('utf8');
    const lines = buffered.split('\n');
    buffered = lines.pop();
    for (const line of lines) {
      if (line.trim() === '') continue;
      const message = JSON.parse(line);
      if (message.id !== undefined) send({ id: message.id, value: message.definition ?? null });
    }
    callback();
  },
});
channel.ref = () => {};
channel.unref = () => {};
const send = (object) => channel.push(JSON.stringify(object) + '\n');
send({ v: 1 });
globalThis[Symbol.for('mcp-execution.helper-channel')] = channel;
";

/// The `definition` values the bridge of `own`'s package sends when calling each of `called`.
pub fn sent_definitions(test_name: &str, own: &str, called: &[&str]) -> Option<Vec<Value>> {
    let mut info = create_test_server_info();
    info.id = ServerId::new(own).expect("an accepted server id");
    let code = PackageGenerator::new()
        .unwrap()
        .generate(&info, &test_config())
        .unwrap();
    let bridge = &code
        .files
        .iter()
        .find(|f| f.path == "_runtime/mcp-bridge.ts")
        .unwrap()
        .content;
    let harness = format!(
        r"
import {{ callMCPTool }} from './mcp-bridge.js';
const sent: unknown[] = [];
for (const server of {}) {{ sent.push(await callMCPTool(server, 'noop', {{}})); }}
console.log(JSON.stringify(sent));
process.exit(0);
",
        json!(called)
    );

    let (success, stdout, stderr) =
        compile_and_run_bridge_harness(test_name, bridge, CHANNEL, &harness, &[])?;
    assert!(success, "stdout: {stdout}\nstderr: {stderr}");
    Some(serde_json::from_str(stdout.lines().last().unwrap()).unwrap())
}
