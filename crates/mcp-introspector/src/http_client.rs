//! The HTTP client of the Streamable HTTP transport.
//!
//! It is rmcp's `reqwest` client with three differences. The TLS key exchange follows the
//! [`KeyExchangePolicy`] of the connection, and a classical one that the policy accepts is
//! reported. A reply in an SSE stream that does not decode is turned into a JSON-RPC error for
//! its request: rmcp skips such an event, so the request would only fail at its timeout (issue
//! #838). And neither the request URL nor server text that can repeat a secret of the request
//! reaches an error (issue #888).

mod assigned_session;
mod challenge;
mod key_exchange;
mod resend;
mod server_text;
mod sign_in;

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use http::{HeaderName, HeaderValue};
use mcp_execution_core::untrusted::{MAX_UNTRUSTED_FIELD_LEN, sanitize_untrusted_text};
use mcp_execution_core::{KeyExchangePolicy, ServerConfig, ServerId, redact_urls_in_text};
use rmcp::model::{
    ClientJsonRpcMessage, ClientRequest, ErrorCode, RequestId, ServerJsonRpcMessage,
};
use rmcp::service::{ClientInitializeError, ServiceError};
use rmcp::transport::DynamicTransportError;
use rmcp::transport::common::client_side_sse::BoxedSseResponse;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse,
    StreamableHttpResponseLimits,
};
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::ServerCertVerifier;
use rustls::crypto::CryptoProvider;
use rustls::crypto::aws_lc_rs::{self, kx_group};
use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, RootCertStore, SupportedProtocolVersion};
use serde::Deserializer as _;
use serde::de::{IgnoredAny, MapAccess, Visitor};

use assigned_session::{AssignedSession, Deletion};
use key_exchange::ClassicalNotice;
use resend::Resend;
use server_text::RequestSecrets;
pub use sign_in::{Refusals, SignInGate};

/// Most redirects followed for one request.
const MAX_REDIRECTS: usize = 10;

/// The longest a session deletion may take, below the grace of a closing session.
const DELETE_BOUND: Duration = Duration::from_secs(1);

/// Why a client could not be built.
type BuildError = Box<dyn std::error::Error + Send + Sync>;

/// Builds the client of one connection to `server`.
///
/// `root`, when given, is trusted instead of the platform's roots; only tests pass it. Apart
/// from the key exchange the client keeps the defaults of rmcp's own: no idle connection is
/// reused, and only same-origin 307 and 308 redirects are followed.
///
/// [`KeyExchangePolicy::PreferHybrid`] accepts a classical key exchange and warns once when a
/// handshake used one.
pub fn build_http_client(
    server: &ServerId,
    policy: KeyExchangePolicy,
    root: Option<CertificateDer<'static>>,
) -> Result<reqwest::Client, BuildError> {
    let builder = reqwest::Client::builder()
        .pool_max_idle_per_host(0)
        .redirect(same_origin_redirect_policy());
    let builder = match policy {
        KeyExchangePolicy::PreferHybrid => {
            // The provider `reqwest` would take on its default path.
            let provider = CryptoProvider::get_default()
                .map_or_else(|| Arc::new(aws_lc_rs::default_provider()), Arc::clone);
            let notice = ClassicalNotice::new(server.clone());
            let verifier = notice.verifier(server_verifier(&provider, root)?);
            let mut config = tls_config(provider, rustls::ALL_VERSIONS, verifier)?;
            config.resumption = notice.resumption();
            builder.tls_backend_preconfigured(config)
        }
        KeyExchangePolicy::RequireHybrid => {
            let provider = Arc::new(hybrid_only_provider());
            let verifier = server_verifier(&provider, root)?;
            let config = tls_config(provider, &[&rustls::version::TLS13], verifier)?;
            builder.tls_backend_preconfigured(config).https_only(true)
        }
    };
    Ok(builder.build()?)
}

/// The platform's verifier, or one that trusts only `root`.
fn server_verifier(
    provider: &Arc<CryptoProvider>,
    root: Option<CertificateDer<'static>>,
) -> Result<Arc<dyn ServerCertVerifier>, BuildError> {
    Ok(match root {
        Some(root) => {
            let mut roots = RootCertStore::empty();
            roots.add(root)?;
            WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::clone(provider))
                .build()?
        }
        None => Arc::new(rustls_platform_verifier::Verifier::new(Arc::clone(
            provider,
        ))?),
    })
}

/// The provider of a strict client: the hybrid groups only. A pure ML-KEM group is left out,
/// because hybrid keeps the classical exchange as a second line of defence.
fn hybrid_only_provider() -> CryptoProvider {
    CryptoProvider {
        kx_groups: vec![
            kx_group::X25519MLKEM768,
            kx_group::SECP256R1MLKEM768,
            kx_group::SECP384R1MLKEM1024,
        ],
        ..aws_lc_rs::default_provider()
    }
}

