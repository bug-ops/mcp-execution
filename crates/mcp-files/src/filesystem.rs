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
//! Exports of one target take no lock: a publish that another export gets in the way of is tried
//! again, a bounded number of times, and the target ends up as the complete package of the export
//! published last.
//!
//! The export holds the parent of its target ([`DirTarget`]) and stages, writes and publishes
//! relative to it: a directory on the way that is exchanged for a link during the export does not
//! redirect a written file. [`FileSystem::export_to_target`] states what still goes by path.
//!
//! Whatever is at the target path is replaced wholesale. A caller whose target
//! is chosen by a user restricts that with [`ReplacePolicy`].
//!
//! # Performance Optimizations
//!
//! 1. **One directory chain at a time**: files are written grouped by directory, so the open
//!    handles are bounded by the depth of the tree
//! 2. **Parallel Writes**: Uses rayon to write the files of one directory in parallel (opt-in)
//! 3. **One full flush per export**: each staged file gets a plain sync, and one
//!    full sync runs before the staged directory is published
//! 4. **Held directories**: each directory is opened once, and files are written relative to it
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
use mcp_execution_core::{
    ConfinementError, DirTarget, EntryKind, EntryName, FileTarget, HeldDir, contains_parent_dir,
};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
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

/// The most directories below the export target that a file may lie in. Each level holds a handle
/// and a stack frame while the export is written (#935).
const MAX_EXPORT_DEPTH: usize = 64;

/// How often a publish is tried while other exports of the same target get in its way (#933), about
/// 6 s of pauses in all. 20 ran out on Windows, where an open handle below a directory also refuses
/// its rename.
const PUBLISH_ATTEMPTS: u32 = 200;

/// The refused looks in a row after which [`ReplacePolicy::check`] refuses.
const REFUSED_LOOKS: u32 = 3;

/// The most looks [`ReplacePolicy::check`] takes at a target that keeps changing.
const MAX_LOOKS: u32 = 20;

/// The pause between two looks of [`ReplacePolicy::check`].
const LOOK_INTERVAL: Duration = Duration::from_millis(5);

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
    /// packages. It writes files sequentially, directory by directory.
    ///
    /// # Performance
    ///
    /// Target: <50ms for 30 files (GitHub server typical case)
    ///
    /// Optimizations:
    /// - Each directory is created and opened once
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
    /// The files are written only into a staging directory opened from the held parent, and the
    /// publish and rollback renames happen in that parent. A target whose parent was walked with
    /// [`resolve_confined_segment`](mcp_execution_core::resolve_confined_segment) therefore
    /// receives nothing outside its base, whatever happens to the paths after the walk.
    ///
    /// Four steps still go by path, so an exchange of the parent or of an ancestor of it for a
    /// link during the call does reach them: the sweep of old leftovers may delete
    /// `.{name}.staging-*` and `.{name}.stale-*` entries in the link's target, the staging
    /// directory is first made (and, on failure, removed) there, the replaced directory is removed
    /// by path, and the [`ReplacePolicy`] inspects another directory than the one displaced.
    /// [`ExportOptions::with_confine_to`] is a check of the parent's path, made after the
    /// parent was opened; the staging directory is created in the checked directory and opened
    /// from the held one, so a check that passed applies to the directory written to.
    ///
    /// On Windows nobody may hold the target directory or anything below it, or the publish fails.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::export_to_filesystem_with_options`]. On error the previous
    /// target is in place or another export has replaced it, or the error is
    /// [`FilesError::RollbackFailed`].
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::DirTarget;
    /// use mcp_execution_files::{ExportOptions, FilesBuilder};
    ///
    /// let temp = tempfile::TempDir::new()?;
    /// let target = DirTarget::at(&temp.path().join("github"))?;
    /// let vfs = FilesBuilder::new().add_file("/index.ts", "export {}").build()?;
    ///
    /// vfs.export_to_target(&target, &ExportOptions::default())?;
    ///
    /// assert!(target.path().join("index.ts").is_file());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn export_to_target(&self, target: &DirTarget, options: &ExportOptions) -> Result<()> {
        self.check_export_bounds()?;
        let staging = Staging::create(
            target,
            options.confine_to.as_deref(),
            options.replace_policy,
        )?;
        self.write_staged_files(&staging.dir, options, write_in_order)?;
        staging.publish(options.replace_policy)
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
    /// Concurrent exports of the *same* `base_path`, from one process or several, are not locked
    /// against each other. A publish that another one gets in the way of is repeated, up to 200
    /// attempts with about 6 s of pauses, and the target is the package of the one
    /// published last. A handful of concurrent exports all succeed within that bound; one that
    /// is kept out for longer still fails with
    /// [`FilesError::IoError`], leaving another's complete package. Files that are no generated
    /// package supersede nothing, so such a failure can then be [`FilesError::RollbackFailed`]
    /// and leave siblings of the target behind. A reader can see the target
    /// absent for a moment. Concurrent exports of different targets sharing a parent directory
    /// are safe.
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - A file lies more than 64 directories below `base_path`, or the files exceed
    ///   [`MAX_EXPORT_FILES`] or [`MAX_EXPORT_BYTES`]
    ///   ([`FilesError::ResourceLimitExceeded`]); nothing is created then
    /// - The parent directory of `base_path` does not exist
    /// - `base_path` ends in a separator or `/.` and a file or a link is there
    /// - The staging directory cannot be created or held
    /// - I/O operations fail during directory creation, file writing, or the
    ///   final publish step
    /// - [`ExportOptions::with_replace_policy`] does not allow replacing what
    ///   is at `base_path`
    /// - The previous directory could not be restored after a failed publish
    ///   ([`FilesError::RollbackFailed`]), or an entry the policy refused only after it was moved
    ///   aside could not be returned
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
        self.export_to_target(&open_target(base_path.as_ref())?, options)
    }

    /// Exports VFS contents using parallel writes (requires 'parallel' feature).
    ///
    /// The files of one directory are written in parallel, the directories one after another, so
    /// a tree with few files per directory gains little or nothing. Write order is not preserved.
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
    /// - A file lies more than 64 directories below `base_path`, or the files exceed
    ///   [`MAX_EXPORT_FILES`] or [`MAX_EXPORT_BYTES`]
    ///   ([`FilesError::ResourceLimitExceeded`]); nothing is created then
    /// - The parent directory of `base_path` does not exist
    /// - `base_path` ends in a separator or `/.` and a file or a link is there
    /// - The staging directory cannot be created or held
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
        self.check_export_bounds()?;

        let target = open_target(base_path.as_ref())?;
        let options = ExportOptions::default();
        let staging = Staging::create(&target, None, options.replace_policy)?;
        self.write_staged_files(&staging.dir, &options, write_in_parallel)?;
        staging.publish(options.replace_policy)
    }

    /// Returns the canonical form of `parent`, an export target's parent directory, after
    /// verifying that it is inside the canonical form of `base_dir`.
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
    fn verify_confinement(parent: &Path, base_dir: &Path) -> Result<PathBuf> {
        let canonical_base = base_dir
            .canonicalize()
            .map_err(|source| io_error(base_dir, source))?;
        let canonical_parent = parent
            .canonicalize()
            .map_err(|source| io_error(parent, source))?;

        canonical_parent
            .starts_with(&canonical_base)
            .ok_or_else(|| FilesError::PathEscapesBase {
                path: canonical_parent.display().to_string(),
                base: canonical_base.display().to_string(),
            })?;
        Ok(canonical_parent)
    }

    /// Rejects an export whose file count, total byte size or directory depth exceeds its bound
    /// (denial-of-service protection, CWE-400), before any directory is created or file
    /// written.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::ResourceLimitExceeded`] if [`Self::file_count`] exceeds
    /// [`MAX_EXPORT_FILES`], the combined byte size of every file's content exceeds
    /// [`MAX_EXPORT_BYTES`], or a file lies more than [`MAX_EXPORT_DEPTH`] directories below the
    /// export target.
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

        // A VFS path starts with '/', so it has one separator more than directories.
        let depth = self
            .files
            .keys()
            .map(|path| path.as_str().matches('/').count().saturating_sub(1))
            .max()
            .unwrap_or(0);
        if depth > MAX_EXPORT_DEPTH {
            return Err(FilesError::ResourceLimitExceeded {
                resource: FilesResourceKind::ExportDepth,
                actual: depth,
                limit: MAX_EXPORT_DEPTH,
            });
        }

        Ok(())
    }

    /// The files by the directory that holds each, in the order of the paths, so that everything
    /// below a directory follows it.
    fn files_by_directory(&self) -> Result<BTreeMap<PathBuf, Vec<StagedFile<'_>>>> {
        let mut directories: BTreeMap<PathBuf, Vec<StagedFile<'_>>> = BTreeMap::new();
        for (vfs_path, file) in self.files() {
            let relative = Self::vfs_to_disk_path(vfs_path.as_str(), Path::new(""))?;
            let name = relative
                .file_name()
                .and_then(|name| EntryName::new(name).ok())
                .ok_or_else(|| invalid_component(vfs_path.as_str()))?;
            let directory = relative.parent().unwrap_or_else(|| Path::new(""));
            directories
                .entry(directory.to_path_buf())
                .or_default()
                .push((name, file.content()));
        }
        Ok(directories)
    }

    /// Writes all files below the held staging directory, holding one chain of directories at a
    /// time.
    fn write_staged_files(
        &self,
        staging: &HeldDir,
        options: &ExportOptions,
        write_directory: WriteDirectory,
    ) -> Result<()> {
        let mut chain: Vec<(EntryName, HeldDir)> = Vec::new();
        let mut last_written = None;

        for (directory, files) in self.files_by_directory()? {
            let names = directory
                .components()
                .filter(|component| *component != Component::CurDir)
                .map(|component| {
                    EntryName::new(component.as_os_str())
                        .map_err(|_| invalid_component(&directory.to_string_lossy()))
                })
                .collect::<Result<Vec<_>>>()?;
            let shared = chain
                .iter()
                .zip(&names)
                .take_while(|((held, _), name)| held == *name)
                .count();
            chain.truncate(shared);

            for name in names.into_iter().skip(shared) {
                let parent = chain.last().map_or(staging, |(_, dir)| dir);
                let child = parent.obtain_dir(&name).map_err(|error| {
                    confinement_error(&parent.path().join(name.as_os_str()), error)
                })?;
                chain.push((name, child));
            }

            let dir = chain.last().map_or(staging, |(_, dir)| dir);
            last_written = write_directory(dir, &files, options)?.or(last_written);
        }

        flush_staged_export(last_written.as_ref(), staging.path(), options)
    }

    /// Replaces `target` with the `staged` directory, which the parent of the target holds under
    /// `staged_name`.
    ///
    /// A directory rename cannot replace a non-empty destination on any
    /// platform this crate supports, so an existing `target` is first moved
    /// aside to a unique sibling name, the staged directory is renamed into
    /// `target`, and only then is the displaced directory removed. An existing
    /// `target` is checked against `policy` immediately before it is moved, and what was moved is
    /// checked again: a directory that arrived in between and is refused goes back to `target` or,
    /// when that is taken by then, is kept under a `.kept-*` sibling that no sweep removes, and the
    /// error is [`FilesError::RollbackFailed`], which names it (#942).
    ///
    /// Nothing locks out other exports of the same `target`. A step that one of them got in the
    /// way of is tried again, up to [`PUBLISH_ATTEMPTS`] times, with the same held directory.
    ///
    /// If nothing gets published, the previous directory is moved back, also over an empty one,
    /// unless a generated package is at `target` by then, which supersedes it: nothing else does,
    /// whatever `policy` accepts. When it can neither be moved back nor is superseded, the
    /// function returns [`FilesError::RollbackFailed`], which names the sibling that still holds
    /// it; every other error leaves `target` as it was or as another export made it. Anything
    /// else moved aside during a failed publish that nothing replaced stays in its sibling.
    ///
    /// A process that is killed (e.g. `SIGKILL`) between the two renames also
    /// leaves `target` absent, with the previous export at a `.stale-*`
    /// sibling until [`FileSystem::sweep_stale_artifacts`] reclaims it on a
    /// later export. That failure mode is louder (a missing directory) than
    /// the silent broken-import bug this replaces.
    fn swap_into_place(
        staged: HeldDir,
        staged_name: &EntryName,
        target: &DirTarget,
        policy: ReplacePolicy,
    ) -> Result<()> {
        Publication {
            target,
            staged_name,
            policy,
            moved_aside: Vec::new(),
            observe: |_| {},
        }
        .run(staged)
    }

    /// Moves an existing `target` aside to a unique sibling name so the staged
    /// directory can be renamed into `target`'s place, returning that name.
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
    fn displace_existing_target(target: &DirTarget) -> io::Result<EntryName> {
        let path = target.path();
        let displaced = EntryName::new(Self::unique_sibling_name(&path, Aside::Stale).as_os_str())
            .map_err(io::Error::other)?;

        Self::touch_dir(&path);

        target.dir().rename(target.name(), &displaced)?;

        Ok(displaced)
    }

    /// Best-effort refresh of the modification time of `path`, a directory or, after
    /// [`crate::builder::FilesBuilder::build_and_export`] put a bare file where a directory goes, a
    /// file.
    ///
    /// A link is not followed and nothing is opened for writing or created (issue #505). Failure
    /// is ignored, as in [`Self::sweep_stale_artifacts`].
    #[cfg(unix)]
    fn touch_dir(path: &Path) {
        use rustix::fs::{AtFlags, CWD, Timespec, Timestamps, UTIME_NOW, utimensat};

        // "Now" for both times needs write access only; an explicit time needs ownership.
        let now = Timespec {
            tv_sec: 0,
            tv_nsec: UTIME_NOW,
        };
        let times = Timestamps {
            last_access: now,
            last_modification: now,
        };
        let _ = utimensat(CWD, path, &times, AtFlags::SYMLINK_NOFOLLOW);
    }

    #[cfg(not(unix))]
    fn touch_dir(path: &Path) {
        let times = fs::FileTimes::new().set_modified(SystemTime::now());
        let _ = fs::set_times_nofollow(path, times);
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

    /// Generates a unique sibling file name for what was moved away from `target`.
    fn unique_sibling_name(target: &Path, aside: Aside) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);

        let stem = Self::target_stem(target);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);

        let label = match aside {
            Aside::Stale => "stale",
            Aside::Kept => "kept",
            Aside::Trash => "trash",
        };
        PathBuf::from(format!(
            ".{stem}.{label}-{}-{nanos}-{seq}",
            std::process::id()
        ))
    }

    /// Removes what a previous export of the *same* `target` left next to it when it was killed
    /// before it could clean up after itself (`TempDir::drop` and the rollback in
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
    /// export. The age alone proves nothing about an entry moved aside: it may be one another
    /// export has yet to judge, with the old mtime it arrived with. A `.stale-*` entry is
    /// therefore deleted only as far as `policy` allows (see [`Self::delete_aside`]).
    fn sweep_stale_artifacts(parent: &Path, target: &Path, policy: ReplacePolicy) {
        Self::sweep_stale_artifacts_older_than(parent, target, policy, STALE_ARTIFACT_MIN_AGE);
    }

    /// Inner implementation of [`Self::sweep_stale_artifacts`], parameterized
    /// over the age threshold so tests can exercise the sweep logic without
    /// backdating real file mtimes (pass [`Duration::ZERO`] to sweep
    /// unconditionally).
    fn sweep_stale_artifacts_older_than(
        parent: &Path,
        target: &Path,
        policy: ReplacePolicy,
        min_age: Duration,
    ) {
        let stem = Self::target_stem(target);
        let staging_prefix = Self::staging_prefix(target);
        let stale_prefix = format!(".{stem}.stale-");
        let trash_prefix = format!(".{stem}.trash-");

        let Ok(entries) = fs::read_dir(parent) else {
            return;
        };

        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            let moved_aside = name.starts_with(&stale_prefix);
            // Made by an export, or judged by one before it got the name.
            let disposable = name.starts_with(&staging_prefix) || name.starts_with(&trash_prefix);
            if !moved_aside && !disposable {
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

            if !old_enough {
                continue;
            }
            if moved_aside {
                Self::delete_aside(&entry.path(), target, policy);
            } else {
                Self::remove_artifact_best_effort(&entry.path());
            }
        }
    }

    /// Deletes what was moved away from `target` to `path`, as far as `policy` lets it be
    /// replaced. It is judged here, however it was judged before: a refused entry stays (#942).
    fn delete_aside(path: &Path, target: &Path, policy: ReplacePolicy) {
        match policy {
            ReplacePolicy::Always => Self::remove_tree(path, target),
            ReplacePolicy::GeneratedPackageOnly => {
                if let Ok(occupant) = judge_aside(path) {
                    Self::remove_judged(path, target, occupant);
                }
            }
        }
    }

    /// Removes the entry at `path` that was judged to be `occupant`.
    fn remove_judged(path: &Path, target: &Path, occupant: Occupant) {
        match occupant {
            // Not recursive, it may have been filled since. A linked directory loses only the link.
            Occupant::EmptyDir => {
                if fs::remove_dir(path).is_err() && path.is_symlink() {
                    let _ = fs::remove_file(path);
                }
            }
            Occupant::Package => Self::remove_tree(path, target),
            Occupant::Absent => {}
        }
    }

    /// Removes a tree that may be deleted. It is renamed first: removed in part it no longer looks
    /// like a package, and only the name then tells a later sweep to finish the removal.
    fn remove_tree(path: &Path, target: &Path) {
        let trash = path.with_file_name(Self::unique_sibling_name(target, Aside::Trash));
        if fs::rename(path, &trash).is_ok() {
            Self::remove_artifact_best_effort(&trash);
        } else {
            Self::remove_artifact_best_effort(path);
        }
    }

    /// Best-effort removal of a displaced or stale artifact, which is
    /// usually a directory (a previous export's published output) but can
    /// also be a plain file — e.g. after
    /// [`crate::builder::FilesBuilder::build_and_export`] displaces a bare
    /// top-level file to make way for a same-named subdirectory.
    /// `fs::remove_dir_all` always fails with `NotADirectory` on a plain
    /// file, so this falls back to [`fs::remove_file`] when that happens.
    /// Used by [`Self::remove_tree`] and by the sweep for what exports made themselves, so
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

