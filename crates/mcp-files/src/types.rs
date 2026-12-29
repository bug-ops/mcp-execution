//! Core types for the virtual filesystem.
//!
//! This module defines strong types for VFS paths, files, and errors,
//! following Microsoft Rust Guidelines for type safety and error handling.
//!
//! # Examples
//!
//! ```
//! use mcp_execution_files::{FilePath, FileEntry};
//!
//! let path = FilePath::new("/mcp-tools/servers/github/manifest.json").unwrap();
//! let file = FileEntry::new("{}");
//!
//! assert_eq!(path.as_str(), "/mcp-tools/servers/github/manifest.json");
//! assert_eq!(file.content(), "{}");
//! ```

use std::fmt;
use std::path::Path;

use mcp_execution_core::HomeDirError;
use thiserror::Error;

/// Identifies which bounded resource a [`FilesError::ResourceLimitExceeded`] rejection concerns.
///
/// Closes the free-form `resource: String` field this replaced (issue #343) into a fixed set of
/// variants, so a call site can no longer report a resource category via an arbitrary,
/// typo-prone string. This mirrors `mcp-core`'s
/// [`ResourceKind`](https://docs.rs/mcp-execution-core/latest/mcp_execution_core/enum.ResourceKind.html)
/// closed-enum pattern (issue #317) but is kept local to this crate rather than added as variants
/// there: `mcp-core`'s enum already has semantically adjacent variants (`GeneratedOutputSize`/
/// `GeneratedFileCount`, the closest neighbors to `ExportTotalSize`/`ExportFileCount`), but this
/// crate has no direct dependency on `mcp-execution-core` — only a transitive one via
/// `mcp-execution-codegen` — so sharing that enum would mean adding a new direct dependency on
/// `mcp-core` for a single error variant. A local enum avoids that coupling.
///
/// # Examples
///
/// ```
/// use mcp_execution_files::FilesResourceKind;
///
/// assert_eq!(
///     FilesResourceKind::ExportFileCount.to_string(),
///     "export file count"
/// );
/// assert_eq!(
///     FilesResourceKind::ExportTotalSize.to_string(),
///     "export total size"
/// );
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FilesResourceKind {
    /// Number of files a single export batch would write.
    ExportFileCount,
    /// Combined byte size of every file's content in a single export batch.
    ExportTotalSize,
    /// Number of directories below the export target that a file lies in.
    ExportDepth,
}

impl fmt::Display for FilesResourceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExportFileCount => f.write_str("export file count"),
            Self::ExportTotalSize => f.write_str("export total size"),
            Self::ExportDepth => f.write_str("export directory depth"),
        }
    }
}

/// Errors that can occur during VFS operations.
///
/// All error variants include contextual information for diagnostics.
///
/// # Examples
///
/// ```
/// use std::assert_matches;
/// use mcp_execution_files::FilesError;
///
/// let error = FilesError::FileNotFound {
///     path: "/missing.txt".to_string(),
/// };
///
/// assert_matches!(error, FilesError::FileNotFound { .. });
/// ```
#[derive(Error, Debug)]
#[non_exhaustive]
pub enum FilesError {
    /// File or directory not found at the specified path
    #[error("File not found: {path}")]
    FileNotFound {
        /// The path that was not found
        path: String,
    },

    /// Path exists but is not a directory
    #[error("Not a directory: {path}")]
    NotADirectory {
        /// The path that is not a directory
        path: String,
    },

    /// Path is invalid or malformed
    #[error("Invalid path: {path}")]
    InvalidPath {
        /// The invalid path
        path: String,
    },

    /// Path is not absolute (must start with '/')
    #[error("Path must be absolute: {path}")]
    PathNotAbsolute {
        /// The relative path
        path: String,
    },

    /// Path contains invalid components (e.g., '..')
    #[error("Path contains invalid components: {path}")]
    InvalidPathComponent {
        /// The path with invalid components
        path: String,
    },

    /// I/O operation failed during filesystem export
    #[error("I/O error at {path}")]
    IoError {
        /// The path where the I/O error occurred
        path: String,
        /// The underlying I/O error
        source: std::io::Error,
    },