/// The TLS setup of a client, without client authentication. It decides the key exchange only:
/// certificates are verified by `verifier`, with classical signatures.
fn tls_config(
    provider: Arc<CryptoProvider>,
    versions: &[&'static SupportedProtocolVersion],
    verifier: Arc<dyn ServerCertVerifier>,
) -> Result<ClientConfig, rustls::Error> {
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    // What `reqwest` offers on its default path.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// Follows only what keeps the method, the body and the origin, as rmcp's own client does: a
/// 301, 302 or 303 would lose the JSON-RPC message, and another origin would be sent the
/// session id and the caller's headers.
fn same_origin_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let preserves_body = matches!(
            attempt.status(),
            reqwest::StatusCode::TEMPORARY_REDIRECT | reqwest::StatusCode::PERMANENT_REDIRECT
        );
        let same_origin = attempt
            .previous()
            .first()
            .is_some_and(|original| original.origin() == attempt.url().origin());
        if !preserves_body || !same_origin {
            attempt.stop()
        } else if attempt.previous().len() > MAX_REDIRECTS {
            attempt.error(format!("exceeded {MAX_REDIRECTS} redirects"))
        } else {
            // No part of the URL: its path and query may carry credentials.
            tracing::debug!(
                status = %attempt.status(),
                hops = attempt.previous().len(),
                "following a redirect"
            );
            attempt.follow()
        }
    })
}

/// An rmcp failure with the HTTP client's causes put back into the error chain: rmcp ends the
/// chain above them, so neither a certificate, a key exchange nor a socket failure would be named.
#[derive(Debug)]
pub struct WithHttpCauses<E> {
    error: E,
    cause: Option<BuildError>,
}

impl From<ClientInitializeError> for WithHttpCauses<ClientInitializeError> {
    fn from(error: ClientInitializeError) -> Self {
        let cause = match &error {
            ClientInitializeError::TransportError { error, .. } => http_causes(error),
            _ => None,
        };
        Self { error, cause }
    }
}

impl From<ServiceError> for WithHttpCauses<ServiceError> {
    fn from(error: ServiceError) -> Self {
        let cause = match &error {
            ServiceError::TransportSend(error) => http_causes(error),
            _ => None,
        };
        Self { error, cause }
    }
}

impl<E: fmt::Display> fmt::Display for WithHttpCauses<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl<E: std::error::Error> std::error::Error for WithHttpCauses<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause
            .as_ref()
            .map_or_else(|| self.error.source(), |cause| Some(cause.as_ref()))
    }
}

fn http_causes(error: &DynamicTransportError) -> Option<BuildError> {
    let StreamableHttpError::Client(error) = error
        .error
        .downcast_ref::<StreamableHttpError<reqwest::Error>>()?
    else {
        return None;
    };
    cause_line(error).map(Into::into)
}

/// What lies under `error`, as one line. It may quote the server's certificate or a URL.
fn cause_line(error: &dyn std::error::Error) -> Option<String> {
    let causes: Vec<String> = std::iter::successors(error.source(), |cause| cause.source())
        .map(ToString::to_string)
        .collect();
    if causes.is_empty() {
        return None;
    }
    // Capped last: a cut URL could lose the `@` that marks its userinfo.
    let line = redact_urls_in_text(&sanitize_untrusted_text(&causes.join(": "), usize::MAX));
    Some(sanitize_untrusted_text(&line, MAX_UNTRUSTED_FIELD_LEN))
}

/// Which request a reply that does not decode is failed for.
#[derive(Debug, Clone)]
enum Answering {
    /// The stream answers this `POST`ed request. A reply that names another request is left
    /// skipped, so a later one can still answer this one.
    Request(RequestId),
    /// A standalone or resumed stream: the id is read from the event.
    EventId,
}

/// What a shallow read of an event's data saw of its top level.
#[derive(Debug, Default)]
struct ReplyShape {
    answers: bool,
    method: bool,
    id: Option<serde_json::Value>,
}

struct ShapeVisitor<'a>(&'a mut ReplyShape);

