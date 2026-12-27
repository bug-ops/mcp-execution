//! Which part of a URL written with `${NAME}` references names the host, and whether the values
//! of those references leave the request going there.
//!
//! A project's URL is approved as it is written and requested as it is expanded, so a value must
//! not be able to move the request to another host than the written text shows.

use super::expand::next_reference;
use url::Url;

/// What ends the authority of an `http` URL.
const DELIMITERS: [char; 4] = ['/', '\\', '?', '#'];

/// The part of a written URL that names where the request goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrittenOrigin<'a> {
    /// The URL starts with one reference that brings scheme and host, as `${BASE}/mcp`.
    Base(&'a str),
    /// The URL writes `scheme://authority`.
    Authority {
        /// The text before `:`.
        scheme: &'a str,
        /// The text between the slashes and the path.
        authority: &'a str,
        /// The URL up to the end of the authority.
        origin: &'a str,
    },
}

/// Finds where `url` names its host; `None` when its text does not say.
pub fn written_origin(url: &str) -> Option<WrittenOrigin<'_>> {
    if let Some(("", _, after)) = next_reference(url)
        && (after.is_empty() || after.starts_with(DELIMITERS))
    {
        return Some(WrittenOrigin::Base(&url[..url.len() - after.len()]));
    }
    let slashes = find_literal(url, |c| DELIMITERS.contains(&c))?;
    let scheme = url[..slashes].strip_suffix(':')?;
    let rest = &url[slashes..];
    if !rest.starts_with("//") {
        return None;
    }
    let start = url.len() - rest.trim_start_matches(['/', '\\']).len();
    let end = find_literal(&url[start..], |c| DELIMITERS.contains(&c))
        .map_or(url.len(), |end| start + end);
    Some(WrittenOrigin::Authority {
        scheme,
        authority: &url[start..end],
        origin: &url[..end],
    })
}

/// Whether the values of the references of `url` leave it reaching the host its text names.
/// `expand` gives a part of `url` as the server is given it.
pub fn keeps_the_written_host(url: &str, mut expand: impl FnMut(&str) -> String) -> bool {
    if next_reference(url).is_none() {
        return true;
    }
    match written_origin(url) {
        None => false,
        Some(WrittenOrigin::Base(reference)) => {
            Url::parse(&expand(reference)).is_ok_and(|base| base.has_host())
        }
        Some(WrittenOrigin::Authority {
            scheme, authority, ..
        }) => {
            let scheme = expand(scheme);
            let expanded = expand(authority);
            // A value may fill in a host or a port, never end the authority or add a userinfo.
            is_scheme(&scheme)
                && !expanded.is_empty()
                && !expanded.contains(|c: char| {
                    DELIMITERS.contains(&c) || c.is_whitespace() || c.is_control()
                })
                && expanded.matches('@').count() == literal_text(authority).matches('@').count()
        }
    }
}

fn is_scheme(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// `text` without its references.
fn literal_text(text: &str) -> String {
    let mut literal = String::new();
    let mut rest = text;
    while let Some((before, _, after)) = next_reference(rest) {
        literal.push_str(before);
        rest = after;
    }
    literal.push_str(rest);
    literal
}

/// The position of the first character outside every reference that `matches`.
fn find_literal(text: &str, matches: impl Fn(char) -> bool) -> Option<usize> {
    let mut rest = text;
    loop {
        let offset = text.len() - rest.len();
        let (literal, after) = match next_reference(rest) {
            Some((before, _, after)) => (before, Some(after)),
            None => (rest, None),
        };
        if let Some(at) = literal.find(&matches) {
            return Some(offset + at);
        }
        rest = after?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` with `${V}` replaced by `value`.
    fn with(value: &'static str) -> impl FnMut(&str) -> String {
        move |text| text.replace("${V}", value)
    }

    #[test]
    fn a_value_cannot_move_the_request_to_another_host() {
        for (url, value) in [
            // Ends the authority before the host that is shown.
            ("http://127.0.0.1:1${V}good.example/mcp", "/x"),
            ("https://evil.example${V}.good.example/", "?"),
            ("https://evil.example${V}.good.example/", "#"),
            ("https://evil.example${V}.good.example/", "\\"),
            // Turns the shown host into a userinfo.
            ("https://good.example${V}/mcp", "@evil.example"),
            // Leaves no host, so the first path segment becomes it.
            ("https://${V}/evil.example/mcp", ""),
            ("https://${V}/evil.example/mcp", "\t"),
            // The scheme brings a host of its own.
            ("${V}://good.example/mcp", "https://evil.example/?x="),
            // A base that is no URL with a host lets the rest name one.
            ("${V}/evil.example/mcp", "https:"),
            // Nothing says where the host is.
            ("${V}good.example/mcp", "https://evil.example/"),
            ("${V}@good.example/mcp", "https://evil.example/"),
            ("https:${V}/good.example", "//evil.example"),
            ("http${V}good.example", "://evil.example/"),
        ] {
            assert!(!keeps_the_written_host(url, with(value)), "{url} {value:?}");
        }
    }

    #[test]
    fn a_value_may_fill_in_the_host_the_port_or_the_base() {
        for (url, value) in [
            ("https://${V}/mcp", "h.example"),
            ("https://${V}.good.example/mcp", "tenant"),
            ("https://good.example:${V}/mcp", "8443"),
            ("${V}://good.example/mcp", "https"),
            ("${V}/mcp?v=1", "https://h.example/api"),
            ("${V}", "https://h.example/mcp"),
            ("https://good.example/s/${V}/mcp", "a/b?c#d@e"),
            ("https://u@good.example/${V}", "x"),
        ] {
            assert!(keeps_the_written_host(url, with(value)), "{url} {value:?}");
        }
    }

    #[test]
    fn the_origin_is_read_with_the_grammar_of_expansion() {
        assert_eq!(
            written_origin("${BASE:-https://a.example/x}/mcp"),
            Some(WrittenOrigin::Base("${BASE:-https://a.example/x}"))
        );
        // A reference ends at its first `}`, so `/x}` is literal text.
        assert_eq!(
            written_origin("${A:-${B}/x}"),
            Some(WrittenOrigin::Base("${A:-${B}"))
        );
        assert_eq!(written_origin("${A}.example/x"), None);
        assert_eq!(
            written_origin("https:////${H:-a/b}:1/p"),
            Some(WrittenOrigin::Authority {
                scheme: "https",
                authority: "${H:-a/b}:1",
                origin: "https:////${H:-a/b}:1",
            })
        );
    }
}
