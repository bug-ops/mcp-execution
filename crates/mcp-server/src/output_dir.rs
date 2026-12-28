//! Confinement of the directories the server writes to and lists.
//!
//! Generated packages live in `base_dir/server_id`. [`resolve_output_dir`] holds `base_dir` and
//! checks that directory, rejecting a symlink planted at it that would redirect the file tree
//! [`mcp_execution_files::FileSystem::export_to_target`] publishes (see issue #216). It does
//! real filesystem work, so `save_categorized_tools` calls it immediately before exporting.
//!
//! [`relative_subpath`] is the I/O-free check of the caller-supplied `base_dir` of
//! `list_generated_servers`.

use mcp_execution_core::untrusted::sanitize_untrusted_inline;
use mcp_execution_core::{
    ConfinementError, DirTarget, ServerSlug, resolve_confined_segment, sanitize_path_for_error,
};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Errors from resolving and confining a directory under the servers directory.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum OutputDirError {
    /// `server_id` failed [`mcp_execution_core::ServerSlug::new`]'s slug-format check
    /// (e.g. it is empty, too long, or contains a character other than a lowercase ASCII
    /// letter, digit, or hyphen). `source` carries the precise reason, so the message does not
    /// state a rule that could drift from the one enforced.
    #[error("invalid server_id {server_id:?}")]
    InvalidServerId {
        /// Sanitized display form of the rejected server id (see
        /// [`mcp_execution_core::untrusted::sanitize_untrusted_inline`]). The `{server_id:?}`
        /// (`Debug`) formatting above is a required second layer of defense on top of that
        /// sanitization, not incidental — see
        /// [`mcp_execution_core::ServerIdError`]'s doc comment for why it must not be
        /// "simplified" to `{server_id}` (`Display`).
        server_id: String,
        /// The specific slug-format violation.
        #[source]
        source: mcp_execution_core::ServerIdSlugError,
    },

    /// The caller supplied an absolute path, which would override the base directory entirely.
    #[error("path must be relative to the servers directory, not absolute: {path}")]
    AbsolutePath {
        /// Sanitized display form of the rejected path.
        path: String,
    },

    /// The caller-supplied path contains a `..` component.
    #[error("path must not contain '..' components: {path}")]
    ParentTraversal {
        /// Sanitized display form of the rejected path.
        path: String,
    },

    /// `server_id`'s own directory already exists as a symlink, which is rejected outright
    /// regardless of where it points - including at a sibling server's own directory, which
    /// would otherwise pass a resolve-and-confine check (see issue #217's equivalent fix for
    /// `save_skill`).
    #[error("server_id directory must not be a symlink: {path}")]
    ServerDirIsSymlink {
        /// Sanitized display form of the offending path.
        path: String,
    },

    /// The resolved path escapes the base directory, typically because a path component
    /// resolved through (or is itself) a symlink that points outside it.
    #[error("resolved path escapes the servers directory: {path}")]
    Escape {
        /// Sanitized display form of the path that escaped confinement.
        path: String,
    },

    /// A path component that must be a directory already exists as something else (e.g. a
    /// regular file).
    #[error("path component is not a directory: {path}")]
    NotADirectory {
        /// Sanitized display form of the offending component.
        path: String,
    },

    /// Creating a directory needed along the path failed.
    #[error("failed to create directory {path}")]
    CreateDir {
        /// Sanitized display form of the directory that could not be created.
        path: String,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// I/O error resolving the base directory itself.
    #[error("failed to resolve servers directory")]
    Io(#[from] std::io::Error),
}

/// Maps the shared [`ConfinementError`] onto [`OutputDirError`]'s own, pre-existing variant set.
///
/// This is a 1:1 rename, not a lossy union: [`ConfinementError::WrongTargetKind`] becomes
/// [`OutputDirError::NotADirectory`] here (this crate only ever resolves directories), which is the only variant this crate names differently than
/// `mcp-execution-skill`'s equivalent `From` impl.
///
/// [`ConfinementError::InvalidSegment`] doesn't carry a [`mcp_execution_core::ServerIdSlugError`]
/// (the underlying walk only knows the looser [`mcp_execution_core::validate_path_segment`]
/// rule), so this re-derives one by re-running [`ServerSlug::new`] on the rejected
/// segment. `resolve_output_dir` already validates with `ServerSlug::new` before this
/// path can be reached, so in practice that second call always fails the same way the first one
/// did — `unwrap_or` never actually falls back — but doing it this way keeps this `From` impl
/// itself panic-free instead of `expect`-ing an invariant that only holds because of a check made
/// somewhere else.
impl From<ConfinementError> for OutputDirError {
    fn from(err: ConfinementError) -> Self {
        match err {
            ConfinementError::InvalidSegment { segment } => {
                let source = ServerSlug::new(&segment)
                    .err()
                    .unwrap_or(mcp_execution_core::ServerIdSlugError::InvalidCharacters);
                Self::InvalidServerId {
                    server_id: segment,
                    source,
                }
            }
            ConfinementError::SegmentIsSymlink { path } => Self::ServerDirIsSymlink { path },
            ConfinementError::Escape { path } => Self::Escape { path },
            ConfinementError::NotADirectory { path }
            | ConfinementError::WrongTargetKind { path } => Self::NotADirectory { path },
            ConfinementError::CreateDir { path, source } => Self::CreateDir { path, source },
            ConfinementError::Io(source) => Self::Io(source),
            other => Self::Io(std::io::Error::other(other)),
        }
    }
}

/// Validates a caller-supplied relative directory and returns it, or an empty path (meaning the
/// base directory itself) when none was supplied.
///
/// Does no filesystem I/O: it only rejects an absolute or `..`-containing path before the
/// confinement walk touches the filesystem. An empty path or `.` is accepted, since the target is
/// a directory.
///
/// # Errors
///
/// Returns [`OutputDirError::AbsolutePath`] if `subpath` is absolute, or
/// [`OutputDirError::ParentTraversal`] if it contains a `..` component.
///
/// # Examples
///
/// ```
/// use mcp_execution_server::relative_subpath;
/// use std::path::Path;
///
/// // No override: the empty path, meaning the base directory itself
/// let result = relative_subpath(None).unwrap();
/// assert!(result.as_os_str().is_empty());
///
/// // Relative subdirectory: valid and accepted
/// let result = relative_subpath(Some(Path::new("nested/custom"))).unwrap();
/// assert_eq!(result.to_str().unwrap(), "nested/custom");
///
/// // Absolute path: rejected. `Path::is_absolute()` requires a drive prefix on Windows, so
/// // the path used here must be genuinely absolute on the current platform.
/// let absolute = if cfg!(windows) { r"C:\Windows\System32\config" } else { "/etc/config" };
/// let err = relative_subpath(Some(Path::new(absolute))).unwrap_err();
/// assert!(err.to_string().contains("absolute"));
///
/// // Parent traversal: rejected
/// let err = relative_subpath(Some(Path::new("../../etc"))).unwrap_err();
/// assert!(err.to_string().contains(".."));
/// ```
pub fn relative_subpath(subpath: Option<&Path>) -> Result<PathBuf, OutputDirError> {
    let Some(path) = subpath else {
        return Ok(PathBuf::new());
    };

    if path.is_absolute() {
        return Err(OutputDirError::AbsolutePath {
            path: sanitize_path_for_error(path),
        });
    }
    if mcp_execution_core::contains_parent_dir(path) {
        return Err(OutputDirError::ParentTraversal {
            path: sanitize_path_for_error(path),
        });
    }

    Ok(path.to_path_buf())
}

/// Resolves the directory the package of `server_id` is generated into: `base_dir/server_id`.
///
/// `server_id` is validated against the slug rule of [`ServerSlug::new`], then confined by
/// [`mcp_execution_core::resolve_confined_segment`], which creates `base_dir` when missing and
/// rejects a server directory that is a symlink. The server's directory itself is not created: the
/// export publishes it. [`DirTarget::path`] is `base_dir` as spelled, joined with `server_id`.
///
/// `save_categorized_tools` calls it immediately before the export rather than caching a result on
/// the session, so a symlink planted during the session's lifetime is still rejected. The target
/// holds `base_dir`, so exchanging it for a link after this call does not redirect the export; an
/// entry put at `server_id` meanwhile is for the export's replace policy to decide.
///
/// # Errors
///
/// Returns [`OutputDirError`] if `server_id` fails [`ServerSlug::new`], if its directory already
/// exists as a symlink or as something other than a directory, or if `base_dir` could not be
/// created or held.
///
/// # Examples
///
/// ```no_run
/// use mcp_execution_server::{resolve_output_dir, OutputDirError};
/// use std::path::Path;
///
/// # async fn example() -> Result<(), OutputDirError> {
/// let base_dir = Path::new("/home/user/.claude/servers");
/// let resolved = resolve_output_dir(base_dir, "github").await?;
/// println!("Resolved to {}", resolved.path().display());
/// # Ok(())
/// # }
/// ```
pub async fn resolve_output_dir(
    base_dir: &Path,
    server_id: &str,
) -> Result<DirTarget, OutputDirError> {
    ServerSlug::new(server_id).map_err(|source| OutputDirError::InvalidServerId {
        server_id: sanitize_untrusted_inline(server_id),
        source,
    })?;
    Ok(resolve_confined_segment(base_dir, server_id).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #861: a cause is in `source()` only, so walking the chain prints it once.
    #[test]
    fn causes_are_not_repeated_in_display() {
        use std::error::Error as _;

        const CAUSE: &str = "the-underlying-cause";
        let io = || std::io::Error::other(CAUSE);
        for error in [
            OutputDirError::CreateDir {
                path: "p".to_string(),
                source: io(),
            },
            OutputDirError::from(io()),
        ] {
            assert!(!error.to_string().contains(CAUSE), "{error}");
            assert_eq!(error.source().unwrap().to_string(), CAUSE);
        }

        let invalid = OutputDirError::from(ConfinementError::InvalidSegment {
            segment: "UP".to_string(),
        });
        let cause = invalid.source().unwrap().to_string();
        assert!(!invalid.to_string().contains(&cause), "{invalid}");
    }
    use std::assert_matches;
    use tempfile::TempDir;

    #[tokio::test]
    async fn default_path_stays_within_base() {
        let base = TempDir::new().unwrap();
        let resolved = resolve_output_dir(base.path(), "my-server")
            .await
            .unwrap()
            .path();
        assert_eq!(resolved, base.path().join("my-server"));
        assert!(!resolved.exists(), "the export publishes the directory");
    }

    #[tokio::test]
    async fn regeneration_into_an_existing_directory_is_accepted() {
        let base = TempDir::new().unwrap();
        tokio::fs::create_dir_all(base.path().join("my-server"))
            .await
            .unwrap();

        let resolved = resolve_output_dir(base.path(), "my-server")
            .await
            .unwrap()
            .path();
        assert_eq!(resolved, base.path().join("my-server"));
    }

    #[test]
    fn absolute_subpath_is_rejected() {
        let absolute = if cfg!(windows) {
            r"C:\Windows\System32\config"
        } else {
            "/etc"
        };
        let err = relative_subpath(Some(Path::new(absolute))).unwrap_err();
        assert_matches!(err, OutputDirError::AbsolutePath { .. });
    }

    #[test]
    fn parent_traversal_is_rejected() {
        let err = relative_subpath(Some(Path::new("../../etc"))).unwrap_err();
        assert_matches!(err, OutputDirError::ParentTraversal { .. });
    }

    #[tokio::test]
    async fn empty_server_id_is_rejected() {
        let base = TempDir::new().unwrap();
        let err = resolve_output_dir(base.path(), "").await.unwrap_err();
        assert_matches!(err, OutputDirError::InvalidServerId { .. });
    }

    #[tokio::test]
    async fn server_id_with_parent_traversal_is_rejected() {
        let base = TempDir::new().unwrap();
        tokio::fs::create_dir_all(base.path().join("other-server"))
            .await
            .unwrap();

        let err = resolve_output_dir(base.path(), "../other-server")
            .await
            .unwrap_err();
        assert_matches!(err, OutputDirError::InvalidServerId { .. });
    }

    #[tokio::test]
    async fn server_id_with_path_separator_is_rejected() {
        let base = TempDir::new().unwrap();
        let err = resolve_output_dir(base.path(), "a/b").await.unwrap_err();
        assert_matches!(err, OutputDirError::InvalidServerId { .. });
    }

    /// #401 regression: a `server_id` that is a valid, path-segment-safe `ServerId` but not
    /// slug-shaped (uppercase letters) must be rejected here too, not just at
    /// `service::introspect_server`'s entry gate — entry validation and confinement must agree
    /// on the exact same rule.
    #[tokio::test]
    async fn server_id_with_uppercase_is_rejected() {
        let base = TempDir::new().unwrap();
        let err = resolve_output_dir(base.path(), "My-Server")
            .await
            .unwrap_err();
        // Asserts on the specific reason, not just the outer variant, so a regression that
        // rejects "My-Server" for the wrong cause (or with stale wording) is still caught.
        assert_matches!(
            err,
            OutputDirError::InvalidServerId {
                source: mcp_execution_core::ServerIdSlugError::InvalidCharacters,
                ..
            }
        );
    }

    /// #401 regression: same as above, for an underscore (also a valid `ServerId` character but
    /// not a valid slug character).
    #[tokio::test]
    async fn server_id_with_underscore_is_rejected() {
        let base = TempDir::new().unwrap();
        let err = resolve_output_dir(base.path(), "my_server")
            .await
            .unwrap_err();
        assert_matches!(
            err,
            OutputDirError::InvalidServerId {
                source: mcp_execution_core::ServerIdSlugError::InvalidCharacters,
                ..
            }
        );
    }

    /// Issue #450: printable-but-disallowed characters (`&`, `<`, `>`) in a rejected `server_id`
    /// must not reach the error message unescaped — `ServerSlug::new` rejects every
    /// character outside `[a-z0-9-]`, so any of these reaches `InvalidServerId` directly.
    #[tokio::test]
    async fn server_id_with_hostile_characters_is_escaped_in_error() {
        let base = TempDir::new().unwrap();
        for (candidate, escaped) in [
            ("server&name", "server&amp;name"),
            ("server<name", "server&lt;name"),
            ("server>name", "server&gt;name"),
        ] {
            let err = resolve_output_dir(base.path(), candidate)
                .await
                .unwrap_err();
            let message = err.to_string();
            assert!(!message.contains(candidate), "{message:?}");
            assert!(message.contains(escaped), "{message:?}");
        }
    }

    /// S2: an emoji carries no structural or injection risk on its own, so it must appear in the
    /// error message unchanged rather than being mangled — unlike `&`/`<`/`>` above.
    #[tokio::test]
    async fn server_id_with_emoji_is_left_unchanged_in_error() {
        let base = TempDir::new().unwrap();
        let err = resolve_output_dir(base.path(), "server\u{1F600}name")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("server\u{1F600}name"));
    }

    /// A legitimate non-ASCII script character carries no structural or injection risk either,
    /// so — like the emoji above — it must survive `sanitize_untrusted_inline` unchanged, even
    /// though `ServerSlug`'s `[a-z0-9-]` charset still rejects it.
    #[tokio::test]
    async fn server_id_with_non_ascii_script_is_left_unchanged_in_error() {
        let base = TempDir::new().unwrap();
        let err = resolve_output_dir(base.path(), "café_日本語")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("café_日本語"));
    }

    /// `sanitize_untrusted_inline` deliberately leaves U+200D (ZERO WIDTH JOINER) untouched (see
    /// its own doc comment), so `InvalidServerId`'s stored `server_id` field still carries a raw
    /// ZWJ. This is only safe because `{server_id:?}` (`Debug`) formatting escapes it to
    /// `\u{200d}` rather than emitting it verbatim — this test pins that second layer of
    /// defense, mirroring `ServerIdError`'s equivalent regression test.
    #[tokio::test]
    async fn server_id_with_zwj_is_debug_escaped_in_error() {
        let base = TempDir::new().unwrap();
        let err = resolve_output_dir(base.path(), "server\u{200D}name")
            .await
            .unwrap_err();
        let message = err.to_string();
        assert!(
            !message.contains('\u{200D}'),
            "raw ZWJ leaked into: {message}"
        );
        assert!(message.contains("\\u{200d}"), "message was: {message}");
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn symlinked_server_id_directory_escape_is_rejected() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();

        std::os::unix::fs::symlink(outside.path(), base.path().join("my-server")).unwrap();

        let err = resolve_output_dir(base.path(), "my-server")
            .await
            .unwrap_err();
        assert_matches!(err, OutputDirError::ServerDirIsSymlink { .. });
    }

    /// #217-equivalent regression: a symlink at `server_id`'s own directory pointing at a
    /// *sibling* directory that lives inside the same base must still be rejected outright,
    /// not merely allowed because it resolves under the base.
    #[tokio::test]
    #[cfg(unix)]
    async fn symlinked_server_id_directory_to_sibling_is_rejected() {
        let base = TempDir::new().unwrap();
        tokio::fs::create_dir_all(base.path().join("server-a"))
            .await
            .unwrap();
        std::os::unix::fs::symlink(base.path().join("server-a"), base.path().join("server-b"))
            .unwrap();

        let err = resolve_output_dir(base.path(), "server-b")
            .await
            .unwrap_err();
        assert_matches!(err, OutputDirError::ServerDirIsSymlink { .. });
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn server_id_directory_that_is_a_regular_file_is_rejected() {
        let base = TempDir::new().unwrap();
        tokio::fs::write(base.path().join("my-server"), "oops")
            .await
            .unwrap();

        let err = resolve_output_dir(base.path(), "my-server")
            .await
            .unwrap_err();
        assert_matches!(err, OutputDirError::NotADirectory { .. });
    }
}