/// The sibling name an entry moved away from a target gets.
#[derive(Debug, Clone, Copy)]
enum Aside {
    /// Moved away from the target: deleted after a publish, or by the sweep of a later export,
    /// if the replace policy of that export allows it.
    Stale,
    /// Refused by the replace policy and not returned to the target: nothing deletes it.
    Kept,
    /// Cleared for deletion and being removed.
    Trash,
}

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
    /// Exports may rename `target` while it is inspected, so a refusal stands only after three
    /// looks in a row that found the same entry before and after (on Windows: three refused
    /// looks), and a `target` that disappears during a look is looked at again. A genuine refusal
    /// therefore blocks for about 10 ms.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::NotAGeneratedPackage`] if the policy does not
    /// allow replacing `target`, and [`FilesError::IoError`] if `target`
    /// cannot be inspected. A `target` that is still being exchanged after 20 looks is an
    /// [`FilesError::IoError`] of the kind [`std::io::ErrorKind::ResourceBusy`].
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
        match self {
            Self::Always => Ok(()),
            Self::GeneratedPackageOnly => judge(target.as_ref()).map(drop),
        }
    }
}

/// What a publish may replace at a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Occupant {
    Absent,
    EmptyDir,
    /// A generated package in a directory that is not empty. Only this can be another export's
    /// work, and so supersede a previous one.
    Package,
}

/// What one look at a path found.
enum Look {
    Accepted(Occupant),
    /// The same entry was there before and after the look, and it is no [`Occupant`].
    Refused(FilesError),
    /// The entry was exchanged during the look, which therefore proves nothing.
    Changed,
}

/// Judges `target` as [`ReplacePolicy::GeneratedPackageOnly`] does: an `Ok` is what it accepts.
/// A publish asks it under every policy what it may drop.
fn judge(target: &Path) -> Result<Occupant> {
    judge_looks(target, || look(target))
}

/// [`judge`] for an entry moved away from a target. A link that leads nowhere is refused, since
/// one found at the target stays ([`target_is_occupied`]).
fn judge_aside(path: &Path) -> Result<Occupant> {
    let occupant = judge(path)?;
    if occupant == Occupant::Absent && path.is_symlink() {
        return Err(FilesError::NotAGeneratedPackage {
            path: path.display().to_string(),
        });
    }
    Ok(occupant)
}

