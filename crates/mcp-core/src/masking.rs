//! Which parts of a server definition are credentials (ADR-786, section 5).
//!
//! [`DefinitionFingerprint`](crate::provenance::DefinitionFingerprint) hashes what these rules
//! keep. They are a stored format under its domain tag: changing a rule, its order or a word
//! alters recorded digests and is a breaking change. Golden vectors pin the result.

use std::ops::Range;

/// Words that make a name a credential name.
const CREDENTIAL_WORDS: [&str; 24] = [
    "TOKEN",
    "TOKENS",
    "KEY",
    "KEYS",
    "SECRET",
    "SECRETS",
    "PASS",
    "PASSWORD",
    "PASSWD",
    "PASSPHRASE",
    "PWD",
    "PAT",
    "JWT",
    "AUTH",
    "AUTHORIZATION",
    "BEARER",
    "CREDENTIAL",
    "CREDENTIALS",
    "CREDS",
    "COOKIE",
    "SESSION",
    "DSN",
    "SIG",
    "SIGNATURE",
];

/// Endings that make a word a credential word, as in `MYPASSWORD`.
const CREDENTIAL_SUFFIXES: [&str; 5] = ["TOKEN", "SECRET", "PASSWORD", "APIKEY", "ACCESSKEY"];

/// Flags with these prefixes switch something off, so the next argument is not a credential.
const NEGATING_PREFIXES: [&str; 4] = ["--no-", "--skip-", "--disable-", "--without-"];

/// One element of a masked text. The marker is its own variant, so no kept text can equal it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece<'a> {
    /// Text that enters the digest as it is.
    Kept(&'a str),
    /// A credential, whatever its length.
    Marker,
}

/// Masks an argument, which is a credential as a whole after a credential flag.
pub fn mask_argument<'a>(previous: Option<&str>, argument: &'a str) -> Vec<Piece<'a>> {
    if !argument.starts_with('-') && previous.is_some_and(is_credential_flag) {
        vec![Piece::Marker]
    } else {
        text(argument)
    }
}

/// Masks the value of an environment variable.
pub fn mask_env_value<'a>(name: &str, value: &'a str) -> Vec<Piece<'a>> {
    if is_credential_name(name) {
        vec![Piece::Marker]
    } else {
        text(value)
    }
}

/// Masks a `url` field, read as one URL.
pub fn mask_url(url: &str) -> Vec<Piece<'_>> {
    let mut ranges = Vec::new();
    url_ranges(url, 0, &mut ranges);
    pieces(url, ranges)
}

fn text(value: &str) -> Vec<Piece<'_>> {
    let mut ranges = Vec::new();
    text_ranges(value, &mut ranges);
    pieces(value, ranges)
}

fn is_credential_name(name: &str) -> bool {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .flat_map(|part| {
            part.as_bytes()
                .chunk_by(|a, b| !(a.is_ascii_lowercase() && b.is_ascii_uppercase()))
        })
        .any(|word| {
            CREDENTIAL_WORDS
                .iter()
                .any(|known| word.eq_ignore_ascii_case(known.as_bytes()))
                || CREDENTIAL_SUFFIXES.iter().any(|suffix| {
                    word.len()
                        .checked_sub(suffix.len())
                        .is_some_and(|at| word[at..].eq_ignore_ascii_case(suffix.as_bytes()))
                })
        })
}

fn is_credential_flag(argument: &str) -> bool {
    argument
        .strip_prefix('-')
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(is_assignment_name_byte))
        && is_credential_name(argument)
        && !NEGATING_PREFIXES.iter().any(|prefix| {
            argument
                .get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        })
}

const fn is_assignment_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-')
}

const fn is_header_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

/// Splits `text` into a non-empty leading name of `is_name` bytes and what follows it.
fn split_name(text: &str, is_name: fn(u8) -> bool) -> Option<(&str, &str)> {
    let end = text
        .bytes()
        .position(|byte| !is_name(byte))
        .unwrap_or(text.len());
    (end > 0).then(|| text.split_at(end))
}

/// The text rules T1 to T5: collects the ranges of `value` they mask.
fn text_ranges(value: &str, ranges: &mut Vec<Range<usize>>) {
    let end = value.len();
    let mut rest = value;

    // T1: `name=` is kept, and the rules start again on what follows a harmless name.
    while let Some((name, tail)) = split_name(rest, is_assignment_name_byte)
        && let Some(assigned) = tail.strip_prefix('=')
    {
        if is_credential_name(name) {
            ranges.push(end - assigned.len()..end);
            return;
        }
        rest = assigned;
    }

    // T2 and T3: `name: value`, or `name:value` under a credential name.
    if let Some((name, tail)) = split_name(rest, is_header_name_byte)
        && let Some(after) = tail.strip_prefix(':')
        && (after.starts_with(char::is_whitespace)
            || (is_credential_name(name) && !after.starts_with("//")))
    {
        ranges.push(end - after.len()..end);
        return;
    }

    // T4: every run without white space that holds a URL; T5 keeps everything else.
    let mut start = end - rest.len();
    for run in rest.split_inclusive(char::is_whitespace) {
        let url = run.trim_end();
        if url.contains("://") {
            url_ranges(url, start, ranges);
        }
        start += run.len();
    }
}

