//! Keeps a secret of a request out of the errors and logs of its failure: the request URL, and
//! the text a server sends back that can repeat it.

use std::collections::HashMap;

use http::header::AUTHORIZATION;
use http::{HeaderName, HeaderValue};
use mcp_execution_core::untrusted::MAX_UNTRUSTED_FIELD_LEN;
use rmcp::model::{ErrorData, ServerJsonRpcMessage};
use rmcp::transport::streamable_http_client::{StreamableHttpError, StreamableHttpPostResponse};

use super::challenge::BearerChallenge;
use super::error_reply;

/// Shorter parts of a request are not looked for: they match ordinary words.
const MIN_SECRET_LEN: usize = 6;

const WITHHELD: &str = "withheld: it repeats part of the request";

const TOO_LONG: &str = "cut: it is too long";

/// Cuts server text to the length of a field, so that it cannot flood an error or a log (#909).
fn bounded(mut text: String) -> String {
    text.truncate(text.floor_char_boundary(MAX_UNTRUSTED_FIELD_LEN));
    text
}

/// The parts of one request that may be secret: the path, query and userinfo of its URL, and
/// the values of the caller's headers.
#[derive(Clone)]
pub(super) struct RequestSecrets(Vec<String>);

impl RequestSecrets {
    /// The parts of the request `client` would send to `uri` with these headers.
    pub(super) fn new(
        client: &reqwest::Client,
        uri: &str,
        auth_header: Option<&str>,
        headers: &HashMap<HeaderName, HeaderValue>,
    ) -> Self {
        let mut parts = Vec::new();
        // The `Authorization` that `reqwest` makes of the URL's userinfo, taken from a request
        // it builds, so that it is what is sent.
        let of_userinfo = client
            .post(uri)
            .build()
            .ok()
            .and_then(|request| request.headers().get(AUTHORIZATION).cloned());
        if let Ok(url) = url::Url::parse(uri) {
            // A server may repeat these as sent or percent-decoded.
            let encoded = [Some(url.path()), Some(url.username()), url.password()]
                .into_iter()
                .flatten()
                .chain(url.path_segments().into_iter().flatten());
            for part in encoded {
                parts.push(part.to_owned());
                parts.push(percent_decoded(part));
            }
            let query = url.query().unwrap_or_default();
            parts.push(query.to_owned());
            for pair in query.split('&') {
                // A pair without `=` is all value: `?token`.
                let value = pair.split_once('=').map_or(pair, |(_, value)| value);
                parts.push(value.to_owned());
                parts.push(percent_decoded(value));
                // Form decoding also reads `+` as a space.
                parts.push(percent_decoded(&value.replace('+', " ")));
            }
        }
        // The `mcp-` headers are the protocol's own, which a server may rightly name.
        let callers = headers
            .iter()
            .filter(|(name, _)| !name.as_str().starts_with("mcp-"))
            .filter_map(|(_, value)| value.to_str().ok());
        let of_userinfo = of_userinfo.as_ref().and_then(|value| value.to_str().ok());
        for value in auth_header.into_iter().chain(of_userinfo).chain(callers) {
            parts.push(value.to_owned());
            parts.extend(value.split_once(' ').map(|(_, token)| token.to_owned()));
        }
        parts.retain(|part| part.len() >= MIN_SECRET_LEN);
        Self(parts)
    }

    fn repeated_in(&self, text: &str) -> bool {
        self.0.iter().any(|part| text.contains(part))
    }

    fn header_text(&self, text: String) -> String {
        if self.repeated_in(&text) {
            WITHHELD.to_owned()
        } else {
            bounded(text)
        }
    }

    /// A `WWW-Authenticate` value. One that repeats the request, or is too long, is cut to what
    /// tells the kind of refusal: a server that names its metadata often repeats the path of the
    /// request.
    fn challenge_text(&self, header: String) -> String {
        let challenge = BearerChallenge::parse(&header);
        // Looked for apart from the header, where its quoted pairs would hide it.
        let scope_repeats = challenge
            .as_ref()
            .and_then(|challenge| challenge.scope.as_ref())
            .is_some_and(|scope| self.repeated_in(&scope.value));
        let repeats = scope_repeats || self.repeated_in(&header);
        if !repeats && header.len() <= MAX_UNTRUSTED_FIELD_LEN {
            return header;
        }
        let note = if repeats { WITHHELD } else { TOO_LONG };
        match challenge {
            Some(mut challenge) => {
                challenge.scope = challenge.scope.filter(|_| !scope_repeats);
                challenge.reduced(note)
            }
            None if repeats => WITHHELD.to_owned(),
            None => bounded(header),
        }
    }

    /// Withholds the message and data of `error` if either repeats the request.
    fn withhold(&self, error: &mut ErrorData) -> bool {
        let repeats = self.repeated_in(&error.message)
            || error
                .data
                .as_ref()
                .is_some_and(|data| self.repeated_in(&data.to_string()));
        if repeats {
            error.message = WITHHELD.into();
            error.data = None;
        }
        repeats
    }

