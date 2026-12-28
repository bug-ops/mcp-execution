//! In-memory filesystem and export functionality.
//!
//! Provides an in-memory filesystem for MCP tool definitions with
//! high-performance export to real filesystem.
//!
//! # Core Features
//!
//! - **In-memory storage**: Files stored in `HashMap` for O(1) lookup
//! - **Filesystem export**: Sequential and parallel export modes
//! - **Atomic writes**: Optional atomic file operations
//! - **Thread-safe**: All types are `Send + Sync`
//!
//! # Atomicity
//!
//! [`FileSystem::export_to_filesystem`] stages the entire export in a sibling
//! temporary directory and only publishes it by renaming that directory into
//! place once every file has been written successfully. A process interrupted
//! mid-export leaves the previous export (or nothing, on a first export)
//! untouched at the target path — never a partially written tree.
//!
//! Whatever is at the target path is replaced wholesale. A caller whose target
//! is chosen by a user restricts that with [`ReplacePolicy`].
//!
//! # Performance Optimizations
//!
//! 1. **Directory Pre-creation**: Creates all directories first in single pass
//! 2. **Parallel Writes**: Uses rayon for parallel file writing (opt-in)
//! 3. **One full flush per export**: each staged file gets a plain sync, and one
//!    full sync runs before the staged directory is published
//! 4. **Minimal Allocations**: Reuses path buffers, caches canonicalized base
//!
//! # Examples
//!
//! ## Basic usage
//!
//! ```
//! use mcp_execution_files::FileSystem;
//!
//! let mut fs = FileSystem::new();
//! fs.add_file("/mcp-tools/test.ts", "export const VERSION = '1.0';").unwrap();
//!
//! let content = fs.read_file("/mcp-tools/test.ts").unwrap();
//! assert_eq!(content, "export const VERSION = '1.0';");
//! ```
//!
//! ## Export to filesystem
//!
//! ```
//! use mcp_execution_files::FilesBuilder;
//! # use tempfile::TempDir;
//!
//! # let temp_dir = TempDir::new().unwrap();
//! # let output_dir = temp_dir.path();
//! let fs = FilesBuilder::new()
//!     .add_file("/tools/create.ts", "export function create() {}")
//!     .add_file("/tools/update.ts", "export function update() {}")
//!     .build()
//!     .unwrap();
//!
//! // Export to filesystem
//! fs.export_to_filesystem(output_dir).unwrap();
//!
//! assert!(output_dir.join("tools/create.ts").exists());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use crate::types::{
    FileEntry, FilePath, FilesError, FilesResourceKind, Result, is_refused_by_host,
};
use mcp_execution_core::metadata::{MetadataReadError, read_server_metadata};
use mcp_execution_core::{DirTarget, contains_parent_dir, open_confined_write};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tempfile::TempDir;

/// Minimum age (by mtime) a staging/stale sibling must have before
/// [`FileSystem::sweep_stale_artifacts`] will remove it.
///
/// A genuinely concurrent sibling export's staging and displaced
/// directories are kept younger than this: `staging` is freshly created via
/// `tempfile` for every export, and [`FileSystem::displace_existing_target`]
/// refreshes `target`'s mtime via [`FileSystem::touch_dir`] immediately
/// *before* renaming it aside to `displaced` — a rename preserves the
/// source's mtime, so `displaced` carries that fresh timestamp from the
/// instant it exists, rather than inheriting `target`'s (typically much
/// older) original mtime and being immediately sweep-eligible. All of the
/// work between
/// creating/refreshing one of these directories and either publishing or
/// rolling it back happens within a single
/// `export_to_filesystem_with_options` call, which completes in well under
/// this window even for large tool sets — assuming that call keeps adding
/// or removing immediate children of `staging` as it writes, since that is
/// what keeps its mtime fresh on the filesystems this crate supports.
/// Gating on age means the sweep can only ever reclaim directories that are
/// old enough to be leftovers from a process that was killed (e.g.
/// `SIGKILL`) before it could clean up after itself — never a live
/// sibling's in-flight artifacts. This is what closes the data-loss race
/// described in issue #169: previously the sweep matched purely on name, so
/// a concurrent export of the same target could delete another in-flight
/// export's staging directory, and — if the timing landed between
/// `swap_into_place`'s two renames — the displaced original too, defeating
/// the rollback and permanently losing the target.
const STALE_ARTIFACT_MIN_AGE: Duration = Duration::from_mins(5);

/// Maximum number of files a single [`FileSystem::export_to_filesystem`] (or
/// `export_to_filesystem_parallel`, behind the `parallel` feature) call will write
/// (denial-of-service protection, CWE-400).
///
/// Equal to `mcp_execution_codegen::package::generator::MAX_GENERATED_FILES` (rather than
/// chosen independently), since a `FileSystem` built via `FilesBuilder::from_generated_code`
/// carries exactly the same files as the `GeneratedCode` it came from — no extra headroom is
/// needed for that path, and equality means a `FileSystem` built from that crate's normal
/// output can never be deterministically rejected here for simply being "as large as codegen
/// already allows" (the same M1 consistency issue #198 identified between codegen and
/// introspection, one layer down). The codegen value is `MAX_TOOL_COUNT` plus its seven fixed
/// files (`index.ts`, `catalog.ts`, the runtime bridge, `_runtime/cli.ts`, `package.json`,
/// `tsconfig.json`, `_meta.json`), so adding or removing a fixed generated file moves this
/// bound with it and needs no edit here. This check remains meaningful defense-in-depth for a
/// `FileSystem` built directly (e.g. via `FilesBuilder`) with an unbounded file count,
/// bypassing that upstream cap.
///
/// # Examples
///
/// ```
/// use mcp_execution_files::FileSystem;
/// // MAX_EXPORT_FILES is a constant used internally by FileSystem
/// let _fs = FileSystem::new();
/// ```
pub const MAX_EXPORT_FILES: usize = mcp_execution_codegen::package::generator::MAX_GENERATED_FILES;

/// Maximum total bytes across every file a single export call will write.
///
/// Equal to `mcp_execution_codegen::package::generator::MAX_GENERATED_BYTES` for the same
/// consistency reason as [`MAX_EXPORT_FILES`]. The codegen value is `MAX_TOOL_COUNT` times a
/// per-tool bound that covers the tool file, its `_meta.json` entry, its `catalog.ts` entry and
/// its `index.ts` line (a tool that would exceed the bound is rendered in a degraded form),
/// plus a bound on the files that do not scale with the tool count.
///
/// # Examples
///
/// ```
/// use mcp_execution_files::FileSystem;
/// // MAX_EXPORT_BYTES is a constant used internally by FileSystem
/// let _fs = FileSystem::new();
/// ```
pub const MAX_EXPORT_BYTES: usize = mcp_execution_codegen::package::generator::MAX_GENERATED_BYTES;

/// An in-memory virtual filesystem for MCP tool definitions.
///
/// `FileSystem` provides a read-only filesystem structure that stores generated
/// TypeScript files in memory. Files are organized in a hierarchical structure
/// like `/mcp-tools/servers/<server-id>/...`.
///
/// # Thread Safety
///
/// This type is `Send` and `Sync`, making it safe to use across threads.
///
/// # Examples
///
/// ```
/// use mcp_execution_files::FileSystem;
///
/// let mut vfs = FileSystem::new();
/// vfs.add_file("/mcp-tools/manifest.json", "{}").unwrap();
///
/// assert!(vfs.exists("/mcp-tools/manifest.json"));
/// assert_eq!(vfs.file_count(), 1);
/// ```
#[derive(Debug, Clone)]
pub struct FileSystem {
    files: HashMap<FilePath, FileEntry>,
}