/// The URL steps of section 5.4; every step searches the original text. `base` is the offset of
/// `url` within the text the ranges refer to.
fn url_ranges(url: &str, base: usize, ranges: &mut Vec<Range<usize>>) {
    let start = url.find("://").map_or(0, |at| at + "://".len());
    let rest = &url[start..];

    // Userinfo, after every `://`. An authority that is not a host and a port was cut short by a raw
    // `/`, `?` or `#` in a password, so everything up to the extent's last `@` is masked.
    // Every unquoted extent reaches the end of `url`, so their last `@` is found once.
    let last_at = url.rfind('@');
    for (scheme_end, separator) in url.match_indices("://") {
        let from = scheme_end + separator.len();
        let (extent, quoted) = url_extent(url, scheme_end, from);
        let authority = authority(extent, quoted);
        let at = authority.rfind('@');
        let end = if is_host_and_port(&authority[at.map_or(0, |at| at + 1)..]) {
            at
        } else if quoted {
            extent.rfind('@')
        } else {
            last_at.and_then(|at| at.checked_sub(from))
        };
        if let Some(end) = end {
            ranges.push(base + from..base + from + end);
        }
    }

    let fragment = rest.find('#');
    let before_fragment = &rest[..fragment.unwrap_or(rest.len())];
    if let Some((head, query)) = before_fragment.split_once('?') {
        let mut offset = base + start + head.len() + 1;
        for segment in query.split(['&', '?']) {
            let end = offset + segment.len();
            match segment.split_once('=') {
                Some((name, value)) if is_credential_name(name) => {
                    ranges.push(end - value.len()..end);
                }
                None if !segment.is_empty() => ranges.push(offset..end),
                Some(_) | None => {}
            }
            offset = end + 1;
        }
    }

    if let Some(hash) = fragment {
        ranges.push(base + start + hash + 1..base + url.len());
    }
}

const fn is_scheme_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')
}

fn trailing_backslashes(text: &str) -> usize {
    text.len() - text.trim_end_matches('\\').len()
}

/// What the URL whose `://` is at `scheme_end` may reach, from `from` on, and whether it is quoted:
/// a quoted URL ends at the same quote with the same number of backslashes before it.
fn url_extent(url: &str, scheme_end: usize, from: usize) -> (&str, bool) {
    let rest = &url[from..];
    let before = url[..scheme_end].trim_end_matches(is_scheme_char);
    let Some(quote @ ('"' | '\'' | '`')) = before.chars().next_back() else {
        return (rest, false);
    };
    let escapes = trailing_backslashes(&before[..before.len() - quote.len_utf8()]);
    let end = rest
        .match_indices(quote)
        .find(|&(at, _)| trailing_backslashes(&rest[..at]) == escapes)
        .map_or(rest.len(), |(at, _)| at - escapes);
    (&rest[..end], true)
}

/// The authority at the start of `extent`: up to a path, query or fragment, to the next member of
/// a list, or, for an unquoted URL, to a `"` and the backslashes before it.
fn authority(extent: &str, quoted: bool) -> &str {
    for (at, c) in extent.char_indices() {
        match c {
            '/' | '?' | '#' => return &extent[..at],
            ',' | ';' | '|' | '&' if starts_list_member(&extent[at + 1..]) => return &extent[..at],
            '"' if !quoted => return extent[..at].trim_end_matches('\\'),
            _ => {}
        }
    }
    extent
}

/// Whether `text` starts with `name=`, or with a scheme and `://`.
fn starts_list_member(text: &str) -> bool {
    split_name(text, is_assignment_name_byte).is_some_and(|(_, tail)| tail.starts_with('='))
        || text.starts_with(|c: char| c.is_ascii_alphabetic())
            && text.trim_start_matches(is_scheme_char).starts_with("://")
}

/// Whether `text` is a host, bracketed or without `:`, optionally followed by a port.
fn is_host_and_port(text: &str) -> bool {
    let is_port = |port: &str| {
        port.is_empty()
            || port.strip_prefix(':').is_some_and(|digits| {
                (1..=5).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
            })
    };
    text.strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .is_some_and(|(_, port)| is_port(port))
        || is_port(&text[text.find(':').unwrap_or(text.len())..])
}