    /// The publish step failed and what it had moved aside was not put back: the export target is
    /// missing, or something that is no generated package has taken it, and what was moved sits at
    /// `displaced`. That is the previous output, or an entry the replace policy refused only once
    /// it was moved aside (#942).
    #[error(
        "I/O error at {path}; what was moved aside could not be put back ({rollback}) and \
         remains at {displaced}: move it to a place of your own"
    )]
    RollbackFailed {
        /// The export target, now missing or holding something else.
        path: String,
        /// The sibling that holds what was moved aside.
        displaced: String,
        /// The error that stopped the publish step.
        source: std::io::Error,
        /// The error that stopped the rollback, also when the target is taken and no rename was
        /// tried.
        rollback: std::io::Error,
    },

    /// [`ReplacePolicy::GeneratedPackageOnly`](crate::ReplacePolicy) refused to
    /// replace the export target.
    #[error("refusing to replace {path}: it is neither an empty directory nor a generated package")]
    NotAGeneratedPackage {
        /// The export target that was left untouched.
        path: String,
    },

    /// The virtual filesystem being exported exceeds a configured file-count or total-byte-size
    /// limit (denial-of-service protection, CWE-400).
    #[error("export exceeds resource limit for {resource}: {actual} exceeds limit of {limit}")]
    ResourceLimitExceeded {
        /// Which bounded resource was exceeded.
        resource: FilesResourceKind,
        /// The actual observed size/count that triggered the rejection.
        actual: usize,
        /// The configured maximum allowed for this resource.
        limit: usize,
    },

    /// An export target's canonicalized parent directory resolved outside a
    /// caller-supplied confinement base directory (see
    /// [`ExportOptions::with_confine_to`](crate::ExportOptions::with_confine_to)),
    /// e.g. because it was built by joining an unsanitized identifier
    /// containing `..` segments or an absolute path onto the intended base.
    #[error("path {path} escapes base directory {base}")]
    PathEscapesBase {
        /// The canonicalized path that resolved outside `base`.
        path: String,
        /// The base directory `path` was required to resolve inside.
        base: String,
    },

    /// The export base path starts with `~` and its home directory could not be expanded.
    #[error("cannot expand the home directory in the export base path")]
    HomeDirectory {
        /// The home directory failure, kept typed so callers can classify it.
        #[source]
        source: HomeDirError,
    },
}

impl FilesError {
    /// Returns `true` if this is a resource-limit-exceeded error.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::{FilesError, FilesResourceKind};
    ///
    /// let error = FilesError::ResourceLimitExceeded {
    ///     resource: FilesResourceKind::ExportFileCount,
    ///     actual: 3000,
    ///     limit: 2000,
    /// };
    ///
    /// assert!(error.is_resource_limit_exceeded());
    /// ```
    #[must_use]
    pub const fn is_resource_limit_exceeded(&self) -> bool {
        matches!(self, Self::ResourceLimitExceeded { .. })
    }
}

/// A validated virtual filesystem path.
///
/// `FilePath` ensures paths use Unix-style conventions on all platforms:
/// - Must start with '/' (absolute paths only)
/// - Free of parent directory references ('..')
/// - Use forward slashes as separators
///
/// This is intentional: VFS paths are platform-independent and always use
/// Unix conventions, even on Windows. This enables consistent path handling
/// across development machines and CI environments.
///
/// # Examples
///
/// ```
/// use mcp_execution_files::FilePath;
///
/// let path = FilePath::new("/mcp-tools/servers/test/file.ts").unwrap();
/// assert_eq!(path.as_str(), "/mcp-tools/servers/test/file.ts");
/// ```
///
/// ```
/// use mcp_execution_files::FilePath;
///
/// // Invalid paths are rejected
/// assert!(FilePath::new("relative/path").is_err());
/// assert!(FilePath::new("/parent/../escape").is_err());
/// assert!(FilePath::new("//doubled-slash.ts").is_err());
/// assert!(FilePath::new("/./dot-component.ts").is_err());
/// assert!(FilePath::new("/trailing-slash/").is_err());
/// ```
///
/// On Windows, Unix-style paths like "/mcp-tools/servers/test" are accepted
/// (not Windows paths like "C:\mcp-tools\servers\test").
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FilePath(String);

/// Whether the host file system does not allow `component` as a file name: Windows rejects
/// ':' and a trailing dot or space.
pub(crate) fn is_refused_by_host(component: &str) -> bool {
    cfg!(windows) && (component.contains(':') || component.ends_with(['.', ' ']))
}