/// The verdict of repeated looks: the first accepted one, or a refusal that stood.
fn judge_looks(target: &Path, mut look: impl FnMut() -> Look) -> Result<Occupant> {
    let mut refused = 0;
    for _ in 0..MAX_LOOKS {
        match look() {
            Look::Accepted(occupant) => return Ok(occupant),
            Look::Refused(error) => {
                refused += 1;
                if refused == REFUSED_LOOKS {
                    return Err(error);
                }
            }
            Look::Changed => refused = 0,
        }
        thread::sleep(LOOK_INTERVAL);
    }
    Err(io_error(
        target,
        io::Error::new(
            io::ErrorKind::ResourceBusy,
            "the target kept changing while it was inspected",
        ),
    ))
}

/// One look at `target`. It is read by path while other exports may rename it, so a refusal
/// counts only if the same entry is there afterwards.
fn look(target: &Path) -> Look {
    let before = match fs::metadata(target) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Look::Accepted(Occupant::Absent);
        }
        Err(error) if is_contended(&error) => return Look::Changed,
        Err(error) => return Look::Refused(io_error(target, error)),
    };

    let refusal = match classify(target, &before) {
        Ok(Some(occupant)) => return Look::Accepted(occupant),
        Ok(None) => FilesError::NotAGeneratedPackage {
            path: target.display().to_string(),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound || is_contended(&error) => {
            return Look::Changed;
        }
        Err(error) => io_error(target, error),
    };

    if fs::metadata(target).is_ok_and(|after| is_same_entry(&before, &after)) {
        Look::Refused(refusal)
    } else {
        Look::Changed
    }
}

/// What `target`, described by `metadata`, is, if it is an empty directory or a generated package.
fn classify(target: &Path, metadata: &fs::Metadata) -> io::Result<Option<Occupant>> {
    if !metadata.is_dir() {
        return Ok(None);
    }
    if fs::read_dir(target)?.next().is_none() {
        return Ok(Some(Occupant::EmptyDir));
    }
    let package = match read_server_metadata(target) {
        Ok(_) => true,
        // The content was not validated, so it alone proves nothing.
        Err(MetadataReadError::SchemaMismatch { .. } | MetadataReadError::TooLarge { .. }) => {
            target.join(RUNTIME_BRIDGE_PATH).is_file()
        }
        Err(_) => false,
    };
    Ok(package.then_some(Occupant::Package))
}

#[cfg(unix)]
fn is_same_entry(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    before.dev() == after.dev() && before.ino() == after.ino()
}

/// Stable `std` has no identity of an entry here, so only the count of refused looks protects.
#[cfg(not(unix))]
const fn is_same_entry(_before: &fs::Metadata, _after: &fs::Metadata) -> bool {
    true
}

/// Whether `error` may pass by itself: a target that kept changing, or on Windows access denied
/// (5) or a sharing violation (32) from another handle or rename.
// ASSUMPTION: 5 and 32 are transient on Windows; only Windows CI can confirm it.
fn is_contended(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::ResourceBusy
        || (cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32)))
}

/// Whether a rename onto the target failed because of what another export did at that moment. An
/// occupied target is read from the error: a third export may have moved the occupant away again
/// before anyone can look.
fn lost_race(error: &io::Error) -> bool {
    is_contended(error)
        || matches!(
            error.kind(),
            io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::AlreadyExists
        )
}

/// Whether something is at the target that a publish has to move aside. A link that leads nowhere
/// is not: renaming a directory onto it fails, and it stays.
fn target_is_occupied(target: &DirTarget) -> io::Result<bool> {
    Ok(match target.dir().entry(target.name())? {
        None => false,
        Some(EntryKind::Link) => target.path().exists(),
        Some(_) => true,
    })
}

/// The pause after the attempt of number `attempt`, counted from 1: 1 ms doubling to 32 ms.
fn publish_pause(attempt: u32) -> Duration {
    Duration::from_millis(1 << attempt.saturating_sub(1).min(5))
}

/// Repeats `step` while it fails for a reason that passes by itself (see [`is_contended`]), up to
/// [`PUBLISH_ATTEMPTS`] times.
fn retry_contended<T>(mut step: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for attempt in 1..PUBLISH_ATTEMPTS {
        match step() {
            Err(error) if is_contended(&error) => thread::sleep(publish_pause(attempt)),
            result => return result,
        }
    }
    step()
}

/// A point between two renames of a publish, where the unit tests act as another export would.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gap {
    /// The policy accepts what is at the target, and it has not been moved yet.
    BeforeMove,
    /// What was moved aside is refused and about to be renamed back.
    BeforeHandBack,
    /// The target is free or was moved aside, and the staged directory is not at it yet.
    BeforePublish,
    /// The publish rename failed, and the target has not been looked at since.
    PublishFailed,
    /// The directory moved aside is about to be renamed back.
    BeforeRestore,
    /// Renaming it back failed, and the target has not been looked at since.
    RestoreFailed,
    /// Something was seen at the target while giving up, and it has not been judged yet.
    OccupantSeen,
}

/// What stopped an attempt to publish.
enum Stop {
    Io(io::Error),
    Policy(FilesError),
}

impl Stop {
    fn into_error(self, target: &Path) -> FilesError {
        match self {
            Self::Io(source) => io_error(target, source),
            Self::Policy(error) => error,
        }
    }

    /// The form for the `source` of a rollback failure. It carries no path: callers redact only
    /// the paths of the outer error.
    fn into_source(self) -> io::Error {
        match self {
            Self::Io(source) | Self::Policy(FilesError::IoError { source, .. }) => source,
            Self::Policy(_) => io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the export target is not replaceable",
            ),
        }
    }
}

/// Whether the step that stopped may succeed when repeated.
enum Halt {
    Contended(Stop),
    Failed(Stop),
}

impl Halt {
    fn from_judgement(error: FilesError) -> Self {
        match error {
            FilesError::IoError { source, .. } => Self::from_io(source),
            error => Self::Failed(Stop::Policy(error)),
        }
    }

    fn from_io(error: io::Error) -> Self {
        if is_contended(&error) {
            Self::Contended(Stop::Io(error))
        } else {
            Self::Failed(Stop::Io(error))
        }
    }
}

/// How one attempt to publish ended.
enum Attempt {
    Published,
    /// Another export got in the way; the staged directory is still held.
    Contended(HeldDir, Stop),
    Failed(Stop),
}

/// One publish across its attempts, as [`FileSystem::swap_into_place`] describes it.
struct Publication<'a, F> {
    target: &'a DirTarget,
    staged_name: &'a EntryName,
    policy: ReplacePolicy,
    /// The directories moved aside and accepted by `policy` under their new name, oldest first.
    /// All are deleted once our own publish succeeded; after a failed one,
    /// [`Publication::take_previous`] says which must not be.
    moved_aside: Vec<EntryName>,
    observe: F,
}