impl<'de> Visitor<'de> for ShapeVisitor<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON-RPC message")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "id" => self.0.id = Some(map.next_value()?),
                other => {
                    // Noted before the value is read, which is where a truncated line fails.
                    self.0.answers |= matches!(other, "result" | "error");
                    self.0.method |= other == "method";
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

/// The shape of `data` if it looks like a reply: a top-level `result` or `error` and no
/// top-level `method`, as far as it can be read. It may be truncated.
fn reply_shape(data: &str) -> Option<ReplyShape> {
    let mut shape = ReplyShape::default();
    let mut deserializer = serde_json::Deserializer::from_str(data);
    // A syntax error is expected here; what was seen before it is the answer.
    let _syntax = (&mut deserializer).deserialize_map(ShapeVisitor(&mut shape));
    (shape.answers && !shape.method).then_some(shape)
}

/// The JSON-RPC error to put in place of `data`, if it is a reply that does not decode.
fn error_for_lost_reply(data: &str, answering: &Answering) -> Option<String> {
    let shape = reply_shape(data)?;
    let read: Option<RequestId> = shape.id.and_then(|id| serde_json::from_value(id).ok());
    let id = match answering {
        Answering::Request(posted) if read.as_ref().is_some_and(|read| read != posted) => {
            return None;
        }
        Answering::Request(posted) => posted.clone(),
        Answering::EventId => read?,
    };
    // rmcp does not report what it skips, so every reply is decoded here as well as there.
    let error = serde_json::from_str::<ServerJsonRpcMessage>(data).err()?;
    let reason = sanitize_untrusted_text(&error.to_string(), MAX_UNTRUSTED_FIELD_LEN);
    tracing::warn!(%reason, "the server sent a reply that does not decode");
    Some(error_reply(
        Some(&id),
        ErrorCode::PARSE_ERROR,
        &format!("the server's response could not be decoded: {reason}"),
    ))
}

/// The data of an event that carries a JSON-RPC error.
fn error_reply(id: Option<&RequestId>, code: ErrorCode, message: &str) -> String {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code.0, "message": message},
    })
    .to_string()
}

/// Fails the request of every reply in `stream` that does not decode, and withholds an error
/// that repeats a secret. Every other event passes unchanged, so what is not a reply is still
/// skipped.
fn check_events(
    stream: BoxedSseResponse,
    answering: Answering,
    secrets: RequestSecrets,
) -> BoxedSseResponse {
    stream
        .map(move |item| {
            item.map(|mut event| {
                // The events rmcp decodes as messages.
                if matches!(event.event.as_deref(), None | Some("" | "message"))
                    && let Some(replacement) = event.data.as_deref().and_then(|data| {
                        secrets
                            .withheld_event(data)
                            .or_else(|| error_for_lost_reply(data, &answering))
                    })
                {
                    event.data = Some(replacement);
                }
                event
            })
        })
        .boxed()
}

fn checked_post(
    result: Result<StreamableHttpPostResponse, StreamableHttpError<reqwest::Error>>,
    request: Option<RequestId>,
    secrets: RequestSecrets,
) -> Result<StreamableHttpPostResponse, StreamableHttpError<reqwest::Error>> {
    let response = result.map_err(|error| secrets.clean(error))?;
    Ok(match (response, request) {
        (StreamableHttpPostResponse::Sse(stream, session_id), Some(id)) => {
            StreamableHttpPostResponse::Sse(
                check_events(stream, Answering::Request(id), secrets),
                session_id,
            )
        }
        (response, _) => secrets.clean_reply(response),
    })
}

fn checked_stream(
    result: Result<BoxedSseResponse, StreamableHttpError<reqwest::Error>>,
    secrets: RequestSecrets,
) -> Result<BoxedSseResponse, StreamableHttpError<reqwest::Error>> {
    let stream = result.map_err(|error| secrets.clean(error))?;
    Ok(check_events(stream, Answering::EventId, secrets))
}

fn request_id(message: &ClientJsonRpcMessage) -> Option<RequestId> {
    match message {
        ClientJsonRpcMessage::Request(request) => Some(request.id.clone()),
        _ => None,
    }
}

const fn is_initialize(message: &ClientJsonRpcMessage) -> bool {
    matches!(
        message,
        ClientJsonRpcMessage::Request(request)
            if matches!(request.request, ClientRequest::InitializeRequest(_))
    )
}

/// What is read of a message before it is moved into its `POST`.
struct Outgoing {
    secrets: RequestSecrets,
    request: Option<RequestId>,
    resend: Option<Resend>,
    /// Set for an `initialize`, whose answer may assign a session.
    initializing: Option<Deletion>,
}

/// `reqwest::Client` with every SSE stream checked for replies that do not decode, every
/// failure and error reply cleared of what may repeat a secret of its request, a refusal of
/// a message noted, and a session deleted at most once, never reporting a failure.
#[derive(Debug, Clone)]
pub struct CheckedHttpClient {
    client: reqwest::Client,
    refusals: Refusals,
    /// How long a refused message may be sent again; `None` when it never is.
    resend_bound: Option<Duration>,
    session: AssignedSession,
}

impl CheckedHttpClient {
    /// Wraps `client`, as built by [`build_http_client`].
    pub fn new(client: reqwest::Client) -> Self {
        Self {
            client,
            refusals: Refusals::default(),
            resend_bound: None,
            session: AssignedSession::default(),
        }
    }

