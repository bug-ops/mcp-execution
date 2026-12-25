//! Node.js detection shared by `setup` and the script runner.
//!
//! Generated tools and saved scripts are TypeScript files run directly by Node.js, so both
//! commands need the same rule for which Node.js releases are supported.

use anyhow::{Context, Result, anyhow};
use tokio::process::Command;

use super::probe::{CaptureError, PROBE_TIMEOUT, capped_stdout};

/// Parsed Node.js version, as printed by `node --version`.
///
/// Exists so the supported-release rule lives in one typed place instead of an ad-hoc
/// major-version comparison.
///
/// # Examples
///
/// ```
/// use mcp_execution_cli::runtime::node::NodeVersion;
///
/// let version = NodeVersion::parse("v24.7.0").unwrap();
/// assert!(version.is_supported());
/// assert_eq!(version.major(), 24);
/// assert!(!NodeVersion::parse("22.18.0").unwrap().is_supported());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct NodeVersion {
    major: u32,
    minor: u32,
    patch: u32,
}

impl NodeVersion {
    /// Oldest supported release: the first 24.x that runs a `.ts` file with a top-level
    /// `for await` without a flag.
    const MINIMUM: Self = Self {
        major: 24,
        minor: 7,
        patch: 0,
    };

    /// End-of-life line above the floor; lines below it are rejected by [`Self::MINIMUM`].
    const END_OF_LIFE_MAJOR: u32 = 25;

    /// Human-readable minimum shown in messages.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_cli::runtime::node::NodeVersion;
    ///
    /// assert_eq!(NodeVersion::minimum_text(), "24.7.0");
    /// ```
    #[must_use]
    pub fn minimum_text() -> String {
        Self::MINIMUM.to_string()
    }

    /// Parses `v24.7.0` or `24.7.0`; a pre-release suffix on the patch is ignored.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_cli::runtime::node::NodeVersion;
    ///
    /// assert!(NodeVersion::parse("24.1.2-nightly2025").is_some());
    /// assert!(NodeVersion::parse("garbage").is_none());
    /// ```
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let mut parts = raw.trim().trim_start_matches('v').split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch_digits: String = parts
            .next()?
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let patch = patch_digits.parse().ok()?;
        Some(Self {
            major,
            minor,
            patch,
        })
    }

    /// Major version number.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_cli::runtime::node::NodeVersion;
    ///
    /// assert_eq!(NodeVersion::parse("26.1.2").unwrap().major(), 26);
    /// ```
    #[must_use]
    pub const fn major(self) -> u32 {
        self.major
    }

    /// Whether this release is supported: 24.7.0 or later, except the end-of-life 25 line.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_cli::runtime::node::NodeVersion;
    ///
    /// assert!(NodeVersion::parse("26.0.0").unwrap().is_supported());
    /// assert!(!NodeVersion::parse("25.9.0").unwrap().is_supported());
    /// ```
    #[must_use]
    pub fn is_supported(self) -> bool {
        self >= Self::MINIMUM && self.major != Self::END_OF_LIFE_MAJOR
    }
}

impl std::fmt::Display for NodeVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Checks Node.js version requirement.
///
/// Verifies that a supported Node.js (24.7.0 or later, except the 25 line) is installed and
/// accessible, and returns its version string without the leading `v`.
///
/// `node --version` gets 10 seconds. It runs as a process tree that is killed on timeout and
/// when the returned future is dropped, so a hanging `node` shim leaves nothing behind.
///
/// # Errors
///
/// Returns error if:
/// - Node.js command not found in PATH
/// - `node --version` does not answer within 10 seconds
/// - Node.js version cannot be determined
/// - The Node.js release is not supported (see [`NodeVersion::is_supported`])
///
/// # Examples
///
/// ```no_run
/// use mcp_execution_cli::runtime::node::check_node_version;
///
/// # async fn example() -> anyhow::Result<()> {
/// let version = check_node_version().await?;
/// println!("Node.js {version}");
/// # Ok(())
/// # }
/// ```
pub async fn check_node_version() -> Result<String> {
    Ok(check_node().await?.to_string())
}

