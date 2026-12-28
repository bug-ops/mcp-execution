//! Properties of the text a host loads as part of a skill, and of the two parsers of skill files
//! (#807).

#![expect(
    clippy::panic,
    reason = "the shared oracle reports a form by panicking, which proptest shrinks"
)]

#[expect(dead_code, reason = "this crate uses a subset of the shared helpers")]
mod inert_oracle;

use inert_oracle::{PAYLOADS, assert_inert};
use mcp_execution_skill::scripts::parse_header;
use mcp_execution_skill::{extract_skill_metadata, to_inert_skill_text};
use proptest::prelude::*;
use serde_json::json;

/// Pieces of every form a host acts on, and of the delimiters both parsers look for.
const FRAGMENTS: &[&str] = &[
    "!",
    "`",
    "```",
    "~",
    "~~~",
    "$",
    "1",
    "0",
    "ARGUMENTS",
    "{CLAUDE_",
    "}",
    "[",
    "]",
    "@",
    "-",
    "---",
    "\\",
    "&",
    "#",
    "x",
    "21;",
    "33;",
    "excl;",
    " ",
    "\n",
    "\r\n",
    "\u{85}",
    "\u{a0}",
    "\u{3000}",
    "\u{2028}",
    "\u{feff}",
    "\u{3002}",
    "é",
    "*/",
    "/*",
    ":",
    "\"",
    "'",
    "{",
    "name",
];

/// Frontmatter delimiters, exact and almost so.
const DELIMITERS: &[&str] = &["---", "--- ", "---x", "----", "\u{feff}---", "- --", ""];

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: 256,
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

fn hostile_text() -> impl Strategy<Value = String> {
    let fragment = prop_oneof![
        1 => any::<char>().prop_map(String::from),
        3 => prop::sample::select(FRAGMENTS).prop_map(str::to_string),
        1 => prop::sample::select(PAYLOADS).prop_map(str::to_string),
    ];
    prop::collection::vec(fragment, 0..32).prop_map(|parts| parts.concat())
}

/// `text`, sometimes cut short at any character.
fn truncated(text: impl Strategy<Value = String>) -> impl Strategy<Value = String> {
    let cut = prop::option::weighted(0.25, any::<prop::sample::Index>());
    (text, cut).prop_map(|(text, cut)| match cut {
        Some(cut) => text
            .chars()
            .take(cut.index(text.chars().count() + 1))
            .collect(),
        None => text,
    })
}

/// A value the parsers accept, or now and then a hostile one.
fn mostly(valid: &'static str) -> impl Strategy<Value = String> {
    prop_oneof![9 => valid, 1 => hostile_text()]
}

fn delimiter() -> impl Strategy<Value = &'static str> {
    prop_oneof![5 => Just("---"), 1 => prop::sample::select(DELIMITERS)]
}

fn near_valid_skill() -> impl Strategy<Value = String> {
    let document = (
        delimiter(),
        mostly("[a-z][a-z-]{0,70}"),
        mostly("[a-zA-Z ]{1,80}"),
        prop_oneof![3 => Just(String::new()), 1 => hostile_text()],
        delimiter(),
        mostly("## [a-z]{1,10}\n[a-z ]{0,40}"),
    )
        .prop_map(|(open, name, description, extra, close, body)| {
            format!("{open}\nname: {name}\ndescription: {description}\n{extra}\n{close}\n{body}")
        });
    truncated(document)
}

fn near_valid_script() -> impl Strategy<Value = String> {
    let word = || mostly("[a-z][a-z0-9-]{0,20}");
    let header = (
        prop_oneof![9 => Just(1_u64), 1 => any::<u64>()],
        word(),
        word(),
        prop::collection::vec((word(), word()), 0..3),
        prop::collection::vec(mostly("srv/[a-z_]{1,10}"), 0..4),
        prop_oneof![5 => Just("read_only"), 4 => Just("writes"), 1 => Just("other")],
    )
        .prop_map(|(version, name, description, parameters, tools, writes)| {
            let parameters: Vec<_> = parameters
                .into_iter()
                .map(|(name, description)| json!({"name": name, "description": description}))
                .collect();
            json!({
                "v": version,
                "name": name,
                "description": description,
                "parameters": parameters,
                "tools": tools,
                "writes": writes,
            })
        });
    let document = (
        prop::sample::select(&["", "\u{feff}"][..]),
        header,
        prop::sample::select(&["\n", "\r\n"][..]),
        hostile_text(),
    )
        .prop_map(|(mark, header, newline, body)| {
            format!("{mark}/*! mcp-script{newline}{header}{newline}*/{newline}{body}")
        });
    truncated(document)
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn inert_text_is_idempotent_and_holds_no_host_form(text in hostile_text()) {
        let inert = to_inert_skill_text(&text);

        assert_inert(&inert, "to_inert_skill_text");
        prop_assert_eq!(to_inert_skill_text(&inert), inert);
    }

    #[test]
    fn extracting_skill_metadata_never_panics(
        content in prop_oneof![any::<String>(), hostile_text(), near_valid_skill()],
    ) {
        let _ = extract_skill_metadata(&content);
    }

    #[test]
    fn parsing_a_script_header_never_panics(
        text in prop_oneof![any::<String>(), hostile_text(), near_valid_script()],
    ) {
        let _ = parse_header(&text);
    }
}
