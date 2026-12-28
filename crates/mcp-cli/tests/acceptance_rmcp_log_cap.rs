//! Acceptance test of the `rmcp` log-cap directive (#678): the core policy strings must be
//! valid `tracing-subscriber` directives, since the CLI filter parses them unconditionally.

use mcp_execution_core::cli::RmcpLogCap;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::Targets;

#[test]
fn every_cap_directive_parses_as_a_filter_directive() {
    for cap in [RmcpLogCap::Info, RmcpLogCap::Warn] {
        let directive = cap
            .directive()
            .parse()
            .expect("directive parses as a tracing directive");
        let filter = EnvFilter::new("debug").add_directive(directive);
        assert!(filter.to_string().contains(cap.directive()));
    }
}

#[test]
fn the_http_client_transport_is_capped_at_error_unless_a_directive_names_it() {
    const TARGET: &str = "rmcp::transport::streamable_http_client";

    for cap in [RmcpLogCap::Info, RmcpLogCap::Warn] {
        for (base, warn_enabled) in [
            ("debug", false),
            ("rmcp=debug", false),
            ("rmcp::transport=debug", false),
            ("rmcp::transport::streamable_http_client=debug", true),
        ] {
            let filter: Targets = cap
                .cap_filter_directives(base)
                .parse()
                .expect("cap filter parses");

            assert!(
                filter.would_enable(TARGET, &tracing::Level::ERROR),
                "{base}"
            );
            assert_eq!(
                filter.would_enable(TARGET, &tracing::Level::WARN),
                warn_enabled,
                "{cap:?} {base}"
            );
        }
    }
}
