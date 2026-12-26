//! One `run` script using two generated packages (#869). Every package has its own copy of the
//! bridge, and all copies share the helper channel of the run: each call must get the answer of
//! its own server, and each package keeps its own definition check.
//!
//! Requires the `test-fixtures` feature and Node.js 24.7+.

#![cfg(feature = "test-fixtures")]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;

use common::{FIXTURE_BIN, Out, Sandbox, require_node};
use serde_json::{Value, json};

fn entry(sb: &Sandbox, name: &str, extra_arg: &str) -> Value {
    json!({
        "command": FIXTURE_BIN,
        "args": [sb.marker(), extra_arg],
        "env": { "MCP_FIXTURE_LOG": sb.root.join(format!("{name}.log")).display().to_string() }
    })
}

/// A sandbox with the generated packages of two servers, `sa` and `sb`, each with its own call log.
fn two_packages() -> Sandbox {
    let sb = Sandbox::new();
    sb.write_mcp_json(&json!({ "sa": entry(&sb, "sa", "a"), "sb": entry(&sb, "sb", "b") }));
    sb.generate_server("sa");
    sb.generate_server("sb");
    for name in ["sa", "sb"] {
        std::fs::remove_file(sb.root.join(format!("{name}.log"))).unwrap();
    }
    sb
}

fn calls(sb: &Sandbox, name: &str) -> usize {
    std::fs::read_to_string(sb.root.join(format!("{name}.log"))).map_or(0, |log| {
        log.lines().filter(|l| l.starts_with("call ")).count()
    })
}

fn run(sb: &Sandbox, body: &str) -> Out {
    let script = sb.script("two.ts", body);
    let out = sb.run_script(&script, &["--timeout", "40"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {} stderr: {}",
        out.stdout,
        out.stderr
    );
    out
}

#[test]
fn sequential_calls_reach_their_own_server() {
    if !require_node("sequential_calls_reach_their_own_server") {
        return;
    }
    let sb = two_packages();

    let out = run(
        &sb,
        "import { echo as a } from 'mcp:sa';\n\
         import { echo as b } from 'mcp:sb';\n\
         console.log('A=' + JSON.stringify(await a({ who: 's15' })));\n\
         console.log('B=' + JSON.stringify(await b({ who: 's16' })));\n\
         console.log('A2=' + JSON.stringify(await a({ who: 's17' })));\n",
    );

    assert!(out.stdout.contains(r#"A={"who":"s15"}"#), "{}", out.stdout);
    assert!(out.stdout.contains(r#"B={"who":"s16"}"#), "{}", out.stdout);
    assert!(out.stdout.contains(r#"A2={"who":"s17"}"#), "{}", out.stdout);
    assert_eq!((calls(&sb, "sa"), calls(&sb, "sb")), (2, 1));
}

/// The slow call of `sa` is still pending when the calls of `sb` settle: a copy that goes idle must
/// not let node exit under the other one.
#[test]
fn concurrent_calls_get_the_result_of_their_own_server() {
    if !require_node("concurrent_calls_get_the_result_of_their_own_server") {
        return;
    }
    let sb = two_packages();

    let out = run(
        &sb,
        "import { echo as a, slow } from 'mcp:sa';\n\
         import { echo as b } from 'mcp:sb';\n\
         const late = slow({ ms: 500 });\n\
         const pairs = await Promise.all(Array.from({ length: 20 }, (_, i) =>\n\
           Promise.all([a({ who: 'a' + i }), b({ who: 'b' + i })])));\n\
         const wrong = pairs.filter(([x, y], i) => x.who !== 'a' + i || y.who !== 'b' + i);\n\
         console.log('WRONG=' + wrong.length);\n\
         console.log('LATE=' + JSON.stringify(await late));\n",
    );

    assert!(out.stdout.contains("WRONG=0"), "{}", out.stdout);
    assert!(out.stdout.contains(r#"LATE="done""#), "{}", out.stdout);
    assert_eq!((calls(&sb, "sa"), calls(&sb, "sb")), (21, 20));
}

/// The helper's id 0 rejection belongs to no request, so the bridge of every package must get it.
#[test]
fn a_rejected_line_reaches_the_bridge_of_every_package() {
    if !require_node("a_rejected_line_reaches_the_bridge_of_every_package") {
        return;
    }
    let sb = two_packages();

    let out = run(
        &sb,
        "import { slow as a } from 'mcp:sa';\n\
         import { slow as b } from 'mcp:sb';\n\
         const reason = (call: Promise<unknown>) => call.then(() => 'resolved', (e) => e.message);\n\
         const pending = [reason(a({ ms: 30000 })), reason(b({ ms: 30000 }))];\n\
         await new Promise((resolve) => setTimeout(resolve, 800));\n\
         (globalThis as any)[Symbol.for('mcp-execution.helper-channel')].write('not a request\\n');\n\
         for (const message of await Promise.all(pending)) console.log(message);\n",
    );

    assert_eq!(
        out.stdout
            .matches("the helper rejected a request it could not process")
            .count(),
        2,
        "{}",
        out.stdout
    );
}

#[test]
fn each_package_keeps_its_own_definition_check() {
    if !require_node("each_package_keeps_its_own_definition_check") {
        return;
    }
    let sb = two_packages();
    sb.write_mcp_json(&json!({ "sa": entry(&sb, "sa", "a"), "sb": entry(&sb, "sb", "changed") }));
    let script = "import { echo as a } from 'mcp:sa';\n\
         import { echo as b } from 'mcp:sb';\n\
         const report = async (name: string, call: Promise<unknown>) => {\n\
           try { console.log(name + '=' + JSON.stringify(await call)); }\n\
           catch (e: any) { console.log(name + ' refused ' + e.kind + ' ' + e.message); }\n\
         };\n";

    for order in [
        "await report('A', a({ n: 1 })); await report('B', b({ n: 2 }));\n",
        "await report('B', b({ n: 2 })); await report('A', a({ n: 1 }));\n",
    ] {
        let out = run(&sb, &format!("{script}{order}"));

        assert!(out.stdout.contains(r#"A={"n":1}"#), "{}", out.stdout);
        assert!(
            out.stdout.contains("B refused call_failed")
                && out.stdout.contains("generate --from-config sb"),
            "{}",
            out.stdout
        );
    }
    assert_eq!(calls(&sb, "sb"), 0, "a refused server is never called");
}
