//! PROV-004: the masked pieces of arguments, environment values and URLs (ADR-786, section 5).
//!
//! The model is a byte-level port of the rules, so the inputs are built from the delimiters,
//! words and limits the rules tell apart.

use std::cell::Cell;

use mcp_execution_core::{argument_credentials, env_credentials, url_credentials};
use proptest::prelude::*;
use proptest::sample::select;
use serde_json::{Value, json};

use super::{Oracle, check, hex, pieces};

/// One input of a masking operation.
#[derive(Debug, Clone)]
enum Masking {
    Argument {
        previous: Option<String>,
        argument: String,
    },
    EnvValue {
        name: String,
        value: String,
    },
    Url(String),
}

impl Masking {
    const fn op(&self) -> &'static str {
        match self {
            Self::Argument { .. } => "mask_argument",
            Self::EnvValue { .. } => "mask_env_value",
            Self::Url(_) => "mask_url",
        }
    }

    fn to_oracle(&self) -> Value {
        match self {
            Self::Argument { previous, argument } => json!({
                "previous": previous.as_ref().map(hex),
                "argument": hex(argument),
            }),
            Self::EnvValue { name, value } => json!({"name": hex(name), "value": hex(value)}),
            Self::Url(url) => json!(hex(url)),
        }
    }

    /// The pieces the code makes of the input.
    fn code(&self) -> Vec<Value> {
        match self {
            Self::Argument { previous, argument } => pieces(
                argument,
                argument_credentials(previous.as_deref(), argument),
            ),
            Self::EnvValue { name, value } => pieces(value, env_credentials(name, value)),
            Self::Url(url) => pieces(url, url_credentials(url)),
        }
    }
}

fn agrees(oracle: &Oracle, case: &Masking) -> Result<Vec<Value>, TestCaseError> {
    let model = oracle.call(case.op(), &case.to_oracle());
    let code = case.code();
    prop_assert_eq!(
        &Value::from(code.clone()),
        &model,
        "{} diverges: {:?}",
        case.op(),
        case
    );
    Ok(code)
}

/// Compares the generated cases and requires that a real share of them masks something and a real
/// share keeps something.
fn generated_agree(oracle: &Oracle, strategy: &impl Strategy<Value = Masking>) {
    let total = Cell::new(0_u32);
    let marked = Cell::new(0_u32);
    let kept = Cell::new(0_u32);
    check(strategy, |case| {
        let code = agrees(oracle, &case)?;
        let holds = |tag: &str| u32::from(code.iter().any(|piece| piece[0] == tag));
        total.set(total.get() + 1);
        marked.set(marked.get() + holds("marker"));
        kept.set(kept.get() + holds("kept"));
        Ok(())
    });
    assert!(
        marked.get() > total.get() / 5 && kept.get() > total.get() / 5,
        "of {} cases only {} hold a marker and {} kept text",
        total.get(),
        marked.get(),
        kept.get()
    );
}

/// Every character with the Unicode property `White_Space`, then neighbours that lack it.
fn spaces() -> Vec<char> {
    ('\0'..=char::MAX)
        .filter(|c| c.is_whitespace())
        .chain([
            '\u{8}', '\u{e}', '\u{1f}', '\u{84}', '\u{86}', '\u{a1}', '\u{167f}', '\u{1681}',
            '\u{180e}', '\u{200b}', '\u{2027}', '\u{202a}', '\u{2060}', '\u{3001}', '\u{feff}',
        ])
        .collect()
}

fn joined(
    token: impl Strategy<Value = String>,
    length: std::ops::Range<usize>,
) -> impl Strategy<Value = String> {
    prop::collection::vec(token, length).prop_map(|tokens| tokens.concat())
}

fn one_of(tokens: &'static [&'static str]) -> impl Strategy<Value = String> {
    select(tokens).prop_map(str::to_owned)
}

/// A name of words that are, end in, or only look like credential words.
fn name() -> impl Strategy<Value = String> {
    let word = one_of(&[
        "token",
        "TOKEN",
        "Tokens",
        "key",
        "KEY",
        "keys",
        "secret",
        "secrets",
        "pass",
        "Password",
        "passwd",
        "passphrase",
        "pwd",
        "pat",
        "jwt",
        "auth",
        "Authorization",
        "bearer",
        "credential",
        "credentials",
        "creds",
        "cookie",
        "session",
        "dsn",
        "sig",
        "signature",
        "apikey",
        "accesskey",
        "mytoken",
        "MYPASSWORD",
        "keyspace",
        "bypass",
        "monkey",
        "id",
        "Id",
        "api",
        "Api",
        "url",
        "x",
        "mcp",
        "log",
        "registry",
        "v1",
    ]);
    let joint = one_of(&["", "", "-", "_", "."]);
    let prefix = one_of(&[
        "",
        "",
        "-",
        "--",
        "--no-",
        "--NO-",
        "--skip-",
        "--disable-",
        "--without-",
    ]);
    let words = joined((word, joint).prop_map(|(word, joint)| word + &joint), 1..4);
    (prefix, words).prop_map(|(prefix, words)| prefix + &words)
}