impl FilePath {
    /// Creates a new `FilePath` from a path-like type.
    ///
    /// The path must be absolute (start with '/'), must not contain parent
    /// directory components ('..'; a name such as `notes..draft.ts` is accepted), and must
    /// not contain empty or '.'
    /// components (e.g. a doubled or trailing '/', or a literal `/./`
    /// segment) — the root path `/` itself has no components and remains
    /// valid.
    ///
    /// `FilePath` uses Unix-style path conventions on all platforms, ensuring
    /// consistent behavior on Linux, macOS, and Windows. Paths are validated
    /// using string-based checks rather than platform-specific `Path::is_absolute()`,
    /// which enables cross-platform compatibility.
    ///
    /// # Errors
    ///
    /// Returns `FilesError::PathNotAbsolute` if the path does not start with '/'.
    /// Returns `FilesError::InvalidPathComponent` if the path contains a '..' component, or an
    /// empty or '.' component (e.g. `//`, a trailing `/`, or `/./`), or, on Windows, a
    /// component with a ':' or one that ends in a dot or a space.
    /// Returns `FilesError::InvalidPath` if the path is empty or not UTF-8 valid.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FilePath;
    ///
    /// let path = FilePath::new("/mcp-tools/test.ts")?;
    /// assert_eq!(path.as_str(), "/mcp-tools/test.ts");
    ///
    /// // Works on all platforms (Unix-style paths)
    /// let path = FilePath::new("/mcp-tools/servers/test/manifest.json")?;
    /// # Ok::<(), mcp_execution_files::FilesError>(())
    /// ```
    pub fn new(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();

        // Convert to string for platform-independent validation
        let path_str = path.to_str().ok_or_else(|| FilesError::InvalidPath {
            path: path.display().to_string(),
        })?;

        // Normalize path separators to Unix-style (forward slashes) on all platforms
        // This ensures VFS paths are consistent regardless of the host OS
        let normalized_str = if cfg!(target_os = "windows") {
            // Replace Windows backslashes with forward slashes
            path_str.replace(std::path::MAIN_SEPARATOR, "/")
        } else {
            path_str.to_string()
        };

        // Check if empty
        if normalized_str.is_empty() {
            return Err(FilesError::InvalidPath {
                path: String::new(),
            });
        }

        // Check if absolute using Unix-style path rules (starts with '/')
        // VFS uses Unix-style paths on all platforms
        if !normalized_str.starts_with('/') {
            return Err(FilesError::PathNotAbsolute {
                path: normalized_str,
            });
        }

        // Reject empty, '.' or '..' path components (e.g. "//x.ts", "/./x.ts", "/github/"):
        // an empty component from a doubled or trailing separator would make
        // `Path::join`/`PathBuf::join` treat a later absolute-looking remainder
        // as escaping its base, and both would let a single-file group name
        // collide with (and in `FilesBuilder::build_and_export`'s per-group
        // export, swap) an unintended target — including, for an empty root
        // component, the shared `base_path` itself. `normalized_str[1..]` is a
        // valid string slice because `normalized_str` is guaranteed to start
        // with the single ASCII byte `/` by the check above; it is only
        // inspected when non-empty; the root path `/` itself has no
        // components to check and remains valid.
        let remainder = &normalized_str[1..];
        if !remainder.is_empty()
            && remainder.split('/').any(|component| {
                matches!(component, "" | "." | "..") || is_refused_by_host(component)
            })
        {
            return Err(FilesError::InvalidPathComponent {
                path: normalized_str,
            });
        }

        // Store as String with normalized Unix-style separators
        Ok(Self(normalized_str))
    }

