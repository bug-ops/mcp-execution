//! Acceptance test of #909: the module of rmcp that logs the raw content type of a response is
//! silenced, unless a directive names it.

use mcp_execution_core::cli::RmcpLogCap;
use tracing::Level;
use tracing_subscriber::filter::Targets;

const TARGET: &str = "rmcp::transport::common::reqwest::streamable_http_client";

#[test]
fn cap_filter_directives_silences_the_reqwest_transport_unless_named() {
    for cap in [RmcpLogCap::Info, RmcpLogCap::Warn] {
        for (base, enabled) in [
            ("debug", false),
            ("rmcp=trace", false),
            ("rmcp::transport=debug", false),
            (
                "rmcp::transport::common::reqwest::streamable_http_client=warn",
                true,
            ),
        ] {
            let filter: Targets = cap
                .cap_filter_directives(base)
                .parse()
                .expect("cap filter parses");

            for level in [Level::ERROR, Level::WARN] {
                assert_eq!(
                    filter.would_enable(TARGET, &level),
                    enabled,
                    "{cap:?} {base} {level}"
                );
            }
        }
    }
}