    /// Lets a refused message of the handshake or the listing be sent once more, to find a
    /// challenge on a later header line, when `gate` of the connection of `config` is open.
    #[must_use]
    pub fn resending(mut self, gate: &SignInGate, config: &ServerConfig) -> Self {
        self.resend_bound = resend::bound(gate, config);
        self
    }

    /// Where the refusals of this client and of its clones are noted.
    pub fn refusals(&self) -> Refusals {
        self.refusals.clone()
    }

    /// Reads what is needed of `message` and of the headers it is sent with.
    fn outgoing(
        &self,
        uri: &Arc<str>,
        message: &ClientJsonRpcMessage,
        session_id: Option<&str>,
        auth_header: Option<&str>,
        custom_headers: &HashMap<HeaderName, HeaderValue>,
    ) -> Outgoing {
        // Before the send, which may never end.
        if let Some(session_id) = session_id {
            self.session
                .refresh(session_id, auth_header, custom_headers);
        }
        Outgoing {
            secrets: RequestSecrets::new(&self.client, uri, auth_header, custom_headers),
            request: request_id(message),
            resend: self.resend_bound.and_then(|bound| {
                Resend::new(
                    &self.client,
                    bound,
                    uri,
                    message,
                    session_id,
                    auth_header,
                    custom_headers,
                )
            }),
            initializing: is_initialize(message)
                .then(|| Deletion::new(uri, auth_header, custom_headers)),
        }
    }

    /// Awaits `send`, sends a message whose refusal may be hidden once more, and clears and
    /// notes what comes of it.
    async fn checked(
        &self,
        send: impl Future<
            Output = Result<StreamableHttpPostResponse, StreamableHttpError<reqwest::Error>>,
        >,
        outgoing: Outgoing,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<reqwest::Error>> {
        let mut result = send.await;
        if let Some(resend) = outgoing.resend
            && result.as_ref().is_err_and(resend::may_hide_a_refusal)
            && let Some(refusal) = resend.send(self).await
        {
            result = Err(refusal);
        }
        let result = checked_post(result, outgoing.request, outgoing.secrets);
        self.refusals.note(&result);
        if let Some(deletion) = outgoing.initializing
            && let Ok(
                StreamableHttpPostResponse::Json(_, Some(session_id))
                | StreamableHttpPostResponse::Sse(_, Some(session_id)),
            ) = &result
        {
            self.session.note(session_id, deletion);
        }
        result
    }

    /// Deletes the session that a handshake which failed was assigned, if any.
    pub async fn delete_abandoned_session(&self) {
        if let Some((session_id, deletion)) = self.session.take() {
            self.delete_quietly(deletion, session_id).await;
        }
    }

    /// Deletes a session within [`DELETE_BOUND`]. The server expires a session on its own, so
    /// a failure is nothing to report, and neither the session id nor the URL is logged.
    async fn delete_quietly(&self, deletion: Deletion, session_id: Arc<str>) {
        let Deletion {
            uri,
            auth_header,
            custom_headers,
        } = deletion;
        let secrets =
            RequestSecrets::new(&self.client, &uri, auth_header.as_deref(), &custom_headers);
        let deletion = self
            .client
            .delete_session(uri, session_id, auth_header, custom_headers);
        match tokio::time::timeout(DELETE_BOUND, deletion).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                let error = secrets.clean(error);
                tracing::debug!(%error, "the server did not delete the session");
            }
            Err(_elapsed) => tracing::debug!("the server did not delete the session in time"),
        }
    }
}