impl FileSystem {
    /// Creates a new empty virtual filesystem.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FileSystem;
    ///
    /// let vfs = FileSystem::new();
    /// assert_eq!(vfs.file_count(), 0);
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self {
            files: HashMap::new(),
        }
    }

    /// Adds a file to the virtual filesystem.
    ///
    /// If a file already exists at the path, it will be replaced.
    ///
    /// # Errors
    ///
    /// Returns an error if the path is invalid (not absolute, contains '..', etc.).
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FileSystem;
    ///
    /// let mut vfs = FileSystem::new();
    /// vfs.add_file("/mcp-tools/test.ts", "console.log('hello');").unwrap();
    ///
    /// assert!(vfs.exists("/mcp-tools/test.ts"));
    /// # Ok::<(), mcp_execution_files::FilesError>(())
    /// ```
    pub fn add_file(&mut self, path: impl AsRef<Path>, content: impl Into<String>) -> Result<()> {
        let vfs_path = FilePath::new(path)?;
        let file = FileEntry::new(content);
        self.files.insert(vfs_path, file);
        Ok(())
    }

    /// Reads the content of a file.
    ///
    /// # Errors
    ///
    /// Returns `FilesError::FileNotFound` if the file does not exist.
    /// Returns `FilesError::InvalidPath` if the path is invalid.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FileSystem;
    ///
    /// let mut vfs = FileSystem::new();
    /// vfs.add_file("/test.ts", "export {}").unwrap();
    ///
    /// let content = vfs.read_file("/test.ts").unwrap();
    /// assert_eq!(content, "export {}");
    /// # Ok::<(), mcp_execution_files::FilesError>(())
    /// ```
    pub fn read_file(&self, path: impl AsRef<Path>) -> Result<&str> {
        let vfs_path = FilePath::new(path)?;
        self.files
            .get(&vfs_path)
            .map(FileEntry::content)
            .ok_or_else(|| FilesError::FileNotFound {
                path: vfs_path.as_str().to_string(),
            })
    }

    /// Checks if a file exists at the given path.
    ///
    /// Returns `false` if the path is invalid.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FileSystem;
    ///
    /// let mut vfs = FileSystem::new();
    /// vfs.add_file("/exists.ts", "").unwrap();
    ///
    /// assert!(vfs.exists("/exists.ts"));
    /// assert!(!vfs.exists("/missing.ts"));
    /// ```
    #[must_use]
    pub fn exists(&self, path: impl AsRef<Path>) -> bool {
        FilePath::new(path)
            .ok()
            .and_then(|p| self.files.get(&p))
            .is_some()
    }

    /// Lists all files and directories in a directory.
    ///
    /// Returns an empty vector if the directory is empty or does not exist.
    ///
    /// # Errors
    ///
    /// Returns `FilesError::InvalidPath` if the path is invalid.
    /// Returns `FilesError::NotADirectory` if the path points to a file.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FileSystem;
    ///
    /// let mut vfs = FileSystem::new();
    /// vfs.add_file("/mcp-tools/servers/test1.ts", "").unwrap();
    /// vfs.add_file("/mcp-tools/servers/test2.ts", "").unwrap();
    ///
    /// let entries = vfs.list_dir("/mcp-tools/servers").unwrap();
    /// assert_eq!(entries.len(), 2);
    /// # Ok::<(), mcp_execution_files::FilesError>(())
    /// ```
    pub fn list_dir(&self, path: impl AsRef<Path>) -> Result<Vec<FilePath>> {
        let vfs_path = FilePath::new(path)?;
        let path_str = vfs_path.as_str();

        // Check if the path itself is a file
        if self.files.contains_key(&vfs_path) {
            return Err(FilesError::NotADirectory {
                path: path_str.to_string(),
            });
        }

        // Collect all direct children
        let mut children = Vec::new();
        let normalized_dir = if path_str.ends_with('/') {
            path_str.to_string()
        } else {
            format!("{path_str}/")
        };

        for file_path in self.files.keys() {
            let file_str = file_path.as_str();

            // Check if this file is under the directory
            if file_str.starts_with(&normalized_dir) {
                let relative = &file_str[normalized_dir.len()..];

                // Only include direct children (no subdirectories)
                if !relative.contains('/') && !relative.is_empty() {
                    children.push(file_path.clone());
                } else if let Some(idx) = relative.find('/') {
                    // This is a subdirectory, add the directory path
                    let subdir = format!("{}{}", normalized_dir, &relative[..idx]);
                    if let Ok(subdir_path) = FilePath::new(subdir)
                        && !children.contains(&subdir_path)
                    {
                        children.push(subdir_path);
                    }
                }
            }
        }

        children.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        Ok(children)
    }

    /// Returns the total number of files in the VFS.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FileSystem;
    ///
    /// let mut vfs = FileSystem::new();
    /// assert_eq!(vfs.file_count(), 0);
    ///
    /// vfs.add_file("/test1.ts", "").unwrap();
    /// vfs.add_file("/test2.ts", "").unwrap();
    /// assert_eq!(vfs.file_count(), 2);
    /// ```
    #[must_use]
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Returns all file paths in the VFS.
    ///
    /// The paths are returned in sorted order.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FileSystem;
    ///
    /// let mut vfs = FileSystem::new();
    /// vfs.add_file("/a.ts", "").unwrap();
    /// vfs.add_file("/b.ts", "").unwrap();
    ///
    /// let paths = vfs.all_paths();
    /// assert_eq!(paths.len(), 2);
    /// ```
    #[must_use]
    pub fn all_paths(&self) -> Vec<&FilePath> {
        let mut paths: Vec<_> = self.files.keys().collect();
        paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        paths
    }

    /// Returns an iterator over all files in the VFS.
    ///
    /// Each item is a tuple of `(&FilePath, &FileEntry)`.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FileSystem;
    ///
    /// let mut vfs = FileSystem::new();
    /// vfs.add_file("/a.ts", "content a").unwrap();
    /// vfs.add_file("/b.ts", "content b").unwrap();
    ///
    /// let files: Vec<_> = vfs.files().collect();
    /// assert_eq!(files.len(), 2);
    /// ```
    pub fn files(&self) -> impl Iterator<Item = (&FilePath, &FileEntry)> {
        self.files.iter()
    }

    /// Removes all files from the VFS.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FileSystem;
    ///
    /// let mut vfs = FileSystem::new();
    /// vfs.add_file("/test.ts", "").unwrap();
    /// assert_eq!(vfs.file_count(), 1);
    ///
    /// vfs.clear();
    /// assert_eq!(vfs.file_count(), 0);
    /// ```
    pub fn clear(&mut self) {
        self.files.clear();
    }

    /// Exports VFS contents to real filesystem.
    ///
    /// This is a high-performance implementation optimized for generated SDK
    /// packages. It pre-creates all directories and writes files sequentially.
    ///
    /// # Performance
    ///
    /// Target: <50ms for 30 files (GitHub server typical case)
    ///
    /// Optimizations:
    /// - Single pass directory creation
    /// - Cached canonicalized base path
    /// - Minimal allocations
    ///
    /// # Errors
    ///
    /// Returns error if:
    /// - Base path doesn't exist or isn't a directory
    /// - Permission denied
    /// - I/O error during write
    /// - The previous directory could not be restored after a failed publish
    ///   ([`FilesError::RollbackFailed`])
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FilesBuilder;
    /// # use tempfile::TempDir;
    ///
    /// # let temp = TempDir::new().unwrap();
    /// # let base = temp.path();
    /// let vfs = FilesBuilder::new()
    ///     .add_file("/manifest.json", "{}")
    ///     .build()
    ///     .unwrap();
    ///
    /// vfs.export_to_filesystem(base).unwrap();
    /// assert!(base.join("manifest.json").exists());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn export_to_filesystem(&self, base_path: impl AsRef<Path>) -> Result<()> {
        self.export_to_filesystem_with_options(base_path, &ExportOptions::default())
    }

    /// Exports VFS contents into `target`, staging and publishing in its held parent directory.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::export_to_filesystem_with_options`].
    #[expect(unused_variables, reason = "stub")]
    pub fn export_to_target(&self, target: &DirTarget, options: &ExportOptions) -> Result<()> {
        todo!()
    }

    /// Exports VFS contents with custom options.
    ///
    /// The export is staged in a temporary sibling directory next to
    /// `base_path` and published atomically: only once every file has been
    /// written to the staging directory is it renamed into place. If the
    /// process is interrupted at any point before publishing, `base_path` is
    /// left exactly as it was — either untouched or, if it did not exist yet,
    /// still absent. See the [module-level docs](self) for details.
    ///
    /// Concurrent exports of the *same* `base_path` from different processes
    /// are not locked against each other and can still race on the final
    /// swap — one export's result may be silently overwritten by another's
    /// (a lost update). The age-gated sweep of orphaned staging/displaced
    /// directories (`sweep_stale_artifacts`) guarantees neither export's
    /// staging/displaced directories can be deleted out from under it before
    /// its own rollback path runs, so this can no longer result in the
    /// target, its staging directory, and its displaced backup all being
    /// lost at once. Callers that need stronger-than-last-write-wins
    /// semantics for the same target should serialize writes themselves
    /// (e.g. a per-target lock) — see `mcp-execution-server`'s
    /// `export_lock_for` for the pattern this project already uses for a
    /// similar problem. Concurrent exports of different targets sharing a
    /// parent directory are safe.
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - The parent directory of `base_path` does not exist
    /// - The staging directory cannot be created or canonicalized
    /// - I/O operations fail during directory creation, file writing, or the
    ///   final publish step
    /// - [`ExportOptions::with_replace_policy`] does not allow replacing what
    ///   is at `base_path`
    /// - The previous directory could not be restored after a failed publish
    ///   ([`FilesError::RollbackFailed`])
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::{FilesBuilder, ExportOptions};
    /// # use tempfile::TempDir;
    ///
    /// # let temp = TempDir::new().unwrap();
    /// # let base = temp.path();
    /// let vfs = FilesBuilder::new()
    ///     .add_file("/test.ts", "export {}")
    ///     .build()
    ///     .unwrap();
    ///
    /// let options = ExportOptions::default().with_atomic_writes(false);
    /// vfs.export_to_filesystem_with_options(base, &options).unwrap();
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn export_to_filesystem_with_options(
        &self,
        base_path: impl AsRef<Path>,
        options: &ExportOptions,
    ) -> Result<()> {
        self.check_export_bounds()?;

        let target = base_path.as_ref();
        let (staging, canonical_staging) =
            self.stage_export(target, options.confine_to.as_deref())?;

        // Phase 3: Write all files into the staging directory. If this fails,
        // `staging` is dropped here and its `Drop` impl removes the partial
        // tree — `target` is never touched.
        self.write_files(&canonical_staging, options)?;

        // Every file landed successfully; publish by swapping the staged
        // directory into place.
        Self::publish_staged_export(staging, target, options.replace_policy)
    }

    /// Prepares a staging directory for an atomic export into `target`,
    /// shared by [`Self::export_to_filesystem_with_options`] and
    /// [`Self::export_to_filesystem_parallel`] so both publish through the
    /// same staging/atomic-rename mechanism.
    ///
    /// Returns the [`TempDir`] guard (whose `Drop` removes the staging tree
    /// if the caller never reaches [`Self::publish_staged_export`]) together
    /// with its canonicalized path, ready for [`Self::collect_directories`]
    /// and file writes.
    ///
    /// # Errors
    ///
    /// Returns an error if `target` has no parent directory, the parent does
    /// not exist, `confine_to` is set and either it or the parent fails to
    /// canonicalize or the canonicalized parent is outside `confine_to`, or
    /// the staging directory cannot be created or canonicalized.
    fn stage_export(&self, target: &Path, confine_to: Option<&Path>) -> Result<(TempDir, PathBuf)> {
        let parent = target.parent().ok_or_else(|| FilesError::InvalidPath {
            path: format!("Target path has no parent directory: {}", target.display()),
        })?;

        if !parent.exists() {
            return Err(FilesError::FileNotFound {
                path: parent.display().to_string(),
            });
        }

        if let Some(base_dir) = confine_to {
            Self::verify_confinement(parent, base_dir)?;
        }

        // Best-effort cleanup of orphaned staging/displaced directories left
        // behind by a previous run that was killed (e.g. `SIGKILL`) before it
        // could clean up after itself — `TempDir::drop` never runs in that
        // case. This bounds the leak to at most one generation between
        // crashes rather than letting full tree copies accumulate forever.
        // Scoped to this `target`'s own name so it never touches a sibling
        // export's in-flight staging directory (e.g. two `generate` runs for
        // different servers publishing into the same `~/.claude/servers/`).
        Self::sweep_stale_artifacts(parent, target);

        // Stage the export in a sibling directory on the same filesystem so the
        // final publish step below is a single directory rename rather than a
        // sequence of individually-visible file writes. The prefix is scoped to
        // `target`'s own name for the same reason as the sweep above.
        let staging = tempfile::Builder::new()
            .prefix(&Self::staging_prefix(target))
            .tempdir_in(parent)
            .map_err(|e| FilesError::IoError {
                path: parent.display().to_string(),
                source: e,
            })?;

        let canonical_staging = staging
            .path()
            .canonicalize()
            .map_err(|source| io_error(staging.path(), source))?;

        // Phase 1: Collect all unique directories
        let dirs = self.collect_directories(&canonical_staging)?;

        // Phase 2: Create all directories in one pass
        Self::create_directories(&dirs)?;

        Ok((staging, canonical_staging))
    }

    /// Verifies that `parent` (an export target's parent directory, already
    /// confirmed to exist by [`Self::stage_export`]) resolves inside
    /// `base_dir` once both are canonicalized.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::IoError`] (not [`FilesError::PathEscapesBase`])
    /// if `base_dir` or `parent` cannot be canonicalized — that failure is a
    /// plain I/O problem (missing directory, permission denied, ...)
    /// unrelated to whether `parent` is confined, and disguising it as a
    /// security rejection would mislead a caller into thinking a path
    /// escaped when the check never actually ran. [`FilesError::PathEscapesBase`]
    /// is reserved for the case where both canonicalize successfully but
    /// `parent` is not inside `base_dir`.
    fn verify_confinement(parent: &Path, base_dir: &Path) -> Result<()> {
        let canonical_base = base_dir
            .canonicalize()
            .map_err(|source| FilesError::IoError {
                path: base_dir.display().to_string(),
                source,
            })?;
        let canonical_parent = parent
            .canonicalize()
            .map_err(|source| FilesError::IoError {
                path: parent.display().to_string(),
                source,
            })?;

        canonical_parent
            .starts_with(&canonical_base)
            .ok_or_else(|| FilesError::PathEscapesBase {
                path: canonical_parent.display().to_string(),
                base: canonical_base.display().to_string(),
            })
    }

    /// Exports VFS contents using parallel writes (requires 'parallel' feature).
    ///
    /// Faster for large numbers of files (>50), but may not preserve write order.
    ///
    /// Shares [`Self::export_to_filesystem`]'s staging/atomic-rename
    /// mechanism: the export is staged in a temporary sibling directory next
    /// to `base_path` and published by renaming that directory into place
    /// only once every file has landed. A process interrupted before
    /// publishing — mid-write, or by a parallel write failing partway
    /// through — leaves `base_path` exactly as it was before this call; this
    /// does not cover a kill during the publish step itself, which carries
    /// the same narrow window `swap_into_place` documents. As a
    /// consequence of sharing that mechanism, `base_path` is now replaced
    /// wholesale rather than merged into: any pre-existing file under
    /// `base_path` that is absent from this `FileSystem` is deleted, exactly
    /// like [`Self::export_to_filesystem`]. See that method and the
    /// [module-level docs](self) for the full atomicity and concurrency
    /// guarantees.
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - The parent directory of `base_path` does not exist
    /// - The staging directory cannot be created or canonicalized
    /// - Permission denied during directory creation or file write
    /// - I/O error during parallel write operations or the final publish step
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::FilesBuilder;
    /// # use tempfile::TempDir;
    ///
    /// # let temp = TempDir::new().unwrap();
    /// # let base = temp.path();
    /// let vfs = FilesBuilder::new()
    ///     .add_file("/tool1.ts", "export {}")
    ///     .add_file("/tool2.ts", "export {}")
    ///     .build()
    ///     .unwrap();
    ///
    /// #[cfg(feature = "parallel")]
    /// vfs.export_to_filesystem_parallel(base).unwrap();
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[cfg(feature = "parallel")]
    #[cfg_attr(docsrs, doc(cfg(feature = "parallel")))]
    pub fn export_to_filesystem_parallel(&self, base_path: impl AsRef<Path>) -> Result<()> {
        use rayon::prelude::*;

        self.check_export_bounds()?;

        let target = base_path.as_ref();
        let (staging, canonical_staging) = self.stage_export(target, None)?;

        // Write files in parallel into the staging directory. If this fails,
        // `staging` is dropped here and its `Drop` impl removes the partial
        // tree — `target` is never touched.
        let options = ExportOptions::default();
        let written = self
            .files()
            .collect::<Vec<_>>()
            .par_iter()
            .map(|(vfs_path, file)| -> Result<PathBuf> {
                let staging_disk_path =
                    Self::vfs_to_disk_path(vfs_path.as_str(), &canonical_staging)?;
                write_staged_file(&staging_disk_path, file.content(), &options)?;
                Ok(staging_disk_path)
            })
            .collect::<Result<Vec<_>>>()?;
        flush_staged_export(written.last(), &options)?;

        // Every file landed successfully; publish by swapping the staged
        // directory into place.
        Self::publish_staged_export(staging, target, options.replace_policy)
    }

    /// Rejects an export whose file count or total byte size exceeds its configured bound
    /// (denial-of-service protection, CWE-400), before any directory is created or file
    /// written.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::ResourceLimitExceeded`] if [`Self::file_count`] exceeds
    /// [`MAX_EXPORT_FILES`], or the combined byte size of every file's content exceeds
    /// [`MAX_EXPORT_BYTES`].
    ///
    /// `pub(crate)` so [`crate::builder::FilesBuilder::build_and_export`] can bound its
    /// whole batch up front, before splitting it into the per-group sub-filesystems that
    /// each perform this same check independently.
    pub(crate) fn check_export_bounds(&self) -> Result<()> {
        if self.file_count() > MAX_EXPORT_FILES {
            return Err(FilesError::ResourceLimitExceeded {
                resource: FilesResourceKind::ExportFileCount,
                actual: self.file_count(),
                limit: MAX_EXPORT_FILES,
            });
        }

        let total_bytes: usize = self.files().map(|(_, file)| file.size()).sum();
        if total_bytes > MAX_EXPORT_BYTES {
            return Err(FilesError::ResourceLimitExceeded {
                resource: FilesResourceKind::ExportTotalSize,
                actual: total_bytes,
                limit: MAX_EXPORT_BYTES,
            });
        }

        Ok(())
    }

    /// Collects all unique directory paths needed for export.
    ///
    /// This is done in a single pass to minimize allocations.
    fn collect_directories(&self, base: &Path) -> Result<HashSet<PathBuf>> {
        let mut dirs = HashSet::new();

        for (vfs_path, _) in self.files() {
            let disk_path = Self::vfs_to_disk_path(vfs_path.as_str(), base)?;

            // Add all parent directories
            if let Some(parent) = disk_path.parent() {
                // Insert parent and all ancestors
                let mut current = parent;
                while current != base && dirs.insert(current.to_path_buf()) {
                    if let Some(p) = current.parent() {
                        current = p;
                    } else {
                        break;
                    }
                }
            }
        }

        Ok(dirs)
    }

    /// Creates all directories in one pass.
    ///
    /// Uses `fs::create_dir_all` which is efficient for creating directory trees.
    fn create_directories(dirs: &HashSet<PathBuf>) -> Result<()> {
        for dir in dirs {
            fs::create_dir_all(dir).map_err(|source| io_error(dir, source))?;
        }
        Ok(())
    }

    /// Writes all files into the staging directory ahead of publishing.
    fn write_files(&self, staging_base: &Path, options: &ExportOptions) -> Result<()> {
        let mut last_written = None;
        for (vfs_path, file) in self.files() {
            let staging_disk_path = Self::vfs_to_disk_path(vfs_path.as_str(), staging_base)?;
            write_staged_file(&staging_disk_path, file.content(), options)?;
            last_written = Some(staging_disk_path);
        }
        flush_staged_export(last_written.as_ref(), options)
    }

    /// Publishes a fully staged export by atomically swapping it into `target`.
    ///
    /// If the swap itself fails, the staging directory is removed so no
    /// orphaned staging directories (see [`Self::staging_prefix`]) accumulate
    /// next to `target`.
    fn publish_staged_export(staging: TempDir, target: &Path, policy: ReplacePolicy) -> Result<()> {
        // Disown the `TempDir` guard: ownership of cleanup now belongs to
        // `swap_into_place` (on failure) or to `target` itself (on success).
        let staging_path = staging.keep();

        if let Err(err) = Self::swap_into_place(&staging_path, target, policy) {
            let _ = fs::remove_dir_all(&staging_path);
            return Err(err);
        }

        Ok(())
    }

    /// Atomically replaces `target` with the directory at `staging_path`.
    ///
    /// A directory rename cannot replace a non-empty destination on any
    /// platform this crate supports, so an existing `target` is first moved
    /// aside to a unique sibling path, the staged directory is renamed into
    /// `target`, and only then is the displaced directory removed. An existing
    /// `target` is checked against `policy` immediately before it is moved.
    ///
    /// If the second rename fails, the original directory is moved back. When
    /// that fails too, the function returns [`FilesError::RollbackFailed`],
    /// which names the sibling that still holds the original; every other
    /// error leaves `target` as it was.
    ///
    /// A process that is killed (e.g. `SIGKILL`) between the two renames also
    /// leaves `target` absent, with the previous export at a `.stale-*`
    /// sibling until [`FileSystem::sweep_stale_artifacts`] reclaims it on a
    /// later export. That failure mode is louder (a missing directory) than
    /// the silent broken-import bug this fix replaces.
    fn swap_into_place(staging_path: &Path, target: &Path, policy: ReplacePolicy) -> Result<()> {
        if !target.exists() {
            return fs::rename(staging_path, target).map_err(|source| io_error(target, source));
        }

        policy.check(target)?;

        let parent = target.parent().ok_or_else(|| FilesError::InvalidPath {
            path: format!("Target path has no parent directory: {}", target.display()),
        })?;
        let displaced = Self::displace_existing_target(target, parent)?;

        if let Err(source) = fs::rename(staging_path, target) {
            return Err(Self::restore_displaced(&displaced, target, source));
        }

        Self::remove_artifact_best_effort(&displaced);
        Ok(())
    }

    /// Moves `displaced` back to `target` after the publish rename failed with
    /// `source`, and returns the error to report.
    fn restore_displaced(displaced: &Path, target: &Path, source: io::Error) -> FilesError {
        match fs::rename(displaced, target) {
            Ok(()) => io_error(target, source),
            Err(rollback) => FilesError::RollbackFailed {
                path: target.display().to_string(),
                displaced: displaced.display().to_string(),
                source,
                rollback,
            },
        }
    }

    /// Moves an existing `target` aside to a unique sibling path in `parent`
    /// so the staged directory can be renamed into `target`'s place,
    /// returning the displaced path.
    ///
    /// A directory rename does not reset the renamed directory's own mtime,
    /// so without an explicit refresh `displaced` would inherit `target`'s
    /// original mtime — almost always well past [`STALE_ARTIFACT_MIN_AGE`],
    /// since a target being regenerated has typically existed since a prior
    /// export. That would make it immediately eligible for a concurrent
    /// sibling's [`Self::sweep_stale_artifacts`] pass, defeating the age
    /// gate for exactly the directory [`Self::swap_into_place`]'s own
    /// rollback depends on (issue #169). [`Self::touch_dir`] refreshes
    /// `target`'s mtime *before* the rename rather than `displaced`'s
    /// *after* it, since a rename preserves the source's mtime — so
    /// `displaced` carries a fresh mtime from the instant it exists, with
    /// no window in which it is stale even momentarily.
    fn displace_existing_target(target: &Path, parent: &Path) -> Result<PathBuf> {
        let displaced = parent.join(Self::unique_sibling_name(target));

        Self::touch_dir(target);

        fs::rename(target, &displaced).map_err(|source| io_error(target, source))?;

        Ok(displaced)
    }

    /// Best-effort refresh of `dir`'s modification time.
    ///
    /// Deliberately avoids opening `dir` as a `File` to call
    /// [`std::fs::File::set_times`], since opening a directory for write
    /// access is not portable across every platform this crate supports.
    /// Instead, creating and immediately removing a marker file inside
    /// `dir` achieves the same effect portably: any filesystem that tracks
    /// directory mtimes bumps them when an immediate child is added or
    /// removed. Best-effort like [`Self::sweep_stale_artifacts`]: failure
    /// (e.g. a read-only directory) is silently ignored rather than failing
    /// the export.
    ///
    /// `dir` (despite the name, matching [`Self::displace_existing_target`]'s
    /// caller) may also be a plain file — e.g. a bare top-level file being
    /// displaced by a same-named subdirectory in
    /// [`crate::builder::FilesBuilder::build_and_export`]'s per-group
    /// publish. The marker-file trick above does not apply to a file, so
    /// that case opens `dir` for writing and calls
    /// [`std::fs::File::set_modified`] directly instead.
    fn touch_dir(dir: &Path) {
        if dir.is_dir() {
            let marker = dir.join(format!(".mtime-touch-{}", std::process::id()));
            // `remove_file` unlinks a stale or planted entry without following it, and
            // `create_new` (`O_EXCL`) then refuses any entry that reappears, so neither a
            // symlink nor a hardlink at the marker path can redirect or truncate anything.
            let _ = fs::remove_file(&marker);
            if fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&marker)
                .is_ok()
            {
                let _ = fs::remove_file(&marker);
            }
        } else if let Ok(file) = fs::OpenOptions::new().write(true).open(dir) {
            let _ = file.set_modified(SystemTime::now());
        }
    }

    /// Returns `target`'s file name for use as a namespacing stem in sibling
    /// artifact names, so that concurrent exports of *different* targets in
    /// the same parent directory (e.g. two `generate` runs publishing into
    /// the same `~/.claude/servers/`) never collide or interfere with one
    /// another's staging/displaced directories.
    fn target_stem(target: &Path) -> &str {
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("export")
    }

    /// Returns the `tempfile` prefix used for `target`'s staging directory.
    fn staging_prefix(target: &Path) -> String {
        format!(".{}.staging-", Self::target_stem(target))
    }

    /// Generates a unique sibling file name used to temporarily displace
    /// `target` during the atomic swap.
    fn unique_sibling_name(target: &Path) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);

        let stem = Self::target_stem(target);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);

        PathBuf::from(format!(
            ".{stem}.stale-{}-{nanos}-{seq}",
            std::process::id()
        ))
    }

    /// Removes orphaned staging/displaced directories left next to `target`
    /// by a previous export of the *same* `target` that was killed before it
    /// could clean up after itself (`TempDir::drop` and the rollback in
    /// [`Self::swap_into_place`] both require the process to still be
    /// running). Scoped to `target`'s own name (see [`Self::target_stem`]) so
    /// it never touches a sibling export's in-flight artifacts.
    ///
    /// Best-effort: this is a hygiene pass, not part of the export's
    /// correctness, so any I/O error while scanning or removing an entry is
    /// silently ignored rather than failing the export.
    ///
    /// Only removes entries at least [`STALE_ARTIFACT_MIN_AGE`] old (by
    /// mtime) — see that constant's doc for why this age gate is what makes
    /// the sweep safe to run against a concurrently in-flight sibling
    /// export.
    fn sweep_stale_artifacts(parent: &Path, target: &Path) {
        Self::sweep_stale_artifacts_older_than(parent, target, STALE_ARTIFACT_MIN_AGE);
    }

    /// Inner implementation of [`Self::sweep_stale_artifacts`], parameterized
    /// over the age threshold so tests can exercise the sweep logic without
    /// backdating real file mtimes (pass [`Duration::ZERO`] to sweep
    /// unconditionally).
    fn sweep_stale_artifacts_older_than(parent: &Path, target: &Path, min_age: Duration) {
        let stem = Self::target_stem(target);
        let staging_prefix = Self::staging_prefix(target);
        let stale_prefix = format!(".{stem}.stale-");

        let Ok(entries) = fs::read_dir(parent) else {
            return;
        };

        for entry in entries.flatten() {
            let is_orphan = entry.file_name().to_str().is_some_and(|name| {
                name.starts_with(&staging_prefix) || name.starts_with(&stale_prefix)
            });
            if !is_orphan {
                continue;
            }

            // Too young to be a crash orphan — could be a live sibling
            // export's in-flight artifacts; leave it for a later sweep once
            // it ages past `min_age`. Metadata errors (entry vanished,
            // permission issue) are treated the same way — skip rather than
            // guess, since this is a best-effort hygiene pass, not part of
            // export correctness.
            let old_enough = entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|modified| {
                    SystemTime::now()
                        .duration_since(modified)
                        .is_ok_and(|age| age >= min_age)
                });

            if old_enough {
                Self::remove_artifact_best_effort(&entry.path());
            }
        }
    }

    /// Best-effort removal of a displaced or stale artifact, which is
    /// usually a directory (a previous export's published output) but can
    /// also be a plain file — e.g. after
    /// [`crate::builder::FilesBuilder::build_and_export`] displaces a bare
    /// top-level file to make way for a same-named subdirectory.
    /// `fs::remove_dir_all` always fails with `NotADirectory` on a plain
    /// file, so this falls back to [`fs::remove_file`] when that happens.
    /// Used by both [`Self::swap_into_place`]'s immediate cleanup and
    /// [`Self::sweep_stale_artifacts_older_than`]'s periodic sweep, so
    /// neither permanently leaks a displaced file the way both did before —
    /// every future sweep would otherwise re-attempt (and silently fail) the
    /// same `remove_dir_all` on it forever. Errors from either removal are
    /// silently discarded, matching every other call site that manages
    /// these artifacts: this is hygiene, not part of export correctness.
    fn remove_artifact_best_effort(path: &Path) {
        if fs::remove_dir_all(path).is_err() {
            let _ = fs::remove_file(path);
        }
    }

    /// Converts VFS path to disk path.
    ///
    /// Strips leading '/' and joins with base path. Shared by every export path
    /// (including [`crate::builder::FilesBuilder::build_and_export`]'s bare top-level
    /// files) so the traversal check and platform separator handling live in one place.
    ///
    /// # Errors
    ///
    /// Returns `FilesError::InvalidPathComponent` if `vfs_path` has a `..` component (path
    /// traversal attempt) or, on Windows, a name it does not allow (see `FilePath::new`). This
    /// is defense-in-depth since `FilePath::new()` also validates.
    pub(crate) fn vfs_to_disk_path(vfs_path: &str, base: &Path) -> Result<PathBuf> {
        // Strip leading '/' from VFS path
        let relative = vfs_path.trim_prefix('/');

        // Defense-in-depth: reject path traversal attempts
        // Primary validation is in FilePath::new(), this is a safety net
        if contains_parent_dir(Path::new(relative)) || relative.split('/').any(is_refused_by_host) {
            return Err(FilesError::InvalidPathComponent {
                path: vfs_path.to_string(),
            });
        }

        // Convert forward slashes to platform-specific separators
        let relative_path = if cfg!(target_os = "windows") {
            PathBuf::from(relative.replace('/', "\\"))
        } else {
            PathBuf::from(relative)
        };

        Ok(base.join(relative_path))
    }
}

