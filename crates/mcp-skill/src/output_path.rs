//! Confinement of caller-supplied `SKILL.md` output paths to a base directory.
//!
//! `save_skill` accepts an optional `output_path` from the caller. Without
//! confinement, a malicious or buggy caller could supply an absolute path,
//! a `..`-relative path, or a path that walks through a symlink planted
//! inside the base directory to write arbitrary files anywhere on disk
//! (see issue #184). [`resolve_skill_output_path`] mirrors the read-side
//! confinement already used by [`crate::scan_tools_directory`], adapted for
//! a target that may not exist yet.

use mcp_execution_core::{
    ConfinementError, EntryName, FileTarget, ServerSlug, resolve_confined_file,
    sanitize_path_for_error,
};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

/// Most components a caller's `output_path` may have, the file name included.
const MAX_OUTPUT_PATH_COMPONENTS: usize = 16;

/// Longest `output_path` of a caller, in bytes. It leaves room for the skills directory below the
/// 1024 bytes of the macOS path limit.
const MAX_OUTPUT_PATH_BYTES: usize = 512;

/// Errors from resolving and confining a skill output path to its base directory.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum OutputPathError {
    /// The caller supplied an absolute `output_path`, which would override
    /// the base directory entirely.
    #[error("output_path must be relative to the skills directory, not absolute: {path}")]
    AbsolutePath {
        /// Sanitized display form of the rejected path.
        path: String,
    },

    /// The caller-supplied `output_path` contains a `..` component.
    #[error("output_path must not contain '..' components: {path}")]
    ParentTraversal {
        /// Sanitized display form of the rejected path.
        path: String,
    },

    /// The caller-supplied `output_path` contains a literal `~` path component (anywhere in the
    /// path, not just as the first segment).
    ///
    /// `output_path` is resolved relative to `base_dir/{server_id}` with no home-directory
    /// expansion (see [`resolve_skill_output_path`]'s doc comment), so a `~` component is never
    /// meaningful here — it is just a directory literally named `~`. The most common way this
    /// value shows up is a caller echoing `generate_skill`'s informational, display-only
    /// `output_path` response field (of the shape `~/.claude/skills/{server_id}/SKILL.md`)
    /// straight back into `save_skill`'s `output_path` parameter: that string is a valid
    /// *relative* path with no `..` component, so without this dedicated check it would be
    /// silently accepted and create a nonsensical `~` directory instead of failing (issue #434).
    #[error("output_path must not contain a literal '~' path component: {path}")]
    TildeComponent {
        /// Sanitized display form of the rejected path.
        path: String,
    },

    /// The caller-supplied `output_path` has no file name component, or is spelled as a
    /// directory (it ends in a separator or `/.`).
    #[error("output_path is not a valid file path: {path}")]
    InvalidPath {
        /// Sanitized display form of the rejected path.
        path: String,
    },

    /// The caller-supplied `output_path` has more than 16 components or 512 bytes. The path is
    /// not repeated, since it can be arbitrarily long.
    #[error(
        "output_path is too long: at most {components} components and {bytes} bytes",
        components = MAX_OUTPUT_PATH_COMPONENTS,
        bytes = MAX_OUTPUT_PATH_BYTES
    )]
    TooLong,

    /// `server_id`'s own directory already exists as a symlink, which is
    /// rejected outright regardless of where it points - including at a
    /// sibling server's own directory, which would otherwise pass a
    /// resolve-and-confine check (issue #217).
    #[error("server_id directory must not be a symlink: {path}")]
    ServerIdIsSymlink {
        /// Sanitized display form of the offending path.
        path: String,
    },

    /// The resolved path escapes the base directory, typically because a
    /// path component resolved through (or is itself) a symlink that points
    /// outside it.
    #[error("resolved path escapes the skills directory: {path}")]
    Escape {
        /// Sanitized display form of the path that escaped confinement.
        path: String,
    },

    /// A path component that must be a directory already exists as
    /// something else (e.g. a regular file).
    #[error("path component is not a directory: {path}")]
    NotADirectory {
        /// Sanitized display form of the offending component.
        path: String,
    },

    /// The resolved output path already exists as a directory.
    #[error("output path is a directory, not a file: {path}")]
    NotAFile {
        /// Sanitized display form of the offending path.
        path: String,
    },

    /// Creating a directory needed to hold the output file failed.
    #[error("failed to create directory {path}")]
    CreateDir {
        /// Sanitized display form of the directory that could not be created.
        path: String,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// I/O error resolving the base directory itself.
    #[error("failed to resolve skills directory")]
    Io(#[from] std::io::Error),
}

/// Maps the shared [`ConfinementError`] onto [`OutputPathError`]'s own, pre-existing variant set.
///
/// Variants map one to one, except as noted below. [`ConfinementError::WrongTargetKind`] becomes
/// [`OutputPathError::NotAFile`] because the terminal component `resolve_skill_output_path` walks
/// is always a file.
///
/// [`ConfinementError::InvalidSegment`] has no variant: `resolve_skill_output_path` takes a
/// [`ServerSlug`], so it cannot reject the id, and any other source of it is reported as I/O.
impl From<ConfinementError> for OutputPathError {
    fn from(err: ConfinementError) -> Self {
        match err {
            ConfinementError::SegmentIsSymlink { path } => Self::ServerIdIsSymlink { path },
            ConfinementError::Escape { path } => Self::Escape { path },
            ConfinementError::NotADirectory { path } => Self::NotADirectory { path },
            ConfinementError::WrongTargetKind { path } => Self::NotAFile { path },
            ConfinementError::CreateDir { path, source } => Self::CreateDir { path, source },
            ConfinementError::Io(source) => Self::Io(source),
            other => Self::Io(std::io::Error::other(other)),
        }
    }
}

/// Validates a caller-supplied `output_path` and returns it as a safe,
/// base-relative path, or `SKILL.md` when none was supplied.
fn relative_target(output_path: Option<&Path>) -> Result<PathBuf, OutputPathError> {
    let Some(path) = output_path else {
        return Ok(PathBuf::from("SKILL.md"));
    };

    if path.is_absolute() {
        return Err(OutputPathError::AbsolutePath {
            path: sanitize_path_for_error(path),
        });
    }
    if path
        .components()
        .any(|c| matches!(c, Component::Normal(segment) if segment == OsStr::new("~")))
    {
        return Err(OutputPathError::TildeComponent {
            path: sanitize_path_for_error(path),
        });
    }
    if mcp_execution_core::contains_parent_dir(path) {
        return Err(OutputPathError::ParentTraversal {
            path: sanitize_path_for_error(path),
        });
    }
    if path.file_name().is_none() {
        return Err(OutputPathError::InvalidPath {
            path: sanitize_path_for_error(path),
        });
    }

    Ok(path.to_path_buf())
}

/// Bounds the size of a relative output path: the walk creates a directory for every component,
/// in one blocking task that cancellation does not stop.
fn check_size(path: &Path) -> Result<(), OutputPathError> {
    // A leading `.` names no directory.
    let components = path
        .components()
        .filter(|component| *component != Component::CurDir)
        .count();
    let too_long =
        path.as_os_str().len() > MAX_OUTPUT_PATH_BYTES || components > MAX_OUTPUT_PATH_COMPONENTS;
    if too_long {
        return Err(OutputPathError::TooLong);
    }
    Ok(())
}

/// The file name `path` is spelled to end in. [`Path::file_name`] alone drops a trailing
/// separator or `/.`, which asks for a directory, so `notes/` would be written as a file (#939).
fn spelled_file_name(path: &Path) -> Option<&OsStr> {
    path.file_name().filter(|name| {
        path.as_os_str()
            .as_encoded_bytes()
            .ends_with(name.as_encoded_bytes())
    })
}

/// Resolves a `save_skill` output path, confining it to `base_dir/server_id`.
///
/// `server_id` is a [`ServerSlug`], so the slug rule is enforced by the type rather than here.
///
/// `server_id` and `output_path` are both attacker-influenced, so both are walked and
/// confinement-checked by the shared [`mcp_execution_core::resolve_confined_file`], rooted at `base_dir`: `server_id`
/// is resolved as the confined segment, followed by `output_path`'s directory components, if
/// any. `output_path`, when supplied, is treated as *relative* to `base_dir/server_id`: an
/// absolute path, a path containing a `..` component, or a path with no file name is rejected by
/// `relative_target` before any filesystem work happens. So is one of more than 16 components,
/// file name included, or more than 512 bytes, and one spelled as a directory, ending in a
/// separator or `/.`. `None` resolves to the default
/// `SKILL.md`. Confining to `base_dir/server_id` (rather than just `base_dir`) matches the
/// documented `save_skill` contract, in the sense that both the default path and every accepted
/// `output_path` land under `server_id`'s own directory.
///
/// `server_id`'s own directory is resolved before anything else and is rejected outright if it
/// already exists as a symlink, regardless of where it points: a resolve-and-confine check alone
/// would accept a symlink from `base_dir/server-b` to `base_dir/server-a`, since the target still
/// resolves under `base_dir` (issue #217). Every subsequent `output_path` directory component is
/// then confined to that resolved `server_id` directory specifically, not merely to `base_dir` as
/// a whole, so no deeper component can reach a different server's directory either.
///
/// Each component is created and confinement-checked one at a time, relative to the handle of the
/// directory above it, so that a symlink under `base_dir` — whether *at* `server_id` or at any
/// deeper `output_path` directory component — is resolved and rejected *before* this function
/// creates anything under it or descends into it. The returned [`FileTarget`] holds the directory
/// it reached: exchanging a directory of the path for a link afterwards does not redirect
/// [`FileTarget::write`]. The final path component is rejected outright if it already exists as a
/// symlink, dangling or not, and [`FileTarget::write`] refuses one that appears later.
///
/// # Errors
///
/// Returns [`OutputPathError`] if `output_path` is absolute, contains a `..` component, contains a literal `~` component, has no file name, is spelled as a directory or is too long,
/// if the resolved path escapes `base_dir` (including via a symlink at `server_id` itself or any
/// deeper component), if a required directory could not be created, or if a path component that
/// must be a directory (or must hold the output file) already exists as the wrong kind of entry.
///
/// # Examples
///
/// ```no_run
/// use mcp_execution_core::ServerSlug;
/// use mcp_execution_skill::resolve_skill_output_path;
/// use std::path::Path;
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let server_id = ServerSlug::new("github").unwrap();
/// let target =
///     resolve_skill_output_path(Path::new("/home/user/.claude/skills"), &server_id, None).await?;
/// println!("Resolved to {}", target.path().display());
/// target.write(b"# Skill").await?;
/// # Ok(())
/// # }
/// ```
pub async fn resolve_skill_output_path(
    base_dir: &Path,
    server_id: &ServerSlug,
    output_path: Option<&Path>,
) -> Result<FileTarget, OutputPathError> {
    let relative = relative_target(output_path)?;
    check_size(&relative)?;
    let name = spelled_file_name(&relative)
        .and_then(|name| EntryName::new(name).ok())
        .ok_or_else(|| OutputPathError::InvalidPath {
            path: sanitize_path_for_error(&relative),
        })?;
    let directories = relative.parent().unwrap_or_else(|| Path::new(""));
    Ok(resolve_confined_file(base_dir, server_id.as_str(), directories, name).await?)
}

/// Name of the directory a skill file is written into: the parent of a custom `output_path`, or
/// `server_id` when the default path is used.
///
/// A skill's frontmatter `name` must equal this (see [`crate::SkillName::in_directory`]).
///
/// # Examples
///
/// ```
/// use mcp_execution_core::ServerSlug;
/// use mcp_execution_skill::skill_directory_name;
/// use std::path::Path;
///
/// let server_id = ServerSlug::new("github").unwrap();
/// assert_eq!(skill_directory_name(&server_id, None), "github");
/// assert_eq!(skill_directory_name(&server_id, Some(Path::new("SKILL.md"))), "github");
/// assert_eq!(skill_directory_name(&server_id, Some(Path::new("alt/SKILL.md"))), "alt");
/// ```
#[must_use]
pub fn skill_directory_name<'a>(
    server_id: &'a ServerSlug,
    output_path: Option<&'a Path>,
) -> &'a str {
    output_path
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .and_then(OsStr::to_str)
        .unwrap_or(server_id.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::assert_matches;
    use tempfile::TempDir;

    fn slug(id: &str) -> ServerSlug {
        ServerSlug::new(id).unwrap()
    }

    #[tokio::test]
    async fn default_path_stays_within_base() {
        let base = TempDir::new().unwrap();
        let resolved = resolve_skill_output_path(base.path(), &slug("my-server"), None)
            .await
            .unwrap()
            .path();
        let canonical_base = base.path().canonicalize().unwrap();
        assert!(resolved.starts_with(&canonical_base));
        assert_eq!(resolved, canonical_base.join("my-server").join("SKILL.md"));
    }

    #[tokio::test]
    async fn legitimate_relative_path_is_accepted() {
        let base = TempDir::new().unwrap();
        let resolved = resolve_skill_output_path(
            base.path(),
            &slug("my-server"),
            Some(Path::new("custom/SKILL.md")),
        )
        .await
        .unwrap()
        .path();
        let canonical_base = base.path().canonicalize().unwrap();
        assert!(resolved.starts_with(&canonical_base));
        assert_eq!(
            resolved,
            canonical_base
                .join("my-server")
                .join("custom")
                .join("SKILL.md")
        );
    }

    #[test]
    fn rejected_segment_maps_to_io_carrying_the_confinement_error() {
        let err = OutputPathError::from(ConfinementError::InvalidSegment {
            segment: "My_Server".to_string(),
        });
        assert_matches!(err, OutputPathError::Io(source) if source.to_string().contains("My_Server"));
    }

    #[tokio::test]
    async fn absolute_path_is_rejected() {
        let base = TempDir::new().unwrap();
        // A bare `/etc/passwd`-style path has no drive prefix, so
        // `Path::is_absolute()` is false for it on Windows (see
        // `windows_root_relative_path_cannot_escape_base` below, which
        // covers that case separately via the `Escape` variant); use a
        // path that is genuinely absolute on the current platform so this
        // test exercises `AbsolutePath` specifically.
        let absolute = if cfg!(windows) {
            r"C:\Windows\System32\config"
        } else {
            "/etc/passwd"
        };
        let err =
            resolve_skill_output_path(base.path(), &slug("my-server"), Some(Path::new(absolute)))
                .await
                .unwrap_err();
        assert_matches!(err, OutputPathError::AbsolutePath { .. });
        assert!(!base.path().join("my-server").exists());
    }

    /// Issue #434: a caller echoing `generate_skill`'s display-only `output_path` response
    /// field (`~/.claude/skills/{server_id}/SKILL.md`) straight into `save_skill`'s
    /// `output_path` parameter must be rejected, not silently accepted as a legitimate relative
    /// path that creates a literal `~` directory.
    #[tokio::test]
    async fn tilde_prefixed_path_is_rejected() {
        let base = TempDir::new().unwrap();
        let err = resolve_skill_output_path(
            base.path(),
            &slug("my-server"),
            Some(Path::new("~/.claude/skills/my-server/SKILL.md")),
        )
        .await
        .unwrap_err();
        assert_matches!(err, OutputPathError::TildeComponent { .. });
        assert!(!base.path().join("my-server").exists());
    }

    /// Same rejection class as `tilde_prefixed_path_is_rejected`, for the shorter `~/SKILL.md`
    /// form (tilde as the sole leading segment).
    #[tokio::test]
    async fn bare_tilde_leading_segment_is_rejected() {
        let base = TempDir::new().unwrap();
        let err = resolve_skill_output_path(
            base.path(),
            &slug("my-server"),
            Some(Path::new("~/SKILL.md")),
        )
        .await
        .unwrap_err();
        assert_matches!(err, OutputPathError::TildeComponent { .. });
    }

    /// FR-001 requires rejecting a `~` component anywhere in the path, not only when leading.
    #[tokio::test]
    async fn non_leading_tilde_component_is_rejected() {
        let base = TempDir::new().unwrap();
        let err = resolve_skill_output_path(
            base.path(),
            &slug("my-server"),
            Some(Path::new("notes/~/SKILL.md")),
        )
        .await
        .unwrap_err();
        assert_matches!(err, OutputPathError::TildeComponent { .. });
    }

    /// A `~` character that is part of a longer segment (not a standalone path component) is not
    /// a home-directory-expansion lookalike and must continue to be accepted.
    #[tokio::test]
    async fn tilde_within_a_longer_segment_is_accepted() {
        let base = TempDir::new().unwrap();
        let resolved = resolve_skill_output_path(
            base.path(),
            &slug("my-server"),
            Some(Path::new("my~file/SKILL.md")),
        )
        .await
        .unwrap()
        .path();
        let canonical_base = base.path().canonicalize().unwrap();
        assert!(resolved.starts_with(&canonical_base));
    }

    #[tokio::test]
    async fn parent_traversal_is_rejected() {
        let base = TempDir::new().unwrap();
        let err = resolve_skill_output_path(
            base.path(),
            &slug("my-server"),
            Some(Path::new("../../etc/passwd")),
        )
        .await
        .unwrap_err();
        assert_matches!(err, OutputPathError::ParentTraversal { .. });
        assert!(!base.path().join("my-server").exists());
    }

    #[tokio::test]
    async fn path_with_no_file_name_is_rejected() {
        let base = TempDir::new().unwrap();
        let err = resolve_skill_output_path(base.path(), &slug("my-server"), Some(Path::new(".")))
            .await
            .unwrap_err();
        assert_matches!(err, OutputPathError::InvalidPath { .. });
    }

    #[tokio::test]
    async fn empty_output_path_is_rejected() {
        let base = TempDir::new().unwrap();
        let err = resolve_skill_output_path(base.path(), &slug("my-server"), Some(Path::new("")))
            .await
            .unwrap_err();
        assert_matches!(err, OutputPathError::InvalidPath { .. });
    }

    #[tokio::test]
    async fn oversized_path_is_rejected_before_anything_is_created() {
        let base = TempDir::new().unwrap();
        let deep = format!("{}SKILL.md", "a/".repeat(20_000));
        let one_too_deep = format!("{}SKILL.md", "a/".repeat(MAX_OUTPUT_PATH_COMPONENTS));
        let long = format!("{}SKILL.md", format!("{}/", "a".repeat(200)).repeat(3));

        for path in [deep, one_too_deep, long] {
            let err =
                resolve_skill_output_path(base.path(), &slug("my-server"), Some(Path::new(&path)))
                    .await
                    .unwrap_err();
            assert_matches!(err, OutputPathError::TooLong);
            assert!(err.to_string().len() < 100, "{err}");
        }
        assert_eq!(std::fs::read_dir(base.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn path_at_the_component_limit_is_accepted() {
        let base = TempDir::new().unwrap();
        let path = format!("{}SKILL.md", "a/".repeat(MAX_OUTPUT_PATH_COMPONENTS - 1));

        let target =
            resolve_skill_output_path(base.path(), &slug("my-server"), Some(Path::new(&path)))
                .await
                .unwrap();

        assert!(target.path().ends_with(&path), "{:?}", target.path());
    }

    #[tokio::test]
    async fn path_byte_limit_is_exact() {
        let base = TempDir::new().unwrap();
        let directories = format!("{}/", "d".repeat(100)).repeat(4);
        let name = |bytes: usize| "n".repeat(bytes - directories.len());
        let at_limit = format!("{directories}{}", name(MAX_OUTPUT_PATH_BYTES));
        let over = format!("{directories}{}", name(MAX_OUTPUT_PATH_BYTES + 1));

        let refused =
            resolve_skill_output_path(base.path(), &slug("my-server"), Some(Path::new(&over)))
                .await;
        assert_matches!(refused, Err(OutputPathError::TooLong));
        resolve_skill_output_path(base.path(), &slug("my-server"), Some(Path::new(&at_limit)))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn leading_current_directory_is_not_a_component() {
        let base = TempDir::new().unwrap();
        let path = format!("./{}SKILL.md", "a/".repeat(MAX_OUTPUT_PATH_COMPONENTS - 1));

        resolve_skill_output_path(base.path(), &slug("my-server"), Some(Path::new(&path)))
            .await
            .unwrap();
    }

    // Windows path semantics differ enough from Unix (root-without-prefix
    // components, drive-relative paths) that the confinement guard needs
    // its own coverage rather than relying on the Unix-shaped tests above.
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_root_relative_path_cannot_escape_base() {
        let base = TempDir::new().unwrap();
        // `is_absolute()` is false for a root-without-prefix path like this
        // on Windows, so it passes `relative_target`'s absolute-path check;
        // confinement must catch it via `starts_with` instead.
        let err = resolve_skill_output_path(
            base.path(),
            &slug("my-server"),
            Some(Path::new(r"\pwn\evil.md")),
        )
        .await
        .unwrap_err();
        assert_matches!(err, OutputPathError::Escape { .. });
    }

    /// S4 regression: `base_dir/server_id` itself is a symlink to outside
    /// the base — planted before this call, e.g. by an earlier `save_skill`
    /// invocation or another process with write access to the base. Exercises
    /// the same loop iteration (`server_id` as the first walked component)
    /// used for `symlinked_parent_directory_escape_is_rejected` below, one
    /// level up.
    #[tokio::test]
    #[cfg(unix)]
    async fn symlinked_server_id_directory_escape_is_rejected() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();

        std::os::unix::fs::symlink(outside.path(), base.path().join("my-server")).unwrap();

        let err = resolve_skill_output_path(base.path(), &slug("my-server"), None)
            .await
            .unwrap_err();
        assert_matches!(err, OutputPathError::ServerIdIsSymlink { .. });
        assert!(!outside.path().join("SKILL.md").exists());
    }

    /// #217 regression: a symlink at `server_id`'s own directory pointing at
    /// a *sibling* directory that lives inside the same base must still be
    /// rejected outright, not merely allowed because it resolves under the
    /// base as a whole.
    #[tokio::test]
    #[cfg(unix)]
    async fn symlinked_server_id_directory_to_sibling_is_rejected() {
        let base = TempDir::new().unwrap();
        tokio::fs::create_dir_all(base.path().join("server-a"))
            .await
            .unwrap();
        std::os::unix::fs::symlink(base.path().join("server-a"), base.path().join("server-b"))
            .unwrap();

        let err = resolve_skill_output_path(base.path(), &slug("server-b"), None)
            .await
            .unwrap_err();
        assert_matches!(err, OutputPathError::ServerIdIsSymlink { .. });
        assert!(!base.path().join("server-a").join("SKILL.md").exists());
    }

    /// S2 regression guard, now running through the unified walk shared
    /// with the `server_id` (S4) and final-component (S1) checks.
    #[tokio::test]
    #[cfg(unix)]
    async fn symlinked_parent_directory_escape_is_rejected() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();

        // Plant the symlink *inside* the confinement root (base/my-server),
        // matching the threat model: a symlink already present there when
        // `save_skill` is called.
        let server_dir = base.path().join("my-server");
        tokio::fs::create_dir_all(&server_dir).await.unwrap();
        std::os::unix::fs::symlink(outside.path(), server_dir.join("escape")).unwrap();

        let err = resolve_skill_output_path(
            base.path(),
            &slug("my-server"),
            Some(Path::new("escape/SKILL.md")),
        )
        .await
        .unwrap_err();
        assert_matches!(err, OutputPathError::Escape { .. });

        // Nothing should have been written outside the base directory.
        assert!(!outside.path().join("SKILL.md").exists());
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn symlinked_file_escape_is_rejected() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("real.md");
        tokio::fs::write(&outside_file, "outside").await.unwrap();

        let server_dir = base.path().join("my-server");
        tokio::fs::create_dir_all(&server_dir).await.unwrap();
        std::os::unix::fs::symlink(&outside_file, server_dir.join("SKILL.md")).unwrap();

        let err =
            resolve_skill_output_path(base.path(), &slug("my-server"), Some(Path::new("SKILL.md")))
                .await
                .unwrap_err();
        assert_matches!(err, OutputPathError::Escape { .. });
    }

    /// S1 regression guard, now running through the unified walk shared
    /// with the `server_id` (S4) and intermediate-component (S2) checks.
    #[tokio::test]
    #[cfg(unix)]
    async fn dangling_symlink_at_final_component_is_rejected() {
        // Regression for the bypass where `canonicalize` fails on a symlink
        // whose target doesn't exist, and the old code fell through to
        // `Ok(final_path)` — a subsequent write would follow the link
        // outside the base directory.
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let dangling_target = outside.path().join("does-not-exist.md");

        let server_dir = base.path().join("my-server");
        tokio::fs::create_dir_all(&server_dir).await.unwrap();
        std::os::unix::fs::symlink(&dangling_target, server_dir.join("SKILL.md")).unwrap();

        let err =
            resolve_skill_output_path(base.path(), &slug("my-server"), Some(Path::new("SKILL.md")))
                .await
                .unwrap_err();
        assert_matches!(err, OutputPathError::Escape { .. });
        assert!(!dangling_target.exists());
    }

    #[tokio::test]
    async fn intermediate_component_that_is_a_regular_file_is_rejected() {
        let base = TempDir::new().unwrap();
        let server_dir = base.path().join("my-server");
        tokio::fs::create_dir_all(&server_dir).await.unwrap();
        tokio::fs::write(server_dir.join("not-a-dir"), "oops")
            .await
            .unwrap();

        let err = resolve_skill_output_path(
            base.path(),
            &slug("my-server"),
            Some(Path::new("not-a-dir/SKILL.md")),
        )
        .await
        .unwrap_err();
        assert_matches!(err, OutputPathError::NotADirectory { .. });
    }

    #[tokio::test]
    async fn final_path_that_is_an_existing_directory_is_rejected() {
        let base = TempDir::new().unwrap();
        let server_dir = base.path().join("my-server");
        tokio::fs::create_dir_all(server_dir.join("SKILL.md"))
            .await
            .unwrap();

        let err =
            resolve_skill_output_path(base.path(), &slug("my-server"), Some(Path::new("SKILL.md")))
                .await
                .unwrap_err();
        assert_matches!(err, OutputPathError::NotAFile { .. });
    }
}
