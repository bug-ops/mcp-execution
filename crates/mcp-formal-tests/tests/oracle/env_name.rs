//! ENV-001: the verdict on an environment variable name, and the forbidden list.

use mcp_execution_core::ServerConfig;
use proptest::prelude::*;
use serde_json::{Value, json};

use super::{Oracle, check, hex};

const COMMAND_SOURCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../mcp-core/src/command.rs");

fn source_constants() -> (Vec<String>, String) {
    let source = std::fs::read_to_string(COMMAND_SOURCE).expect("command.rs");
    let (_, list) = source
        .split_once("const FORBIDDEN_ENV_NAMES: &[&str] = &[")
        .expect("FORBIDDEN_ENV_NAMES not found in command.rs");
    let (list, _) = list.split_once("\n];").expect("end of the list");
    let names: Vec<String> = list
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix('"'))
        .map(|rest| rest.split_once('"').expect("closing quote").0.to_owned())
        .collect();
    assert!(!names.is_empty(), "no forbidden names parsed");
    let (_, prefix) = source
        .split_once("const FORBIDDEN_ENV_PREFIX: &str = \"")
        .expect("FORBIDDEN_ENV_PREFIX not found in command.rs");
    let (prefix, _) = prefix.split_once('"').expect("closing quote");
    (names, prefix.to_owned())
}

fn code_verdict(name: &str) -> String {
    let built = ServerConfig::builder()
        .command("docker".to_owned())
        .env(name.to_owned(), "value".to_owned())
        .build();
    let Err(error) = built else {
        return "ok".to_owned();
    };
    let message = error.to_string();
    let verdict = if message.contains("not a valid identifier") {
        "bad_charset"
    } else if message.contains("Forbidden environment variable prefix") {
        "forbidden_prefix"
    } else if message.contains("Forbidden environment variable name") {
        "forbidden_name"
    } else {
        panic!("unexpected refusal of {name:?}: {message}")
    };
    verdict.to_owned()
}

fn agree(oracle: &Oracle, name: &str) -> Result<(), TestCaseError> {
    let model = oracle.call("env_name", &json!(hex(name)));
    prop_assert_eq!(
        Value::from(code_verdict(name)),
        model,
        "env_name {:?}",
        name
    );
    Ok(())
}

/// A forbidden name or prefix in any ASCII case, possibly with text around it.
fn near_forbidden() -> impl Strategy<Value = String> {
    let (mut names, prefix) = source_constants();
    names.push(prefix);
    (
        prop::sample::select(names),
        any::<u64>(),
        "[A-Za-z0-9_]{0,3}",
        "[A-Za-z0-9_=ſı-]{0,3}",
    )
        .prop_map(|(name, mask, before, after)| {
            let name: String = name
                .chars()
                .zip((0..64).cycle())
                .map(|(c, bit)| {
                    if mask >> bit & 1 == 1 {
                        c.to_ascii_lowercase()
                    } else {
                        c
                    }
                })
                .collect();
            match mask >> 62 {
                0 => format!("{before}{name}"),
                1 => format!("{name}{after}"),
                _ => name,
            }
        })
}

#[test]
#[ignore = "needs the Lean oracle"]
fn env_name_agrees() {
    let oracle = Oracle::start();
    for name in [
        "", "_", "1A", "PATH", "path", "DYLD", "DYLD_", "dyld_x", "LD_DEBUG", "A B",
    ] {
        agree(&oracle, name).unwrap_or_else(|error| panic!("{error}"));
    }
    let names = prop_oneof![
        3 => near_forbidden(),
        2 => "[A-Za-z_][A-Za-z0-9_]{0,12}",
        1 => "\\PC{0,8}",
        1 => any::<String>(),
    ];
    check(&names, |name| agree(&oracle, &name));
}

#[test]
#[ignore = "needs the Lean oracle"]
fn forbidden_env_names_agree() {
    let oracle = Oracle::start();
    let (names, prefix) = source_constants();

    let model = oracle.call("forbidden_env_names", &Value::Null);

    let expected = json!({
        "names": names.iter().map(hex).collect::<Vec<_>>(),
        "prefix": hex(prefix),
    });
    assert_eq!(model, expected);
}