/// Merges ranges that overlap or touch and cuts `value` into kept text and markers.
fn pieces(value: &str, mut ranges: Vec<Range<usize>>) -> Vec<Piece<'_>> {
    ranges.sort_unstable_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }

    let mut pieces = Vec::with_capacity(merged.len() * 2 + 1);
    let mut kept_from = 0;
    for range in merged {
        if kept_from < range.start {
            pieces.push(Piece::Kept(&value[kept_from..range.start]));
        }
        pieces.push(Piece::Marker);
        kept_from = range.end;
    }
    if kept_from < value.len() {
        pieces.push(Piece::Kept(&value[kept_from..]));
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `#` stands for the marker, as in the tables of ADR-786.
    fn rendered(pieces: &[Piece<'_>]) -> String {
        pieces
            .iter()
            .map(|piece| match piece {
                Piece::Kept(text) => text,
                Piece::Marker => "#",
            })
            .collect()
    }

    #[test]
    fn text_rules_follow_the_table_of_the_decision_record() {
        for (input, expected) in [
            ("--api-key=v", "--api-key=#"),
            ("--env=TOKEN=v", "--env=TOKEN=#"),
            ("--url=https://h/p?token=v", "--url=https://h/p?token=#"),
            ("TOKEN=", "TOKEN=#"),
            ("Authorization: Bearer v", "Authorization:#"),
            ("KEY: https://u:p@h", "KEY:#"),
            ("X-Pat:v", "X-Pat:#"),
            ("host:8080", "host:8080"),
            ("see https://u:p@h/a now", "see https://#@h/a now"),
            ("pkg-a", "pkg-a"),
            ("", ""),
        ] {
            assert_eq!(rendered(&text(input)), expected, "{input}");
        }
    }

    #[test]
    fn url_steps_follow_the_table_of_the_decision_record() {
        for (input, expected) in [
            ("https://u:p@h", "https://#@h"),
            ("https://@h", "https://#@h"),
            (
                "https://h/p?sig=x&region=eu&bare",
                "https://h/p?sig=#&region=eu&#",
            ),
            (
                "https://h/p?email=a@b&token=x&r=eu",
                "https://h/p?email=a@b&token=#&r=eu",
            ),
            (
                "git+https://github.com/good/repo@v1",
                "git+https://github.com/good/repo@v1",
            ),
            ("https://h:8080/@scope/pkg", "https://h:8080/@scope/pkg"),
            (
                "https://[::1]:8080/@scope/pkg",
                "https://[::1]:8080/@scope/pkg",
            ),
            ("https://u:p@h/repo@v1", "https://#@h/repo@v1"),
            ("https://u:p@[::1]:8080/x", "https://#@[::1]:8080/x"),
            ("https://u:p/w@h", "https://#@h"),
            ("https://u:/w@h", "https://#@h"),
            ("https://me@corp.example:p/w@h", "https://#@h"),
            (
                "https://h/?to=https://u:p@h2&token=s",
                "https://h/?to=https://#@h2&token=#",
            ),
            ("https://u:p?x=1@h/p?token=s", "https://#@h/p?token=#"),
            ("https://h/p#f?token=x", "https://h/p##"),
            ("https://h/p?token=", "https://h/p?token=#"),
            ("https://h/p#", "https://h/p##"),
            ("u@h/p?token=x", "u@h/p?token=#"),
        ] {
            assert_eq!(rendered(&mask_url(input)), expected, "{input}");
        }
    }

    #[test]
    fn urls_inside_text_follow_the_table_of_the_decision_record() {
        for unchanged in [
            r#"{"url":"https://api:8443","from":"b@c"}"#,
            r#"{\"url\":\"https://api:8443\",\"from\":\"b@c\"}"#,
            "{'url':'https://api:8443','from':'b@c'}",
            "{`url`:`https://api:8443`,`from`:`b@c`}",
            r#"{"msg":"see https://h:80","from":"b@c"}"#,
            "url=https://h,from=b@c",
            "url=https://h;from=b@c",
            "url=https://h|from=b@c",
            "url=https://h&from=b@c",
        ] {
            assert_eq!(
                rendered(&mask_env_value("CONFIG", unchanged)),
                unchanged,
                "{unchanged}"
            );
        }
        for (input, expected) in [
            (
                r#"{"url":"https://u:p@h","from":"b@c"}"#,
                r#"{"url":"https://#@h","from":"b@c"}"#,
            ),
            (
                r#"{"url":"https://u:p\"w@h","from":"b@c"}"#,
                r#"{"url":"https://#@h","from":"b@c"}"#,
            ),
            (
                r#"{"url":"https://u:p/w@h","from":"b@c"}"#,
                r#"{"url":"https://#@h","from":"b@c"}"#,
            ),
            ("https://a:443,https://u:p@b", "https://a:443,https://#@b"),
            ("https://us,er:pw@h", "https://#@h"),
            ("https://to'ken@h", "https://#@h"),
            (r#"https://u:p"w@h"#, "https://#@h"),
        ] {
            assert_eq!(
                rendered(&mask_env_value("CONFIG", input)),
                expected,
                "{input}"
            );
        }
    }

    #[test]
    fn a_credential_flag_masks_the_next_argument() {
        for flag in ["--token", "-apiKey", "--db.password", "--MYPASSWORD"] {
            assert_eq!(mask_argument(Some(flag), "v"), [Piece::Marker], "{flag}");
        }
        for flag in [
            "--keyspace",
            "--bypass",
            "--NO-auth",
            "--skip-auth",
            "--disable-token",
            "--without-key",
            "token",
            "--token=x",
        ] {
            assert_eq!(mask_argument(Some(flag), "v"), [Piece::Kept("v")], "{flag}");
        }
    }
}