    /// Returns the path as a `Path` reference.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FilePath;
    ///
    /// let vfs_path = FilePath::new("/test.ts")?;
    /// let path = vfs_path.as_path();
    /// assert_eq!(path.to_str(), Some("/test.ts"));
    /// # Ok::<(), mcp_execution_files::FilesError>(())
    /// ```
    #[must_use]
    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }

    /// Returns the path as a string slice.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FilePath;
    ///
    /// let path = FilePath::new("/mcp-tools/file.ts")?;
    /// assert_eq!(path.as_str(), "/mcp-tools/file.ts");
    /// # Ok::<(), mcp_execution_files::FilesError>(())
    /// ```
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns the parent directory of this path.
    ///
    /// Returns `None` if this is the root path.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FilePath;
    ///
    /// let path = FilePath::new("/mcp-tools/servers/test.ts")?;
    /// let parent = path.parent().unwrap();
    /// assert_eq!(parent.as_str(), "/mcp-tools/servers");
    /// # Ok::<(), mcp_execution_files::FilesError>(())
    /// ```
    #[must_use]
    pub fn parent(&self) -> Option<Self> {
        // Find the last '/' separator
        self.0.rfind('/').map(|pos| {
            if pos == 0 {
                // Parent of "/foo" is "/" (root)
                Self("/".to_string())
            } else {
                // Parent of "/foo/bar" is "/foo"
                Self(self.0[..pos].to_string())
            }
        })
    }
}

impl fmt::Display for FilePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl AsRef<Path> for FilePath {
    fn as_ref(&self) -> &Path {
        Path::new(&self.0)
    }
}

/// A file in the virtual filesystem.
///
/// Contains file content as a string and metadata.
///
/// # Examples
///
/// ```
/// use mcp_execution_files::FileEntry;
///
/// let file = FileEntry::new("console.log('hello');");
/// assert_eq!(file.content(), "console.log('hello');");
/// assert_eq!(file.size(), 21);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileEntry {
    content: String,
}

impl FileEntry {
    /// Creates a new VFS file with the given content.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FileEntry;
    ///
    /// let file = FileEntry::new("export const VERSION = '1.0';");
    /// assert_eq!(file.size(), 29);
    /// ```
    #[must_use]
    pub fn new(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
        }
    }

    /// Returns the file content as a string slice.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FileEntry;
    ///
    /// let file = FileEntry::new("test content");
    /// assert_eq!(file.content(), "test content");
    /// ```
    #[must_use]
    pub fn content(&self) -> &str {
        &self.content
    }

    /// Returns the size of the file content in bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FileEntry;
    ///
    /// let file = FileEntry::new("hello");
    /// assert_eq!(file.size(), 5);
    /// ```
    #[must_use]
    pub const fn size(&self) -> usize {
        self.content.len()
    }
}

/// Type alias for VFS operation results.
///
/// # Examples
///
/// ```
/// use mcp_execution_files::{Result, FilePath};
///
/// fn validate_path(path: &str) -> Result<FilePath> {
///     FilePath::new(path)
/// }
/// ```
pub type Result<T> = std::result::Result<T, FilesError>;

#[cfg(test)]
mod tests {
    use super::*;

    /// #861: a cause is in `source()` only, so walking the chain prints it once.
    #[test]
    fn io_causes_are_not_repeated_in_display() {
        use std::error::Error as _;

        const CAUSE: &str = "the-underlying-cause";
        let io = || std::io::Error::other(CAUSE);
        for error in [
            FilesError::IoError {
                path: "p".to_string(),
                source: io(),
            },
            FilesError::RollbackFailed {
                path: "p".to_string(),
                displaced: "d".to_string(),
                source: io(),
                rollback: std::io::Error::other("rollback-cause"),
            },
        ] {
            assert!(!error.to_string().contains(CAUSE), "{error}");
            assert_eq!(error.source().unwrap().to_string(), CAUSE);
        }
    }
    use std::assert_matches;

    #[test]
    fn test_resource_limit_exceeded_display_export_file_count() {
        let err = FilesError::ResourceLimitExceeded {
            resource: FilesResourceKind::ExportFileCount,
            actual: 3000,
            limit: 2000,
        };
        assert_eq!(
            err.to_string(),
            "export exceeds resource limit for export file count: 3000 exceeds limit of 2000"
        );
    }

    #[test]
    fn test_resource_limit_exceeded_display_export_total_size() {
        let err = FilesError::ResourceLimitExceeded {
            resource: FilesResourceKind::ExportTotalSize,
            actual: 5_000_000,
            limit: 4_000_000,
        };
        assert_eq!(
            err.to_string(),
            "export exceeds resource limit for export total size: 5000000 exceeds limit of 4000000"
        );
    }

    #[test]
    fn test_vfs_path_new_valid() {
        let path = FilePath::new("/mcp-tools/test.ts").unwrap();
        assert_eq!(path.as_str(), "/mcp-tools/test.ts");
    }

