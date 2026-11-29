//! Acceptance tests of the version-aware `permission_args` (#616): Unix output does not depend on
//! the Node.js version; Windows grants plain paths below Node.js 25 and refuses from 25 on.
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::ffi::OsString;
use std::path::Path;

use mcp_execution_cli::runtime::node::NodeVersion;
use mcp_execution_cli::runtime::restrict::permission_args;

fn args(paths: [&str; 3], node: &str) -> Option<Vec<OsString>> {
    let [script, servers, run] = paths.map(Path::new);
    permission_args(script, servers, run, NodeVersion::parse(node).unwrap()).ok()
}

fn grants(paths: [&str; 3]) -> Vec<OsString> {
    std::iter::once("--permission".to_string())
        .chain(paths.iter().map(|path| format!("--allow-fs-read={path}")))
        .map(OsString::from)
        .collect()
}

#[cfg(unix)]
#[test]
fn unix_grants_the_three_reads_on_every_node_version() {
    let paths = ["/work/script.ts", "/home/u/.claude/servers", "/state/r1"];

    for node in ["22.18.0", "24.0.0", "25.0.0", "26.1.0"] {
        assert_eq!(args(paths, node), Some(grants(paths)), "{node}");
    }
}

#[cfg(windows)]
#[test]
fn windows_grants_plain_paths_below_node_25() {
    let verbatim = [
        r"\\?\C:\work\script.ts",
        r"\\?\UNC\host\share\servers",
        r"C:\state\r1",
    ];
    let plain = [
        r"C:\work\script.ts",
        r"\\host\share\servers",
        r"C:\state\r1",
    ];

    for node in ["22.18.0", "24.9.0"] {
        assert_eq!(args(verbatim, node), Some(grants(plain)), "{node}");
    }
}

#[cfg(windows)]
#[test]
fn windows_refuses_restrict_from_node_25_on() {
    let paths = [r"C:\s.ts", r"C:\servers", r"C:\run"];

    for node in ["25.0.0", "26.1.0"] {
        assert_eq!(args(paths, node), None, "{node}");
    }
}