impl StreamableHttpClient for CheckedHttpClient {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        let outgoing = self.outgoing(
            &uri,
            &message,
            session_id.as_deref(),
            auth_header.as_deref(),
            &custom_headers,
        );
        let send = self
            .client
            .post_message(uri, message, session_id, auth_header, custom_headers);
        self.checked(send, outgoing).await
    }

    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        let outgoing = self.outgoing(
            &uri,
            &message,
            session_id.as_deref(),
            auth_header.as_deref(),
            &custom_headers,
        );
        let send = self.client.post_message_with_max_sse_event_size(
            uri,
            message,
            session_id,
            auth_header,
            custom_headers,
            max_sse_event_size,
        );
        self.checked(send, outgoing).await
    }

    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        let outgoing = self.outgoing(
            &uri,
            &message,
            session_id.as_deref(),
            auth_header.as_deref(),
            &custom_headers,
        );
        let send = self.client.post_message_with_response_limits(
            uri,
            message,
            session_id,
            auth_header,
            custom_headers,
            limits,
        );
        self.checked(send, outgoing).await
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), StreamableHttpError<Self::Error>> {
        if self.session.claim(&session_id) {
            let deletion = Deletion {
                uri,
                auth_header,
                custom_headers,
            };
            self.delete_quietly(deletion, session_id).await;
        }
        Ok(())
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<BoxedSseResponse, StreamableHttpError<Self::Error>> {
        let secrets =
            RequestSecrets::new(&self.client, &uri, auth_header.as_deref(), &custom_headers);
        let result = self
            .client
            .get_stream(uri, session_id, last_event_id, auth_header, custom_headers)
            .await;
        checked_stream(result, secrets)
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> Result<BoxedSseResponse, StreamableHttpError<Self::Error>> {
        let secrets =
            RequestSecrets::new(&self.client, &uri, auth_header.as_deref(), &custom_headers);
        let result = self
            .client
            .get_stream_with_max_sse_event_size(
                uri,
                session_id,
                last_event_id,
                auth_header,
                custom_headers,
                max_sse_event_size,
            )
            .await;
        checked_stream(result, secrets)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use axum::extract::Path;
    use axum::http::{StatusCode, header};
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use axum::serve::Listener;
    use axum::{Json, Router};
    use mcp_execution_core::helper_protocol::ResultSource;
    use mcp_execution_core::{ServerConfig, ServerId, ToolName};
    use rmcp::ServiceExt as _;
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    use rustls::NamedGroup;
    use rustls::crypto::SupportedKxGroup;
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_rustls::TlsAcceptor;
    use tokio_rustls::server::TlsStream;

    use super::*;
    use crate::test_log::CapturedLog;
    use crate::{CallTimeout, Introspector, ToolCall};

    fn server_id() -> ServerId {
        ServerId::new("tls").unwrap()
    }

    fn decoded(data: &str, answering: &Answering) -> Option<Value> {
        error_for_lost_reply(data, answering)
            .map(|replacement| serde_json::from_str(&replacement).unwrap())
    }

    #[test]
    fn a_truncated_reply_becomes_an_error_for_the_posted_request() {
        let data = r#"{"jsonrpc":"2.0","id":3,"result":{"tools":"not-a-list""#;

        let error = decoded(data, &Answering::Request(RequestId::Number(3))).unwrap();

        assert_eq!(error["id"], 3);
        assert_eq!(error["error"]["code"], -32700);
        let message = error["error"]["message"].as_str().unwrap();
        assert!(message.contains("could not be decoded"), "{message}");
        assert!(serde_json::from_value::<ServerJsonRpcMessage>(error).is_ok());
    }

    #[test]
    fn a_cut_reply_to_another_request_is_left_skipped() {
        let posted = Answering::Request(RequestId::Number(3));
        for id in ["999", r#""3""#] {
            let data = format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"x":"y""#);

            assert_eq!(error_for_lost_reply(&data, &posted), None, "{data}");
        }
        for data in [
            r#"{"jsonrpc":"2.0","result":{"x":"y""#,
            r#"{"jsonrpc":"2.0","id":null,"result":{"x":"y""#,
            r#"{"jsonrpc":"2.0","id":1.5,"result":{"x":"y""#,
        ] {
            assert_eq!(decoded(data, &posted).unwrap()["id"], 3, "{data}");
        }
    }

    #[test]
    fn a_standalone_stream_takes_the_id_from_the_event() {
        let with_id = r#"{"jsonrpc":"2.0","id":"a","error":{"code":"#;
        let without_id = r#"{"jsonrpc":"2.0","result":{"#;

        assert_eq!(decoded(with_id, &Answering::EventId).unwrap()["id"], "a");
        assert_eq!(decoded(without_id, &Answering::EventId), None);
    }

    #[test]
    fn what_is_not_a_lost_reply_passes() {
        let answering = Answering::Request(RequestId::Number(1));
        for data in [
            "ping",
            "not json at all",
            r#"{"level":"info"}"#,
            r#"["result"]"#,
            // A notification cut inside `params`, whose `error` is not a top-level key.
            r#"{"jsonrpc":"2.0","method":"notifications/message","params":{"error":"x""#,
            r#"{"jsonrpc":"2.0","method":"ping","result":{""#,
            // A reply that decodes.
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
        ] {
            assert_eq!(error_for_lost_reply(data, &answering), None, "{data}");
        }
    }

    /// A server that redirects `hops` times with 307 and then answers 200.
    async fn redirect_chain(hops: usize) -> String {
        let handler = move |Path(hop): Path<usize>| async move {
            if hop < hops {
                let next = format!("/{}", hop + 1);
                (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, next)]).into_response()
            } else {
                StatusCode::OK.into_response()
            }
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/0", listener.local_addr().unwrap());
        let router = Router::new().route("/{hop}", post(handler));
        tokio::spawn(async move { axum::serve(listener, router).await });
        url
    }

    #[tokio::test]
    async fn ten_redirects_are_followed_and_an_eleventh_fails() {
        let client =
            build_http_client(&server_id(), KeyExchangePolicy::PreferHybrid, None).unwrap();

        let within = client.post(redirect_chain(10).await).send().await.unwrap();
        let beyond = client.post(redirect_chain(11).await).send().await;

        assert_eq!(within.status(), StatusCode::OK);
        let error: BuildError = beyond.unwrap_err().into();
        assert!(chain(&error).contains("exceeded 10 redirects"), "{error}");
    }

    type Groups = Arc<Mutex<Vec<NamedGroup>>>;

    /// Hands the TCP connections that finish their TLS handshake to axum, noting the key
    /// exchange group of each.
    struct TlsListener {
        tcp: TcpListener,
        acceptor: TlsAcceptor,
        negotiated: Groups,
    }

    impl Listener for TlsListener {
        type Io = TlsStream<TcpStream>;
        type Addr = std::net::SocketAddr;

        async fn accept(&mut self) -> (Self::Io, Self::Addr) {
            loop {
                let (stream, address) = self.tcp.accept().await.unwrap();
                if let Ok(tls) = self.acceptor.accept(stream).await {
                    if let Some(group) = tls.get_ref().1.negotiated_key_exchange_group() {
                        self.negotiated.lock().unwrap().push(group.name());
                    }
                    return (tls, address);
                }
            }
        }

        fn local_addr(&self) -> std::io::Result<Self::Addr> {
            self.tcp.local_addr()
        }
    }

    async fn answer(Json(request): Json<Value>) -> Response {
        let result = match request["method"].as_str() {
            Some("initialize") => json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "tls", "version": "1"},
            }),
            Some("tools/list") => json!({"tools": []}),
            _ => return StatusCode::ACCEPTED.into_response(),
        };
        (
            [(header::CONTENT_TYPE, "application/json")],
            json!({"jsonrpc": "2.0", "id": request["id"], "result": result}).to_string(),
        )
            .into_response()
    }

    /// Answers `tools/list` in an SSE stream that first carries a cut reply to another request.
    async fn answer_after_a_foreign_reply(Json(request): Json<Value>) -> Response {
        if request["method"] != "tools/list" {
            return answer(Json(request)).await;
        }
        let tools = json!({"tools": [{"name": "echo", "inputSchema": {"type": "object"}}]});
        let reply = json!({"jsonrpc": "2.0", "id": request["id"], "result": tools});
        let foreign = r#"{"jsonrpc":"2.0","id":999,"result":{"x":"y""#;
        (
            [(header::CONTENT_TYPE, "text/event-stream")],
            format!("data: {foreign}\n\ndata: {reply}\n\n"),
        )
            .into_response()
    }

    #[tokio::test]
    async fn a_cut_reply_to_another_request_does_not_fail_discovery() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let router = Router::new().route("/mcp", post(answer_after_a_foreign_reply));
        tokio::spawn(async move { axum::serve(listener, router).await });
        let config = ServerConfig::builder().http_transport(url).build().unwrap();

        let info = Introspector::new()
            .discover_server(ServerId::new("foreign").unwrap(), &config)
            .await
            .unwrap();

        assert_eq!(info.tools.len(), 1);
    }

    /// An MCP server over TLS that offers only `version` and `groups`, with a fresh
    /// certificate.
    async fn tls_server(
        version: &'static SupportedProtocolVersion,
        groups: Vec<&'static dyn SupportedKxGroup>,
    ) -> (String, CertificateDer<'static>, Groups) {
        let certified = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
        let root = certified.cert.der().clone();
        let mut provider = aws_lc_rs::default_provider();
        provider.kx_groups = groups;
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[version])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![root.clone()],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
                    certified.signing_key.serialize_der(),
                )),
            )
            .unwrap();
        let negotiated = Groups::default();
        let listener = TlsListener {
            tcp: TcpListener::bind("127.0.0.1:0").await.unwrap(),
            acceptor: TlsAcceptor::from(Arc::new(config)),
            negotiated: Arc::clone(&negotiated),
        };
        let url = format!("https://{}/mcp", listener.local_addr().unwrap());
        let router = Router::new().route("/mcp", post(answer));
        tokio::spawn(async move { axum::serve(listener, router).await });
        (url, root, negotiated)
    }

    /// Initializes a session and lists its tools through a client built as in production.
    async fn list_tools(
        url: &str,
        policy: KeyExchangePolicy,
        root: impl Into<Option<CertificateDer<'static>>>,
    ) -> Result<(), BuildError> {
        let client = CheckedHttpClient::new(build_http_client(&server_id(), policy, root.into())?);
        let transport = StreamableHttpClientTransport::with_client(
            client,
            StreamableHttpClientTransportConfig::with_uri(url),
        );
        let session = ().serve(transport).await.map_err(WithHttpCauses::from)?;
        session.list_tools(None).await?;
        Ok(())
    }

    fn chain(error: &BuildError) -> String {
        let mut text = error.to_string();
        let mut source = error.source();
        while let Some(cause) = source {
            text = format!("{text}: {cause:?}");
            source = cause.source();
        }
        text.to_ascii_lowercase()
    }

    /// Assigns a session with its `initialize` answer and fails every later message.
    async fn assign_a_session_and_fail(Json(request): Json<Value>) -> Response {
        if request["method"] != "initialize" {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        let mut response = answer(Json(request)).await;
        response
            .headers_mut()
            .insert("mcp-session-id", HeaderValue::from_static("abandoned"));
        response
    }

    #[tokio::test]
    async fn an_abandoned_session_is_deleted_once_with_the_negotiated_version() {
        let deleted = Arc::<Mutex<Vec<axum::http::HeaderMap>>>::default();
        let log = Arc::clone(&deleted);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let router = Router::new().route(
            "/mcp",
            post(assign_a_session_and_fail).delete(move |headers: axum::http::HeaderMap| {
                log.lock().unwrap().push(headers);
                async { StatusCode::OK }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, router).await });
        let config = ServerConfig::builder().http_transport(url).build().unwrap();

        Introspector::new()
            .discover_server(ServerId::new("abandoned").unwrap(), &config)
            .await
            .unwrap_err();

        let deleted = deleted.lock().unwrap();
        assert_eq!(deleted.len(), 1, "{deleted:?}");
        assert_eq!(deleted[0]["mcp-session-id"], "abandoned");
        assert_eq!(deleted[0]["mcp-protocol-version"], "2025-06-18");
    }

    #[test]
    fn the_client_debug_shows_nothing_of_a_noted_session() {
        let client = CheckedHttpClient::new(
            build_http_client(&server_id(), KeyExchangePolicy::PreferHybrid, None).unwrap(),
        );
        let uri: Arc<str> = "http://example.test/mcp".into();
        let headers = HashMap::from([(
            HeaderName::from_static("x-api-key"),
            HeaderValue::from_static("key-value"),
        )]);
        client.session.note(
            "session-value",
            Deletion::new(&uri, Some("token-value"), &headers),
        );

        let text = format!("{client:?}");

        for value in ["session-value", "token-value", "key-value", "example.test"] {
            assert!(!text.contains(value), "{text}");
        }
    }

    /// Answers the handshake and drops the connection on `tools/list` and `tools/call`.
    async fn server_that_drops_tool_requests() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                tokio::spawn(answer_until_a_tool_request(stream));
            }
        });
        url
    }

    async fn answer_until_a_tool_request(stream: TcpStream) {
        let mut stream = BufReader::new(stream);
        let mut length = 0;
        loop {
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        stream.read_exact(&mut body).await.unwrap();
        let request: Value = serde_json::from_slice(&body).unwrap_or_default();
        let (status, reply) = match request["method"].as_str() {
            Some("initialize") => {
                let result = json!({
                    "protocolVersion": "2025-06-18",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "drops", "version": "1"},
                });
                let reply = json!({"jsonrpc": "2.0", "id": request["id"], "result": result});
                ("200 OK", reply.to_string())
            }
            Some("tools/list" | "tools/call") => return,
            _ => ("202 Accepted", String::new()),
        };
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nconnection: close\r\n\
             content-length: {}\r\n\r\n{reply}",
            reply.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
    }

    /// The part of `error`'s chain below the line that names the request.
    fn causes_below_the_request(error: &dyn std::error::Error) -> String {
        std::iter::successors(Some(error), |cause| cause.source())
            .map(ToString::to_string)
            .skip_while(|line| !line.contains("error sending request"))
            .skip(1)
            .collect::<Vec<_>>()
            .join(": ")
    }

    #[tokio::test]
    async fn a_failed_request_after_the_handshake_names_its_socket_cause() {
        let url = format!(
            "{}?token=sk-secret",
            server_that_drops_tool_requests().await
        );
        let config = ServerConfig::builder().http_transport(url).build().unwrap();
        let id = ServerId::new("drops").unwrap();

        let listing = Introspector::new()
            .discover_server(id.clone(), &config)
            .await
            .unwrap_err();
        let session = Introspector::new().connect(id, &config).await.unwrap();
        let tool = ToolName::new("echo").unwrap();
        let call = ToolCall::new(&tool, serde_json::Map::new(), ResultSource::Content);
        let timeout = CallTimeout::new(Duration::from_secs(30)).unwrap();
        let calling = session.call_tool(call, timeout).await.unwrap_err();
        session.close().await;

        for error in [listing, calling] {
            let causes = causes_below_the_request(&error);
            assert!(causes.contains("connection"), "{error:?}");
            assert!(!causes.contains("sk-secret"), "{causes}");
        }
    }

    #[derive(Debug)]
    struct Chained(&'static str, Option<Box<Self>>);

    impl fmt::Display for Chained {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }

    impl std::error::Error for Chained {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.1.as_deref().map(|cause| cause as _)
        }
    }

    #[test]
    fn restored_causes_hide_url_secrets() {
        let leaking = "proxy http://user:sk-secret@proxy.test/?key=sk-secret refused";
        let error = Chained("top", Some(Box::new(Chained(leaking, None))));

        let line = cause_line(&error).unwrap();

        assert!(line.contains("proxy.test"), "{line}");
        assert!(!line.contains("sk-secret"), "{line}");
    }

    #[tokio::test]
    async fn a_strict_client_negotiates_a_hybrid_group() {
        for groups in [
            vec![kx_group::X25519MLKEM768],
            vec![kx_group::X25519, kx_group::X25519MLKEM768],
            vec![kx_group::SECP256R1MLKEM768, kx_group::SECP256R1],
        ] {
            let (url, root, negotiated) = tls_server(&rustls::version::TLS13, groups).await;

            list_tools(&url, KeyExchangePolicy::RequireHybrid, root)
                .await
                .unwrap();

            let negotiated = negotiated.lock().unwrap();
            assert!(!negotiated.is_empty());
            assert!(
                negotiated.iter().all(|group| matches!(
                    group,
                    NamedGroup::X25519MLKEM768 | NamedGroup::secp256r1MLKEM768
                )),
                "{negotiated:?}"
            );
        }
    }

    #[tokio::test]
    async fn only_the_policy_keeps_a_strict_client_from_a_classical_server() {
        let (url, root, negotiated) =
            tls_server(&rustls::version::TLS13, vec![kx_group::X25519]).await;

        let error = list_tools(&url, KeyExchangePolicy::RequireHybrid, root.clone())
            .await
            .unwrap_err();

        let text = chain(&error);
        assert!(text.contains("handshake"), "{text}");
        assert!(!text.contains("certificate"), "{text}");
        assert!(negotiated.lock().unwrap().is_empty());

        list_tools(&url, KeyExchangePolicy::PreferHybrid, root)
            .await
            .unwrap();
        assert_eq!(
            negotiated.lock().unwrap().first(),
            Some(&NamedGroup::X25519)
        );
    }

    #[tokio::test]
    async fn a_classical_exchange_is_reported_once_for_all_requests() {
        for (version, group, reported) in [
            (&rustls::version::TLS13, kx_group::X25519, "X25519"),
            // No key share is sent for it first, so the server asks for a retry.
            (&rustls::version::TLS13, kx_group::SECP256R1, "secp256r1"),
            (&rustls::version::TLS12, kx_group::X25519, "TLS 1.2"),
        ] {
            let (log, _guard) = CapturedLog::capture();
            let (url, root, negotiated) = tls_server(version, vec![group]).await;

            list_tools(&url, KeyExchangePolicy::PreferHybrid, root)
                .await
                .unwrap();

            // A resumed TLS 1.2 handshake has no key exchange to note.
            assert!(!negotiated.lock().unwrap().is_empty(), "{reported}");
            let text = log.text();
            assert_eq!(text.matches("classical").count(), 1, "{text}");
            assert!(text.contains("server=tls"), "{text}");
            assert!(text.contains(&format!("key_exchange={reported}")), "{text}");
            assert!(text.contains("--require-post-quantum"), "{text}");
            assert!(!text.contains("127.0.0.1"), "{text}");
        }
    }

    #[tokio::test]
    async fn a_hybrid_exchange_is_not_reported() {
        let (log, _guard) = CapturedLog::capture();
        let (url, root, _) = tls_server(
            &rustls::version::TLS13,
            vec![kx_group::X25519, kx_group::X25519MLKEM768],
        )
        .await;

        list_tools(&url, KeyExchangePolicy::PreferHybrid, root)
            .await
            .unwrap();

        assert!(log.text().is_empty(), "{}", log.text());
    }

    #[tokio::test]
    async fn an_untrusted_server_is_refused_and_not_reported() {
        for version in [&rustls::version::TLS12, &rustls::version::TLS13] {
            let (log, _guard) = CapturedLog::capture();
            let (url, _, negotiated) = tls_server(version, vec![kx_group::X25519]).await;
            let (_, other_root, _) = tls_server(version, vec![kx_group::X25519]).await;

            // `None`, the only form production passes, takes the platform's verifier.
            for root in [Some(other_root), None] {
                let error = list_tools(&url, KeyExchangePolicy::PreferHybrid, root)
                    .await
                    .unwrap_err();

                let text = chain(&error);
                assert!(text.contains("certificate"), "{text}");
            }
            assert!(negotiated.lock().unwrap().is_empty());
            assert!(!log.text().contains("classical"), "{}", log.text());
        }
    }
}
