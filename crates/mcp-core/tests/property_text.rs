//! Properties of the text functions that handle server-supplied text: `sanitize_untrusted_text`
//! and `redact_urls_in_text` (#807).

use mcp_execution_core::untrusted::{
    sanitize_untrusted_inline, sanitize_untrusted_text, wrap_untrusted_block,
};
use mcp_execution_core::{RedactedUrl, redact_urls_in_text};
use proptest::prelude::*;

/// Pieces that reach the branches a uniformly random string rarely does.
const FRAGMENTS: &[&str] = &[
    "://",
    "https",
    "@",
    "?",
    "#",
    "/",
    ":",
    ".",
    ",",
    " ",
    "\n",
    "\"",
    "'",
    "`",
    "(",
    ")",
    "\\",
    "<",
    ">",
    "&",
    "é",
    "\u{FE0F}",
    "\u{E0100}",
    "\u{200B}",
    "\u{200E}",
    "\u{202E}",
    "\u{FEFF}",
    "\u{E0041}",
];

/// Characters that end a URL token, so one of them isolates a URL from the text around it.
const TERMINATORS: &[&str] = &[" ", "\n", "\t", "\"", "'", "`", "(", ")"];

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
    prop::collection::vec(fragment, 0..64).prop_map(|parts| parts.concat())
}

/// A secret between two markers, so a leak of either end is visible. It holds any character
/// that does not end a URL token.
fn secret() -> impl Strategy<Value = String> {
    let delimiters: &'static [char] =
        &['/', '?', '#', '@', ':', '&', '=', '%', '[', ']', '.', '\\'];
    let character = prop_oneof![
        prop::sample::select(delimiters),
        any::<char>().prop_filter("ends a URL token", |c| {
            !c.is_whitespace() && !c.is_control() && !matches!(c, '"' | '\'' | '`' | '(' | ')')
        }),
    ];
    prop::collection::vec(character, 0..12).prop_map(|middle| {
        let middle: String = middle.into_iter().collect();
        format!("S3CR3T{middle}T3RC3S")
    })
}

/// Where a URL carries the secret.
#[derive(Debug, Clone, Copy)]
enum SecretPlace {
    User,
    Password,
    Query,
    Fragment,
}

fn url_with_secret() -> impl Strategy<Value = String> {
    let place = prop_oneof![
        Just(SecretPlace::User),
        Just(SecretPlace::Password),
        Just(SecretPlace::Query),
        Just(SecretPlace::Fragment),
    ];
    let host = prop_oneof!["[a-z0-9.-]{1,12}", Just("[::1]".to_string())];
    (
        "[a-z][a-z0-9+.-]{0,6}",
        host,
        "(:[0-9]{1,4})?(/[a-z0-9_-]{0,6}){0,3}",
        place,
        secret(),
    )
        .prop_map(|(scheme, host, path, place, secret)| match place {
            SecretPlace::User => format!("{scheme}://{secret}@{host}{path}"),
            SecretPlace::Password => format!("{scheme}://user:{secret}@{host}{path}"),
            SecretPlace::Query => format!("{scheme}://{host}{path}?token={secret}"),
            SecretPlace::Fragment => format!("{scheme}://{host}{path}#{secret}"),
        })
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn sanitizing_is_idempotent_and_bounded(
        text in hostile_text(),
        max_len in prop_oneof![0_usize..64, Just(usize::MAX)],
    ) {
        let once = sanitize_untrusted_text(&text, max_len);

        prop_assert!(once.chars().count() <= max_len);
        prop_assert_eq!(sanitize_untrusted_text(&once, max_len), once);
    }

    #[test]
    fn redacting_never_returns_a_secret_of_a_url(
        url in url_with_secret(),
        before in hostile_text(),
        open in prop::sample::select(TERMINATORS),
        punctuation in "[,.;:]{0,2}",
        close in prop::sample::select(TERMINATORS),
        after in hostile_text(),
    ) {
        let text = format!("{before}{open}{url}{punctuation}{close}{after}");

        let redacted = redact_urls_in_text(&text);

        prop_assert!(!redacted.contains("S3CR3T"), "{text:?} -> {redacted:?}");
        prop_assert!(!redacted.contains("T3RC3S"), "{text:?} -> {redacted:?}");
    }

    #[test]
    fn no_text_function_panics(
        text in prop_oneof![any::<String>(), hostile_text()],
        max_len in any::<usize>(),
    ) {
        let _ = sanitize_untrusted_text(&text, max_len);
        let _ = sanitize_untrusted_inline(&text);
        let _ = wrap_untrusted_block("context", &text);
        let _ = redact_urls_in_text(&text);
        let _ = format!("{:?}", RedactedUrl(&text));
    }
}