/// Delimiters, words, limits and white space in any order.
fn soup() -> impl Strategy<Value = String> {
    let delimiter = one_of(&[
        "=", ":", "://", "/", "?", "#", "&", "@", ",", ";", "|", "\"", "'", "`", "\\", "[", "]",
        "-", "_", ".", "+", "%", "{", "}", "$",
    ]);
    let scheme = one_of(&["http", "https", "hTtPs", "ws", "wss", "git+https", "1abc"]);
    let token = prop_oneof![
        5 => delimiter,
        3 => name(),
        2 => scheme,
        2 => one_of(&["h", "u", "p", "80", "123456", "a=b", "[::1]"]),
        2 => select(spaces()).prop_map(String::from),
        1 => any::<char>().prop_map(String::from),
    ];
    joined(token, 0..12)
}

/// A URL, possibly quoted or inside other text.
fn url() -> impl Strategy<Value = String> {
    let prefix = one_of(&[
        "",
        "",
        "",
        "\"",
        "'",
        "`",
        "\\\"",
        "\\\\'",
        "see ",
        "{\"url\":\"",
        "a=",
    ]);
    let scheme = one_of(&[
        "http",
        "https",
        "HTTP",
        "hTtPs",
        "ws",
        "WSS",
        "git+https",
        "postgres",
        "discord",
        "x",
        "1abc",
        "",
    ]);
    let authority = joined(
        one_of(&[
            "u", "p", "h", "h", "@", "@", ":", ":", "8080", "123456", "[", "]", "[::1]", "/", "?",
            "#", "\"", "'", "`", "\\", ",", ";", "|", "&", "=", "a=", " ",
        ]),
        0..8,
    );
    let tail = joined(
        one_of(&[
            "/",
            "?",
            "?",
            "&",
            "&",
            "#",
            "=",
            "=",
            "token",
            "sig",
            "region",
            "eu",
            "x",
            "@",
            "://",
            "http://h",
            "https://u:p@h",
            "\"",
            "'",
            "`",
            "\\",
            "\"}",
            ",",
            ",b@c",
            " ",
        ]),
        0..10,
    );
    (prefix, scheme, authority, tail).prop_map(|(prefix, scheme, authority, tail)| {
        format!("{prefix}{scheme}://{authority}{tail}")
    })
}

/// `name:tail` around the limits of an image reference.
fn image() -> impl Strategy<Value = String> {
    let part = prop_oneof![
        8 => one_of(&[
            "/", "/", "@", "sha256:", "5000", "65535", "123456", "1", "img", "a", "A", "_", "-",
            ".", "+", ":", "latest",
        ]),
        1 => (46..50_usize).prop_map(|length| "1".repeat(length)),
        1 => (116..122_usize).prop_map(|length| "1".repeat(length)),
    ];
    (name(), joined(part, 0..6)).prop_map(|(name, tail)| format!("{name}:{tail}"))
}

/// Names and separators in front of a URL, an image reference or anything else.
fn assignment() -> impl Strategy<Value = String> {
    let separator = one_of(&["=", "=", ":", ":", ": ", ":\t", " = ", ":\u{a0}"]);
    let head = joined(
        (name(), separator).prop_map(|(name, separator)| name + &separator),
        1..3,
    );
    let rest = prop_oneof![2 => soup(), 2 => url(), 1 => image()];
    (head, rest).prop_map(|(head, rest)| head + &rest)
}

fn text() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => soup(),
        3 => url(),
        1 => image(),
        3 => assignment(),
        1 => any::<String>(),
    ]
}