impl Default for FileSystem {
    fn default() -> Self {
        Self::new()
    }
}

const RUNTIME_BRIDGE_PATH: &str = "_runtime/mcp-bridge.ts";

/// Which existing entry at the export target an export may replace.
///
/// An export publishes a whole directory, so everything already at the target
/// is deleted. Use [`Self::GeneratedPackageOnly`] when a user chooses the
/// target, so that a mistyped name cannot delete unrelated files.
///
/// # Examples
///
/// ```
/// use mcp_execution_files::{ExportOptions, FilesBuilder, FilesError, ReplacePolicy};
/// use std::assert_matches;
///
/// let temp = tempfile::TempDir::new()?;
/// let target = temp.path().join("documents");
/// std::fs::create_dir(&target)?;
/// std::fs::write(target.join("thesis.txt"), "important")?;
///
/// let vfs = FilesBuilder::new().add_file("/index.ts", "export {}").build()?;
/// let options = ExportOptions::new().with_replace_policy(ReplacePolicy::GeneratedPackageOnly);
/// let result = vfs.export_to_filesystem_with_options(&target, &options);
///
/// assert_matches!(result, Err(FilesError::NotAGeneratedPackage { .. }));
/// assert!(target.join("thesis.txt").exists());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReplacePolicy {
    /// Replace whatever is at the target.
    #[default]
    Always,
    /// Replace only an empty directory or a directory that holds a generated
    /// package, recognized by its `_meta.json` sidecar. A sidecar of another
    /// schema version or over the size limit counts only next to the
    /// `_runtime/mcp-bridge.ts` every package carries.
    GeneratedPackageOnly,
}

