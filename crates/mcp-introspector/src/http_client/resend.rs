//! Sends a refused message once more to read every `WWW-Authenticate` line of the answer:
//! `rmcp` hands on only the first one, and only when it is ASCII (issue #904).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use http::header::{ACCEPT, WWW_AUTHENTICATE};
use http::{HeaderName, HeaderValue, StatusCode};
use mcp_execution_core::ServerConfig;
use rmcp::model::{ClientJsonRpcMessage, ClientNotification, ClientRequest};
use rmcp::transport::common::http_header::{
    EVENT_STREAM_MIME_TYPE, HEADER_SESSION_ID, JSON_MIME_TYPE,
};
use rmcp::transport::streamable_http_client::{
    AuthRequiredError, InsufficientScopeError, StreamableHttpError,
};

use super::CheckedHttpClient;
use super::sign_in::{Refusal, SignInGate};

/// The longest a resend may take, with the deletion of a session it opened.
const MAX_RESEND: Duration = Duration::from_secs(2);

/// How long a resend of the connection that `config` describes may take, or `None` when `gate`
/// is closed and no refusal is reported anyway. A share of each timeout leaves the original
/// error the time to arrive.
pub(super) fn bound(gate: &SignInGate, config: &ServerConfig) -> Option<Duration> {
    gate.is_open().then(|| {
        MAX_RESEND
            .min(config.connect_timeout() / 4)
            .min(config.discover_timeout() / 4)
    })
}

/// What is needed to delete the session that a resend of a sessionless message opened.
#[derive(Debug)]
struct Deletion {
    uri: Arc<str>,
    auth_header: Option<String>,
    custom_headers: HashMap<HeaderName, HeaderValue>,
}

/// One message, ready to be sent again.
#[derive(Debug)]
pub(super) struct Resend {
    post: reqwest::RequestBuilder,
    bound: Duration,
    /// Set when the message carries no session id.
    deletion: Option<Deletion>,
}

impl Resend {
    /// The resend of `message` as `rmcp` sends it, or `None` if it may not be sent twice.
    pub(super) fn new(
        client: &reqwest::Client,
        bound: Duration,
        uri: &Arc<str>,
        message: &ClientJsonRpcMessage,
        session_id: Option<&str>,
        auth_header: Option<&str>,
        custom_headers: &HashMap<HeaderName, HeaderValue>,
    ) -> Option<Self> {
        if !is_repeatable(message) {
            return None;
        }
        let accept = [EVENT_STREAM_MIME_TYPE, JSON_MIME_TYPE].join(", ");
        let mut post = client.post(uri.as_ref()).header(ACCEPT, accept);
        if let Some(token) = auth_header {
            post = post.bearer_auth(token);
        }
        for (name, value) in custom_headers {
            post = post.header(name, value);
        }
        if let Some(session_id) = session_id {
            post = post.header(HEADER_SESSION_ID, session_id);
        }
        Some(Self {
            post: post.json(message),
            bound,
            deletion: session_id.is_none().then(|| Deletion {
                uri: Arc::clone(uri),
                auth_header: auth_header.map(str::to_owned),
                custom_headers: custom_headers.clone(),
            }),
        })
    }

    /// Sends the message, reads the head of the answer and returns the refusal that one of its
    /// lines names. A session that the answer opened is deleted. All of it ends within the
    /// bound.
    pub(super) async fn send(
        self,
        client: &CheckedHttpClient,
    ) -> Option<StreamableHttpError<reqwest::Error>> {
        let attempt = async {
            let response = self.post.send().await.ok()?;
            if let Some(refusal) = refusal_in(&response) {
                return Some(refusal);
            }
            if let Some(deletion) = self.deletion
                && response.status().is_success()
                && let Some(session_id) = response
                    .headers()
                    .get(HEADER_SESSION_ID)
                    .and_then(|value| value.to_str().ok())
            {
                client
                    .delete_quietly(
                        deletion.uri,
                        session_id.into(),
                        deletion.auth_header,
                        deletion.custom_headers,
                    )
                    .await;
            }
            None
        };
        tokio::time::timeout(self.bound, attempt)
            .await
            .ok()
            .flatten()
    }
}

/// Whether sending `message` twice changes nothing on the server: the messages of the handshake
/// and of the tool listing. A `tools/call` could run its tool a second time.
const fn is_repeatable(message: &ClientJsonRpcMessage) -> bool {
    match message {
        ClientJsonRpcMessage::Request(request) => matches!(
            request.request,
            ClientRequest::InitializeRequest(_) | ClientRequest::ListToolsRequest(_)
        ),
        ClientJsonRpcMessage::Notification(notification) => matches!(
            notification.notification,
            ClientNotification::InitializedNotification(_)
        ),
        _ => false,
    }
}

/// Whether `error` may hide a refusal behind a challenge line that `rmcp` did not read.
pub(super) fn may_hide_a_refusal(error: &StreamableHttpError<reqwest::Error>) -> bool {
    match error {
        StreamableHttpError::AuthRequired(required) => {
            Refusal::unauthorized(&required.www_authenticate_header).is_none()
        }
        StreamableHttpError::InsufficientScope(refused) => {
            Refusal::forbidden(&refused.www_authenticate_header).is_none()
        }
        StreamableHttpError::UnexpectedServerResponse(text) => {
            text == "invalid www-authenticate header value"
        }
        _ => false,
    }
}

/// The error `rmcp` would have returned had the first line that names a refusal come first. Each
/// `WWW-Authenticate` line is read on its own, as bytes.
fn refusal_in(response: &reqwest::Response) -> Option<StreamableHttpError<reqwest::Error>> {
    let mut lines = response
        .headers()
        .get_all(WWW_AUTHENTICATE)
        .iter()
        .map(|line| String::from_utf8_lossy(line.as_bytes()).into_owned());
    match response.status() {
        StatusCode::UNAUTHORIZED => lines
            .find(|line| Refusal::unauthorized(line).is_some())
            .map(|line| StreamableHttpError::AuthRequired(AuthRequiredError::new(line))),
        StatusCode::FORBIDDEN => {
            lines
                .find(|line| Refusal::forbidden(line).is_some())
                .map(|line| {
                    StreamableHttpError::InsufficientScope(InsufficientScopeError::new(line, None))
                })
        }
        _ => None,
    }
}