    /// `error` without the request URL, which `reqwest` prints in `Display` and `Debug`, without
    /// the response body, which `rmcp` quotes, and with the server's header values bounded.
    pub(super) fn clean(
        &self,
        error: StreamableHttpError<reqwest::Error>,
    ) -> StreamableHttpError<reqwest::Error> {
        use StreamableHttpError as E;
        match error {
            E::Client(error) => E::Client(error.without_url()),
            E::UnexpectedServerResponse(text) => {
                E::UnexpectedServerResponse(without_body(&text).into())
            }
            E::UnexpectedContentType(found) => {
                E::UnexpectedContentType(found.map(|found| self.header_text(found)))
            }
            E::AuthRequired(mut error) => {
                error.www_authenticate_header = self.challenge_text(error.www_authenticate_header);
                E::AuthRequired(error)
            }
            E::InsufficientScope(mut error) => {
                error.www_authenticate_header = self.challenge_text(error.www_authenticate_header);
                error.required_scope = error.required_scope.map(|scope| self.header_text(scope));
                E::InsufficientScope(error)
            }
            other => other,
        }
    }

    /// `reply` with a JSON-RPC error that repeats the request withheld. A non-success HTTP
    /// status whose body is a JSON-RPC error arrives here too, indistinguishable from any other.
    pub(super) fn clean_reply(
        &self,
        mut reply: StreamableHttpPostResponse,
    ) -> StreamableHttpPostResponse {
        if let StreamableHttpPostResponse::Json(ServerJsonRpcMessage::Error(message), _) =
            &mut reply
        {
            self.withhold(&mut message.error);
        }
        reply
    }

    /// The event to put in place of `data`, if it is a JSON-RPC error that repeats the request.
    pub(super) fn withheld_event(&self, data: &str) -> Option<String> {
        // Spares decoding every result twice.
        if !data.contains("\"error\"") {
            return None;
        }
        let Ok(ServerJsonRpcMessage::Error(mut message)) = serde_json::from_str(data) else {
            return None;
        };
        self.withhold(&mut message.error)
            .then(|| error_reply(message.id.as_ref(), message.error.code, WITHHELD))
    }
}

/// `part` of a URL with its percent escapes resolved.
fn percent_decoded(part: &str) -> String {
    // `url` offers no plain decoder, so what the form decoder would read as syntax is escaped.
    let literal = part
        .replace('+', "%2B")
        .replace('&', "%26")
        .replace('=', "%3D");
    url::form_urlencoded::parse(literal.as_bytes())
        .next()
        .map_or_default(|(decoded, _)| decoded.into_owned())
}