impl ReplacePolicy {
    /// Checks that an export under this policy may publish into `target`,
    /// without writing anything.
    ///
    /// A missing `target` is always accepted. The export itself repeats the
    /// check, so calling this first is only needed to fail early or to preview.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::NotAGeneratedPackage`] if the policy does not
    /// allow replacing `target`, and [`FilesError::IoError`] if `target`
    /// cannot be inspected.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::ReplacePolicy;
    ///
    /// let temp = tempfile::TempDir::new()?;
    /// ReplacePolicy::GeneratedPackageOnly.check(temp.path().join("new-server"))?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn check(self, target: impl AsRef<Path>) -> Result<()> {
        let target = target.as_ref();
        if self == Self::Always {
            return Ok(());
        }

        let metadata = match fs::metadata(target) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(source) => return Err(io_error(target, source)),
        };

        let replaceable = metadata.is_dir()
            && (fs::read_dir(target)
                .map_err(|source| io_error(target, source))?
                .next()
                .is_none()
                || match read_server_metadata(target) {
                    Ok(_) => true,
                    // The content was not validated, so it alone proves nothing.
                    Err(
                        MetadataReadError::SchemaMismatch { .. }
                        | MetadataReadError::TooLarge { .. },
                    ) => target.join(RUNTIME_BRIDGE_PATH).is_file(),
                    Err(_) => false,
                });

        if replaceable {
            Ok(())
        } else {
            Err(FilesError::NotAGeneratedPackage {
                path: target.display().to_string(),
            })
        }
    }
}

