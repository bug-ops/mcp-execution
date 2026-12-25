//! The HTTP transport must offer a post-quantum key share first (issue #781).
//!
//! Captures the `ClientHello` that `discover_server` puts on the wire, so the whole client
//! chain (`rmcp`, `reqwest`, `hyper-rustls`, `rustls`) is checked, not one crate's defaults.

#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use mcp_execution_core::{ServerConfig, ServerId};
use mcp_execution_introspector::Introspector;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;

/// IANA `NamedGroup` code point of `X25519MLKEM768`.
const X25519_MLKEM768: u16 = 0x11ec;
/// TLS extension type of `key_share`.
const KEY_SHARE: u16 = 0x0033;

/// Splits `count` bytes off the front of `input`.
const fn take<'a>(input: &mut &'a [u8], count: usize) -> &'a [u8] {
    let (head, tail) = input.split_at(count);
    *input = tail;
    head
}

fn take_u16(input: &mut &[u8]) -> u16 {
    u16::from_be_bytes(take(input, 2).try_into().unwrap())
}

/// Returns the groups of the `key_share` entries in a `ClientHello` handshake message.
fn key_share_groups(mut hello: &[u8]) -> Vec<u16> {
    // Handshake type and length, legacy version, random.
    take(&mut hello, 4 + 2 + 32);
    let session_id_len = usize::from(take(&mut hello, 1)[0]);
    take(&mut hello, session_id_len);
    let cipher_suites_len = usize::from(take_u16(&mut hello));
    take(&mut hello, cipher_suites_len);
    let compression_len = usize::from(take(&mut hello, 1)[0]);
    take(&mut hello, compression_len);

    let extensions_len = usize::from(take_u16(&mut hello));
    let mut extensions = take(&mut hello, extensions_len);
    while !extensions.is_empty() {
        let kind = take_u16(&mut extensions);
        let len = usize::from(take_u16(&mut extensions));
        let mut body = take(&mut extensions, len);
        if kind == KEY_SHARE {
            let shares_len = usize::from(take_u16(&mut body));
            let mut shares = take(&mut body, shares_len);
            let mut groups = Vec::new();
            while !shares.is_empty() {
                groups.push(take_u16(&mut shares));
                let key_len = usize::from(take_u16(&mut shares));
                take(&mut shares, key_len);
            }
            return groups;
        }
    }
    Vec::new()
}

#[tokio::test]
async fn first_key_share_of_the_http_transport_is_x25519_mlkem768() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}/mcp", listener.local_addr().unwrap());
    let config = ServerConfig::builder()
        .http_transport(url)
        .connect_timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    let capture = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut header = [0u8; 5];
        stream.read_exact(&mut header).await.unwrap();
        assert_eq!(header[0], 0x16, "expected a TLS handshake record");
        let mut record = vec![0u8; usize::from(u16::from_be_bytes([header[3], header[4]]))];
        stream.read_exact(&mut record).await.unwrap();
        record
        // Dropping the stream fails the client's handshake, ending discovery.
    };
    let introspector = Introspector::new();
    let discovery = introspector.discover_server(ServerId::new("pq").unwrap(), &config);

    let (record, discovery) = tokio::join!(capture, discovery);

    assert!(discovery.is_err(), "the listener never completes TLS");
    assert_eq!(
        key_share_groups(&record).first(),
        Some(&X25519_MLKEM768),
        "the first key share must be post-quantum"
    );
}