/// The text of an `UnexpectedServerResponse` up to the response body. Only the two forms that
/// are known to quote one keep their head.
fn without_body(text: &str) -> String {
    const WITHOUT_BODY: &str = "the response body is withheld";
    text.split_once(':')
        .map(|(head, _)| head)
        .filter(|head| {
            head.starts_with("HTTP ") || head.starts_with("could not parse JSON response")
        })
        .map_or_else(
            || WITHOUT_BODY.to_owned(),
            |head| format!("{head}; {WITHOUT_BODY}"),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secrets(uri: &str) -> RequestSecrets {
        RequestSecrets::new(&reqwest::Client::new(), uri, None, &HashMap::new())
    }

    #[test]
    fn only_long_parts_of_a_request_are_looked_for() {
        let secrets = secrets("https://user-token:pw@host.example/s/sk-secret/mcp?k=a%2Fb-secret");

        for text in ["sk-secret", "user-token", "a%2Fb-secret", "a/b-secret"] {
            assert!(secrets.repeated_in(text), "{text}");
        }
        for text in ["pw", "mcp", "host.example is down"] {
            assert!(!secrets.repeated_in(text), "{text}");
        }
    }

    #[test]
    fn a_path_segment_is_found_decoded() {
        let secrets = secrets("https://h/s/sk%40se+cret%20one/mcp");

        for text in [
            "sk%40se+cret%20one",
            "sk@se+cret one",
            "no route /s/sk@se+cret one/mcp",
        ] {
            assert!(secrets.repeated_in(text), "{text}");
        }
    }

    #[test]
    fn userinfo_is_found_decoded() {
        let secrets = secrets("https://the%40user:p%26ss%3Dword@h/");

        for text in ["the%40user", "the@user", "p%26ss%3Dword", "p&ss=word"] {
            assert!(secrets.repeated_in(text), "{text}");
        }
    }

    #[test]
    fn the_basic_credential_of_the_userinfo_is_found() {
        for (uri, encoded) in [
            (
                "https://user-name:p%40ss-word@h/",
                "dXNlci1uYW1lOnBAc3Mtd29yZA==",
            ),
            ("https://user-token@h/", "dXNlci10b2tlbjo="),
        ] {
            let secrets = secrets(uri);

            for text in [format!("bad Basic {encoded}"), format!("bad {encoded}")] {
                assert!(secrets.repeated_in(&text), "{text}");
            }
        }
    }

    #[test]
    fn a_query_key_without_a_value_is_found() {
        let secrets = secrets("https://h/mcp?sk%40secret+one&ordinary_name=");

        for text in ["sk%40secret+one", "sk@secret+one", "sk@secret one"] {
            assert!(secrets.repeated_in(text), "{text}");
        }
        assert!(!secrets.repeated_in("missing ordinary_name"));
    }

    #[test]
    fn protocol_headers_are_not_secrets() {
        let headers = HashMap::from([(
            HeaderName::from_static("mcp-protocol-version"),
            HeaderValue::from_static("2025-06-18"),
        )]);
        let client = reqwest::Client::new();
        let secrets = RequestSecrets::new(&client, "https://h/mcp", Some("token-1234"), &headers);

        assert!(secrets.repeated_in("bad token-1234"));
        assert!(!secrets.repeated_in("unsupported version 2025-06-18"));
    }

    #[test]
    fn a_challenge_that_repeats_the_path_still_tells_the_refusal() {
        let secrets = secrets("https://h/tenant-42/mcp");
        let header = r#"Bearer error="insufficient_scope", scope="a:read", resource_metadata="https://h/.well-known/x/tenant-42/mcp""#;

        let text = secrets.challenge_text(header.to_owned());

        assert!(!text.contains("tenant-42"), "{text}");
        let challenge = BearerChallenge::parse(&text).unwrap();
        assert!(challenge.insufficient_scope, "{text}");
        assert_eq!(challenge.kept_scope(), Some("a:read"), "{text}");
    }

    #[test]
    fn a_scope_that_repeats_the_request_is_dropped() {
        let secrets = secrets("https://h/mcp?k=sk-secret");

        for scope in ["sk-secret", r"sk-\secret"] {
            let header = format!(r#"Bearer error="insufficient_scope", scope="{scope}""#);

            let text = secrets.challenge_text(header);

            assert!(!text.contains("sk-"), "{text}");
            assert_eq!(BearerChallenge::parse(&text).unwrap().scope, None, "{text}");
        }
    }

    #[test]
    fn a_key_with_a_backslash_does_not_come_back_as_a_scope() {
        let key = r#"{\"key\":\"abc123\"}"#;
        let headers = HashMap::from([(
            HeaderName::from_static("x-api-key"),
            HeaderValue::from_str(key).unwrap(),
        )]);
        let request = RequestSecrets::new(&reqwest::Client::new(), "https://h/mcp", None, &headers);

        let text = request.challenge_text(format!(
            r#"Bearer error="insufficient_scope", scope="{key}""#
        ));

        assert!(!text.contains("abc123"));
        assert_eq!(BearerChallenge::parse(&text).unwrap().scope, None);
    }

    #[test]
    fn another_challenge_that_repeats_the_request_is_withheld_whole() {
        let secrets = secrets("https://h/tenant-42/mcp");

        let text = secrets.challenge_text(r#"Basic realm="tenant-42""#.to_owned());

        assert_eq!(text, WITHHELD);
    }

    #[test]
    fn an_oversized_challenge_is_cut_and_still_tells_the_refusal() {
        let secrets = secrets("https://h/mcp");
        let long = "s".repeat(4 * MAX_UNTRUSTED_FIELD_LEN);
        let header = format!(r#"Bearer error="insufficient_scope", scope="{long}""#);

        let text = secrets.challenge_text(header);

        assert!(text.len() < MAX_UNTRUSTED_FIELD_LEN + 100, "{text}");
        let challenge = BearerChallenge::parse(&text).unwrap();
        assert!(challenge.insufficient_scope, "{text}");
        assert_eq!(
            challenge.kept_scope(),
            Some(&long[..MAX_UNTRUSTED_FIELD_LEN])
        );
    }

    #[test]
    fn an_oversized_challenge_of_another_scheme_is_cut() {
        let secrets = secrets("https://h/mcp");
        let header = format!(
            r#"Basic realm="{}""#,
            "\u{e9}".repeat(MAX_UNTRUSTED_FIELD_LEN)
        );

        let text = secrets.challenge_text(header);

        assert!(text.len() <= MAX_UNTRUSTED_FIELD_LEN);
        assert!(text.starts_with("Basic realm="), "{text}");
    }

    #[test]
    fn a_response_body_is_cut_from_the_text() {
        for (text, kept) in [
            (
                "HTTP 404 Not Found: Cannot POST /x",
                "HTTP 404 Not Found; the response body is withheld",
            ),
            (
                "could not parse JSON response as ServerJsonRpcMessage: eof: {}",
                "could not parse JSON response as ServerJsonRpcMessage; the response body is withheld",
            ),
            ("anything else: /x", "the response body is withheld"),
        ] {
            assert_eq!(without_body(text), kept);
        }
    }
}