/// Options for filesystem export operations.
///
/// # Examples
///
/// ```
/// use mcp_execution_files::ExportOptions;
///
/// let options = ExportOptions::default().with_atomic_writes(true);
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ExportOptions {
    /// Sync the staged files to disk before the export is published
    pub atomic: bool,
    /// Which existing target may be replaced; see [`Self::with_replace_policy`].
    replace_policy: ReplacePolicy,
    /// Optional confinement base directory; see [`Self::with_confine_to`].
    confine_to: Option<PathBuf>,
}

impl ExportOptions {
    /// Creates new export options with defaults.
    ///
    /// Defaults:
    /// - atomic: true (safer)
    /// - `confine_to`: unset (no confinement check)
    /// - replace policy: [`ReplacePolicy::Always`]
    #[must_use]
    pub const fn new() -> Self {
        Self {
            atomic: true,
            replace_policy: ReplacePolicy::Always,
            confine_to: None,
        }
    }

    /// Sets whether the staged files are synced to disk before the export is
    /// published.
    ///
    /// The export is published by a directory rename either way; without the
    /// syncs, a power loss shortly after it can leave empty or partial files.
    #[must_use]
    pub const fn with_atomic_writes(mut self, atomic: bool) -> Self {
        self.atomic = atomic;
        self
    }

    /// Restricts which existing target the export may replace.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::{ExportOptions, ReplacePolicy};
    ///
    /// let options = ExportOptions::new().with_replace_policy(ReplacePolicy::GeneratedPackageOnly);
    /// ```
    #[must_use]
    pub const fn with_replace_policy(mut self, policy: ReplacePolicy) -> Self {
        self.replace_policy = policy;
        self
    }

    /// Requires the export target to resolve inside `base_dir`.
    ///
    /// Defense-in-depth against a caller passing a `target` built by joining
    /// untrusted input onto a base directory: `PathBuf::join` silently
    /// discards the base entirely when the joined component is absolute, and
    /// `..` segments can walk back out of it even for a relative join. Once
    /// `target`'s parent directory exists, both it and `base_dir` are
    /// canonicalized: if either canonicalization fails (missing directory,
    /// permission denied, ...), the export fails with [`FilesError::IoError`];
    /// if both succeed but the canonicalized parent is not inside the
    /// canonicalized `base_dir`, the export fails with
    /// [`FilesError::PathEscapesBase`]. Callers are expected to validate
    /// untrusted input at its source; this exists to fail loudly rather than
    /// silently escape if a future caller doesn't.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_files::ExportOptions;
    /// use std::path::PathBuf;
    ///
    /// let options = ExportOptions::new().with_confine_to(PathBuf::from("/home/user/.claude/servers"));
    /// ```
    #[must_use]
    pub fn with_confine_to(mut self, base_dir: impl Into<PathBuf>) -> Self {
        self.confine_to = Some(base_dir.into());
        self
    }
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self::new()
    }
}

fn io_error(path: &Path, source: io::Error) -> FilesError {
    FilesError::IoError {
        path: path.display().to_string(),
        source,
    }
}

/// Writes one file of a staged export.
///
/// The staging directory is invisible until it is published, so the file is
/// written in place, with no temp file and rename. It is opened via
/// [`open_confined_write`], which refuses to follow a symlink planted at
/// `path` (issues #504, #506).
fn write_staged_file(path: &Path, content: &str, options: &ExportOptions) -> Result<()> {
    let mut file = open_confined_write(path).map_err(|source| io_error(path, source))?;
    file.write_all(content.as_bytes())
        .map_err(|source| io_error(path, source))?;
    if options.atomic {
        sync_staged_file(&file).map_err(|source| io_error(path, source))?;
    }
    Ok(())
}

/// Hands a staged file to the drive without flushing the drive's own cache,
/// which [`flush_staged_export`] does once for all files. On macOS
/// `File::sync_all` is `F_FULLFSYNC` and costs a full flush per file.
#[cfg(unix)]
fn sync_staged_file(file: &fs::File) -> io::Result<()> {
    rustix::fs::fsync(file).map_err(io::Error::from)
}

#[cfg(not(unix))]
fn sync_staged_file(file: &fs::File) -> io::Result<()> {
    file.sync_all()
}

/// Runs the one full sync of a staged export, on its last written file, before
/// the export is published. Outside Unix [`sync_staged_file`] is already full.
fn flush_staged_export(last_written: Option<&PathBuf>, options: &ExportOptions) -> Result<()> {
    let Some(path) = last_written.filter(|_| cfg!(unix) && options.atomic) else {
        return Ok(());
    };
    fs::File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(|source| io_error(path, source))
}

