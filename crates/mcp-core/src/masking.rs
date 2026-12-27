//! Which parts of a server definition are credentials (ADR-786, section 5).
//!
//! [`DefinitionFingerprint`](crate::provenance::DefinitionFingerprint) hashes what these rules
//! keep, and `server approve` of the CLI shows by the same rules what it may not print. They are a stored format under its domain tag: changing a rule, its order or a word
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

/// Masks an argument, which is a credential as a whole after a credential flag, unless it is a
/// web URL of a host without userinfo or connection parameters.
pub fn mask_argument<'a>(previous: Option<&str>, argument: &'a str) -> Vec<Piece<'a>> {
    pieces(argument, argument_credentials(previous, argument))
}

/// Masks the value of an environment variable.
pub fn mask_env_value<'a>(name: &str, value: &'a str) -> Vec<Piece<'a>> {
    pieces(value, env_credentials(name, value))
}

/// Masks a `url` field, read as one URL.
pub fn mask_url(url: &str) -> Vec<Piece<'_>> {
    pieces(url, url_credentials(url))
}

/// The byte ranges of the argument `argument` that are credentials, merged and in order.
///
/// `previous` is the argument before it. A range can be empty. These are the ranges that
/// [`DefinitionFingerprint`](crate::provenance::DefinitionFingerprint) replaces by a marker.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::argument_credentials;
///
/// assert_eq!(argument_credentials(Some("--token"), "abc"), [0..3]);
/// assert_eq!(argument_credentials(None, "--api-key=abc"), [10..13]);
/// assert!(argument_credentials(None, "serve").is_empty());
/// ```
#[must_use]
pub fn argument_credentials(previous: Option<&str>, argument: &str) -> Vec<Range<usize>> {
    if !argument.starts_with('-')
        && previous.is_some_and(is_credential_flag)
        && !is_endpoint_url(argument)
    {
        std::iter::once(0..argument.len()).collect()
    } else {
        text_credentials(argument)
    }
}

/// The byte ranges of the value of the environment variable or header `name` that are
/// credentials, merged and in order.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::env_credentials;
///
/// assert_eq!(env_credentials("API_KEY", "abc"), [0..3]);
/// assert!(env_credentials("LOG_LEVEL", "debug").is_empty());
/// ```
#[must_use]
pub fn env_credentials(name: &str, value: &str) -> Vec<Range<usize>> {
    if is_credential_name(name) && !is_endpoint_url(value) {
        std::iter::once(0..value.len()).collect()
    } else {
        text_credentials(value)
    }
}

/// The byte ranges of a `url` field that are credentials, merged and in order.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::url_credentials;
///
/// assert_eq!(url_credentials("https://u:p@h/mcp"), [8..11]);
/// ```
#[must_use]
pub fn url_credentials(url: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    url_ranges(url, 0, &mut ranges);
    merged(ranges)
}

/// The byte ranges of `url` that the userinfo step alone masks.
///
/// A range that holds `/`, `?`, `#` or `\` can hide the host that the client would reach.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::url_userinfo;
///
/// assert_eq!(url_userinfo("https://u:p/w@h"), [8..13]);
/// assert!(url_userinfo("https://h/p?token=x").is_empty());
/// ```
#[must_use]
pub fn url_userinfo(url: &str) -> Vec<Range<usize>> {
    userinfo_ranges(url).collect()
}

fn text_credentials(value: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    text_ranges(value, &mut ranges);
    merged(ranges)
}

/// The words of a name, as section 5.1 splits it.
fn name_words(name: &str) -> impl DoubleEndedIterator<Item = &[u8]> {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .flat_map(|part| {
            part.as_bytes()
                .chunk_by(|a, b| !(a.is_ascii_lowercase() && b.is_ascii_uppercase()))
        })
}

fn is_credential_word(word: &[u8]) -> bool {
    CREDENTIAL_WORDS
        .iter()
        .any(|known| word.eq_ignore_ascii_case(known.as_bytes()))
        || CREDENTIAL_SUFFIXES.iter().any(|suffix| {
            word.len()
                .checked_sub(suffix.len())
                .is_some_and(|at| word[at..].eq_ignore_ascii_case(suffix.as_bytes()))
        })
}