impl<F: FnMut(Gap)> Publication<'_, F> {
    fn run(mut self, staged: HeldDir) -> Result<()> {
        let outcome = self.attempts(staged);
        // Deleted only now: removing a tree takes long, and the target can be absent until here.
        for superseded in &self.moved_aside {
            self.discard(superseded);
        }
        outcome
    }

    fn attempts(&mut self, mut staged: HeldDir) -> Result<()> {
        let mut attempt = 1;
        loop {
            match self.attempt(staged) {
                Attempt::Published => return Ok(()),
                Attempt::Contended(held, stop) => {
                    if attempt == PUBLISH_ATTEMPTS {
                        return Err(self.give_up(stop));
                    }
                    thread::sleep(publish_pause(attempt));
                    staged = held;
                    attempt += 1;
                }
                Attempt::Failed(stop) => return Err(self.give_up(stop)),
            }
        }
    }

    fn attempt(&mut self, staged: HeldDir) -> Attempt {
        match self.clear_target() {
            Ok(()) => {}
            Err(Halt::Contended(stop)) => return Attempt::Contended(staged, stop),
            Err(Halt::Failed(stop)) => return Attempt::Failed(stop),
        }

        (self.observe)(Gap::BeforePublish);
        let Err(error) =
            self.target
                .dir()
                .publish_dir(staged, self.staged_name, self.target.name())
        else {
            return Attempt::Published;
        };
        (self.observe)(Gap::PublishFailed);
        let source = error.source;
        match error.child {
            // The occupancy look covers an occupant that the rename reports as another error.
            Some(staged)
                if lost_race(&source) || target_is_occupied(self.target).unwrap_or(false) =>
            {
                Attempt::Contended(staged, Stop::Io(source))
            }
            _ => Attempt::Failed(Stop::Io(source)),
        }
    }

    /// Moves what is at the target aside, if the policy allows it.
    fn clear_target(&mut self) -> std::result::Result<(), Halt> {
        if !target_is_occupied(self.target).map_err(Halt::from_io)? {
            return Ok(());
        }
        match self.policy {
            ReplacePolicy::Always => {}
            ReplacePolicy::GeneratedPackageOnly => {
                let occupant = judge(&self.target.path()).map_err(Halt::from_judgement)?;
                if occupant == Occupant::Absent {
                    return Ok(());
                }
            }
        }
        (self.observe)(Gap::BeforeMove);
        let displaced = FileSystem::displace_existing_target(self.target).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                Halt::Contended(Stop::Io(error))
            } else {
                Halt::from_io(error)
            }
        })?;
        // The target can have been exchanged since it was judged, and what moved gets deleted.
        if let Err(refusal) = self.check_moved(&displaced) {
            return Err(self.hand_back(displaced, refusal));
        }
        self.moved_aside.push(displaced);
        Ok(())
    }

    /// Judges what was moved aside as the target was judged.
    fn check_moved(&self, moved: &EntryName) -> Result<()> {
        match self.policy {
            ReplacePolicy::Always => Ok(()),
            ReplacePolicy::GeneratedPackageOnly => {
                judge_aside(&self.target.dir().path().join(moved.as_os_str())).map(drop)
            }
        }
    }

    /// Returns what was moved aside, but the policy refuses, to the target. When that is taken by
    /// then, it is kept under a name no sweep removes, and the error names it.
    fn hand_back(&mut self, refused: EntryName, refusal: FilesError) -> Halt {
        let path = self.target.path();
        // The refusal names where the entry was judged; the caller knows the target.
        let refusal = match refusal {
            FilesError::NotAGeneratedPackage { .. } => FilesError::NotAGeneratedPackage {
                path: path.display().to_string(),
            },
            other => other,
        };
        (self.observe)(Gap::BeforeHandBack);
        let Err(rollback) = retry_contended(|| self.move_back(&refused)) else {
            return Halt::from_judgement(refusal);
        };
        let kept = self.keep(refused);
        Halt::Failed(Stop::Policy(FilesError::RollbackFailed {
            path: path.display().to_string(),
            displaced: self
                .target
                .dir()
                .path()
                .join(kept.as_os_str())
                .display()
                .to_string(),
            source: Stop::Policy(refusal).into_source(),
            rollback,
        }))
    }

    /// Renames `refused` back to the target. A file or a link is hard-linked there instead, since
    /// a rename would replace one that arrived meanwhile.
    fn move_back(&self, refused: &EntryName) -> io::Result<()> {
        let dir = self.target.dir();
        if dir.entry(refused)? == Some(EntryKind::Dir) {
            return dir.rename(refused, self.target.name());
        }
        dir.hard_link(refused, self.target.name())?;
        // The content is back; if this fails the second name stays, since the policy refuses it.
        let _ = dir.remove_file(refused);
        Ok(())
    }

    /// Takes `refused` off its `.stale-*` name, which an `Always` export sweeps, and returns the name
    /// it has then.
    fn keep(&self, refused: EntryName) -> EntryName {
        let name = FileSystem::unique_sibling_name(&self.target.path(), Aside::Kept);
        match EntryName::new(name.as_os_str()) {
            Ok(kept) if retry_contended(|| self.target.dir().rename(&refused, &kept)).is_ok() => {
                kept
            }
            _ => refused,
        }
    }

    /// Takes the directory to put back out of `moved_aside`: the newest package; without one,
    /// the oldest that is not empty. What was moved aside after it and is no package arrived
    /// during this publish and was replaced by nothing, so it leaves the list and stays on disk.
    /// What remains in the list is superseded or empty.
    fn take_previous(&mut self) -> Option<EntryName> {
        let parent = self.target.dir().path();
        let held: Vec<Option<Occupant>> = self
            .moved_aside
            .iter()
            // Nobody else renames these, so one look is enough.
            .map(|name| match look(&parent.join(name.as_os_str())) {
                Look::Accepted(occupant) => Some(occupant),
                Look::Refused(_) | Look::Changed => None,
            })
            .collect();
        let chosen = held
            .iter()
            .rposition(|occupant| *occupant == Some(Occupant::Package))
            .or_else(|| {
                held.iter().position(|occupant| {
                    !matches!(occupant, Some(Occupant::EmptyDir | Occupant::Absent))
                })
            })
            .unwrap_or(0);

        let mut previous = None;
        let moved_aside = std::mem::take(&mut self.moved_aside);
        for (index, (name, occupant)) in moved_aside.into_iter().zip(held).enumerate() {
            if index == chosen {
                previous = Some(name);
            } else if index < chosen || occupant.is_some() {
                self.moved_aside.push(name);
            }
        }
        previous
    }

    /// Ends a publish that stopped at `stop`: the previous directory goes back, over an empty one
    /// if need be, unless a package is at the target by now.
    fn give_up(&mut self, stop: Stop) -> FilesError {
        let path = self.target.path();
        let Some(previous) = self.take_previous() else {
            return stop.into_error(&path);
        };

        let mut failed: Option<io::Error> = None;
        for attempt in 1..=PUBLISH_ATTEMPTS {
            let occupant = match target_is_occupied(self.target) {
                Ok(false) => Ok(Occupant::Absent),
                Ok(true) => {
                    (self.observe)(Gap::OccupantSeen);
                    judge(&path).map_err(|error| match error {
                        FilesError::IoError { source, .. } => source,
                        _ => io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            "something else is at the export target now",
                        ),
                    })
                }
                Err(error) => Err(error),
            };
            match occupant {
                Ok(Occupant::Package) => {
                    self.discard(&previous);
                    return stop.into_error(&path);
                }
                Ok(vacant @ (Occupant::Absent | Occupant::EmptyDir)) => {
                    // The rename failed for good, and nobody else has taken the target.
                    if failed.as_ref().is_some_and(|error| !lost_race(error)) {
                        break;
                    }
                    (self.observe)(Gap::BeforeRestore);
                    match self.restore(&previous, &path, vacant) {
                        Ok(()) => return stop.into_error(&path),
                        Err(error) => {
                            (self.observe)(Gap::RestoreFailed);
                            failed = Some(error);
                        }
                    }
                }
                Err(error) => {
                    let transient = is_contended(&error);
                    failed = Some(error);
                    if !transient {
                        break;
                    }
                }
            }
            thread::sleep(publish_pause(attempt));
        }

        // A refused entry that is kept elsewhere is the one only its owner can bring back.
        if let Stop::Policy(kept @ FilesError::RollbackFailed { .. }) = stop {
            return kept;
        }
        FilesError::RollbackFailed {
            path: path.display().to_string(),
            displaced: self
                .target
                .dir()
                .path()
                .join(previous.as_os_str())
                .display()
                .to_string(),
            source: stop.into_source(),
            rollback: failed.unwrap_or_else(|| io::Error::other("the restore was not attempted")),
        }
    }

    fn restore(&self, previous: &EntryName, path: &Path, vacant: Occupant) -> io::Result<()> {
        // Windows renames no directory onto another, however empty; Unix replaces it atomically.
        if cfg!(windows)
            && vacant == Occupant::EmptyDir
            && let Err(error) = fs::remove_dir(path)
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error);
        }
        self.target.dir().rename(previous, self.target.name())
    }

    fn discard(&self, displaced: &EntryName) {
        FileSystem::delete_aside(
            &self.target.dir().path().join(displaced.as_os_str()),
            &self.target.path(),
            self.policy,
        );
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

fn confinement_error(path: &Path, error: ConfinementError) -> FilesError {
    let source = match error {
        ConfinementError::CreateDir { source, .. } | ConfinementError::Io(source) => source,
        other => io::Error::other(other),
    };
    io_error(path, source)
}

fn invalid_component(path: &str) -> FilesError {
    FilesError::InvalidPathComponent {
        path: path.to_string(),
    }
}

/// The target of an export by path: its parent has to exist, and is held from here on.
fn open_target(target: &Path) -> Result<DirTarget> {
    let parent = target.parent().ok_or_else(|| FilesError::InvalidPath {
        path: format!("Target path has no parent directory: {}", target.display()),
    })?;

    // Also refuses a bare name, whose parent is the empty path.
    if !parent.exists() {
        return Err(FilesError::FileNotFound {
            path: parent.display().to_string(),
        });
    }

    DirTarget::at(target).map_err(|source| io_error(target, source))
}

/// A staged export: the directory the files are written to, next to its target.
///
/// Dropping it removes the staged tree; the target is never touched before [`Self::publish`].
struct Staging<'a> {
    target: &'a DirTarget,
    name: EntryName,
    // Declared before `temp` to be dropped first: Windows cannot remove a held directory.
    dir: HeldDir,
    temp: TempDir,
}

impl<'a> Staging<'a> {
    /// Creates an empty staging directory next to `target` and holds it.
    ///
    /// # Errors
    ///
    /// Returns an error if `confine_to` is set and either it or the parent of the target fails to
    /// canonicalize or the parent is outside `confine_to`, or if the staging directory cannot be
    /// created in the held parent.
    fn create(
        target: &'a DirTarget,
        confine_to: Option<&Path>,
        policy: ReplacePolicy,
    ) -> Result<Self> {
        let parent = target.dir().path();
        let path = target.path();

        // The staging directory is created where the check passed and then opened from the held
        // parent, which fails unless the two are one directory.
        let checked = match confine_to {
            Some(base_dir) => FileSystem::verify_confinement(parent, base_dir)?,
            None => parent.to_path_buf(),
        };

        // Best-effort cleanup of orphaned staging/displaced directories left
        // behind by a previous run that was killed (e.g. `SIGKILL`) before it
        // could clean up after itself — `TempDir::drop` never runs in that
        // case. This bounds the leak to at most one generation between
        // crashes rather than letting full tree copies accumulate forever.
        // Scoped to this `target`'s own name so it never touches a sibling
        // export's in-flight staging directory (e.g. two `generate` runs for
        // different servers publishing into the same `~/.claude/servers/`).
        FileSystem::sweep_stale_artifacts(parent, &path, policy);

        // A sibling on the same filesystem, so that publishing is one rename. The prefix is
        // scoped to the target's own name for the same reason as the sweep above.
        let temp = tempfile::Builder::new()
            .prefix(&FileSystem::staging_prefix(&path))
            .tempdir_in(checked)
            .map_err(|source| io_error(parent, source))?;
        let name = temp
            .path()
            .file_name()
            .and_then(|name| EntryName::new(name).ok())
            .ok_or_else(|| invalid_component(&temp.path().to_string_lossy()))?;
        // From the held parent: a parent exchanged meanwhile has no such entry.
        let dir = target
            .dir()
            .open_dir(&name)
            .map_err(|error| confinement_error(&parent.join(name.as_os_str()), error))?;

        Ok(Self {
            target,
            name,
            dir,
            temp,
        })
    }

    /// Publishes the staged directory as the target; on failure it is removed.
    fn publish(self, policy: ReplacePolicy) -> Result<()> {
        FileSystem::swap_into_place(self.dir, &self.name, self.target, policy)?;
        // The directory now is the target.
        let _ = self.temp.keep();
        Ok(())
    }
}

/// The name of a file in its directory, and its content.
type StagedFile<'a> = (EntryName, &'a str);