/// Writes file content to a live path: temp file, `fsync`, rename into place.
///
/// `pub(crate)` for the bare top-level files of
/// [`crate::builder::FilesBuilder::build_and_export`], which are not staged.
///
/// The temp file is opened via [`open_confined_write`], which refuses to follow
/// a symlink planted at that path ahead of time (issue #504).
pub(crate) fn write_file_atomic(path: &Path, content: &str) -> Result<()> {
    let temp_path = path.with_added_extension("tmp");
    let temp_error = |source| io_error(&temp_path, source);

    let mut file = open_confined_write(&temp_path).map_err(temp_error)?;
    file.write_all(content.as_bytes()).map_err(temp_error)?;
    file.sync_all().map_err(temp_error)?;

    fs::rename(&temp_path, path).map_err(|source| io_error(path, source))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FilesBuilder;
    use std::assert_matches;
    use tempfile::TempDir;

    // FileSystem core tests
    #[test]
    fn test_vfs_new() {
        let vfs = FileSystem::new();
        assert_eq!(vfs.file_count(), 0);
    }

    #[test]
    fn test_vfs_default() {
        let vfs = FileSystem::default();
        assert_eq!(vfs.file_count(), 0);
    }

    #[test]
    fn test_add_file() {
        let mut vfs = FileSystem::new();
        vfs.add_file("/test.ts", "content").unwrap();
        assert_eq!(vfs.file_count(), 1);
    }

    #[test]
    fn test_add_file_invalid_path() {
        let mut vfs = FileSystem::new();
        let result = vfs.add_file("relative/path", "content");
        assert!(result.is_err());
    }

    #[test]
    fn test_read_file() {
        let mut vfs = FileSystem::new();
        vfs.add_file("/test.ts", "hello world").unwrap();

        let content = vfs.read_file("/test.ts").unwrap();
        assert_eq!(content, "hello world");
    }

    #[test]
    fn test_read_file_not_found() {
        let vfs = FileSystem::new();
        let result = vfs.read_file("/missing.ts");
        assert_matches!(result, Err(FilesError::FileNotFound { .. }));
    }

    #[cfg(windows)]
    #[test]
    fn test_vfs_to_disk_path_rejects_a_name_windows_does_not_allow() {
        for path in ["/group:one/tool.ts", "/group./tool.ts", "/group/tool "] {
            assert_matches!(
                FileSystem::vfs_to_disk_path(path, Path::new("base")),
                Err(FilesError::InvalidPathComponent { .. }),
                "{path}"
            );
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn test_vfs_to_disk_path_leaves_names_to_the_file_system_outside_windows() {
        for name in ["group/tool:name.ts", "group./tool.ts", "group/tool "] {
            let path = FileSystem::vfs_to_disk_path(&format!("/{name}"), Path::new("/base"));
            assert_eq!(path.unwrap(), Path::new("/base").join(name));
        }
    }

    #[test]
    fn test_vfs_to_disk_path_accepts_two_dots_inside_a_name() {
        let path = FileSystem::vfs_to_disk_path("/notes..draft.ts", Path::new("/base")).unwrap();
        assert_eq!(path, Path::new("/base").join("notes..draft.ts"));
    }

    #[test]
    fn test_vfs_to_disk_path_rejects_parent_dir_component() {
        // Defense-in-depth: FilePath::new already rejects `..` at construction time, so this
        // exercises vfs_to_disk_path's own safety net directly, bypassing that primary
        // validation — it must return an error instead of panicking (#318).
        let result = FileSystem::vfs_to_disk_path("/../etc/passwd", Path::new("/base"));
        assert_matches!(result, Err(FilesError::InvalidPathComponent { .. }));
    }

    #[test]
    fn test_vfs_to_disk_path_accepts_valid_path() {
        let result = FileSystem::vfs_to_disk_path("/foo/bar.ts", Path::new("/base")).unwrap();
        assert_eq!(result, Path::new("/base/foo/bar.ts"));
    }

    #[test]
    fn test_exists() {
        let mut vfs = FileSystem::new();
        vfs.add_file("/exists.ts", "").unwrap();

        assert!(vfs.exists("/exists.ts"));
        assert!(!vfs.exists("/missing.ts"));
    }

    #[test]
    fn test_exists_invalid_path() {
        let vfs = FileSystem::new();
        assert!(!vfs.exists("relative/path"));
    }

    #[test]
    fn test_list_dir() {
        let mut vfs = FileSystem::new();
        vfs.add_file("/mcp-tools/servers/test1.ts", "").unwrap();
        vfs.add_file("/mcp-tools/servers/test2.ts", "").unwrap();

        let entries = vfs.list_dir("/mcp-tools/servers").unwrap();
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn test_list_dir_empty() {
        let vfs = FileSystem::new();
        let entries = vfs.list_dir("/empty").unwrap();
        assert_eq!(entries.len(), 0);
    }

    #[test]
    fn test_list_dir_not_a_directory() {
        let mut vfs = FileSystem::new();
        vfs.add_file("/file.ts", "").unwrap();

        let result = vfs.list_dir("/file.ts");
        assert_matches!(result, Err(FilesError::NotADirectory { .. }));
    }

    #[test]
    fn test_list_dir_subdirectories() {
        let mut vfs = FileSystem::new();
        vfs.add_file("/mcp-tools/servers/test/file1.ts", "")
            .unwrap();
        vfs.add_file("/mcp-tools/servers/test/file2.ts", "")
            .unwrap();
        vfs.add_file("/mcp-tools/servers/other.ts", "").unwrap();

        let entries = vfs.list_dir("/mcp-tools/servers").unwrap();
        // Should include 'test' directory and 'other.ts' file
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn test_file_count() {
        let mut vfs = FileSystem::new();
        assert_eq!(vfs.file_count(), 0);

        vfs.add_file("/test1.ts", "").unwrap();
        assert_eq!(vfs.file_count(), 1);

        vfs.add_file("/test2.ts", "").unwrap();
        assert_eq!(vfs.file_count(), 2);
    }

    #[test]
    fn test_all_paths() {
        let mut vfs = FileSystem::new();
        vfs.add_file("/b.ts", "").unwrap();
        vfs.add_file("/a.ts", "").unwrap();

        let paths = vfs.all_paths();
        assert_eq!(paths.len(), 2);
        // Should be sorted
        assert_eq!(paths[0].as_str(), "/a.ts");
        assert_eq!(paths[1].as_str(), "/b.ts");
    }

    #[test]
    fn test_clear() {
        let mut vfs = FileSystem::new();
        vfs.add_file("/test1.ts", "").unwrap();
        vfs.add_file("/test2.ts", "").unwrap();
        assert_eq!(vfs.file_count(), 2);

        vfs.clear();
        assert_eq!(vfs.file_count(), 0);
    }

    #[test]
    fn test_replace_file() {
        let mut vfs = FileSystem::new();
        vfs.add_file("/test.ts", "original").unwrap();
        assert_eq!(vfs.read_file("/test.ts").unwrap(), "original");

        vfs.add_file("/test.ts", "updated").unwrap();
        assert_eq!(vfs.read_file("/test.ts").unwrap(), "updated");
        assert_eq!(vfs.file_count(), 1);
    }

    #[test]
    fn test_vfs_is_send_sync() {
        fn assert_send<T: Send>() {}
        fn assert_sync<T: Sync>() {}

        assert_send::<FileSystem>();
        assert_sync::<FileSystem>();
    }

    // Export tests
    #[test]
    fn test_export_single_file() {
        let temp = TempDir::new().unwrap();
        let vfs = FilesBuilder::new()
            .add_file("/test.ts", "export const VERSION = '1.0';")
            .build()
            .unwrap();

        vfs.export_to_filesystem(temp.path()).unwrap();

        let exported = temp.path().join("test.ts");
        assert!(exported.exists());
        assert_eq!(
            fs::read_to_string(exported).unwrap(),
            "export const VERSION = '1.0';"
        );
    }

    #[test]
    fn test_export_nested_files() {
        let temp = TempDir::new().unwrap();
        let vfs = FilesBuilder::new()
            .add_file("/tools/create.ts", "export function create() {}")
            .add_file("/tools/update.ts", "export function update() {}")
            .add_file("/manifest.json", "{}")
            .build()
            .unwrap();

        vfs.export_to_filesystem(temp.path()).unwrap();

        assert!(temp.path().join("tools/create.ts").exists());
        assert!(temp.path().join("tools/update.ts").exists());
        assert!(temp.path().join("manifest.json").exists());
    }

    #[test]
    fn test_export_overwrite() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("test.ts");

        // Write initial file
        fs::write(&path, "old content").unwrap();

        let vfs = FilesBuilder::new()
            .add_file("/test.ts", "new content")
            .build()
            .unwrap();

        vfs.export_to_filesystem(temp.path()).unwrap();

        assert_eq!(fs::read_to_string(path).unwrap(), "new content");
    }

    #[test]
    fn test_export_atomic_writes() {
        let temp = TempDir::new().unwrap();
        let vfs = FilesBuilder::new()
            .add_file("/test.ts", "atomic content")
            .build()
            .unwrap();

        let options = ExportOptions::default().with_atomic_writes(true);
        vfs.export_to_filesystem_with_options(temp.path(), &options)
            .unwrap();

        let path = temp.path().join("test.ts");
        assert!(path.exists());
        assert_eq!(fs::read_to_string(path).unwrap(), "atomic content");

        // Temp file should be cleaned up
        let temp_path = temp.path().join("test.tmp");
        assert!(!temp_path.exists());
    }

    #[test]
    fn test_export_non_atomic_writes() {
        let temp = TempDir::new().unwrap();
        let vfs = FilesBuilder::new()
            .add_file("/test.ts", "direct content")
            .build()
            .unwrap();

        let options = ExportOptions::default().with_atomic_writes(false);
        vfs.export_to_filesystem_with_options(temp.path(), &options)
            .unwrap();

        let path = temp.path().join("test.ts");
        assert_eq!(fs::read_to_string(path).unwrap(), "direct content");
    }

    #[test]
    fn test_export_invalid_base_path() {
        let vfs = FilesBuilder::new()
            .add_file("/test.ts", "")
            .build()
            .unwrap();

        let result = vfs.export_to_filesystem("/nonexistent/path/that/does/not/exist");
        assert!(result.is_err());
    }

    #[test]
    fn test_export_failure_leaves_existing_target_untouched() {
        let temp = TempDir::new().unwrap();
        let target = temp.path().join("out");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("keep.ts"), "keep").unwrap();

        // "/conflict/child.ts" forces "/conflict" to be created as a directory
        // in the staging tree, while "/conflict" is also added as a file —
        // writing it always fails (renaming a file onto an existing
        // directory), regardless of `HashMap` iteration order.
        let vfs = FilesBuilder::new()
            .add_file("/conflict", "file content")
            .add_file("/conflict/child.ts", "child content")
            .build()
            .unwrap();

        let result = vfs.export_to_filesystem(&target);
        assert!(result.is_err());

        // The previous export must be completely untouched by the failure.
        assert!(target.join("keep.ts").exists());
        assert_eq!(fs::read_to_string(target.join("keep.ts")).unwrap(), "keep");
        assert!(!target.join("conflict").exists());

        // Nothing but `target` itself should remain next to it — no orphaned
        // staging directory left behind by the failed export.
        let siblings: Vec<_> = fs::read_dir(temp.path())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.path() != target)
            .collect();
        assert!(siblings.is_empty(), "unexpected siblings: {siblings:?}");
    }

    #[test]
    fn test_swap_into_place_replaces_non_empty_target() {
        let temp = TempDir::new().unwrap();
        let target = temp.path().join("out");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("old.ts"), "old").unwrap();

        let staging = temp.path().join("staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("new.ts"), "new").unwrap();

        FileSystem::swap_into_place(&staging, &target, ReplacePolicy::Always).unwrap();

        assert!(target.join("new.ts").exists());
        assert!(!target.join("old.ts").exists());
        assert_eq!(fs::read_to_string(target.join("new.ts")).unwrap(), "new");
    }

    #[test]
    fn test_swap_into_place_rolls_back_on_publish_failure() {
        let temp = TempDir::new().unwrap();
        let target = temp.path().join("out");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("keep.ts"), "keep").unwrap();

        // A staging path that does not exist forces the publish rename to fail.
        let missing_staging = temp.path().join("does-not-exist-staging");

        let result = FileSystem::swap_into_place(&missing_staging, &target, ReplacePolicy::Always);
        assert!(result.is_err());

        // `target` must be restored to its exact prior state, not left missing.
        assert!(target.join("keep.ts").exists());
        assert_eq!(fs::read_to_string(target.join("keep.ts")).unwrap(), "keep");
    }

    #[test]
    fn test_sweep_stale_artifacts_removes_orphans_only() {
        let temp = TempDir::new().unwrap();
        let target = temp.path().join("out");

        let orphan_staging = temp.path().join(".out.staging-abc123");
        let orphan_stale = temp.path().join(".out.stale-999-1-1");
        let unrelated = temp.path().join("unrelated-dir");
        // A staging leftover belonging to a *different* target must survive:
        // sweeping for `out` must never touch a concurrent export of `other`.
        let other_target_staging = temp.path().join(".other.staging-abc123");
        fs::create_dir_all(&orphan_staging).unwrap();
        fs::create_dir_all(&orphan_stale).unwrap();
        fs::create_dir_all(&unrelated).unwrap();
        fs::create_dir_all(&other_target_staging).unwrap();

        // Bypass the production age gate (`Duration::ZERO`) to exercise the
        // name-matching logic in isolation, without backdating real mtimes.
        FileSystem::sweep_stale_artifacts_older_than(temp.path(), &target, Duration::ZERO);

        assert!(!orphan_staging.exists());
        assert!(!orphan_stale.exists());
        assert!(unrelated.exists());
        assert!(other_target_staging.exists());
    }

    #[test]
    fn test_export_does_not_sweep_recent_sibling_artifacts() {
        let temp = TempDir::new().unwrap();
        let target = temp.path().join("out");
        fs::create_dir_all(&target).unwrap();

        // Simulate a concurrent sibling export's in-flight staging
        // directory, built the same way `export_to_filesystem_with_options`
        // builds it (fresh via `tempfile`).
        let sibling_staging = tempfile::Builder::new()
            .prefix(&FileSystem::staging_prefix(&target))
            .tempdir_in(temp.path())
            .unwrap();
        let sibling_staging_path = sibling_staging.path().to_path_buf();

        // Simulate a concurrent sibling export's displaced backup, built the
        // same way `swap_into_place` builds it: an existing (decoy) target
        // renamed aside via `displace_existing_target`. Regression test for
        // issue #169: previously `sweep_stale_artifacts` matched purely by
        // name, so a real export through this same public entry point would
        // delete this sibling's staging and displaced directories out from
        // under it. `decoy_target` is fresh at test time, so this does not
        // itself exercise the S1 mtime-inheritance defect (a fresh target's
        // displaced copy would read young even without `touch_dir`) — that
        // is covered by `displace_existing_target_refreshes_displaced_mtime`
        // below. This test instead proves the sweep spares young siblings
        // through the full public `export_to_filesystem` path, not just the
        // private sweep helper.
        let decoy_target = temp.path().join("decoy-out");
        fs::create_dir_all(&decoy_target).unwrap();
        let sibling_displaced =
            FileSystem::displace_existing_target(&decoy_target, temp.path()).unwrap();

        let vfs = FilesBuilder::new()
            .add_file("/tool.ts", "export {}")
            .build()
            .unwrap();
        vfs.export_to_filesystem(&target).unwrap();

        assert!(
            sibling_staging_path.exists(),
            "too young to be a crash orphan"
        );
        assert!(
            sibling_displaced.exists(),
            "too young to be a crash orphan (mtime just refreshed)"
        );
        assert!(target.join("tool.ts").exists());
    }

    #[test]
    fn displace_existing_target_refreshes_displaced_mtime() {
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("out");
        fs::create_dir_all(&target).unwrap();
        let target_created_at = fs::metadata(&target).unwrap().modified().unwrap();

        // Give the filesystem's mtime clock room to move past `target`'s
        // creation time before it gets renamed aside, so the comparison
        // below can distinguish "displaced kept target's original mtime"
        // (issue #169's S1 gap: a rename alone does not reset mtime) from
        // "displaced's mtime was refreshed by `touch_dir`" (the fix).
        std::thread::sleep(Duration::from_millis(1100));

        let displaced = FileSystem::displace_existing_target(&target, tmp.path()).unwrap();
        let displaced_modified = fs::metadata(&displaced).unwrap().modified().unwrap();

        assert!(
            displaced_modified > target_created_at,
            "displaced's mtime must be refreshed around the rename, not inherited from target"
        );
    }

    #[test]
    fn displace_existing_target_refreshes_displaced_mtime_for_a_file() {
        // Regression test: `touch_dir`'s marker-file trick only works on a
        // directory `target`; before the fix it silently no-oped when
        // `target` was a plain file (a bare top-level file being displaced
        // by a same-named subdirectory), so the displaced file's mtime was
        // never refreshed and it would look stale-eligible immediately.
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("out");
        fs::write(&target, "not a directory").unwrap();
        let target_created_at = fs::metadata(&target).unwrap().modified().unwrap();

        std::thread::sleep(Duration::from_millis(1100));

        let displaced = FileSystem::displace_existing_target(&target, tmp.path()).unwrap();
        let displaced_modified = fs::metadata(&displaced).unwrap().modified().unwrap();

        assert!(
            displaced_modified > target_created_at,
            "displaced file's mtime must be refreshed around the rename, not inherited from target"
        );
    }

    #[test]
    fn sweep_stale_artifacts_skips_recent_orphans() {
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("out");

        let staging = tempfile::Builder::new()
            .prefix(&FileSystem::staging_prefix(&target))
            .tempdir_in(tmp.path())
            .unwrap();
        let staging_path = staging.path().to_path_buf();

        // Real production threshold: a just-created dir must never be swept.
        FileSystem::sweep_stale_artifacts(tmp.path(), &target);

        assert!(staging_path.exists(), "a fresh sibling must not be swept");
    }

    #[test]
    fn sweep_stale_artifacts_older_than_removes_aged_orphans() {
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("out");

        let staging = tempfile::Builder::new()
            .prefix(&FileSystem::staging_prefix(&target))
            .tempdir_in(tmp.path())
            .unwrap();
        let staging_path = staging.keep(); // disown so the assert below is meaningful

        FileSystem::sweep_stale_artifacts_older_than(tmp.path(), &target, Duration::ZERO);

        assert!(
            !staging_path.exists(),
            "an orphan past the age threshold must be swept"
        );
    }

    #[test]
    fn sweep_stale_artifacts_older_than_removes_a_displaced_file() {
        // Regression test: a displaced artifact left over from a bare-file/
        // subdirectory name collision is a plain file, not a directory.
        // `fs::remove_dir_all` always fails on a file, so before
        // `remove_artifact_best_effort` existed, this entry would never be
        // swept — a permanent per-collision leak.
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("out");

        let stale_file = tmp
            .path()
            .join(format!(".{}.stale-fake", FileSystem::target_stem(&target)));
        fs::write(&stale_file, "displaced file content").unwrap();

        FileSystem::sweep_stale_artifacts_older_than(tmp.path(), &target, Duration::ZERO);

        assert!(
            !stale_file.exists(),
            "a displaced file, not just a displaced directory, must be swept"
        );
    }

    #[test]
    fn test_export_to_nonexistent_target_directory() {
        let temp = TempDir::new().unwrap();
        let target = temp.path().join("fresh-output");

        let vfs = FilesBuilder::new()
            .add_file("/tools/create.ts", "export function create() {}")
            .build()
            .unwrap();

        assert!(!target.exists());
        vfs.export_to_filesystem(&target).unwrap();

        assert!(target.join("tools/create.ts").exists());

        // Nothing but `target` itself should remain next to it — no orphaned
        // staging directory left behind.
        let siblings: Vec<_> = fs::read_dir(temp.path())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.path() != target)
            .collect();
        assert!(siblings.is_empty(), "unexpected siblings: {siblings:?}");
    }

    // ── ExportOptions::with_confine_to / issue #311 defense-in-depth ──

    #[test]
    fn test_export_with_confine_to_allows_target_inside_base_dir() {
        let temp = TempDir::new().unwrap();
        let base_dir = temp.path().join("base");
        fs::create_dir_all(&base_dir).unwrap();
        let target = base_dir.join("server-a");

        let vfs = FilesBuilder::new()
            .add_file("/tool.ts", "export {}")
            .build()
            .unwrap();

        let options = ExportOptions::new().with_confine_to(&base_dir);
        vfs.export_to_filesystem_with_options(&target, &options)
            .unwrap();

        assert!(target.join("tool.ts").exists());
    }

    #[test]
    fn test_export_with_confine_to_rejects_target_outside_base_dir() {
        // Reproduces #311 at the `mcp-files` layer: a `target` whose parent
        // is not inside `base_dir` must be rejected rather than silently
        // written, even though the parent directory itself exists.
        let temp = TempDir::new().unwrap();
        let base_dir = temp.path().join("base");
        fs::create_dir_all(&base_dir).unwrap();
        let escaped_target = temp.path().join("escaped");

        let vfs = FilesBuilder::new()
            .add_file("/tool.ts", "export {}")
            .build()
            .unwrap();

        let options = ExportOptions::new().with_confine_to(&base_dir);
        let result = vfs.export_to_filesystem_with_options(&escaped_target, &options);

        assert!(result.is_err());
        assert_matches!(
            result.unwrap_err(),
            FilesError::PathEscapesBase { .. },
            "expected PathEscapesBase"
        );
        assert!(
            !escaped_target.exists(),
            "nothing should be written outside base_dir"
        );
    }

    #[test]
    fn test_export_with_confine_to_reports_io_error_not_path_escapes_base_when_base_dir_missing() {
        // Regression test for #311 review S3: a `base_dir` that fails to
        // canonicalize (e.g. it does not exist — a caller bug, not an
        // attempted escape) must surface as `FilesError::IoError`, not be
        // misclassified as `PathEscapesBase`.
        let temp = TempDir::new().unwrap();
        let base_dir = temp.path().join("does-not-exist");
        let target = temp.path().join("target");

        let vfs = FilesBuilder::new()
            .add_file("/tool.ts", "export {}")
            .build()
            .unwrap();

        let options = ExportOptions::new().with_confine_to(&base_dir);
        let result = vfs.export_to_filesystem_with_options(&target, &options);

        match result.unwrap_err() {
            FilesError::IoError { path, .. } => {
                assert_eq!(path, base_dir.display().to_string());
            }
            other => panic!("expected IoError attributed to base_dir, got {other:?}"),
        }
        assert!(!target.exists());
    }

    #[test]
    fn test_export_without_confine_to_is_unaffected() {
        // Default options (no confinement configured) preserve prior
        // behavior: any target with an existing parent is accepted.
        let temp = TempDir::new().unwrap();
        let target = temp.path().join("anywhere");

        let vfs = FilesBuilder::new()
            .add_file("/tool.ts", "export {}")
            .build()
            .unwrap();

        vfs.export_to_filesystem_with_options(&target, &ExportOptions::default())
            .unwrap();

        assert!(target.join("tool.ts").exists());
    }

    #[test]
    fn test_publish_staged_export_cleans_up_staging_on_failure() {
        let temp = TempDir::new().unwrap();
        let staging = TempDir::new_in(temp.path()).unwrap();
        fs::write(staging.path().join("file.ts"), "content").unwrap();
        let staging_path = staging.path().to_path_buf();

        // Target's parent does not exist, so the publish rename fails.
        let target = temp.path().join("missing-parent").join("out");

        let result = FileSystem::publish_staged_export(staging, &target, ReplacePolicy::Always);
        assert!(result.is_err());

        // The now-disowned staging directory must be cleaned up, not leaked.
        assert!(!staging_path.exists());
    }

    #[test]
    fn test_export_many_files() {
        let temp = TempDir::new().unwrap();
        let mut builder = FilesBuilder::new();

        // Add 30 files (GitHub server typical case)
        for i in 0..30 {
            builder = builder.add_file(
                format!("/tools/tool{i}.ts"),
                format!("export function tool{i}() {{}}"),
            );
        }

        let vfs = builder.build().unwrap();
        vfs.export_to_filesystem(temp.path()).unwrap();

        // Verify all files exist
        for i in 0..30 {
            assert!(temp.path().join(format!("tools/tool{i}.ts")).exists());
        }
    }

    #[test]
    fn test_export_deep_nesting() {
        let temp = TempDir::new().unwrap();
        let vfs = FilesBuilder::new()
            .add_file("/a/b/c/d/e/deep.ts", "export {}")
            .build()
            .unwrap();

        vfs.export_to_filesystem(temp.path()).unwrap();

        assert!(temp.path().join("a/b/c/d/e/deep.ts").exists());
    }

    #[test]
    #[cfg(feature = "parallel")]
    fn test_export_parallel() {
        let temp = TempDir::new().unwrap();
        let mut builder = FilesBuilder::new();

        for i in 0..100 {
            builder = builder.add_file(format!("/file{i}.ts"), format!("export const N = {i};"));
        }

        let vfs = builder.build().unwrap();
        vfs.export_to_filesystem_parallel(temp.path()).unwrap();

        // Verify all files exist
        for i in 0..100 {
            let path = temp.path().join(format!("file{i}.ts"));
            assert!(path.exists());
        }
    }

    #[test]
    #[cfg(feature = "parallel")]
    fn test_export_parallel_failure_leaves_existing_target_untouched() {
        // Direct-entry-point counterpart to
        // `test_export_failure_leaves_existing_target_untouched`: exercises the
        // same staging-write failure through `export_to_filesystem_parallel`
        // itself, rather than only through the shared helpers it delegates to.
        let temp = TempDir::new().unwrap();
        let target = temp.path().join("out");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("keep.ts"), "keep").unwrap();

        let vfs = FilesBuilder::new()
            .add_file("/conflict", "file content")
            .add_file("/conflict/child.ts", "child content")
            .build()
            .unwrap();

        let result = vfs.export_to_filesystem_parallel(&target);
        assert!(result.is_err());

        // The previous export must be completely untouched by the failure.
        assert!(target.join("keep.ts").exists());
        assert_eq!(fs::read_to_string(target.join("keep.ts")).unwrap(), "keep");
        assert!(!target.join("conflict").exists());

        // No orphaned staging directory left behind by the failed export.
        let siblings: Vec<_> = fs::read_dir(temp.path())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.path() != target)
            .collect();
        assert!(siblings.is_empty(), "unexpected siblings: {siblings:?}");
    }

    #[test]
    fn test_export_options_default() {
        let options = ExportOptions::default();
        assert!(options.atomic);
    }

    #[test]
    fn test_export_options_builder() {
        let options = ExportOptions::new().with_atomic_writes(false);

        assert!(!options.atomic);
    }

    // ── Resource-exhaustion bounds (issue #198) ──────────────────────────────

    #[test]
    fn test_export_rejects_too_many_files() {
        let temp = TempDir::new().unwrap();
        let mut builder = FilesBuilder::new();
        for i in 0..=MAX_EXPORT_FILES {
            builder = builder.add_file(format!("/tool{i}.ts"), "export {}");
        }
        let vfs = builder.build().unwrap();

        let result = vfs.export_to_filesystem(temp.path());

        assert_matches!(
            result,
            Err(FilesError::ResourceLimitExceeded {
                resource: FilesResourceKind::ExportFileCount,
                ..
            }),
            "expected ResourceLimitExceeded{{resource: ExportFileCount}}, got: {result:?}"
        );
    }

    #[test]
    fn test_export_accepts_max_file_count() {
        let temp = TempDir::new().unwrap();
        let mut builder = FilesBuilder::new();
        for i in 0..MAX_EXPORT_FILES {
            builder = builder.add_file(format!("/tool{i}.ts"), "export {}");
        }
        let vfs = builder.build().unwrap();

        assert!(vfs.export_to_filesystem(temp.path()).is_ok());
    }

    #[test]
    fn test_export_rejects_oversized_total_bytes() {
        let temp = TempDir::new().unwrap();
        let vfs = FilesBuilder::new()
            .add_file("/big.ts", "a".repeat(MAX_EXPORT_BYTES + 1))
            .build()
            .unwrap();

        let result = vfs.export_to_filesystem(temp.path());

        assert_matches!(
            result,
            Err(FilesError::ResourceLimitExceeded {
                resource: FilesResourceKind::ExportTotalSize,
                ..
            }),
            "expected ResourceLimitExceeded{{resource: ExportTotalSize}}, got: {result:?}"
        );
    }

    #[test]
    fn test_export_accepts_total_bytes_at_exact_max() {
        let temp = TempDir::new().unwrap();
        let vfs = FilesBuilder::new()
            .add_file("/big.ts", "a".repeat(MAX_EXPORT_BYTES))
            .build()
            .unwrap();

        assert!(vfs.export_to_filesystem(temp.path()).is_ok());
    }

    #[test]
    #[cfg(feature = "parallel")]
    fn test_export_parallel_rejects_too_many_files() {
        let temp = TempDir::new().unwrap();
        let mut builder = FilesBuilder::new();
        for i in 0..=MAX_EXPORT_FILES {
            builder = builder.add_file(format!("/tool{i}.ts"), "export {}");
        }
        let vfs = builder.build().unwrap();

        let result = vfs.export_to_filesystem_parallel(temp.path());

        assert!(result.is_err());
        assert!(result.unwrap_err().is_resource_limit_exceeded());
    }

    /// A symlink pre-planted at the predictable `path.tmp` staging path must not be followed by
    /// `write_file_atomic`'s temp-file write (issue #504) — the write must fail rather than land
    /// on whatever the symlink points at.
    #[test]
    #[cfg(unix)]
    fn test_write_file_atomic_rejects_a_symlink_planted_at_the_tmp_path() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("real.ts");

        let target_path = base.path().join("tool.ts");
        let tmp_path = target_path.with_added_extension("tmp");
        std::os::unix::fs::symlink(&outside_file, &tmp_path).unwrap();

        let result = write_file_atomic(&target_path, "attacker-controlled");

        assert!(result.is_err());
        assert!(!outside_file.exists());
    }

    /// A staged write must reject a symlink planted at the target itself (issue #506).
    #[test]
    #[cfg(unix)]
    fn test_write_staged_file_rejects_a_symlink_planted_at_the_target() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("real.ts");
        std::fs::write(&outside_file, "original").unwrap();

        let target_path = base.path().join("tool.ts");
        std::os::unix::fs::symlink(&outside_file, &target_path).unwrap();

        let result = write_staged_file(&target_path, "attacker-controlled", &ExportOptions::new());

        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(&outside_file).unwrap(), "original");
    }

    #[test]
    fn test_write_staged_file_overwrites_regular_file() {
        let base = TempDir::new().unwrap();
        let target_path = base.path().join("tool.ts");
        std::fs::write(&target_path, "old content that is longer").unwrap();

        write_staged_file(&target_path, "new", &ExportOptions::new()).unwrap();

        assert_eq!(std::fs::read_to_string(&target_path).unwrap(), "new");
    }

    #[test]
    fn restore_displaced_moves_the_previous_directory_back() {
        let temp = TempDir::new().unwrap();
        let displaced = temp.path().join(".github.stale-1");
        let target = temp.path().join("github");
        fs::create_dir(&displaced).unwrap();

        let error = FileSystem::restore_displaced(&displaced, &target, io::Error::other("publish"));

        assert_matches!(error, FilesError::IoError { .. });
        assert!(target.is_dir());
        assert!(!displaced.exists());
    }

    #[test]
    fn restore_displaced_reports_where_the_previous_directory_is_when_rollback_fails() {
        let temp = TempDir::new().unwrap();
        let displaced = temp.path().join(".github.stale-1");
        let target = temp.path().join("github");
        fs::create_dir(&displaced).unwrap();
        // A directory rename cannot replace a non-empty directory.
        fs::create_dir(&target).unwrap();
        fs::write(target.join("occupied"), "").unwrap();

        let error = FileSystem::restore_displaced(&displaced, &target, io::Error::other("publish"));

        assert_matches!(&error, FilesError::RollbackFailed { .. });
        assert!(error.to_string().contains(".github.stale-1"), "{error}");
        assert!(std::error::Error::source(&error).is_some());
        assert!(displaced.is_dir());
    }

    fn package_export(target: &Path) -> Result<()> {
        FilesBuilder::new()
            .add_file("/index.ts", "export {}")
            .build()?
            .export_to_filesystem_with_options(
                target,
                &ExportOptions::new().with_replace_policy(ReplacePolicy::GeneratedPackageOnly),
            )
    }

    fn unreadable_sidecars() -> [String; 2] {
        [
            r#"{"schema_version":1}"#.to_string(),
            "x".repeat(2 * 1024 * 1024),
        ]
    }

    #[test]
    fn generated_package_only_accepts_a_sidecar_of_another_schema_or_over_the_size_limit() {
        for sidecar in unreadable_sidecars() {
            let temp = TempDir::new().unwrap();
            let target = temp.path().join("server");
            fs::create_dir_all(target.join("_runtime")).unwrap();
            fs::write(target.join("_runtime/mcp-bridge.ts"), "").unwrap();
            fs::write(target.join("_meta.json"), sidecar).unwrap();

            package_export(&target).unwrap();

            assert!(target.join("index.ts").is_file());
        }
    }

    #[test]
    fn generated_package_only_refuses_such_a_sidecar_without_the_runtime_bridge() {
        for sidecar in unreadable_sidecars() {
            let temp = TempDir::new().unwrap();
            let target = temp.path().join("server");
            fs::create_dir(&target).unwrap();
            fs::write(target.join("_meta.json"), sidecar).unwrap();

            assert_matches!(
                package_export(&target),
                Err(FilesError::NotAGeneratedPackage { .. })
            );
            assert!(target.join("_meta.json").is_file());
        }
    }

    #[test]
    fn generated_package_only_accepts_a_missing_target() {
        let temp = TempDir::new().unwrap();
        let target = temp.path().join("server");

        ReplacePolicy::GeneratedPackageOnly.check(&target).unwrap();
        package_export(&target).unwrap();

        assert!(target.join("index.ts").is_file());
    }

    #[test]
    fn generated_package_only_refuses_an_unrelated_sidecar_and_leaves_no_staging() {
        let temp = TempDir::new().unwrap();
        let target = temp.path().join("server");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("_meta.json"), r#"{"title":"notes"}"#).unwrap();

        assert_matches!(
            package_export(&target),
            Err(FilesError::NotAGeneratedPackage { .. })
        );
        assert!(target.join("_meta.json").is_file());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }

    #[test]
    #[cfg(unix)]
    fn generated_package_only_refuses_a_symlink_to_a_foreign_directory() {
        let temp = TempDir::new().unwrap();
        let foreign = temp.path().join("foreign");
        let target = temp.path().join("server");
        fs::create_dir(&foreign).unwrap();
        fs::write(foreign.join("keep"), "").unwrap();
        std::os::unix::fs::symlink(&foreign, &target).unwrap();

        assert_matches!(
            package_export(&target),
            Err(FilesError::NotAGeneratedPackage { .. })
        );
        assert!(target.is_symlink());
    }

    #[test]
    fn export_without_syncs_publishes_every_file() {
        let temp = TempDir::new().unwrap();
        let target = temp.path().join("out");
        let vfs = FilesBuilder::new()
            .add_file("/a.ts", "a")
            .add_file("/nested/b.ts", "b")
            .build()
            .unwrap();

        vfs.export_to_filesystem_with_options(
            &target,
            &ExportOptions::new().with_atomic_writes(false),
        )
        .unwrap();

        assert_eq!(fs::read_to_string(target.join("nested/b.ts")).unwrap(), "b");
        assert!(!target.join("a.ts.tmp").exists());
    }

    /// A symlink planted at the predictable `.mtime-touch-{pid}` marker path must not be
    /// followed, so the file it points at is not truncated (issue #505).
    #[test]
    #[cfg(unix)]
    fn test_touch_dir_does_not_follow_a_symlink_planted_at_the_marker_path() {
        let dir = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("victim.txt");
        std::fs::write(&outside_file, "precious").unwrap();

        let marker = dir
            .path()
            .join(format!(".mtime-touch-{}", std::process::id()));
        std::os::unix::fs::symlink(&outside_file, &marker).unwrap();

        FileSystem::touch_dir(dir.path());

        assert_eq!(std::fs::read_to_string(&outside_file).unwrap(), "precious");
    }

    /// A hardlink planted at the marker path must not be truncated either (issue #505).
    #[test]
    #[cfg(unix)]
    fn test_touch_dir_does_not_truncate_a_hardlink_planted_at_the_marker_path() {
        let dir = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("victim.txt");
        std::fs::write(&outside_file, "precious").unwrap();

        let marker = dir
            .path()
            .join(format!(".mtime-touch-{}", std::process::id()));
        std::fs::hard_link(&outside_file, &marker).unwrap();

        FileSystem::touch_dir(dir.path());

        assert_eq!(std::fs::read_to_string(&outside_file).unwrap(), "precious");
        assert!(!marker.exists());
    }
}
