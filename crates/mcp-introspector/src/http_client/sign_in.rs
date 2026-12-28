//! Tells the refusal that asks for a sign-in, or for more scope, from any other failure of an
//! HTTP connection (FR-001 of issue #787).

use std::sync::{Arc, OnceLock};

use mcp_execution_core::untrusted::{MAX_UNTRUSTED_FIELD_LEN, sanitize_untrusted_text};
use mcp_execution_core::{Error, ServerConfig, ServerId, SignInReason};
use rmcp::service::ServiceError;
use rmcp::transport::streamable_http_client::StreamableHttpError;
use url::Url;

use super::WithHttpCauses;
use super::challenge::BearerChallenge;
use crate::{has_authorization_header, has_userinfo};

/// Why the server refused a message.
#[derive(Debug, Clone)]
pub(super) enum Refusal {
    SignIn,
    Scope(Option<String>),
}

impl Refusal {
    /// A 401 with a `Bearer` challenge asks for a sign-in.
    pub(super) fn unauthorized(challenge: &str) -> Option<Self> {
        BearerChallenge::parse(challenge).map(|_| Self::SignIn)
    }

    /// A 403 asks for more scope only when its `Bearer` challenge says `insufficient_scope`.
    pub(super) fn forbidden(challenge: &str) -> Option<Self> {
        let challenge = BearerChallenge::parse(challenge)?;
        challenge.insufficient_scope.then(|| {
            Self::Scope(
                challenge
                    .kept_scope()
                    .map(|scope| sanitize_untrusted_text(scope, MAX_UNTRUSTED_FIELD_LEN)),
            )
        })
    }
}

/// The first refusal a message of one connection was answered with. `rmcp` reports a refused
/// `notifications/initialized` only as a closed channel, so the handshake reads it from here.
#[derive(Debug, Clone, Default)]
pub struct Refusals(Arc<OnceLock<Refusal>>);

impl Refusals {
    /// Keeps the refusal that `result`, the reply to a `POST`ed message, is.
    pub(super) fn note<T>(&self, result: &Result<T, StreamableHttpError<reqwest::Error>>) {
        let refusal = match result {
            Err(StreamableHttpError::AuthRequired(required)) => {
                Refusal::unauthorized(&required.www_authenticate_header)
            }
            Err(StreamableHttpError::InsufficientScope(refused)) => {
                Refusal::forbidden(&refused.www_authenticate_header)
            }
            _ => None,
        };
        if let Some(refusal) = refusal {
            self.0.get_or_init(|| refusal);
        }
    }
}

/// Explains the failures of one connection. It changes nothing when the user sends a credential
/// of their own, in an `Authorization` header or in the URL: the rejection of that one stays the
/// ordinary error (FR-008). A stdio connection has nothing to explain either.
#[derive(Debug, Clone)]
pub struct SignInGate(Option<ServerId>);

impl SignInGate {
    /// The gate of the connection that `config` describes.
    pub fn new(server: &ServerId, config: &ServerConfig) -> Self {
        let without_credential = config.url().is_some_and(|url| {
            !has_authorization_header(config.headers())
                && !Url::parse(url).is_ok_and(|url| has_userinfo(&url))
        });
        Self(without_credential.then(|| server.clone()))
    }

    /// Whether a refusal of this connection is reported as such.
    pub(super) const fn is_open(&self) -> bool {
        self.0.is_some()
    }

    /// `error` of a handshake, replaced when one of its messages was refused.
    pub fn explain_handshake(&self, error: Error, refusals: &Refusals) -> Error {
        match error {
            Error::ConnectionFailed { .. } => self.report(refusals.0.get().cloned(), error),
            other => other,
        }
    }

    /// `error` of a request on an open connection, replaced when the request was refused.
    pub fn explain_request(&self, error: Error) -> Error {
        let refusal = request_refusal(&error);
        self.report(refusal, error)
    }

    fn report(&self, refusal: Option<Refusal>, error: Error) -> Error {
        match (&self.0, refusal) {
            (Some(server), Some(Refusal::SignIn)) => Error::SignInRequired {
                server: server.clone(),
                reason: SignInReason::NotSignedIn,
            },
            (Some(server), Some(Refusal::Scope(scope))) => Error::InsufficientScope {
                server: server.clone(),
                scope,
            },
            _ => error,
        }
    }
}

fn request_refusal(error: &Error) -> Option<Refusal> {
    let Error::ConnectionFailed { source, .. } = error else {
        return None;
    };
    let failed = &source.downcast_ref::<WithHttpCauses<ServiceError>>()?.error;
    let challenge = failed.auth_challenge()?;
    // `rmcp` keeps a challenge for a 401 and a 403; only the 401 means "authorization required".
    if failed.is_authorization_required() {
        Refusal::unauthorized(challenge)
    } else {
        Refusal::forbidden(challenge)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_open(url: &str, headers: &[(&str, &str)]) -> bool {
        let config = headers
            .iter()
            .fold(
                ServerConfig::builder().http_transport(url.to_owned()),
                |builder, (name, value)| builder.header((*name).to_owned(), (*value).to_owned()),
            )
            .build()
            .unwrap();
        SignInGate::new(&ServerId::new("s").unwrap(), &config).is_open()
    }

    #[test]
    fn a_credential_of_the_user_closes_the_gate() {
        for (url, headers) in [
            ("https://h/mcp", &[("AUTHORIZATION", "Bearer x")][..]),
            ("https://h/mcp", &[("authorization", "Basic x")][..]),
            ("https://name:pw@h/mcp", &[][..]),
            ("https://token@h/mcp", &[][..]),
        ] {
            assert!(!is_open(url, headers), "{url} {headers:?}");
        }
        assert!(is_open("https://h/mcp?k=v", &[("X-Api-Key", "k")]));
    }
}
