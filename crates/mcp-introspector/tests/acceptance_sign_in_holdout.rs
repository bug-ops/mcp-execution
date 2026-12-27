//! Holdout acceptance tests of #787, first step.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test, bench and example code may panic on failure"
)]

mod sign_in_support;

use mcp_execution_core::untrusted::MAX_UNTRUSTED_FIELD_LEN;
use mcp_execution_core::{Error, ServerConfig, ServerId, SignInReason};
use mcp_execution_introspector::Introspector;
use sign_in_support::{Protected, RejectFrom, Rejection};

async fn discovery_error(url: &str, headers: &[(&str, &str)]) -> Error {
    let config = headers
        .iter()
        .fold(
            ServerConfig::builder().http_transport(url.to_string()),
            |builder, (name, value)| builder.header((*name).to_string(), (*value).to_string()),
        )
        .build()
        .unwrap();
    Introspector::new()
        .discover_server(ServerId::new("protected").unwrap(), &config)
        .await
        .expect_err("the server rejects discovery")
}

async fn rejected_with(rejection: Rejection) -> Error {
    let server = Protected::start(RejectFrom::Initialize, rejection);
    discovery_error(&server.url, &[]).await
}

#[tokio::test]
async fn the_bearer_scheme_is_recognised_in_any_case_and_without_parameters() {
    for challenge in ["bearer", r#"BEARER realm="x""#, "Bearer"] {
        let error = rejected_with(Rejection::unauthorized(challenge)).await;

        assert!(
            matches!(
                error,
                Error::SignInRequired {
                    reason: SignInReason::NotSignedIn,
                    ..
                }
            ),
            "{challenge}: {error:?}"
        );
    }
}

#[tokio::test]
async fn bearer_inside_another_schemes_parameter_is_not_a_bearer_challenge() {
    let error = rejected_with(Rejection::unauthorized(r#"Basic realm="Bearer""#)).await;

    assert!(matches!(error, Error::ConnectionFailed { .. }), "{error:?}");
}

#[tokio::test]
async fn an_authorization_header_in_any_case_takes_precedence() {
    let server = Protected::start(RejectFrom::Initialize, Rejection::unauthorized("Bearer"));

    let error = discovery_error(&server.url, &[("authorization", "token mine")]).await;

    assert!(matches!(error, Error::ConnectionFailed { .. }), "{error:?}");
}

#[tokio::test]
async fn url_user_info_takes_precedence_like_a_header() {
    let server = Protected::start(RejectFrom::Initialize, Rejection::unauthorized("Bearer"));

    let error = discovery_error(&server.url_with_user_info("me:SENTINELpw"), &[]).await;

    assert!(matches!(error, Error::ConnectionFailed { .. }), "{error:?}");
    assert!(!format!("{error} {error:?}").contains("SENTINELpw"));
    assert!(
        server.seen().iter().all(|s| s
            .authorization
            .as_deref()
            .is_some_and(|a| a.starts_with("Basic "))),
        "{:?}",
        server.seen()
    );
}

#[tokio::test]
async fn sign_in_required_holds_nothing_of_the_url_path_or_fragment() {
    for suffix in ["/SENTINELpath", "#SENTINELfragment"] {
        let server = Protected::start(RejectFrom::Initialize, Rejection::unauthorized("Bearer"));

        let error = discovery_error(&format!("{}{suffix}", server.url), &[]).await;

        assert!(
            matches!(error, Error::SignInRequired { .. }),
            "{suffix}: {error:?}"
        );
        assert!(
            !format!("{error} {error:?}").contains("SENTINEL"),
            "{suffix}: {error:?}"
        );
    }
}

#[tokio::test]
async fn the_reported_scope_is_optional_and_bounded() {
    let none = rejected_with(Rejection::forbidden(r#"Bearer error="insufficient_scope""#)).await;
    let long = format!(
        r#"Bearer error="insufficient_scope", scope="{}""#,
        "s".repeat(8 * MAX_UNTRUSTED_FIELD_LEN)
    );
    let long = rejected_with(Rejection::forbidden(&long)).await;

    assert!(
        matches!(none, Error::InsufficientScope { scope: None, .. }),
        "{none:?}"
    );
    assert!(
        matches!(&long, Error::InsufficientScope { scope: Some(scope), .. }
            if scope.len() <= MAX_UNTRUSTED_FIELD_LEN + 32),
        "{long:?}"
    );
}

#[tokio::test]
async fn a_403_that_is_not_a_bearer_insufficient_scope_is_a_connection_failure() {
    for challenge in [
        r#"Basic realm="files""#,
        r#"Basic error="insufficient_scope", scope="files:write""#,
        r#"Bearer error="invalid_token""#,
    ] {
        let error = rejected_with(Rejection::forbidden(challenge)).await;

        assert!(
            matches!(error, Error::ConnectionFailed { .. }),
            "{challenge}: {error:?}"
        );
    }
}

async fn scope_of(written: &str) -> Option<String> {
    let challenge = format!(r#"Bearer error="insufficient_scope", scope={written}"#);
    match rejected_with(Rejection::forbidden(&challenge)).await {
        Error::InsufficientScope { scope, .. } => scope,
        other => panic!("{written}: {other:?}"),
    }
}

#[tokio::test]
async fn a_scope_of_rfc_6749_characters_is_kept_as_written() {
    let scope = "a!#$%&'()*+,-./:;<=>?@[]^_`{|}~ B9";

    assert_eq!(
        scope_of(&format!("\"{scope}\"")).await.as_deref(),
        Some(scope)
    );
}

#[tokio::test]
async fn a_scope_with_a_backslash_or_another_character_is_dropped() {
    for written in [r#""a\"b""#, r#""a\\b""#, r#""a\b""#, r"a\b", "\"a\tb\""] {
        assert_eq!(scope_of(written).await, None, "{written}");
    }
}
