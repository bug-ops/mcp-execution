//! Properties of the JSON Schema to TypeScript converter on hostile input: it never panics, and
//! what it renders keeps its delimiters balanced (#807).

use mcp_execution_codegen::common::ts_types::{RenderStyle, convert_schema};
use proptest::prelude::*;
use serde_json::{Value, json};

const STYLES: [RenderStyle; 2] = [RenderStyle::Declaration, RenderStyle::Compact];

/// Text that would break out of a string literal, a comment or a block when not escaped.
const FRAGMENTS: &[&str] = &[
    "'", "\"", "\\", "\n", "\r", "\u{2028}", "*/", "/*", "/", "*", "{", "}", "(", ")", "[", "]",
    "<", ">", "|", "&", ";", " ", "a", "é", "\u{202E}",
];

/// Names that are bare identifiers, need quoting, or match a `$defs` entry.
const NAMES: &[&str] = &["a", "b", "A", "per-page", "__proto__", "$x", ""];

const TYPES: &[&str] = &[
    "object", "array", "string", "number", "integer", "boolean", "null", "tuple",
];

const REFERENCES: &[&str] = &[
    "#",
    "#/$defs/A",
    "#/properties/a",
    "#/$defs/missing",
    "https://example.invalid/schema",
];

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: 256,
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

fn hostile_text() -> impl Strategy<Value = String> {
    let fragment = prop_oneof![
        any::<char>().prop_map(String::from),
        prop::sample::select(FRAGMENTS).prop_map(str::to_string),
    ];
    prop::collection::vec(fragment, 0..16).prop_map(|parts| parts.concat())
}

fn name() -> impl Strategy<Value = String> {
    prop_oneof![
        prop::sample::select(NAMES).prop_map(str::to_string),
        hostile_text(),
    ]
}

fn scalar() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        hostile_text().prop_map(Value::from),
    ]
}

/// Any JSON document, schema or not.
fn json_value() -> impl Strategy<Value = Value> {
    scalar().prop_recursive(5, 64, 5, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..5).prop_map(Value::from),
            prop::collection::vec((name(), inner), 0..5)
                .prop_map(|entries| Value::Object(entries.into_iter().collect())),
        ]
    })
}

fn type_name() -> impl Strategy<Value = Value> {
    prop::sample::select(TYPES).prop_map(Value::from)
}

fn reference() -> impl Strategy<Value = Value> {
    prop::sample::select(REFERENCES).prop_map(Value::from)
}

/// One keyword of a schema object whose sub-schemas come from `schema`.
fn keyword(schema: &BoxedStrategy<Value>) -> impl Strategy<Value = (String, Value)> + use<> {
    fn entry(
        key: &'static str,
        value: impl Strategy<Value = Value>,
    ) -> impl Strategy<Value = (String, Value)> {
        value.prop_map(move |value| (key.to_string(), value))
    }
    let list = || prop::collection::vec(schema.clone(), 0..4).prop_map(Value::from);
    let map = || {
        prop::collection::vec((name(), schema.clone()), 0..4)
            .prop_map(|entries| Value::Object(entries.into_iter().collect()))
    };
    prop_oneof![
        entry("type", type_name()),
        entry(
            "type",
            prop::collection::vec(type_name(), 0..4).prop_map(Value::from)
        ),
        entry("properties", map()),
        entry("$defs", map()),
        entry(
            "required",
            prop::collection::vec(name(), 0..4).prop_map(Value::from)
        ),
        entry("items", schema.clone()),
        entry("prefixItems", list()),
        entry("additionalProperties", schema.clone()),
        entry("additionalProperties", any::<bool>().prop_map(Value::from)),
        entry("oneOf", list()),
        entry("anyOf", list()),
        entry("allOf", list()),
        entry(
            "enum",
            prop::collection::vec(scalar(), 0..5).prop_map(Value::from)
        ),
        entry("const", scalar()),
        entry("$ref", reference()),
        entry("description", hostile_text().prop_map(Value::from)),
        entry("format", hostile_text().prop_map(Value::from)),
        entry("default", json_value()),
        entry("minimum", scalar()),
        entry("not", schema.clone()),
    ]
}

fn schema() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        any::<bool>().prop_map(Value::from),
        type_name().prop_map(|name| json!({"type": name})),
        prop::collection::vec(scalar(), 0..5).prop_map(|values| json!({"enum": values})),
        reference().prop_map(|reference| json!({"$ref": reference})),
    ];
    leaf.prop_recursive(5, 64, 5, |inner| {
        prop::collection::vec(keyword(&inner), 0..6)
            .prop_map(|entries| Value::Object(entries.into_iter().collect()))
    })
}

/// Why `text` is not balanced, reading single-quoted literals and block comments as opaque.
fn imbalance(text: &str) -> Option<String> {
    let mut open = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => loop {
                match chars.next() {
                    Some('\'') => break,
                    Some('\\') => {
                        chars.next();
                    }
                    Some('\n' | '\r' | '\u{2028}' | '\u{2029}') | None => {
                        return Some("unterminated string literal".to_string());
                    }
                    Some(_) => {}
                }
            },
            '/' if chars.next_if_eq(&'*').is_some() => loop {
                match chars.next() {
                    Some('*') if chars.next_if_eq(&'/').is_some() => break,
                    Some(_) => {}
                    None => return Some("unterminated comment".to_string()),
                }
            },
            '{' => open.push('}'),
            '(' => open.push(')'),
            '[' => open.push(']'),
            '<' => open.push('>'),
            '}' | ')' | ']' | '>' => {
                if open.pop() != Some(c) {
                    return Some(format!("unexpected `{c}`"));
                }
            }
            '"' | '`' | '*' | '\\' => return Some(format!("stray `{c}`")),
            _ => {}
        }
    }
    (!open.is_empty()).then(|| format!("unclosed: {open:?}"))
}

fn check(schema: &Value) -> Result<(), TestCaseError> {
    let converted = convert_schema(schema);
    for style in STYLES {
        let rendered = converted.render(style);
        prop_assert_eq!(imbalance(&rendered), None, "{:?}: {}", style, rendered);
    }
    Ok(())
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn arbitrary_json_renders_balanced(value in json_value()) {
        check(&value)?;
    }

    #[test]
    fn schema_shaped_input_renders_balanced(value in schema()) {
        check(&value)?;
    }
}

#[test]
fn the_balance_check_sees_broken_output() {
    for broken in [
        "{ a: string",
        "string)",
        "(a]",
        "'open",
        "'a\nb'",
        "/** x",
        "a */",
    ] {
        assert!(imbalance(broken).is_some(), "{broken:?}");
    }
    assert_eq!(
        imbalance("{ '}\\'': ('*/' | Record<string, never>)[] /* ) */ }"),
        None
    );
}