    #[test]
    fn test_vfs_path_new_relative_fails() {
        let result = FilePath::new("relative/path");
        assert_matches!(result, Err(FilesError::PathNotAbsolute { .. }));
    }

    #[cfg(windows)]
    #[test]
    fn test_vfs_path_new_rejects_a_name_windows_does_not_allow() {
        for path in [
            "/group:one/tool.ts",
            "/group/tool:name.ts",
            "/group./tool.ts",
            "/group/tool ",
        ] {
            assert_matches!(
                FilePath::new(path),
                Err(FilesError::InvalidPathComponent { .. }),
                "{path}"
            );
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn test_vfs_path_new_leaves_names_to_the_file_system_outside_windows() {
        for path in [
            "/group:one/tool.ts",
            "/group/tool:name.ts",
            "/group./tool.ts",
            "/group/tool ",
        ] {
            assert_eq!(FilePath::new(path).unwrap().as_str(), path);
        }
    }

    #[test]
    fn test_vfs_path_new_accepts_two_dots_inside_a_name() {
        for name in ["/notes..draft.ts", "/a..b/c.ts", "/..hidden"] {
            assert_eq!(FilePath::new(name).unwrap().as_str(), name);
        }
        // Windows does not allow a name ending in a dot.
        for name in ["/trailing..", "/..."] {
            assert_eq!(FilePath::new(name).is_ok(), !cfg!(windows), "{name}");
        }
        for name in ["/..", "/a/..", "/../a"] {
            assert!(FilePath::new(name).is_err(), "{name}");
        }
    }

    #[test]
    fn test_vfs_path_new_parent_dir_fails() {
        let result = FilePath::new("/parent/../escape");
        assert_matches!(result, Err(FilesError::InvalidPathComponent { .. }));
    }

    #[test]
    fn test_vfs_path_new_doubled_slash_fails() {
        // Regression test: an empty top-level component (from a doubled
        // leading slash) previously slipped through validation and made
        // `base.join("")` resolve to `base` itself downstream, letting a
        // single-file "group" swap the shared base directory.
        let result = FilePath::new("//x.ts");
        assert_matches!(result, Err(FilesError::InvalidPathComponent { .. }));
    }

    #[test]
    fn test_vfs_path_new_dot_component_fails() {
        let result = FilePath::new("/./x.ts");
        assert_matches!(result, Err(FilesError::InvalidPathComponent { .. }));
    }

    #[test]
    fn test_vfs_path_new_trailing_slash_fails() {
        let result = FilePath::new("/github/");
        assert_matches!(result, Err(FilesError::InvalidPathComponent { .. }));
    }

    #[test]
    fn test_vfs_path_new_root_is_valid() {
        // The root path itself has no components to check and must remain valid
        // even after rejecting empty/'.' components elsewhere in the path.
        let result = FilePath::new("/");
        assert!(result.is_ok());
        assert_eq!(result.unwrap().as_str(), "/");
    }

    #[test]
    fn test_vfs_path_new_empty_fails() {
        let result = FilePath::new("");
        assert!(result.is_err());
    }

    #[test]
    fn test_vfs_path_parent() {
        let path = FilePath::new("/mcp-tools/servers/test.ts").unwrap();
        let parent = path.parent().unwrap();
        assert_eq!(parent.as_str(), "/mcp-tools/servers");
    }

    #[test]
    fn test_vfs_path_parent_root() {
        let path = FilePath::new("/test").unwrap();
        let parent = path.parent();
        assert!(parent.is_some());
    }

    #[test]
    fn test_vfs_path_display() {
        let path = FilePath::new("/test.ts").unwrap();
        assert_eq!(format!("{path}"), "/test.ts");
    }

    #[test]
    fn test_vfs_file_new() {
        let file = FileEntry::new("test content");
        assert_eq!(file.content(), "test content");
        assert_eq!(file.size(), 12);
    }

    #[test]
    fn test_vfs_file_empty() {
        let file = FileEntry::new("");
        assert_eq!(file.content(), "");
        assert_eq!(file.size(), 0);
    }

    #[test]
    fn test_vfs_path_as_ref() {
        let vfs_path = FilePath::new("/test.ts").unwrap();
        let path: &Path = vfs_path.as_ref();
        assert_eq!(path.to_str(), Some("/test.ts"));
    }
}