/// Writes the files of one directory and returns the one written last.
type WriteDirectory = fn(&HeldDir, &[StagedFile<'_>], &ExportOptions) -> Result<Option<fs::File>>;

fn write_in_order(
    dir: &HeldDir,
    files: &[StagedFile<'_>],
    options: &ExportOptions,
) -> Result<Option<fs::File>> {
    let mut last = None;
    for (name, content) in files {
        last = Some(write_staged_file(dir, name, content, options)?);
    }
    Ok(last)
}

/// Keeps no file open but the last one, which it writes after the others.
#[cfg(feature = "parallel")]
fn write_in_parallel(
    dir: &HeldDir,
    files: &[StagedFile<'_>],
    options: &ExportOptions,
) -> Result<Option<fs::File>> {
    use rayon::prelude::*;

    let Some(((name, content), others)) = files.split_last() else {
        return Ok(None);
    };
    others
        .par_iter()
        .try_for_each(|(name, content)| write_staged_file(dir, name, content, options).map(drop))?;
    write_staged_file(dir, name, content, options).map(Some)
}

/// Writes one file of a staged export.
///
/// The staging directory is invisible until it is published, so the file is
/// written in place, with no temp file and rename. [`HeldDir::open_write`]
/// refuses to follow a symlink planted at the name (issues #504, #506) and
/// leaves the mode of a new file to the umask.
fn write_staged_file(
    dir: &HeldDir,
    name: &EntryName,
    content: &str,
    options: &ExportOptions,
) -> Result<fs::File> {
    let error = |source| io_error(&dir.path().join(name.as_os_str()), source);

    let mut file = dir.open_write(name).map_err(error)?;
    file.write_all(content.as_bytes()).map_err(error)?;
    if options.atomic {
        sync_staged_file(&file).map_err(error)?;
    }
    Ok(file)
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
fn flush_staged_export(
    last_written: Option<&fs::File>,
    staging: &Path,
    options: &ExportOptions,
) -> Result<()> {
    let Some(file) = last_written.filter(|_| cfg!(unix) && options.atomic) else {
        return Ok(());
    };
    file.sync_all().map_err(|source| io_error(staging, source))
}

/// Replaces the file `name` of `dir` with `content`: a new temporary file, a full sync, a rename.
///
/// Each call writes a temporary file of its own, so of several writers of one file the last rename
/// wins with its complete content (#941). Nothing that is already on disk is opened: the temporary
/// file is created exclusively, and the rename replaces a link at `name` without following it
/// (#501, #504). The umask decides the mode of the file. On failure the temporary file is removed;
/// a killed process can leave a `.mcp-execution-*.tmp` file behind.
///
/// # Errors
///
/// Returns the first failure to create, write, sync or rename; the file `name` is then unchanged.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::FileTarget;
/// use mcp_execution_files::replace_file;
///
/// let dir = tempfile::tempdir()?;
/// let target = FileTarget::at(&dir.path().join("SKILL.md"))?;
///
/// replace_file(target.dir(), target.name(), b"# Skill")?;
///
/// assert_eq!(std::fs::read(target.path())?, b"# Skill");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn replace_file(dir: &HeldDir, name: &EntryName, content: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);

    let (temporary, mut file) = loop {
        let temporary = temporary_name(NEXT.fetch_add(1, Ordering::Relaxed))?;
        match dir.create_new_umask(&temporary) {
            Ok(file) => break (temporary, file),
            // Left by a killed process of the same id, or planted.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    };
    let written = file.write_all(content).and_then(|()| file.sync_all());
    drop(file);
    // Windows refuses the rename for a moment while another writer or a reader holds `name`.
    let replaced = written.and_then(|()| retry_contended(|| dir.rename(&temporary, name)));
    if replaced.is_err() {
        // The first failure is the one to report.
        let _ = dir.remove_file(&temporary);
    }
    replaced
}

/// The temporary file of number `number`. Its length does not depend on the name it replaces, so
/// that every name the file system allows can be written.
fn temporary_name(number: u64) -> io::Result<EntryName> {
    EntryName::new(format!(
        ".mcp-execution-{}-{number}.tmp",
        std::process::id()
    ))
    .map_err(io::Error::other)
}

/// [`replace_file`] by path, for the bare top-level files of
/// [`crate::builder::FilesBuilder::build_and_export`], which are not staged.
pub(crate) fn write_file_atomic(path: &Path, content: &str) -> Result<()> {
    FileTarget::at(path)
        .and_then(|target| replace_file(target.dir(), target.name(), content.as_bytes()))
        .map_err(|source| io_error(path, source))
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

    fn single_file(path: &str, content: &str) -> FileSystem {
        FilesBuilder::new().add_file(path, content).build().unwrap()
    }

    /// The staging value of an export of `new.ts` over `out/old.ts`, files already written.
    fn staged_over_existing(target: &DirTarget) -> Staging<'_> {
        fs::create_dir_all(target.path()).unwrap();
        fs::write(target.path().join("old.ts"), "old").unwrap();
        let staging = Staging::create(target, None, ReplacePolicy::Always).unwrap();
        single_file("/new.ts", "new")
            .write_staged_files(&staging.dir, &ExportOptions::new(), write_in_order)
            .unwrap();
        staging
    }

    #[test]
    fn test_publish_replaces_non_empty_target() {
        let temp = TempDir::new().unwrap();
        let target = DirTarget::at(&temp.path().join("out")).unwrap();

        staged_over_existing(&target)
            .publish(ReplacePolicy::Always)
            .unwrap();

        assert!(!target.path().join("old.ts").exists());
        assert_eq!(
            fs::read_to_string(target.path().join("new.ts")).unwrap(),
            "new"
        );
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }

    #[test]
    fn test_publish_rolls_back_on_publish_failure() {
        let temp = TempDir::new().unwrap();
        let target = DirTarget::at(&temp.path().join("out")).unwrap();
        let Staging {
            dir, temp: _staged, ..
        } = staged_over_existing(&target);
        // A name the parent does not hold forces the publish step itself to fail.
        let missing = EntryName::new("missing").unwrap();

        let result = FileSystem::swap_into_place(dir, &missing, &target, ReplacePolicy::Always);

        assert!(result.is_err());
        assert_eq!(
            fs::read_to_string(target.path().join("old.ts")).unwrap(),
            "old"
        );
    }

    /// #912: after staging, a link takes the place of the staging directory.
    #[cfg(unix)]
    #[test]
    fn test_staging_exchanged_before_writing_takes_no_write_outside() {
        let temp = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let target = DirTarget::at(&temp.path().join("out")).unwrap();
        let staging = Staging::create(&target, None, ReplacePolicy::Always).unwrap();
        let moved = temp.path().join("moved");
        fs::rename(staging.temp.path(), &moved).unwrap();
        std::os::unix::fs::symlink(outside.path(), staging.temp.path()).unwrap();

        single_file("/nested/new.ts", "new")
            .write_staged_files(&staging.dir, &ExportOptions::new(), write_in_order)
            .unwrap();
        let result = staging.publish(ReplacePolicy::Always);

        assert!(result.is_err());
        assert!(!target.path().exists());
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
        assert!(moved.join("nested/new.ts").is_file());
    }

    /// #912: the staged directory is exchanged after its files were written.
    #[cfg(unix)]
    #[test]
    fn test_staging_exchanged_before_publishing_keeps_the_old_target() {
        let temp = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let target = DirTarget::at(&temp.path().join("out")).unwrap();
        let staging = staged_over_existing(&target);
        fs::rename(staging.temp.path(), temp.path().join("moved")).unwrap();
        std::os::unix::fs::symlink(outside.path(), staging.temp.path()).unwrap();

        let result = staging.publish(ReplacePolicy::Always);

        assert!(result.is_err());
        assert!(!target.path().is_symlink());
        assert_eq!(
            fs::read_to_string(target.path().join("old.ts")).unwrap(),
            "old"
        );
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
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
        FileSystem::sweep_stale_artifacts_older_than(
            temp.path(),
            &target,
            ReplacePolicy::Always,
            Duration::ZERO,
        );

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
        let sibling_displaced = temp.path().join(displace(&decoy_target).as_os_str());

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

    fn displace(target: &Path) -> EntryName {
        FileSystem::displace_existing_target(&DirTarget::at(target).unwrap()).unwrap()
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

        let displaced = tmp.path().join(displace(&target).as_os_str());
        let displaced_modified = fs::metadata(&displaced).unwrap().modified().unwrap();

        assert!(
            displaced_modified > target_created_at,
            "displaced's mtime must be refreshed around the rename, not inherited from target"
        );
    }

    #[test]
    fn displace_existing_target_refreshes_displaced_mtime_for_a_file() {
        // Regression test: a refresh that only works on a directory silently
        // no-ops when `target` is a plain file (a bare top-level file being displaced
        // by a same-named subdirectory), so the displaced file would look
        // stale-eligible immediately.
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("out");
        fs::write(&target, "not a directory").unwrap();
        let target_created_at = fs::metadata(&target).unwrap().modified().unwrap();

        std::thread::sleep(Duration::from_millis(1100));

        let displaced = tmp.path().join(displace(&target).as_os_str());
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
        FileSystem::sweep_stale_artifacts(tmp.path(), &target, ReplacePolicy::Always);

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

        FileSystem::sweep_stale_artifacts_older_than(
            tmp.path(),
            &target,
            ReplacePolicy::Always,
            Duration::ZERO,
        );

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

        FileSystem::sweep_stale_artifacts_older_than(
            tmp.path(),
            &target,
            ReplacePolicy::Always,
            Duration::ZERO,
        );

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
    fn test_publish_cleans_up_staging_on_failure() {
        let temp = TempDir::new().unwrap();
        let target = DirTarget::at(&temp.path().join("out")).unwrap();
        fs::create_dir(target.path()).unwrap();
        fs::write(target.path().join("thesis.txt"), "important").unwrap();
        let staging = Staging::create(&target, None, ReplacePolicy::Always).unwrap();
        let staging_path = staging.temp.path().to_path_buf();

        let result = staging.publish(ReplacePolicy::GeneratedPackageOnly);

        assert_matches!(result, Err(FilesError::NotAGeneratedPackage { .. }));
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
    fn test_export_to_a_directory_spelling_never_replaces_a_file() {
        let temp = TempDir::new().unwrap();
        let file = temp.path().join("thesis");
        fs::write(&file, "user text").unwrap();
        let vfs = FilesBuilder::new()
            .add_file("/tool.ts", "export {}")
            .build()
            .unwrap();

        for suffix in ["/", "/."] {
            let spelled = format!("{}{suffix}", file.display());
            assert!(vfs.export_to_filesystem(&spelled).is_err(), "{spelled}");
            #[cfg(feature = "parallel")]
            assert!(
                vfs.export_to_filesystem_parallel(&spelled).is_err(),
                "{spelled}"
            );
            assert_eq!(fs::read_to_string(&file).unwrap(), "user text");
        }
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }

    #[test]
    fn test_export_accepts_a_trailing_separator_on_a_directory() {
        let temp = TempDir::new().unwrap();
        let spelled = format!("{}/out/", temp.path().display());
        let vfs = FilesBuilder::new()
            .add_file("/tool.ts", "export {}")
            .build()
            .unwrap();

        vfs.export_to_filesystem(&spelled).unwrap();
        vfs.export_to_filesystem(&spelled).unwrap();

        assert!(temp.path().join("out").join("tool.ts").is_file());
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

    /// #504: the temporary file is created exclusively, so nothing planted at its name is
    /// followed.
    #[test]
    #[cfg(unix)]
    fn test_write_file_atomic_follows_no_link_planted_at_a_temporary_name() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("real.ts");
        let target_path = base.path().join("tool.ts");
        let planted: Vec<_> = (0..64)
            .map(|number| {
                base.path()
                    .join(temporary_name(number).unwrap().as_os_str())
            })
            .chain([base.path().join("tool.ts.tmp")])
            .collect();
        for link in &planted {
            std::os::unix::fs::symlink(&outside_file, link).unwrap();
        }

        write_file_atomic(&target_path, "content").unwrap();

        assert_eq!(fs::read_to_string(&target_path).unwrap(), "content");
        assert!(!outside_file.exists());
        assert!(planted.iter().all(|link| link.is_symlink()));
    }

    /// #941: the file of the old shared name belongs to someone else.
    #[test]
    fn test_write_file_atomic_leaves_the_file_of_another_writer_alone() {
        let base = TempDir::new().unwrap();
        let other = base.path().join("tool.ts.tmp");
        fs::write(&other, "half written").unwrap();

        write_file_atomic(&base.path().join("tool.ts"), "content").unwrap();

        assert_eq!(fs::read_to_string(&other).unwrap(), "half written");
    }

    /// #941: writers of one file do not disturb each other.
    #[test]
    #[cfg(unix)]
    fn test_concurrent_writers_each_publish_their_complete_content() {
        let base = TempDir::new().unwrap();
        let target = base.path().join("tool.ts");
        let contents = ["a".repeat(100_000), "b".repeat(200_000)];
        write_file_atomic(&target, &contents[0]).unwrap();

        std::thread::scope(|scope| {
            for content in &contents {
                scope.spawn(|| {
                    for _ in 0..50 {
                        write_file_atomic(&target, content).unwrap();
                        assert!(contents.contains(&fs::read_to_string(&target).unwrap()));
                    }
                });
            }
        });

        assert_eq!(fs::read_dir(base.path()).unwrap().count(), 1);
    }

    #[test]
    fn test_write_file_atomic_removes_its_temporary_file_when_the_rename_fails() {
        let base = TempDir::new().unwrap();
        let target = base.path().join("tool.ts");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep"), "").unwrap();

        assert!(write_file_atomic(&target, "content").is_err());

        assert_eq!(fs::read_dir(base.path()).unwrap().count(), 1);
    }

    /// A temporary name derived from the target's would exceed the limit of the file system.
    #[test]
    #[cfg(unix)]
    fn test_write_file_atomic_writes_the_longest_name_with_the_mode_of_the_umask() {
        use std::os::unix::fs::PermissionsExt as _;

        let base = TempDir::new().unwrap();
        let target = base.path().join("n".repeat(255));
        let plain = base.path().join("plain");
        fs::write(&plain, "").unwrap();

        write_file_atomic(&target, "content").unwrap();

        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode(&target), mode(&plain));
    }

    fn write_one(directory: &Path, content: &str) -> Result<()> {
        let target = DirTarget::at(&directory.join("tool.ts")).unwrap();
        write_staged_file(target.dir(), target.name(), content, &ExportOptions::new()).map(drop)
    }

    /// A staged write must reject a symlink planted at the target itself (issue #506).
    #[test]
    #[cfg(unix)]
    fn test_write_staged_file_rejects_a_symlink_planted_at_the_target() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("real.ts");
        std::fs::write(&outside_file, "original").unwrap();
        std::os::unix::fs::symlink(&outside_file, base.path().join("tool.ts")).unwrap();

        let result = write_one(base.path(), "attacker-controlled");

        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(&outside_file).unwrap(), "original");
    }

    #[test]
    fn test_write_staged_file_overwrites_regular_file() {
        let base = TempDir::new().unwrap();
        let target_path = base.path().join("tool.ts");
        std::fs::write(&target_path, "old content that is longer").unwrap();

        write_one(base.path(), "new").unwrap();

        assert_eq!(std::fs::read_to_string(&target_path).unwrap(), "new");
    }

    /// Gives up a publish that had moved `.github.stale-1` aside, under `policy`.
    fn give_up(temp: &TempDir, policy: ReplacePolicy) -> FilesError {
        let target = DirTarget::at(&temp.path().join("github")).unwrap();
        let staged_name = EntryName::new(".github.staging-1").unwrap();
        Publication {
            target: &target,
            staged_name: &staged_name,
            policy,
            moved_aside: vec![EntryName::new(".github.stale-1").unwrap()],
            observe: |_| {},
        }
        .give_up(Stop::Io(io::Error::other("publish")))
    }

    #[test]
    fn test_give_up_moves_the_previous_directory_back() {
        let temp = TempDir::new().unwrap();
        let displaced = temp.path().join(".github.stale-1");
        fs::create_dir(&displaced).unwrap();

        let error = give_up(&temp, ReplacePolicy::Always);

        assert_matches!(error, FilesError::IoError { .. });
        assert!(temp.path().join("github").is_dir());
        assert!(!displaced.exists());
    }

    #[test]
    fn test_give_up_names_the_previous_directory_when_the_target_holds_something_else() {
        let temp = TempDir::new().unwrap();
        let displaced = temp.path().join(".github.stale-1");
        let target = temp.path().join("github");
        fs::create_dir(&displaced).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(target.join("thesis.txt"), "important").unwrap();

        let error = give_up(&temp, ReplacePolicy::GeneratedPackageOnly);

        assert_matches!(&error, FilesError::RollbackFailed { .. });
        assert!(error.to_string().contains(".github.stale-1"), "{error}");
        assert!(std::error::Error::source(&error).is_some());
        assert!(displaced.is_dir());
        assert!(target.join("thesis.txt").is_file());
    }

    #[test]
    fn test_give_up_reports_a_previous_directory_that_cannot_be_moved_back() {
        let temp = TempDir::new().unwrap();

        let error = give_up(&temp, ReplacePolicy::Always);

        assert_matches!(
            error,
            FilesError::RollbackFailed { rollback, .. }
                if rollback.kind() == io::ErrorKind::NotFound
        );
    }

    /// The occupant can leave between being seen and being judged; nothing superseded us then.
    #[test]
    fn test_give_up_restores_when_the_occupant_leaves_before_it_is_judged() {
        for policy in [ReplacePolicy::Always, ReplacePolicy::GeneratedPackageOnly] {
            let temp = TempDir::new().unwrap();
            let displaced = temp.path().join(".github.stale-1");
            write_package(&displaced, "old");
            let output = temp.path().join("github");
            fs::create_dir(&output).unwrap();
            fs::write(output.join("thesis.txt"), "important").unwrap();
            let target = DirTarget::at(&output).unwrap();
            let staged_name = EntryName::new(".github.staging-1").unwrap();

            let error = Publication {
                target: &target,
                staged_name: &staged_name,
                policy,
                moved_aside: vec![EntryName::new(".github.stale-1").unwrap()],
                observe: |gap| {
                    if gap == Gap::OccupantSeen {
                        fs::remove_dir_all(&output).unwrap();
                    }
                },
            }
            .give_up(Stop::Io(io::Error::other("publish")));

            assert_matches!(error, FilesError::IoError { .. }, "{policy:?}");
            assert!(output.join("old").is_file(), "{policy:?}");
            assert_eq!(entries(&temp), ["github"], "{policy:?}");
        }
    }

    #[test]
    fn test_judge_reports_a_target_that_keeps_changing_as_contended() {
        let mut looks = 0;

        let error = judge_looks(Path::new("target"), || {
            looks += 1;
            Look::Changed
        });

        assert_eq!(looks, MAX_LOOKS);
        assert_matches!(
            error,
            Err(FilesError::IoError { source, .. }) if is_contended(&source)
        );
    }

    #[test]
    fn test_judge_refuses_after_three_refusals_in_a_row() {
        let refusal = || {
            Look::Refused(FilesError::NotAGeneratedPackage {
                path: String::new(),
            })
        };
        let mut looks = 0;

        let error = judge_looks(Path::new("target"), || {
            looks += 1;
            if looks == 3 { Look::Changed } else { refusal() }
        });

        assert_eq!(looks, 6);
        assert_matches!(error, Err(FilesError::NotAGeneratedPackage { .. }));
    }

    #[test]
    fn test_give_up_restores_over_an_empty_directory() {
        for policy in [ReplacePolicy::Always, ReplacePolicy::GeneratedPackageOnly] {
            let temp = TempDir::new().unwrap();
            write_package(&temp.path().join(".github.stale-1"), "old");
            fs::create_dir(temp.path().join("github")).unwrap();

            let error = give_up(&temp, policy);

            assert_matches!(error, FilesError::IoError { .. }, "{policy:?}");
            assert!(temp.path().join("github/old").is_file(), "{policy:?}");
            assert_eq!(entries(&temp), ["github"], "{policy:?}");
        }
    }

    /// Under `Always` the policy accepts anything, which does not make it another export.
    #[test]
    fn test_give_up_keeps_the_previous_package_beside_what_is_no_package() {
        let hand_written: fn(&Path) = |target| {
            fs::create_dir(target).unwrap();
            fs::write(target.join("thesis.txt"), "important").unwrap();
        };
        let file: fn(&Path) = |target| fs::write(target, "important").unwrap();

        for occupy in [hand_written, file] {
            let temp = TempDir::new().unwrap();
            let displaced = temp.path().join(".github.stale-1");
            write_package(&displaced, "old");
            occupy(&temp.path().join("github"));

            let error = give_up(&temp, ReplacePolicy::Always);

            assert_matches!(error, FilesError::RollbackFailed { .. });
            assert!(displaced.join("old").is_file());
        }
    }

    /// The cause is kept when the target cannot be inspected.
    #[cfg(unix)]
    #[test]
    fn test_give_up_reports_why_the_target_cannot_be_inspected() {
        use std::os::unix::fs::PermissionsExt as _;

        let temp = TempDir::new().unwrap();
        write_package(&temp.path().join(".github.stale-1"), "old");
        let target = temp.path().join("github");
        fs::create_dir(&target).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o000)).unwrap();

        let error = give_up(&temp, ReplacePolicy::GeneratedPackageOnly);

        fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
        assert_matches!(
            error,
            FilesError::RollbackFailed { rollback, .. }
                if rollback.kind() == io::ErrorKind::PermissionDenied
        );
    }

    /// An empty directory that a later attempt moves aside does not become the previous package.
    #[test]
    fn test_publish_keeps_the_previous_package_after_moving_an_empty_directory_aside() {
        let temp = TempDir::new().unwrap();
        let mut attempts = 0;

        let (outcome, output) = publish_observed(&temp, |gap, output, _| match gap {
            Gap::BeforePublish => {
                attempts += 1;
                if attempts == 1 {
                    write_package(output, "other");
                } else {
                    fs::create_dir(output).unwrap();
                    fs::write(output.join("thesis.txt"), "important").unwrap();
                }
            }
            Gap::PublishFailed if attempts == 1 => {
                fs::remove_dir_all(output).unwrap();
                fs::create_dir(output).unwrap();
            }
            _ => {}
        });

        let Err(FilesError::RollbackFailed { displaced, .. }) = outcome else {
            panic!("expected RollbackFailed, got {outcome:?}");
        };
        assert!(Path::new(&displaced).join("old").is_file());
        assert!(output.join("thesis.txt").is_file());
        assert_eq!(entries(&temp).len(), 2);
    }

    /// Under `Always` a later occupant that is no package is moved aside to be replaced; a publish
    /// that fails after that restores the package and leaves the occupant on disk.
    #[cfg(unix)]
    #[test]
    fn test_failed_publish_deletes_no_occupant_it_did_not_replace() {
        let temp = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let output = temp.path().join("out");
        write_package(&output, "old");
        let target = DirTarget::at(&output).unwrap();
        let Staging {
            name,
            dir,
            temp: staged,
            ..
        } = Staging::create(&target, None, ReplacePolicy::Always).unwrap();
        let mut attempts = 0;

        let outcome = Publication {
            target: &target,
            staged_name: &name,
            policy: ReplacePolicy::Always,
            moved_aside: Vec::new(),
            observe: |gap| {
                if gap != Gap::BeforePublish {
                    return;
                }
                attempts += 1;
                if attempts == 1 {
                    fs::create_dir(&output).unwrap();
                    fs::write(output.join("thesis.txt"), "important").unwrap();
                } else {
                    fs::rename(staged.path(), outside.path().join("moved")).unwrap();
                }
            },
        }
        .run(dir);

        assert_matches!(outcome, Err(FilesError::IoError { .. }));
        assert!(output.join("old").is_file());
        let kept = entries(&temp)
            .into_iter()
            .filter(|entry| temp.path().join(entry).join("thesis.txt").is_file())
            .count();
        assert_eq!(kept, 1);
    }

    /// Publishes `new.ts` over the generated package `out`, running `observe` between the renames.
    fn publish_observed(
        temp: &TempDir,
        mut observe: impl FnMut(Gap, &Path, &Path),
    ) -> (Result<()>, PathBuf) {
        let output = temp.path().join("out");
        write_package(&output, "old");
        let target = DirTarget::at(&output).unwrap();
        let Staging {
            name,
            dir,
            temp: staged,
            ..
        } = Staging::create(&target, None, ReplacePolicy::Always).unwrap();
        single_file("/new.ts", "new")
            .write_staged_files(&dir, &ExportOptions::new(), write_in_order)
            .unwrap();
        let staged_path = staged.path().to_path_buf();
        let outcome = Publication {
            target: &target,
            staged_name: &name,
            policy: ReplacePolicy::GeneratedPackageOnly,
            moved_aside: Vec::new(),
            observe: |gap| observe(gap, &output, &staged_path),
        }
        .run(dir);
        if outcome.is_ok() {
            let _ = staged.keep();
        }
        (outcome, output)
    }

    /// A directory the replace policy accepts, holding the file `marker`.
    fn write_package(path: &Path, marker: &str) {
        fs::create_dir(path).unwrap();
        fs::write(path.join("_meta.json"), r#"{"schema_version":999}"#).unwrap();
        fs::create_dir(path.join("_runtime")).unwrap();
        fs::write(path.join(RUNTIME_BRIDGE_PATH), "").unwrap();
        fs::write(path.join(marker), "").unwrap();
    }

    fn entries(temp: &TempDir) -> Vec<std::ffi::OsString> {
        fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect()
    }

    #[test]
    fn test_publish_replaces_a_package_put_at_the_free_target() {
        let temp = TempDir::new().unwrap();
        let mut moved_aside = Vec::new();

        let (outcome, output) = publish_observed(&temp, |gap, output, _| {
            if gap == Gap::BeforePublish {
                let stale = entries(&temp)
                    .iter()
                    .filter(|name| name.to_string_lossy().contains(".stale-"))
                    .count();
                if moved_aside.is_empty() {
                    write_package(output, "other");
                }
                moved_aside.push(stale);
            }
        });

        // A superseded tree is not deleted while the target is absent.
        assert_eq!(moved_aside, [1, 2]);
        outcome.unwrap();
        assert!(output.join("new.ts").is_file());
        assert!(!output.join("other").exists());
        assert_eq!(entries(&temp), ["out"]);
    }

    #[test]
    fn test_publish_keeps_the_previous_package_beside_a_hand_written_directory() {
        let temp = TempDir::new().unwrap();

        let (outcome, output) = publish_observed(&temp, |gap, output, _| {
            if gap == Gap::BeforePublish {
                fs::create_dir(output).unwrap();
                fs::write(output.join("thesis.txt"), "important").unwrap();
            }
        });

        let Err(FilesError::RollbackFailed {
            displaced,
            source,
            rollback,
            ..
        }) = outcome
        else {
            panic!("expected RollbackFailed, got {outcome:?}");
        };
        // Callers redact the paths of the outer error only.
        assert_eq!(source.kind(), io::ErrorKind::AlreadyExists);
        assert!(
            !source.to_string().contains(temp.path().to_str().unwrap()),
            "{source}"
        );
        assert_eq!(rollback.kind(), io::ErrorKind::AlreadyExists);
        assert!(Path::new(&displaced).join("old").is_file());
        assert!(output.join("thesis.txt").is_file());
    }

    #[test]
    fn test_publish_restores_the_previous_package_when_the_attempts_run_out() {
        let temp = TempDir::new().unwrap();
        let mut attempts = 0;

        let (outcome, output) = publish_observed(&temp, |gap, output, _| match gap {
            Gap::BeforePublish => {
                attempts += 1;
                write_package(output, "other");
            }
            Gap::PublishFailed => fs::remove_dir_all(output).unwrap(),
            _ => {}
        });

        assert_matches!(outcome, Err(FilesError::IoError { .. }));
        assert_eq!(attempts, PUBLISH_ATTEMPTS);
        assert!(output.join("old").is_file());
        assert_eq!(entries(&temp), ["out"]);
    }

    #[test]
    fn test_publish_outlasts_a_long_run_of_lost_attempts() {
        let temp = TempDir::new().unwrap();
        let mut lost = 0;

        let (outcome, output) = publish_observed(&temp, |gap, output, _| {
            if gap == Gap::BeforePublish && lost < 40 {
                lost += 1;
                write_package(output, "other");
            }
        });

        outcome.unwrap();
        assert_eq!(lost, 40);
        assert!(output.join("new.ts").is_file());
        assert_eq!(entries(&temp), ["out"]);
    }

    #[test]
    fn test_publish_looks_again_after_a_restore_another_export_won() {
        let temp = TempDir::new().unwrap();
        let missing = EntryName::new("missing").unwrap();
        let output = temp.path().join("out");
        write_package(&output, "old");
        let target = DirTarget::at(&output).unwrap();
        let Staging {
            dir, temp: staged, ..
        } = Staging::create(&target, None, ReplacePolicy::Always).unwrap();

        // The publish fails for good, and another export publishes before the restore.
        let result = Publication {
            target: &target,
            staged_name: &missing,
            policy: ReplacePolicy::GeneratedPackageOnly,
            moved_aside: Vec::new(),
            observe: |gap| {
                if gap == Gap::BeforeRestore {
                    write_package(&output, "other");
                }
            },
        }
        .run(dir);
        // Only now that `run` has closed `dir`: Windows cannot remove a held directory.
        drop(staged);

        assert_matches!(result, Err(FilesError::IoError { .. }));
        assert!(output.join("other").is_file());
        assert_eq!(entries(&temp), ["out"]);
    }

    /// The occupant that made the publish rename fail can be moved aside by a third export before
    /// the target is looked at.
    #[test]
    fn test_publish_retries_when_the_occupant_is_gone_after_the_failed_rename() {
        let temp = TempDir::new().unwrap();
        let mut raced = false;

        let (outcome, output) = publish_observed(&temp, |gap, output, _| match gap {
            Gap::BeforePublish if !raced => write_package(output, "other"),
            Gap::PublishFailed if !raced => {
                raced = true;
                fs::remove_dir_all(output).unwrap();
            }
            _ => {}
        });

        outcome.unwrap();
        assert!(output.join("new.ts").is_file());
        assert_eq!(entries(&temp), ["out"]);
    }

    /// The same race for the rename that puts the previous package back.
    #[test]
    fn test_give_up_retries_when_the_occupant_is_gone_after_the_failed_restore() {
        let temp = TempDir::new().unwrap();
        let displaced = temp.path().join(".github.stale-1");
        fs::create_dir(&displaced).unwrap();
        fs::write(displaced.join("old"), "").unwrap();
        let output = temp.path().join("github");
        let target = DirTarget::at(&output).unwrap();
        let staged_name = EntryName::new(".github.staging-1").unwrap();
        let mut raced = false;

        let error = Publication {
            target: &target,
            staged_name: &staged_name,
            policy: ReplacePolicy::Always,
            moved_aside: vec![EntryName::new(".github.stale-1").unwrap()],
            observe: |gap| match gap {
                Gap::BeforeRestore if !raced => write_package(&output, "other"),
                Gap::RestoreFailed => {
                    raced = true;
                    fs::remove_dir_all(&output).unwrap();
                }
                _ => {}
            },
        }
        .give_up(Stop::Io(io::Error::other("publish")));

        assert_matches!(error, FilesError::IoError { .. });
        assert!(output.join("old").is_file());
        assert_eq!(entries(&temp), ["github"]);
    }

    #[cfg(unix)]
    #[test]
    fn test_publish_refuses_a_staging_directory_exchanged_before_a_second_attempt() {
        let temp = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let mut attempts = 0;

        let (outcome, output) = publish_observed(&temp, |gap, output, staged| {
            if gap == Gap::BeforePublish {
                attempts += 1;
                if attempts == 1 {
                    write_package(output, "other");
                } else {
                    fs::rename(staged, outside.path().join("moved")).unwrap();
                    fs::create_dir(staged).unwrap();
                    fs::write(staged.join("foreign.ts"), "").unwrap();
                }
            }
        });

        assert_matches!(outcome, Err(FilesError::IoError { .. }));
        assert_eq!(attempts, 2);
        assert!(!output.join("foreign.ts").exists());
        assert!(output.join("other").is_file());
    }

    /// #942: a directory the policy refuses arrives between the check and the move.
    #[test]
    fn test_publish_returns_a_hand_written_directory_that_arrived_before_the_move() {
        let temp = TempDir::new().unwrap();

        let (outcome, output) = publish_observed(&temp, |gap, output, _| {
            if gap == Gap::BeforeMove {
                fs::remove_dir_all(output).unwrap();
                write_hand_written(output);
            }
        });

        assert_matches!(
            outcome,
            Err(FilesError::NotAGeneratedPackage { path }) if Path::new(&path) == output
        );
        assert!(output.join("thesis.txt").is_file());
        assert_eq!(entries(&temp), ["out"]);
    }

    /// #942: the refused directory cannot go back, so it is kept where no sweep deletes it.
    #[test]
    fn test_publish_keeps_a_refused_directory_when_the_target_is_taken_again() {
        let temp = TempDir::new().unwrap();

        let (outcome, output) = publish_observed(&temp, |gap, output, _| match gap {
            Gap::BeforeMove => {
                fs::remove_dir_all(output).unwrap();
                write_hand_written(output);
            }
            Gap::BeforeHandBack => write_package(output, "other"),
            _ => {}
        });

        let Err(FilesError::RollbackFailed { displaced, .. }) = outcome else {
            panic!("expected RollbackFailed, got {outcome:?}");
        };
        FileSystem::sweep_stale_artifacts_older_than(
            temp.path(),
            &output,
            ReplacePolicy::Always,
            Duration::ZERO,
        );
        assert!(Path::new(&displaced).join("thesis.txt").is_file());
        assert!(output.join("other").is_file());
        assert_eq!(entries(&temp).len(), 2);
    }

    /// #942: a link that leads nowhere stays, also when it arrives after the check.
    #[cfg(unix)]
    #[test]
    fn test_publish_returns_a_dangling_link_that_arrived_before_the_move() {
        let temp = TempDir::new().unwrap();

        let (outcome, output) = publish_observed(&temp, |gap, output, _| {
            if gap == Gap::BeforeMove {
                fs::remove_dir_all(output).unwrap();
                std::os::unix::fs::symlink("missing", output).unwrap();
            }
        });

        assert_matches!(outcome, Err(FilesError::NotAGeneratedPackage { .. }));
        assert_eq!(fs::read_link(output).unwrap(), Path::new("missing"));
        assert_eq!(entries(&temp), ["out"]);
    }

    /// #942: the same for a file, which a rename back would put over a newer one.
    #[test]
    fn test_publish_returns_a_refused_file_without_replacing_a_newer_one() {
        for newer in [None, Some("newer")] {
            let temp = TempDir::new().unwrap();

            let (outcome, output) = publish_observed(&temp, |gap, output, _| match gap {
                Gap::BeforeMove => {
                    fs::remove_dir_all(output).unwrap();
                    fs::write(output, "older").unwrap();
                }
                Gap::BeforeHandBack => {
                    if let Some(newer) = newer {
                        fs::write(output, newer).unwrap();
                    }
                }
                _ => {}
            });

            assert_eq!(
                fs::read_to_string(&output).unwrap(),
                newer.unwrap_or("older")
            );
            match outcome {
                Err(FilesError::NotAGeneratedPackage { .. }) if newer.is_none() => {
                    assert_eq!(entries(&temp), ["out"]);
                }
                Err(FilesError::RollbackFailed { displaced, .. }) if newer.is_some() => {
                    assert_eq!(fs::read_to_string(displaced).unwrap(), "older");
                }
                other => panic!("unexpected outcome for {newer:?}: {other:?}"),
            }
        }
    }

    /// The kept entry stays named also when an earlier attempt moved a package aside that cannot
    /// go back either.
    #[test]
    fn test_publish_names_the_refused_directory_rather_than_a_displaced_package() {
        let temp = TempDir::new().unwrap();
        let mut moves = 0;

        let (outcome, output) = publish_observed(&temp, |gap, output, _| match gap {
            Gap::BeforePublish => write_package(output, "other"),
            Gap::BeforeMove => {
                moves += 1;
                if moves == 2 {
                    fs::remove_dir_all(output).unwrap();
                    write_hand_written(output);
                }
            }
            Gap::BeforeHandBack => write_hand_written(output),
            _ => {}
        });

        let Err(FilesError::RollbackFailed { displaced, .. }) = outcome else {
            panic!("expected RollbackFailed, got {outcome:?}");
        };
        assert!(displaced.contains(".kept-"), "{displaced}");
        assert!(Path::new(&displaced).join("thesis.txt").is_file());
        assert!(output.join("thesis.txt").is_file());
    }

    /// Sets the mtime of `path` past the age at which a sweep takes it.
    #[cfg(unix)]
    fn age(path: &Path) {
        let past = SystemTime::now() - 2 * STALE_ARTIFACT_MIN_AGE;
        fs::File::open(path).unwrap().set_modified(past).unwrap();
    }

    /// #942: what another export has yet to judge can carry an old mtime, so age is not enough.
    #[cfg(unix)]
    #[test]
    fn test_export_sweeps_an_old_package_but_no_old_hand_written_directory() {
        let temp = TempDir::new().unwrap();
        let [hand_written, package, partly_removed] =
            [".out.stale-1-1-1", ".out.stale-1-1-2", ".out.trash-1-1-3"]
                .map(|name| temp.path().join(name));
        write_hand_written(&hand_written);
        write_package(&package, "old");
        write_hand_written(&partly_removed);
        let dangling = temp.path().join(".out.stale-1-1-4");
        std::os::unix::fs::symlink("missing", &dangling).unwrap();
        for path in [&hand_written, &package, &partly_removed] {
            age(path);
        }

        // The age of the link cannot be set without following it.
        FileSystem::sweep_stale_artifacts_older_than(
            temp.path(),
            &temp.path().join("out"),
            ReplacePolicy::GeneratedPackageOnly,
            Duration::ZERO,
        );
        package_export(&temp.path().join("out")).unwrap();

        assert!(hand_written.join("thesis.txt").is_file());
        assert!(dangling.is_symlink());
        assert!(!package.exists());
        assert!(!partly_removed.exists());
        assert_eq!(entries(&temp).len(), 3);
    }

    /// #942: a writer that holds an empty directory fills it after the export accepted it.
    #[test]
    fn test_publish_deletes_no_directory_filled_after_it_was_judged_empty() {
        let temp = TempDir::new().unwrap();

        let (outcome, output) = publish_observed(&temp, |gap, output, _| match gap {
            Gap::BeforeMove => {
                fs::remove_dir_all(output).unwrap();
                fs::create_dir(output).unwrap();
            }
            Gap::BeforePublish => {
                let moved = entries(&temp)
                    .into_iter()
                    .find(|name| name.to_string_lossy().contains(".stale-"))
                    .unwrap();
                fs::write(temp.path().join(moved).join("thesis.txt"), "important").unwrap();
            }
            _ => {}
        });

        outcome.unwrap();
        assert!(output.join("new.ts").is_file());
        let kept = entries(&temp)
            .into_iter()
            .filter(|name| temp.path().join(name).join("thesis.txt").is_file())
            .count();
        assert_eq!(kept, 1);
    }

    /// The fill can also come between the judgement and the removal.
    #[test]
    fn test_removing_what_was_judged_empty_is_not_recursive() {
        let temp = TempDir::new().unwrap();
        let moved = temp.path().join(".out.stale-1-1-1");
        write_hand_written(&moved);

        FileSystem::remove_judged(&moved, &temp.path().join("out"), Occupant::EmptyDir);

        assert!(moved.join("thesis.txt").is_file());
    }

    /// Root removes the tree whole, and then nothing is left to tell the names apart.
    #[cfg(unix)]
    #[test]
    fn test_a_removal_cut_short_leaves_only_a_trash_name() {
        use std::os::unix::fs::PermissionsExt as _;

        let temp = TempDir::new().unwrap();
        let moved = temp.path().join(".out.stale-1-1-1");
        write_package(&moved, "old");
        write_hand_written(&moved.join("locked"));
        let lock = |path: &Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        lock(&moved.join("locked"), 0o555);

        FileSystem::delete_aside(&moved, &temp.path().join("out"), ReplacePolicy::Always);

        let left = entries(&temp);
        for name in &left {
            lock(&temp.path().join(name).join("locked"), 0o755);
        }
        assert!(
            left.iter()
                .all(|name| name.to_string_lossy().starts_with(".out.trash-")),
            "{left:?}"
        );
    }

    #[test]
    fn test_retry_contended_repeats_only_what_passes_by_itself() {
        let mut calls = 0;
        retry_contended(|| {
            calls += 1;
            if calls < 3 {
                Err(io::ErrorKind::ResourceBusy.into())
            } else {
                Ok(())
            }
        })
        .unwrap();
        assert_eq!(calls, 3);

        let mut calls = 0;
        let refused: io::Result<()> = retry_contended(|| {
            calls += 1;
            Err(io::ErrorKind::PermissionDenied.into())
        });
        assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(calls, 1);
    }

    #[cfg(unix)]
    #[test]
    fn test_publish_removes_a_replaced_link_to_an_empty_directory_and_not_what_it_names() {
        let temp = TempDir::new().unwrap();
        let empty = temp.path().join("empty");
        let target = temp.path().join("out");
        fs::create_dir(&empty).unwrap();
        std::os::unix::fs::symlink(&empty, &target).unwrap();

        package_export(&target).unwrap();

        assert!(target.join("index.ts").is_file());
        assert!(empty.is_dir());
        assert_eq!(entries(&temp).len(), 2);
    }

    /// A directory the replace policy refuses.
    fn write_hand_written(path: &Path) {
        fs::create_dir(path).unwrap();
        fs::write(path.join("thesis.txt"), "important").unwrap();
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

    /// Refreshing the mtime of a path must not reach through a link (issue #505).
    #[test]
    #[cfg(unix)]
    fn test_touch_dir_does_not_follow_a_link() {
        let dir = TempDir::new().unwrap();
        let victim = dir.path().join("victim.txt");
        fs::write(&victim, "precious").unwrap();
        let past = SystemTime::now() - Duration::from_hours(1);
        fs::File::options()
            .write(true)
            .open(&victim)
            .unwrap()
            .set_modified(past)
            .unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&victim, &link).unwrap();

        FileSystem::touch_dir(&link);

        assert_eq!(fs::metadata(&victim).unwrap().modified().unwrap(), past);
        assert_eq!(fs::read_to_string(&victim).unwrap(), "precious");
    }
}
