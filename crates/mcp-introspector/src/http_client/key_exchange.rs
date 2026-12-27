//! Reports a classical key exchange on a connection that prefers a hybrid one (#864).
//!
//! The groups and their order are left to the provider: the outcome of each handshake is only
//! observed, so the report comes after the handshake and holds nothing back.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mcp_execution_core::ServerId;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{
    ClientSessionMemoryCache, ClientSessionStore, Resumption, Tls12ClientSessionValue,
    Tls13ClientSessionValue,
};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, DistinguishedName, NamedGroup, SignatureScheme};

/// The sessions `rustls` itself keeps for resumption by default.
const SESSION_CACHE_SIZE: usize = 256;

/// The key exchange of a handshake that a quantum computer can break.
#[derive(Debug, Clone, Copy)]
enum ClassicalExchange {
    /// TLS 1.3 with a group that has no post-quantum part.
    Group(NamedGroup),
    /// Any TLS 1.2 handshake: that version has no hybrid group.
    Tls12,
}

impl fmt::Display for ClassicalExchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Group(group) => write!(f, "{group:?}"),
            Self::Tls12 => f.write_str("TLS 1.2"),
        }
    }
}

/// `NamedGroup::post_quantum_secure` of `rustls` 0.23.49 leaves out `secp384r1MLKEM1024`.
const fn is_post_quantum(group: NamedGroup) -> bool {
    group.post_quantum_secure() || matches!(group, NamedGroup::secp384r1MLKEM1024)
}

/// Warns at the first classical handshake of one client.
#[derive(Debug)]
pub struct ClassicalNotice {
    server: ServerId,
    warned: AtomicBool,
}

impl ClassicalNotice {
    /// The notice of the client that connects to `server`.
    pub fn new(server: ServerId) -> Arc<Self> {
        Arc::new(Self {
            server,
            warned: AtomicBool::new(false),
        })
    }

    /// `inner`, reporting every TLS 1.2 handshake it authenticates.
    pub fn verifier(
        self: &Arc<Self>,
        inner: Arc<dyn ServerCertVerifier>,
    ) -> Arc<dyn ServerCertVerifier> {
        Arc::new(ObservedVerifier {
            inner,
            notice: Arc::clone(self),
        })
    }

    /// The default resumption, reporting the group of every TLS 1.3 handshake.
    pub fn resumption(self: &Arc<Self>) -> Resumption {
        Resumption::store(Arc::new(ObservedSessions {
            cache: ClientSessionMemoryCache::new(SESSION_CACHE_SIZE),
            notice: Arc::clone(self),
        }))
    }

    fn report(&self, exchange: ClassicalExchange) {
        if !self.warned.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                server = %self.server,
                key_exchange = %exchange,
                "the TLS key exchange was classical, not post-quantum: recorded traffic of this \
                 connection can be decrypted later by a quantum computer; \
                 --require-post-quantum or \"requirePostQuantum\": true refuses such a key exchange"
            );
        }
    }
}

/// The session cache, told by `rustls` of the group of every finished TLS 1.3 handshake.
#[derive(Debug)]
struct ObservedSessions {
    cache: ClientSessionMemoryCache,
    notice: Arc<ClassicalNotice>,
}

impl ClientSessionStore for ObservedSessions {
    fn set_kx_hint(&self, server_name: ServerName<'static>, group: NamedGroup) {
        if !is_post_quantum(group) {
            self.notice.report(ClassicalExchange::Group(group));
        }
        self.cache.set_kx_hint(server_name, group);
    }

    fn kx_hint(&self, server_name: &ServerName<'_>) -> Option<NamedGroup> {
        self.cache.kx_hint(server_name)
    }

    fn set_tls12_session(&self, server_name: ServerName<'static>, value: Tls12ClientSessionValue) {
        self.cache.set_tls12_session(server_name, value);
    }

    fn tls12_session(&self, server_name: &ServerName<'_>) -> Option<Tls12ClientSessionValue> {
        self.cache.tls12_session(server_name)
    }

    fn remove_tls12_session(&self, server_name: &ServerName<'static>) {
        self.cache.remove_tls12_session(server_name);
    }

    fn insert_tls13_ticket(
        &self,
        server_name: ServerName<'static>,
        value: Tls13ClientSessionValue,
    ) {
        self.cache.insert_tls13_ticket(server_name, value);
    }

    fn take_tls13_ticket(
        &self,
        server_name: &ServerName<'static>,
    ) -> Option<Tls13ClientSessionValue> {
        self.cache.take_tls13_ticket(server_name)
    }
}

/// A verifier that decides what `inner` decides. A TLS 1.2 handshake reaches no other hook
/// that every server triggers: its session is stored only if the server issues an id or ticket.
#[derive(Debug)]
struct ObservedVerifier {
    inner: Arc<dyn ServerCertVerifier>,
    notice: Arc<ClassicalNotice>,
}

impl ServerCertVerifier for ObservedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let valid = self.inner.verify_tls12_signature(message, cert, dss)?;
        self.notice.report(ClassicalExchange::Tls12);
        Ok(valid)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }

    fn requires_raw_public_keys(&self) -> bool {
        self.inner.requires_raw_public_keys()
    }

    fn root_hint_subjects(&self) -> Option<&[DistinguishedName]> {
        self.inner.root_hint_subjects()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_log::CapturedLog;

    #[test]
    fn every_group_of_a_strict_client_counts_as_post_quantum() {
        for group in super::super::hybrid_only_provider().kx_groups {
            assert!(is_post_quantum(group.name()), "{:?}", group.name());
        }
        assert!(!is_post_quantum(NamedGroup::X25519));
        assert!(!is_post_quantum(NamedGroup::secp384r1));
    }

    #[test]
    fn an_earlier_hybrid_handshake_does_not_suppress_the_warning() {
        let (log, _guard) = CapturedLog::capture();
        let sessions = ObservedSessions {
            cache: ClientSessionMemoryCache::new(SESSION_CACHE_SIZE),
            notice: ClassicalNotice::new(ServerId::new("mixed").unwrap()),
        };
        let name = ServerName::try_from("example.com").unwrap();

        sessions.set_kx_hint(name.clone(), NamedGroup::X25519MLKEM768);
        assert!(log.text().is_empty(), "{}", log.text());
        sessions.set_kx_hint(name.clone(), NamedGroup::X25519);
        sessions.set_kx_hint(name.clone(), NamedGroup::secp256r1);

        let text = log.text();
        assert_eq!(text.matches("classical").count(), 1, "{text}");
        assert!(text.contains("key_exchange=X25519"), "{text}");
        assert_eq!(sessions.kx_hint(&name), Some(NamedGroup::secp256r1));
    }
}