/// The examples of the tables and residual cases of ADR-786, section 5.
const DECIDED: &[&str] = &[
    "--api-key=v",
    "--env=TOKEN=v",
    "--url=https://h/p?token=v",
    "--auth-url=https://h",
    "--auth-url=https://h?token=v",
    "TOKEN=",
    "Authorization: Bearer v",
    "Authorization:v",
    "KEY: https://u:p@h",
    "Auth-Url: https://h",
    "X-Pat:v",
    "host:8080",
    "session-manager:v1",
    "auth-mcp:1.0",
    "DB_AUTH=postgres://h",
    "DB_AUTH=https://h",
    "X-Auth:tgram://t/c",
    "pkg-a",
    "edge",
    "auth-mcp:7",
    "auth-mcp:1.0rc1",
    "auth-mcp:2024-11-01",
    "auth-mcp:sha-0123456789abcdef0123456789abcdef01234567",
    "auth-mcp:1.0@sha256:ab12",
    "auth-registry:5000/a/b:1",
    "x-api-key:value",
    "password:12.34",
    "auth-token:v1-0123456789abcdef0123456789abc",
    "session-id:1700000000.12345678",
    "vault-key:1.0",
    "auth-header:abc",
    "token-value:abc",
    "discord://123456/hunter2",
    "slack://T1/B2/hunter2",
    "tgram://123456789:AAExample/chat",
    "token://hunter2",
    "sqlserver://h;password=x",
    "https://u:p@h",
    "https://h/p?sig=x&region=eu&bare",
    "git+https://github.com/good/repo@v1",
    "https://h:8080/@scope/pkg",
    "https://[::1]:8080/@scope/pkg",
    "https://u:p@h/repo@v1",
    "https://h/p?email=a@b&token=x&r=eu",
    "https://u:p/w@h",
    "https://me@corp.example:p/w@h",
    "https://u:p?x=1@h/p?token=s",
    "https://h/?to=https://u:p@h2&token=s",
    "https://h/p#f?token=x",
    r#"{"url":"https://api:8443","from":"b@c"}"#,
    r#"{\"url\":\"https://api:8443\",\"from\":\"b@c\"}"#,
    "{'url':'https://api:8443','from':'b@c'}",
    "{`url`:`https://api:8443`,`from`:`b@c`}",
    r#"{"msg":"see https://h:80","from":"b@c"}"#,
    r#"{"url":"https://u:p@h","from":"b@c"}"#,
    r#"{"url":"https://u:p\"w@h","from":"b@c"}"#,
    r#"{"url":"https://u:p/w@h","from":"b@c"}"#,
    "url=https://h,from=b@c",
    "url=https://h;from=b@c",
    "url=https://h|from=b@c",
    "url=https://h&from=b@c",
    "https://a:443,https://u:p@b",
    "https://us,er:pw@h",
    "https://to'ken@h",
    r#"https://u:p"w@h"#,
    "https://h:${PORT}/repo@v1",
    "db://h1:1,h2:2/x?u=a@b",
    "https://h,b@c",
    "(https://h),b@c",
    "<https://h>,<b@c>",
    "https://admin:12345",
    "https://h/p%3Bpassword%3Dx",
    "https://h/p?code=x",
    "https://u:pw@good",
    "X-Base-Url: https://h",
    "X-Auth-Url: https://h",
    "https://to/ken@h",
    "https://u:123/w@h",
    r#"https://to"ken@h"#,
    "https://us,er=1:pw@h",
    "git+https://github.com/good/repo#v1",
    "Bearer ${T}",
    "u@h/p?token=x",
];

/// The names and flags of sections 5.1 and 5.2.
const DECIDED_NAMES: &[&str] = &[
    "--token",
    "-apiKey",
    "--db.password",
    "--MYPASSWORD",
    "--keyspace",
    "--bypass",
    "--no-auth",
    "--skip-auth",
    "--disable-token",
    "--without-key",
    "--use-auth",
    "--token=x",
    "token",
    "session-id",
    "CONFIG",
    "AUTH_URL",
    "LOG_LEVEL",
];

/// Every decided example as each kind of input, and each white-space character where a rule reads
/// white space.
fn fixed_cases() -> Vec<Masking> {
    let spaced = spaces().into_iter().flat_map(|space| {
        [
            format!("name:{space}v"),
            format!("token:{space}https://h{space}"),
            format!("see{space}https://u:p@h{space}end{space}"),
        ]
    });
    DECIDED
        .iter()
        .map(|&text| text.to_owned())
        .chain(spaced)
        .flat_map(|text| {
            let previous = std::iter::once(None)
                .chain(DECIDED_NAMES.iter().map(|&name| Some(name.to_owned())));
            let arguments = previous.map(|previous| Masking::Argument {
                previous,
                argument: text.clone(),
            });
            let values = DECIDED_NAMES.iter().map(|&name| Masking::EnvValue {
                name: name.to_owned(),
                value: text.clone(),
            });
            arguments
                .chain(values)
                .chain([Masking::Url(text.clone())])
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
#[ignore = "needs the Lean oracle"]
fn masking_agrees_on_the_decided_examples() {
    let oracle = Oracle::start();
    for case in fixed_cases() {
        agrees(&oracle, &case).unwrap_or_else(|error| panic!("{error}"));
    }
}

#[test]
#[ignore = "needs the Lean oracle"]
fn mask_argument_agrees() {
    let previous = prop_oneof![
        1 => Just(None),
        3 => name().prop_map(Some),
        1 => soup().prop_map(Some),
    ];
    let cases = (previous, text())
        .prop_map(|(previous, argument)| Masking::Argument { previous, argument });
    generated_agree(&Oracle::start(), &cases);
}

#[test]
#[ignore = "needs the Lean oracle"]
fn mask_env_value_agrees() {
    let key = prop_oneof![4 => name(), 1 => soup()];
    let cases = (key, text()).prop_map(|(name, value)| Masking::EnvValue { name, value });
    generated_agree(&Oracle::start(), &cases);
}

#[test]
#[ignore = "needs the Lean oracle"]
fn mask_url_agrees() {
    let cases = prop_oneof![5 => url(), 2 => soup(), 1 => assignment()].prop_map(Masking::Url);
    generated_agree(&Oracle::start(), &cases);
}
