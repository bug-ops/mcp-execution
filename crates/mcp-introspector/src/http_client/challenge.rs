//! The `Bearer` challenge of a `WWW-Authenticate` header (RFC 6750, RFC 9110 section 11).
//!
//! `rmcp` reports every 401 and 403 that carries the header as an OAuth refusal, so the scheme
//! and the `error` parameter are checked here.

use std::fmt::Write as _;

use mcp_execution_core::untrusted::MAX_UNTRUSTED_FIELD_LEN;

/// What a `Bearer` challenge says about the refusal.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct BearerChallenge {
    /// Whether `error` is `insufficient_scope`.
    pub(super) insufficient_scope: bool,
    /// The `scope` parameter.
    pub(super) scope: Option<Scope>,
}

/// A `scope` parameter.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Scope {
    /// The value with its quoted pairs resolved.
    pub(super) value: String,
    /// Whether it was written with a backslash, so that it reads differently from what the
    /// server sent.
    escaped: bool,
}

impl BearerChallenge {
    /// The first `Bearer` challenge of `value`, which may list several challenges.
    pub(super) fn parse(value: &str) -> Option<Self> {
        let mut bearer: Option<Self> = None;
        let mut rest = value;
        loop {
            rest = rest.trim_start_matches([' ', '\t', ',']);
            if rest.is_empty() {
                return bearer;
            }
            let end = rest.find([' ', '\t', ',', '=', '"']).unwrap_or(rest.len());
            let (name, tail) = rest.split_at(end);
            let tail = tail.trim_start_matches([' ', '\t']);
            if let Some(after) = tail.strip_prefix('=') {
                let written = after.trim_start_matches([' ', '\t']);
                let (value, after) = read_value(written);
                if let Some(challenge) = &mut bearer {
                    let escaped = written[..written.len() - after.len()].contains('\\');
                    challenge.set(name, value, escaped);
                }
                rest = after;
            } else if name.is_empty() {
                // A quoted string where a name belongs.
                rest = read_value(tail).1;
            } else {
                // A name that no `=` follows starts the next challenge.
                if bearer.is_some() {
                    return bearer;
                }
                bearer = name.eq_ignore_ascii_case("bearer").then(Self::default);
                rest = tail;
            }
        }
    }

    fn set(&mut self, name: &str, value: String, escaped: bool) {
        if name.eq_ignore_ascii_case("error") {
            self.insufficient_scope = value == "insufficient_scope";
        } else if name.eq_ignore_ascii_case("scope") {
            self.scope = Some(Scope { value, escaped });
        }
    }

    /// The scope that may be shown: one written without a backslash that holds only the
    /// characters of RFC 6749 section 3.3 and the spaces between its tokens. A secret that the
    /// server repeats then reads as it was sent.
    pub(super) fn kept_scope(&self) -> Option<&str> {
        let scope = self.scope.as_ref().filter(|scope| !scope.escaped)?;
        let allowed = |c: char| c == ' ' || (c.is_ascii_graphic() && c != '"' && c != '\\');
        (scope.value.chars().all(allowed) && !scope.value.trim().is_empty())
            .then_some(scope.value.as_str())
    }

