//! Optional `--restrict`: narrows what the script process may touch via Node's permission model.
//!
//! File reads are limited to the script, the servers directory and the run directory; no file
//! writes, child processes or workers are granted, so a script cannot spawn processes either.
//! Network is narrowed on Node 25 and later only (the permission model does not cover it on
//! Node 22 to 24); the inherited helper channel needs no network grant on Unix. Windows accepts
//! the flag only below Node 25, so it never narrows the network there. Reads the script imports
//! from other locations are denied by design.

use std::borrow::Cow;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::Result;
use mcp_execution_core::Error as CoreError;

use super::node::NodeVersion;

/// From this release on, connecting to the helper's Windows named pipe is expected to need
/// `--allow-net`, which would undo the network narrowing (#616).
const FIRST_UNSUPPORTED_WINDOWS_MAJOR: u32 = 25;

fn unsupported(reason: &str) -> anyhow::Error {
    anyhow::Error::new(CoreError::InvalidArgument(reason.to_string()))
}

/// Node's path grants may not match the `\\?\` form Windows canonicalization yields. Other
/// verbatim forms (volume GUIDs) have no plain spelling.
fn without_verbatim_prefix(path: &Path) -> Cow<'_, Path> {
    let Some(rest) = path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) else {
        return Cow::Borrowed(path);
    };
    if let Some(share) = rest.strip_prefix(r"UNC\") {
        return Cow::Owned(PathBuf::from(format!(r"\\{share}")));
    }
    match rest.as_bytes() {
        [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic() => Cow::Borrowed(Path::new(rest)),
        _ => Cow::Borrowed(path),
    }
}

/// Builds the node arguments that enforce `--restrict` on a script run by `node`.
///
/// On Windows, `\\?\` prefixes of drive and UNC paths are removed from the grants.
///
/// # Errors
///
/// Returns an invalid-argument error on Windows with Node.js 25 or later, and when a path
/// contains a comma, which the permission flag's list syntax cannot carry.
///
/// # Examples
///
/// ```
/// use mcp_execution_cli::runtime::node::NodeVersion;
/// use mcp_execution_cli::runtime::restrict::permission_args;
/// use std::path::Path;
///
/// let node = NodeVersion::parse("22.18.0").unwrap();
/// let args = permission_args(
///     Path::new("script.ts"),
///     Path::new("/home/user/.claude/servers"),
///     Path::new("/state/runs/abc"),
///     node,
/// );
/// assert!(args.is_ok());
/// ```
pub fn permission_args(
    script: &Path,
    servers_dir: &Path,
    run_dir: &Path,
    node: NodeVersion,
) -> Result<Vec<OsString>> {
    if cfg!(windows) && node.major() >= FIRST_UNSUPPORTED_WINDOWS_MAJOR {
        return Err(unsupported(&format!(
            "--restrict on Windows needs Node.js below {FIRST_UNSUPPORTED_WINDOWS_MAJOR}"
        )));
    }
    let paths = [script, servers_dir, run_dir].map(|path| {
        if cfg!(windows) {
            without_verbatim_prefix(path)
        } else {
            Cow::Borrowed(path)
        }
    });
    if paths
        .iter()
        .any(|path| path.to_string_lossy().contains(','))
    {
        return Err(unsupported(
            "--restrict cannot grant access to a path that contains a comma",
        ));
    }
    let mut args = vec![OsString::from("--permission")];
    // Node 26 no longer splits one flag on commas, so every path gets its own flag.
    for path in paths {
        let mut flag = OsString::from("--allow-fs-read=");
        flag.push(path.as_os_str());
        args.push(flag);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn node() -> NodeVersion {
        NodeVersion::parse("22.18.0").unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn grants_reads_of_exactly_the_three_paths_and_nothing_else() {
        let args =
            permission_args(Path::new("/a.ts"), Path::new("/s"), Path::new("/r"), node()).unwrap();
        assert_eq!(
            args,
            [
                "--permission",
                "--allow-fs-read=/a.ts",
                "--allow-fs-read=/s",
                "--allow-fs-read=/r",
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_path_with_a_comma() {
        assert!(
            permission_args(
                Path::new("/a,b.ts"),
                Path::new("/s"),
                Path::new("/r"),
                node()
            )
            .is_err()
        );
    }

    #[test]
    fn strips_the_verbatim_prefix_of_drive_and_unc_paths_only() {
        for (given, plain) in [
            (r"\\?\C:\work\s.ts", r"C:\work\s.ts"),
            (r"\\?\UNC\host\share\servers", r"\\host\share\servers"),
            (r"C:\state\r1", r"C:\state\r1"),
            (r"\\host\share", r"\\host\share"),
            (r"\\?\Volume{0}\s.ts", r"\\?\Volume{0}\s.ts"),
        ] {
            assert_eq!(
                without_verbatim_prefix(Path::new(given)).as_os_str(),
                plain,
                "{given}"
            );
        }
    }
}