/// Same check as [`check_node_version`], returning the typed version.
///
/// Exists for callers whose behaviour depends on the Node.js release, such as `--restrict`.
///
/// # Errors
///
/// Same as [`check_node_version`].
///
/// # Examples
///
/// ```no_run
/// use mcp_execution_cli::runtime::node::check_node;
///
/// # async fn example() -> anyhow::Result<()> {
/// let major = check_node().await?.major();
/// println!("Node.js {major}");
/// # Ok(())
/// # }
/// ```
pub async fn check_node() -> Result<NodeVersion> {
    let mut command = Command::new("node");
    command.arg("--version");
    let output = tokio::time::timeout(PROBE_TIMEOUT, capped_stdout(command))
        .await
        .with_context(|| {
            format!(
                "Node.js did not answer `node --version` within {} s",
                PROBE_TIMEOUT.as_secs()
            )
        })?
        .map_err(node_failure)?;

    let version_str = String::from_utf8_lossy(&output);
    let version_str = version_str.trim().trim_start_matches('v');
    let version = NodeVersion::parse(version_str).context("Failed to parse Node.js version")?;

    if !version.is_supported() {
        anyhow::bail!(
            "Node.js version {version_str} is not supported.\n\
             \n\
             Required: Node.js {minimum} or higher, excluding the end-of-life 25 line\n\
             Current:  Node.js {version_str}\n\
             \n\
             Please upgrade Node.js:\n\
             - Download: https://nodejs.org\n\
             - Or use nvm: nvm install 24",
            minimum = NodeVersion::minimum_text(),
        );
    }

    Ok(version)
}

fn node_failure(failure: CaptureError) -> anyhow::Error {
    match failure {
        CaptureError::Start(error) => anyhow!(error).context(format!(
            "Node.js not found in PATH.\n\
             \n\
             Node.js {}+ is required to run generated TypeScript tools.\n\
             Install from: https://nodejs.org\n\
             \n\
             Or use a version manager:\n\
             - nvm: https://github.com/nvm-sh/nvm\n\
             - fnm: https://github.com/Schniz/fnm",
            NodeVersion::MINIMUM
        )),
        failure @ (CaptureError::Read(_) | CaptureError::Wait(_) | CaptureError::Exit(_)) => {
            anyhow!(failure).context("Node.js is installed but not working correctly")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(unix, windows))]
    #[test]
    fn node_failure_tells_a_missing_node_from_a_broken_one() {
        #[cfg(unix)]
        let status = std::os::unix::process::ExitStatusExt::from_raw(3 << 8);
        #[cfg(windows)]
        let status = std::os::windows::process::ExitStatusExt::from_raw(3);

        let missing = node_failure(CaptureError::Start(std::io::ErrorKind::NotFound.into()));
        assert!(
            missing.to_string().starts_with("Node.js not found in PATH"),
            "{missing:#}"
        );
        let broken = node_failure(CaptureError::Exit(status));
        assert_eq!(
            broken.to_string(),
            "Node.js is installed but not working correctly"
        );
    }

    #[test]
    fn node_version_supports_maintained_lines_from_the_floor() {
        let supported = |raw: &str| NodeVersion::parse(raw).unwrap().is_supported();
        for rejected in [
            "18.20.4", "20.19.0", "22.18.0", "23.11.0", "24.0.0", "24.6.9", "25.0.0", "25.9.0",
        ] {
            assert!(!supported(rejected), "{rejected} must be rejected");
        }
        for accepted in ["24.7.0", "24.24.0", "26.0.0", "27.1.2"] {
            assert!(supported(accepted), "{accepted} must be accepted");
        }
    }

    #[test]
    fn node_version_minimum_text_matches_the_floor() {
        assert_eq!(NodeVersion::minimum_text(), "24.7.0");
        assert!(NodeVersion::MINIMUM.is_supported());
    }

    #[test]
    fn node_version_parses_prefix_and_prerelease() {
        assert_eq!(
            NodeVersion::parse("v22.18.0"),
            Some(NodeVersion {
                major: 22,
                minor: 18,
                patch: 0
            })
        );
        assert_eq!(
            NodeVersion::parse("24.1.2-nightly2025").map(|v| v.patch),
            Some(2)
        );
        assert_eq!(NodeVersion::parse("22.18"), None);
        assert_eq!(NodeVersion::parse("garbage"), None);
    }

    #[tokio::test]
    async fn test_check_node_version() {
        // Passes when a suitable Node.js is installed; otherwise the error must be helpful
        let result = check_node_version().await;

        // We can't assert success because Node.js might not be installed
        // in CI environment, but we can verify error messages are helpful
        if let Err(e) = result {
            let error_msg = e.to_string();
            assert!(
                error_msg.contains("Node.js") || error_msg.contains("version"),
                "Error message should be helpful: {error_msg}"
            );
        }
    }
}