    /// The challenge as a header value that holds nothing the server wrote but the kept
    /// scope, cut to the length of a field, followed by `note`.
    pub(super) fn reduced(&self, note: &str) -> String {
        let mut header = "Bearer".to_owned();
        if self.insufficient_scope {
            header.push_str(r#" error="insufficient_scope","#);
        }
        if let Some(scope) = self.kept_scope() {
            let scope = &scope[..scope.floor_char_boundary(MAX_UNTRUSTED_FIELD_LEN)];
            // Writing to a `String` cannot fail.
            let _written = write!(header, r#" scope="{scope}","#);
        }
        header.push(' ');
        header.push_str(note);
        header
    }
}

/// The token or quoted string at the start of `text`, and what follows it.
fn read_value(text: &str) -> (String, &str) {
    let Some(quoted) = text.strip_prefix('"') else {
        let end = text.find([' ', '\t', ',']).unwrap_or(text.len());
        let (token, rest) = text.split_at(end);
        return (token.to_owned(), rest);
    };
    let mut value = String::new();
    let mut chars = quoted.char_indices();
    while let Some((index, c)) = chars.next() {
        match c {
            '"' => return (value, &quoted[index + 1..]),
            '\\' => value.extend(chars.next().map(|(_, escaped)| escaped)),
            other => value.push(other),
        }
    }
    (value, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn challenge(insufficient_scope: bool, scope: Option<(&str, bool)>) -> BearerChallenge {
        BearerChallenge {
            insufficient_scope,
            scope: scope.map(|(value, escaped)| Scope {
                value: value.to_owned(),
                escaped,
            }),
        }
    }

    #[test]
    fn a_bearer_challenge_is_found_in_any_form() {
        for value in [
            "Bearer",
            "bEaReR",
            r#"Bearer realm="x, Basic", resource_metadata="https://h/.well-known/x""#,
            r#"Basic realm="files", Bearer"#,
            r#"Negotiate abc==, Bearer realm="x""#,
            "Bearer error=invalid_token",
        ] {
            assert_eq!(
                BearerChallenge::parse(value),
                Some(challenge(false, None)),
                "{value}"
            );
        }
    }

    #[test]
    fn another_scheme_is_not_a_bearer_challenge() {
        for value in [
            "",
            "Basic",
            r#"Basic realm="Bearer""#,
            r#"Digest realm="x", qop="auth""#,
            "Bearerish",
            r#""Bearer""#,
            "=Bearer",
        ] {
            assert_eq!(BearerChallenge::parse(value), None, "{value}");
        }
    }

    #[test]
    fn error_and_scope_are_read_from_the_bearer_challenge_only() {
        for (value, expected) in [
            (
                r#"Bearer error="insufficient_scope", scope="a:read a:write""#,
                challenge(true, Some(("a:read a:write", false))),
            ),
            (
                "Bearer SCOPE=repo, Error = insufficient_scope",
                challenge(true, Some(("repo", false))),
            ),
            (
                r#"Bearer scope="a\"b\\c""#,
                challenge(false, Some((r#"a"b\c"#, true))),
            ),
            (
                r#"Bearer scope="cut"#,
                challenge(false, Some(("cut", false))),
            ),
            (
                r#"Bearer, Basic error="insufficient_scope", scope="x""#,
                challenge(false, None),
            ),
            (
                r#"Basic scope="x", Bearer error="insufficient_scope""#,
                challenge(true, None),
            ),
        ] {
            assert_eq!(BearerChallenge::parse(value), Some(expected), "{value}");
        }
    }

    #[test]
    fn only_a_scope_of_scope_characters_written_as_it_reads_is_kept() {
        let kept = |value: &str| {
            BearerChallenge::parse(value)
                .unwrap()
                .kept_scope()
                .map(str::to_owned)
        };

        assert_eq!(
            kept(r#"Bearer scope="a:read https://h/x.y""#).as_deref(),
            Some("a:read https://h/x.y")
        );
        for value in [
            r#"Bearer scope="a\b""#,
            r#"Bearer scope="a\"b""#,
            r"Bearer scope=a\b",
            "Bearer scope=\"a\tb\"",
            "Bearer scope=\"caf\u{e9}\"",
            r#"Bearer scope="""#,
            r#"Bearer scope="  ""#,
        ] {
            assert_eq!(kept(value), None, "{value}");
        }
    }

    #[test]
    fn a_reduced_challenge_reads_back_and_keeps_nothing_else() {
        for original in [
            challenge(false, None),
            challenge(true, None),
            challenge(true, Some(("a:read b", false))),
        ] {
            let header = original.reduced("withheld: it repeats part of the request");

            assert_eq!(BearerChallenge::parse(&header), Some(original), "{header}");
        }
        let header = challenge(true, Some((r#"a"b"#, true))).reduced("withheld");
        assert_eq!(BearerChallenge::parse(&header), Some(challenge(true, None)));
    }
}