fn is_credential_name(name: &str) -> bool {
    name_words(name).any(is_credential_word)
}

/// Whether the name says its value is the credential itself, as `x-api-key` and `session-id` do
/// and `auth-mcp` does not: it ends in a credential word, or in one followed by `id`.
fn names_a_credential_value(name: &str) -> bool {
    let mut words = name_words(name).rev();
    let last = words.next();
    let named = if last.is_some_and(|word| word.eq_ignore_ascii_case(b"id")) {
        words.next()
    } else {
        last
    };
    named.is_some_and(is_credential_word)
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

/// Schemes whose authority names a server; others, as `discord` and `tgram`, put a token there.
const WEB_SCHEMES: [&str; 4] = ["http", "https", "ws", "wss"];

/// Whether `value` is one web URL of a host and an optional port, with no white space, userinfo or
/// connection-string parameters. Under a credential name such a value is an endpoint and not a
/// credential.
fn is_endpoint_url(value: &str) -> bool {
    let Some((scheme, rest)) = value.split_once("://") else {
        return false;
    };
    let before_query = value.split(['?', '#']).next().unwrap_or_default();
    let server = authority(rest, true);
    WEB_SCHEMES
        .iter()
        .any(|web| scheme.eq_ignore_ascii_case(web))
        && !server.is_empty()
        && !server.starts_with(':')
        && is_host_and_port(server)
        && !value.contains(char::is_whitespace)
        && !value.contains([';', ',', '|'])
        && !before_query.contains('=')
        && userinfo_ranges(value).next().is_none()
}

/// Longest text read as an image tag: enough for `sha-` and a full commit hash.
const MAX_IMAGE_TAG_LEN: usize = 48;

/// Whether `name:tail` names a container image: a lower-case repository whose name does not end in
/// a credential word, followed by a tag, or by a port and a lower-case path for a registry.
///
/// The name decides first, because an API key can have the shape of any tag.
fn is_image_reference(name: &str, tail: &str) -> bool {
    if !name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        || name.bytes().any(|byte| byte.is_ascii_uppercase())
        || names_a_credential_value(name)
    {
        return false;
    }
    if let Some((port, path)) = tail.split_once('/') {
        let repository = &path[..path.find([':', '@']).unwrap_or(path.len())];
        return (1..=5).contains(&port.len())
            && port.bytes().all(|b| b.is_ascii_digit())
            && !repository.is_empty()
            && repository
                .bytes()
                .all(|b| is_assignment_name_byte(b) && !b.is_ascii_uppercase() || b == b'/')
            && path[repository.len()..].len() <= MAX_IMAGE_TAG_LEN + "@sha256:".len() + 64;
    }
    let tag = match tail.split_once('@') {
        Some((tag, digest)) if digest.starts_with("sha256:") => tag,
        Some(_) => return false,
        None => tail,
    };
    tag.len() <= MAX_IMAGE_TAG_LEN
        && tag.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && tag.bytes().all(is_assignment_name_byte)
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
        if is_credential_name(name) && !is_endpoint_url(assigned) {
            ranges.push(end - assigned.len()..end);
            return;
        }
        rest = assigned;
    }

    // T2 and T3: `name: value`, or `name:value` under a credential name. Under a credential name
    // neither applies to an endpoint URL, and T3 not to an image reference.
    if let Some((name, tail)) = split_name(rest, is_header_name_byte)
        && let Some(after) = tail.strip_prefix(':')
        && !(is_credential_name(name) && is_endpoint_url(after.trim()))
        && (after.starts_with(char::is_whitespace)
            || (is_credential_name(name)
                && !after.starts_with("//")
                && !is_image_reference(name, after)))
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

    ranges.extend(userinfo_ranges(url).map(|range| base + range.start..base + range.end));

    let fragment = rest.find('#');
    let before_fragment = &rest[..fragment.unwrap_or(rest.len())];
    if let Some((head, query)) = before_fragment.split_once('?') {
        let mut offset = base + start + head.len() + 1;
        for segment in query.split(['&', '?']) {
            let end = offset + segment.len();
            match segment.split_once('=') {
                Some((name, value)) if is_credential_name(name) && !is_endpoint_url(value) => {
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

/// Step 1 of the URL steps: the userinfo after every `://`.
///
/// An authority that is not a host and a port was cut short by a raw `/`, `?` or `#` in a
/// password, so everything up to the extent's last `@` is masked.
fn userinfo_ranges(url: &str) -> impl Iterator<Item = Range<usize>> {
    // Every unquoted extent reaches the end of `url`, so their last `@` is found once.
    let last_at = url.rfind('@');
    url.match_indices("://")
        .filter_map(move |(scheme_end, separator)| {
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
            end.map(|end| from..from + end)
        })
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

/// Merges ranges that overlap or touch.
fn merged(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.sort_unstable_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// Cuts `value` into kept text and one marker for each of the merged `ranges`.
fn pieces(value: &str, ranges: Vec<Range<usize>>) -> Vec<Piece<'_>> {
    let mut pieces = Vec::with_capacity(ranges.len() * 2 + 1);
    let mut kept_from = 0;
    for range in ranges {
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

    fn text(value: &str) -> Vec<Piece<'_>> {
        pieces(value, text_credentials(value))
    }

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
    fn an_endpoint_url_and_an_image_reference_are_kept_under_a_credential_name() {
        for (input, expected) in [
            ("AUTH_URL=https://h/t", "AUTH_URL=https://h/t"),
            (
                "--auth-url=https://h?token=v",
                "--auth-url=https://h?token=#",
            ),
            ("Auth-Url: https://h", "Auth-Url: https://h"),
            ("X-Auth:https://h", "X-Auth:https://h"),
            ("AUTH_URL=https://u:p@h", "AUTH_URL=#"),
            ("AUTH_URL=h.example", "AUTH_URL=#"),
            ("KEY: https://h and more", "KEY:#"),
            ("session-manager:v1", "session-manager:v1"),
            ("auth-mcp:1.0-alpine", "auth-mcp:1.0-alpine"),
            ("auth-mcp:latest", "auth-mcp:latest"),
            ("auth-mcp:1.0@sha256:ab12", "auth-mcp:1.0@sha256:ab12"),
            ("auth-registry:5000/a/b:1", "auth-registry:5000/a/b:1"),
            ("auth-mcp:7", "auth-mcp:7"),
            ("auth-mcp:edge", "auth-mcp:edge"),
            ("auth-mcp:stable", "auth-mcp:stable"),
            ("auth-mcp:1.0rc1", "auth-mcp:1.0rc1"),
            ("auth-mcp:2024-11-01", "auth-mcp:2024-11-01"),
            (
                "auth-mcp:sha-0123456789abcdef0123456789abcdef01234567",
                "auth-mcp:sha-0123456789abcdef0123456789abcdef01234567",
            ),
            (
                "auth-mcp:sk-0123456789abcdef0123456789abcdef0123456789abcdef",
                "auth-mcp:#",
            ),
            ("auth-mcp:a+b/c", "auth-mcp:#"),
            ("password:12.34", "password:#"),
            ("session-id:1700000000.12345678", "session-id:#"),
            (
                "auth-token:v1-0123456789abcdef0123456789abc",
                "auth-token:#",
            ),
            ("x-api-key:v2-abc123", "x-api-key:#"),
            (
                "x-api-key:12345/0123456789abcdef0123456789abcdef0123456789abcdef",
                "x-api-key:#",
            ),
            ("vault-key:1.0", "vault-key:#"),
            ("mypassword:latest", "mypassword:#"),
            ("Auth-Mcp:1.0", "Auth-Mcp:#"),
            ("password:v1.public.x", "password:#"),
            ("token:123456/x y", "token:#"),
            ("x-api-key:value", "x-api-key:#"),
            ("X-Api-Key:value", "X-Api-Key:#"),
            (
                "x-api-key:v1.0-0123456789abcdef01234567-0123456789abcdef",
                "x-api-key:#",
            ),
            ("x-api-key:12345/AbCd+secret", "x-api-key:#"),
            ("x-api-key:12345/AbCd", "x-api-key:#"),
        ] {
            assert_eq!(rendered(&text(input)), expected, "{input}");
        }
        assert_eq!(
            rendered(&mask_env_value("TOKEN_URL", "https://h/p?sig=v&r=eu")),
            "https://h/p?sig=#&r=eu"
        );
        assert_eq!(
            mask_argument(Some("--token"), "https://u:p@h"),
            [Piece::Marker]
        );
    }

    #[test]
    fn a_url_with_connection_parameters_stays_masked_under_a_credential_name() {
        for url in [
            "sqlserver://db.local;user=sa;password=hunter2",
            "redis://db.local:6379,password=hunter2",
            "amqp://db.local|password=hunter2",
            "https://h/p&password=hunter2",
            "https://h/p?r=eu;password=hunter2",
        ] {
            assert_eq!(rendered(&mask_env_value("DB_DSN", url)), "#", "{url}");
            for (input, expected) in [
                (format!("DB_DSN={url}"), "DB_DSN=#"),
                (format!("Db-Dsn: {url}"), "Db-Dsn:#"),
                (format!("db-dsn:{url}"), "db-dsn:#"),
            ] {
                assert_eq!(rendered(&text(&input)), expected, "{input}");
            }
            assert_eq!(mask_argument(Some("--dsn"), url), [Piece::Marker], "{url}");
        }
        assert_eq!(
            rendered(&mask_url("https://h?auth=sqlserver://h;password=hunter2")),
            "https://h?auth=#"
        );
        let endpoint = "https://h/p?a=1&region=eu";
        assert_eq!(rendered(&mask_env_value("AUTH_URL", endpoint)), endpoint);
    }

    #[test]
    fn only_a_web_url_of_a_host_is_kept_under_a_credential_name() {
        for url in [
            "postgres://admin:hunter2",
            "postgres://admin:hunter2/app",
            "redis://:hunter2",
            "postgres://admin:hunter2%40db/app",
            "tgram://123456789:AAExample/chat",
            "x://[::1]hunter2",
            "discord://123456/hunter2",
            "slack://T1/B2/hunter2",
            "ss://aHVudGVyMg",
            "token://hunter2",
            "https://admin:hunter2",
            "https://[::1]hunter2",
            "https:///hunter2",
            "https://:443",
            "https://h:${PORT}/t",
        ] {
            assert_eq!(rendered(&mask_env_value("DB_PASSWORD", url)), "#", "{url}");
        }
        for url in [
            "http://h",
            "HTTPS://h/t",
            "ws://h:8080/t",
            "wss://[::1]:443/t",
        ] {
            assert_eq!(rendered(&mask_env_value("DB_PASSWORD", url)), url, "{url}");
        }
    }

    #[test]
    fn only_a_scheme_makes_a_value_under_a_credential_name_a_url() {
        for input in ["TOKEN=s3cr!t://x", "TOKEN=1abc://x", "TOKEN=://x"] {
            assert_eq!(rendered(&text(input)), "TOKEN=#", "{input}");
        }
    }

    #[test]
    fn an_image_reference_ends_at_its_limits() {
        for kept in [
            "auth-mcp:_edge".to_string(),
            format!("auth-mcp:{}", "1".repeat(48)),
            format!("auth-registry:65535/img:{}", "1".repeat(119)),
        ] {
            assert_eq!(rendered(&text(&kept)), kept, "{kept}");
        }
        for masked in [
            "auth-Mcp:1.0".to_string(),
            "auth-mcp:-edge".to_string(),
            format!("auth-mcp:{}", "1".repeat(49)),
            format!("auth-registry:5000/img:{}", "1".repeat(120)),
            "auth-registry:123456/img".to_string(),
            "auth-registry:port/img".to_string(),
            "auth-registry:5000/".to_string(),
            "auth-registry:5000/Img:1".to_string(),
            "auth-registry:5000/a+b".to_string(),
        ] {
            let name = masked.split(':').next().unwrap_or_default();
            assert_eq!(rendered(&text(&masked)), format!("{name}:#"), "{masked}");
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
