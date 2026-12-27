//! Keeps the values that expansion put into a server definition out of the text this process
//! prints.
//!
//! A server receives those values and can repeat one in its own error text, which then reaches a
//! log line, an error report or the reply of a script. Expansion [records](record) each value, and
//! every output of such text puts the reference back with [`restore_references`].

use mcp_execution_core::untrusted::{MAX_UNTRUSTED_FIELD_LEN, sanitize_untrusted_text};
use mcp_execution_core::{REDACTED_PLACEHOLDER, redact_urls_in_text};
use std::borrow::Cow;
use std::sync::{PoisonError, RwLock};

/// Shorter values are not looked for: they match ordinary words.
const MIN_VALUE_LEN: usize = 6;

/// Each spelling of a recorded value and the reference it stands for, longest first. It only
/// grows: replacing a value of another server of the process hides more, never less.
static RECORDED: RwLock<Vec<(String, String)>> = RwLock::new(Vec::new());

/// Records that `value` of the variable `name` went into a definition.
pub fn record(name: &str, value: &str) {
    let reference = format!("${{{name}}}");
    let mut recorded = RECORDED.write().unwrap_or_else(PoisonError::into_inner);
    // A server may name only the token of a `Bearer <token>` value.
    let token = value.split_once(' ').map(|(_, token)| token);
    for part in std::iter::once(value).chain(token) {
        for text in as_passed_on(part) {
            // A log line can hold the value escaped, as `{:?}` and JSON write it.
            let debug = format!("{text:?}");
            let json = serde_json::Value::from(text.as_str()).to_string();
            for spelling in [text.as_str(), unquoted(&debug), unquoted(&json)] {
                if spelling.len() >= MIN_VALUE_LEN
                    && spelling != REDACTED_PLACEHOLDER
                    && !recorded.iter().any(|(known, _)| known == spelling)
                {
                    recorded.push((spelling.to_string(), reference.clone()));
                }
            }
        }
    }
    recorded.sort_by_key(|(spelling, _)| std::cmp::Reverse(spelling.len()));
}

/// `value` as server text can hold it by the time it is restored: as given, and as it is after
/// line breaks and other control characters became spaces and URLs lost their credentials. Each
/// also without surrounding white space, which a server may strip.
fn as_passed_on(value: &str) -> [String; 6] {
    let sanitized = sanitize_untrusted_text(value, usize::MAX);
    let redacted = redact_urls_in_text(&sanitized);
    [
        value.trim().to_string(),
        sanitized.trim().to_string(),
        redacted.trim().to_string(),
        value.to_string(),
        sanitized,
        redacted,
    ]
}

fn unquoted(quoted: &str) -> &str {
    &quoted[1..quoted.len() - 1]
}

/// `text` with every recorded value replaced by the `${NAME}` it was written as.
///
/// Server text is cut at [`MAX_UNTRUSTED_FIELD_LEN`] before it arrives here, so in a text that
/// long, the start of a value at its end is replaced too.
pub fn restore_references(text: &str) -> Cow<'_, str> {
    let recorded = RECORDED.read().unwrap_or_else(PoisonError::into_inner);
    let mut restored = Cow::Borrowed(text);
    for (spelling, reference) in recorded.iter() {
        if restored.contains(spelling.as_str()) {
            restored = Cow::Owned(restored.replace(spelling.as_str(), reference));
        }
    }
    if text.chars().count() >= MAX_UNTRUSTED_FIELD_LEN {
        replace_cut_value(&mut restored, &recorded);
    }
    restored
}

/// Replaces the longest start of a value that ends `text`, before its final line break.
fn replace_cut_value(text: &mut Cow<'_, str>, recorded: &[(String, String)]) {
    let body = text.trim_end_matches('\n');
    let cut = recorded
        .iter()
        .flat_map(|(spelling, reference)| {
            spelling
                .char_indices()
                .map(|(end, _)| end)
                .filter(|end| *end >= MIN_VALUE_LEN && body.ends_with(&spelling[..*end]))
                .map(move |end| (end, reference))
        })
        .max_by_key(|(len, _)| *len);
    if let Some((len, reference)) = cut {
        let kept = body.len() - len;
        let replaced = format!("{}{reference}{}", &body[..kept], &text[body.len()..]);
        *text = Cow::Owned(replaced);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_value_and_its_token_are_replaced_in_every_spelling() {
        record("REDACTION_TEST", "Bearer zz-token\"quoted");

        for (text, expected) in [
            ("got Bearer zz-token\"quoted!", "got ${REDACTION_TEST}!"),
            ("bad zz-token\"quoted", "bad ${REDACTION_TEST}"),
            (
                r#"{"m":"zz-token\"quoted"}"#,
                r#"{"m":"${REDACTION_TEST}"}"#,
            ),
            ("Bearer of bad news", "Bearer of bad news"),
        ] {
            assert_eq!(restore_references(text), expected);
        }
    }

    #[test]
    fn a_value_cut_at_the_end_of_a_bounded_text_is_replaced() {
        record("REDACTION_CUT", "zz-cut-secret-value");
        let filler = "x".repeat(MAX_UNTRUSTED_FIELD_LEN);

        assert_eq!(
            restore_references(&format!("{filler} zz-cut-sec\n")),
            format!("{filler} ${{REDACTION_CUT}}\n")
        );
        assert_eq!(restore_references("a zz-cut-sec"), "a zz-cut-sec");
    }

    #[test]
    fn a_value_is_replaced_after_its_control_characters_became_spaces() {
        record("REDACTION_PEM", "-----BEGIN zz-pem-1\nzz-pem-2\tzz-pem-3\n");

        for text in [
            "bad -----BEGIN zz-pem-1 zz-pem-2 zz-pem-3 !",
            "bad -----BEGIN zz-pem-1 zz-pem-2 zz-pem-3!",
        ] {
            let restored = restore_references(text);
            assert!(!restored.contains("zz-pem"), "{restored}");
        }
    }

    #[test]
    fn a_url_value_is_replaced_after_its_query_was_redacted() {
        record("REDACTION_URL", "https://h.invalid/s/zz-path-secret?q=1");
        let passed_on = redact_urls_in_text("got https://h.invalid/s/zz-path-secret?q=1");

        assert_eq!(restore_references(&passed_on), "got ${REDACTION_URL}");
    }

    #[test]
    fn a_short_value_is_left_alone() {
        record("REDACTION_SHORT", "qqx");

        assert_eq!(restore_references("a qqx b"), "a qqx b");
    }
}
