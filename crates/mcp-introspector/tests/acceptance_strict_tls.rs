//! A strict client reaches the key exchange of a hybrid-only server and then rejects its
//! untrusted certificate, so the platform verifier is in place (#837).
//!
//! Needs the dev-dependencies `rcgen` and `tokio-rustls`.

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::error::Error as _;
use std::sync::Arc;
use std::time::Duration;

use mcp_execution_core::{KeyExchangePolicy, ServerConfig, ServerId};
use mcp_execution_introspector::Introspector;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

/// A TLS 1.3 server with a fresh self-signed certificate whose only group is `X25519MLKEM768`.
async fn hybrid_only_server() -> String {
    let certified = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
    let mut provider = aws_lc_rs::default_provider();
    provider.kx_groups = vec![aws_lc_rs::kx_group::X25519MLKEM768];
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![certified.cert.der().clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
                certified.signing_key.serialize_der(),
            )),
        )
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let _ = acceptor.accept(stream).await;
        }
    });
    url
}

#[tokio::test]
async fn a_strict_client_fails_on_the_certificate_and_not_on_the_key_exchange() {
    let config = ServerConfig::builder()
        .http_transport(hybrid_only_server().await)
        .key_exchange(KeyExchangePolicy::RequireHybrid)
        .connect_timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    let error = Introspector::new()
        .discover_server(ServerId::new("strict").unwrap(), &config)
        .await
        .unwrap_err();

    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text = format!("{text}: {cause:?}");
        source = cause.source();
    }
    let text = text.to_ascii_lowercase();
    assert!(
        text.contains("certificate") || text.contains("unknownissuer"),
        "{text}"
    );
}
