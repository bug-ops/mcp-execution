//! Shared path-confinement algorithm for caller-supplied output paths.
//!
//! `mcp-execution-skill`'s `save_skill` and `mcp-execution-server`'s `list_generated_servers`
//! accept an optional caller-supplied relative path (`output_path`, `base_dir`) that must be
//! confined to a trusted base directory, as is each server's own output directory: without
//! confinement, an absolute path, a `..`-relative path, or a path that walks through a symlink
//! planted inside the base directory lets a caller redirect a write anywhere the process can
//! reach (issues #184, #216, #217). Both crates walked an identical component-by-component resolve-and-confine
//! loop with their own error types; [`resolve_confined_path`] is that walk, extracted once so
//! the two copies cannot silently drift apart.
//!
//! On Unix the walk goes from one open directory handle to the next; the private `dir_handle`
//! submodule holds the calls that differ between platforms.
//!
//! The module also holds the symlink-safe terminal opens: [`open_confined_write`] for writing
//! and [`open_regular_file`] for reading.
//!
//! The absolute-path, `..`-component, and file-name pre-checks stay in each crate's own
//! `relative_subpath`/`relative_target` helper, since callers disagree on what an *absent* path
//! means (no subdirectory override, vs. the default `SKILL.md`) and on whether an empty result
//! is legitimate. Only the shared filesystem walk — segment resolution, the lenient intermediate
//! walk, and the terminal-component check — lives here.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

mod dir_handle;

use dir_handle::{DirHandle, Entry, PlainName, path_entry};

use crate::path::{sanitize_path_for_error, validate_path_segment};
use crate::untrusted::sanitize_untrusted_inline;

/// The terminal path component a [`resolve_confined_path`] walk resolves and confinement-checks
/// but deliberately does not create.
///
/// # Examples
///
/// ```
/// use std::assert_matches;
/// use mcp_execution_core::ConfinementTarget;
/// use std::ffi::OsStr;
///
/// let target = ConfinementTarget::File(OsStr::new("SKILL.md"));
/// assert_matches!(target, ConfinementTarget::File(_));
/// ```
///
/// **Precondition:** the name a variant holds must be one plain path component: no separator,
/// root, `.` or `..`. [`resolve_confined_path`] does not check this, so the caller validates the
/// name first. With any other name confinement is not promised (#914).
///
/// This is a closed set: adding a variant is a major change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfinementTarget<'a> {
    /// The caller publishes the directory itself (e.g. via an atomic staged rename), so the
    /// resolved directory is confinement-checked but not created.
    Directory(&'a OsStr),
    /// The caller writes the file itself, so the resolved path is confinement-checked but
    /// neither created nor canonicalized. On Unix [`write_confined_file`] does not write through
    /// a symlink at this exact terminal path, also one planted after that check (issue #496); a
    /// plain [`tokio::fs::write`] does. It does not defend against a symlink swapped in for a
    /// parent directory after the check, nor a hardlink at the target — see its own doc comment
    /// for the residual. The requirement `CONF-004` of `specs/formal/spec.md` states this.
    File(&'a OsStr),
}

/// Errors from walking and confining a path to a base directory.
///
/// Every variant is publicly constructible only by [`resolve_confined_path`] itself; callers map
/// this enum into their own crate-specific error type with a total `From` implementation rather
/// than matching on it directly, since two callers give the same failure different names (e.g.
/// [`ConfinementError::WrongTargetKind`] means "not a directory" for one caller and "not a file"
/// for the other).
///
/// # Examples
///
/// ```
/// use std::assert_matches;
/// use mcp_execution_core::{ConfinementError, resolve_confined_path};
/// use std::path::Path;
///
/// // Segment validation runs before any filesystem access.
/// let err = tokio::runtime::Builder::new_current_thread()
///     .build()
///     .unwrap()
///     .block_on(resolve_confined_path(Path::new("/base"), "..", Path::new(""), None))
///     .unwrap_err();
/// assert_matches!(err, ConfinementError::InvalidSegment { .. });
/// ```
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ConfinementError {
    /// The path segment pushed onto the base directory (e.g. a `server_id`) is empty or is not
    /// a single plain path component.
    #[error("segment must be a single non-empty path segment: {segment:?}")]
    InvalidSegment {
        /// Sanitized display form of the rejected segment (see
        /// [`sanitize_untrusted_inline`](crate::untrusted::sanitize_untrusted_inline)): control
        /// characters, bidi-reordering characters, and other invisible/structural characters are
        /// neutralized, and `&`/`<`/`>` are entity-escaped, since this value is
        /// attacker-controlled and reaches LLM-facing error text. The `{segment:?}` (`Debug`)
        /// formatting above is a required second layer of defense on top of that sanitization,
        /// not incidental — see [`ServerIdError`](crate::ServerIdError)'s doc comment for why it
        /// must not be "simplified" to `{segment}` (`Display`).
        ///
        /// This field is `pub` only because the enum itself is; [`resolve_confined_path`] is the
        /// sole constructor of this variant, and it always passes an already-sanitized string
        /// here. A caller building this variant directly (there are none in this workspace) must
        /// sanitize the value the same way, or a raw value reaches every downstream consumer that
        /// embeds this field (see `mcp-execution-server`'s `OutputDirError::InvalidServerId`, which
        /// moves this field verbatim into its own `server_id` without re-sanitizing).
        segment: String,
    },

    /// The segment's own directory already exists as a symlink, which is rejected outright
    /// regardless of where it points - including at a sibling directory that still resolves
    /// inside the base, which would otherwise pass a resolve-and-confine check (issue #217).
    #[error("segment directory must not be a symlink: {path}")]
    SegmentIsSymlink {
        /// Sanitized display form of the offending path.
        path: String,
    },

    /// The resolved path escapes the segment directory, typically because a path component
    /// resolved through (or is itself) a symlink that points outside it.
    #[error("resolved path escapes the confined directory: {path}")]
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

    /// The terminal component already exists as the kind of entry [`ConfinementTarget`] says it
    /// isn't (a file where [`ConfinementTarget::Directory`] was expected, or a directory where
    /// [`ConfinementTarget::File`] was expected).
    #[error("path exists as the wrong kind of entry: {path}")]
    WrongTargetKind {
        /// Sanitized display form of the offending path.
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

    /// I/O error resolving the base directory or a path component.
    #[error("failed to resolve confined path")]
    Io(#[from] std::io::Error),
}

impl ConfinementError {
    fn escape(path: &Path) -> Self {
        Self::Escape {
            path: sanitize_path_for_error(path),
        }
    }

    fn not_a_directory(path: &Path) -> Self {
        Self::NotADirectory {
            path: sanitize_path_for_error(path),
        }
    }

    fn wrong_target_kind(path: &Path) -> Self {
        Self::WrongTargetKind {
            path: sanitize_path_for_error(path),
        }
    }
}

/// The name of exactly one child of a directory: no separator, root, `.` or `..`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryName(OsString);

impl EntryName {
    /// Accepts `name` when it is byte-equal to its single normal component.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidEntryName`] for any other name.
    #[expect(unused_variables, clippy::needless_pass_by_value, reason = "stub")]
    pub fn new(name: impl Into<OsString>) -> Result<Self, InvalidEntryName> {
        todo!()
    }

    /// The accepted name, unchanged.
    #[must_use]
    pub fn as_os_str(&self) -> &OsStr {
        todo!()
    }
}

/// A name that is not one plain path component.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("not a single path component: {name:?}")]
pub struct InvalidEntryName {
    name: String,
}

/// What an existing directory entry is, without following it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// A directory.
    Dir,
    /// A link.
    Link,
    /// Anything else.
    Other,
}

/// A directory held open: it stays the one that was opened.
#[expect(dead_code, reason = "stub")]
#[derive(Debug)]
pub struct HeldDir {
    dir: DirHandle,
    path: PathBuf,
}

#[expect(unused_variables, reason = "stub")]
impl HeldDir {
    /// The path the directory was reached by, for messages and reads.
    #[must_use]
    pub fn path(&self) -> &Path {
        todo!()
    }

    /// What `name` is in this directory, without following it.
    ///
    /// # Errors
    ///
    /// Returns an error if the entry cannot be examined.
    pub fn entry(&self, name: &EntryName) -> io::Result<Option<EntryKind>> {
        todo!()
    }

    /// Holds the existing child directory `name`.
    ///
    /// # Errors
    ///
    /// Returns [`ConfinementError`] for a link, a gap or a non-directory.
    pub fn open_dir(&self, name: &EntryName) -> Result<Self, ConfinementError> {
        todo!()
    }

    /// Holds the child directory `name`, creating a missing one first.
    ///
    /// # Errors
    ///
    /// Returns [`ConfinementError`] for a link or a non-directory, or if creating it failed.
    pub fn obtain_dir(&self, name: &EntryName) -> Result<Self, ConfinementError> {
        todo!()
    }

    /// Creates or truncates the file `name`, never following a link at it.
    ///
    /// # Errors
    ///
    /// Returns an error if the open failed.
    pub fn open_write(&self, name: &EntryName) -> io::Result<File> {
        todo!()
    }

    /// Creates the file `name`, failing on any existing entry.
    ///
    /// # Errors
    ///
    /// Returns an error if the entry exists or the open failed.
    pub fn create_new(&self, name: &EntryName) -> io::Result<File> {
        todo!()
    }

    /// Renames `from` to `to`, both in this directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the rename failed.
    pub fn rename(&self, from: &EntryName, to: &EntryName) -> io::Result<()> {
        todo!()
    }

    /// Renames `child`, opened from this directory under `from`, to `to`.
    ///
    /// # Errors
    ///
    /// Returns an error, renaming nothing, if `from` no longer names `child`.
    #[expect(clippy::needless_pass_by_value, reason = "stub")]
    pub fn publish_dir(&self, child: Self, from: &EntryName, to: &EntryName) -> io::Result<()> {
        todo!()
    }

    /// Links the file `from` as `to`, both in this directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the link could not be made.
    pub fn hard_link(&self, from: &EntryName, to: &EntryName) -> io::Result<()> {
        todo!()
    }

    /// Removes the file `name`.
    ///
    /// # Errors
    ///
    /// Returns an error if the removal failed.
    pub fn remove_file(&self, name: &EntryName) -> io::Result<()> {
        todo!()
    }
}

/// A file to write: a held directory and a name in it.
#[expect(dead_code, reason = "stub")]
#[derive(Debug)]
pub struct FileTarget {
    dir: HeldDir,
    name: EntryName,
}

#[expect(unused_variables, reason = "stub")]
impl FileTarget {
    /// Holds the parent of `path`, following links in it. No confinement is promised.
    ///
    /// # Errors
    ///
    /// Returns an error if the parent cannot be held or `path` has no file name.
    pub fn at(path: &Path) -> io::Result<Self> {
        todo!()
    }

    /// The held directory.
    #[must_use]
    pub fn dir(&self) -> &HeldDir {
        todo!()
    }

    /// The name of the file in it.
    #[must_use]
    pub fn name(&self) -> &EntryName {
        todo!()
    }

    /// The path of the file, for messages and reads.
    #[must_use]
    pub fn path(&self) -> PathBuf {
        todo!()
    }

    /// Writes `content` to the file, never following a link at its name.
    ///
    /// # Errors
    ///
    /// Returns [`ConfinementError::Io`] if the open or the write failed.
    pub async fn write(self, content: &[u8]) -> Result<(), ConfinementError> {
        todo!()
    }
}

/// A directory an export publishes: its held parent and its name there.
#[expect(dead_code, reason = "stub")]
#[derive(Debug)]
pub struct DirTarget {
    dir: HeldDir,
    name: EntryName,
}

#[expect(unused_variables, reason = "stub")]
impl DirTarget {
    /// Holds the parent of `path`, following links in it. No confinement is promised.
    ///
    /// # Errors
    ///
    /// Returns an error if the parent cannot be held or `path` has no file name.
    pub fn at(path: &Path) -> io::Result<Self> {
        todo!()
    }

    /// The held parent directory.
    #[must_use]
    pub fn dir(&self) -> &HeldDir {
        todo!()
    }

    /// The name of the published directory in it.
    #[must_use]
    pub fn name(&self) -> &EntryName {
        todo!()
    }

    /// The path of the published directory, for messages and reads.
    #[must_use]
    pub fn path(&self) -> PathBuf {
        todo!()
    }
}

/// Walks to `base_dir/segment/relative_dirs`, creating what is missing, and holds it.
///
/// # Errors
///
/// Returns [`ConfinementError`] if the walk would leave `base_dir/segment` or cannot proceed.
#[expect(unused_variables, reason = "stub")]
pub async fn resolve_confined_dir(
    base_dir: &Path,
    segment: &str,
    relative_dirs: &Path,
) -> Result<HeldDir, ConfinementError> {
    todo!()
}

/// Like [`resolve_confined_dir`], and checks `name` in the directory without creating it.
///
/// # Errors
///
/// Returns [`ConfinementError`] as [`resolve_confined_dir`] does, or if `name` is a link or a
/// directory.
#[expect(unused_variables, reason = "stub")]
pub async fn resolve_confined_file(
    base_dir: &Path,
    segment: &str,
    relative_dirs: &Path,
    name: EntryName,
) -> Result<FileTarget, ConfinementError> {
    todo!()
}

/// Holds `base_dir`, creating it when missing, and checks `segment` in it without creating it.
///
/// # Errors
///
/// Returns [`ConfinementError`] if `segment` is not one plain component, is a link or is not a
/// directory.
#[expect(unused_variables, reason = "stub")]
pub async fn resolve_confined_segment(
    base_dir: &Path,
    segment: &str,
) -> Result<DirTarget, ConfinementError> {
    todo!()
}

/// Resolves `segment`, then `relative_dirs`, then `target` (if any), confining every step to
/// `base_dir/segment`.
///
/// `segment` is validated as a single plain path component (see [`validate_path_segment`]) and
/// looked up in `base_dir` (canonicalized once, since `base_dir` itself is trusted, first-party
/// configuration rather than caller input). It is rejected outright if it already exists as a
/// symlink, regardless of where it points, since a resolve-and-confine check alone would accept
/// a symlink from a sibling directory that still resolves under `base_dir` (issue #217).
///
/// Each component of `relative_dirs` is confined to the segment directory (not merely to
/// `base_dir` as a whole) and created if missing; an existing symlink is followed only if it
/// resolves inside the segment directory. `.` is skipped, while `..`, a root and a prefix are
/// rejected. A directory that already exists keeps the caller's spelling in the returned path,
/// which matters on a case-insensitive filesystem; past a followed link the path is the resolved
/// one.
///
/// `target`, when supplied, names the walk's terminal component. It is confinement-checked but
/// deliberately never created, and the returned path is not canonicalized: the caller publishes a
/// [`ConfinementTarget::Directory`] itself via an atomic staged rename and writes a
/// [`ConfinementTarget::File`] itself. `target: None` returns the walked `relative_dirs` chain.
/// An existing terminal symlink is rejected, dangling or not, since a later write would still
/// follow it.
///
/// **Precondition:** the name in `target` must be one plain path component: no separator, root,
/// `.` or `..`. This function does not check it, and with any other name the returned path is not
/// promised to lie in `base_dir/segment` (#914). The confinement of `segment` and `relative_dirs`
/// does not depend on it. `CONF-001` assumes it.
///
/// # What holds while another process changes the tree
///
/// On Unix the walk holds an open handle on each directory it stands in and names one child of it
/// at a time. It never creates a directory through a link, also one that appears during the call.
/// As long as no real directory is moved during the call, every directory it creates is inside
/// `base_dir/segment` when it is created. A directory that is renamed while the walk holds it
/// takes what the walk creates in it along. The requirements `CONF-001` and `CONF-003` of
/// `specs/formal/spec.md` state this; the model and the statements are in `formal/`.
///
/// On other platforms each step checks a path and then uses the path again, and a directory of
/// `relative_dirs` that was already there is resolved as a whole to confirm that it lies in the
/// segment directory. That is a check against the state the walk finds, not a concurrency
/// guarantee.
///
/// On Unix targets other than Linux, Android and Apple platforms the walk needs read permission
/// on each directory it goes through, not only search permission.
///
/// On every platform the returned path is a path, not a handle: what happens to the tree after
/// this function returns is not covered. See [`write_confined_file`] for the write at the
/// terminal path.
///
/// Concurrent callers may resolve the same not-yet-existing path: a directory that another caller
/// created first is looked up and checked like any existing one (issue #491).
///
/// The walk runs on the blocking pool, so dropping the returned future does not stop a walk that
/// already started.
///
/// # Errors
///
/// Returns [`ConfinementError`] if `segment` is empty or not a single plain path segment, if
/// `segment`'s own directory already exists as a symlink, if the resolved path escapes
/// `base_dir/segment` at any step, if a required directory could not be created, if a path
/// component that must be a directory already exists as something else, or if `target`'s
/// terminal component already exists as the wrong kind of entry. An entry that cannot be
/// examined, for example in an unsearchable directory, is [`ConfinementError::Io`]: only "not
/// found" counts as absent.
///
/// # Examples
///
/// ```no_run
/// use mcp_execution_core::{ConfinementTarget, resolve_confined_path};
/// use std::ffi::OsStr;
/// use std::path::Path;
///
/// # async fn example() -> Result<(), mcp_execution_core::ConfinementError> {
/// let path = resolve_confined_path(
///     Path::new("/home/user/.claude/skills"),
///     "github",
///     Path::new(""),
///     Some(ConfinementTarget::File(OsStr::new("SKILL.md"))),
/// )
/// .await?;
/// println!("Resolved to {}", path.display());
/// # Ok(())
/// # }
/// ```
pub async fn resolve_confined_path(
    base_dir: &Path,
    segment: &str,
    relative_dirs: &Path,
    target: Option<ConfinementTarget<'_>>,
) -> Result<PathBuf, ConfinementError> {
    let base_dir = base_dir.to_path_buf();
    let segment = segment.to_owned();
    let relative_dirs = relative_dirs.to_path_buf();
    let target = target.map(OwnedTarget::from);
    tokio::task::spawn_blocking(move || {
        let target = target.as_ref().map(OwnedTarget::as_target);
        walk(&base_dir, &segment, &relative_dirs, target)
    })
    .await
    .map_err(io::Error::other)?
}

/// [`ConfinementTarget`] holding its name, to move into the blocking task.
#[derive(Debug)]
enum OwnedTarget {
    Directory(OsString),
    File(OsString),
}

impl OwnedTarget {
    fn as_target(&self) -> ConfinementTarget<'_> {
        match self {
            Self::Directory(name) => ConfinementTarget::Directory(name),
            Self::File(name) => ConfinementTarget::File(name),
        }
    }
}

impl From<ConfinementTarget<'_>> for OwnedTarget {
    fn from(target: ConfinementTarget<'_>) -> Self {
        match target {
            ConfinementTarget::Directory(name) => Self::Directory(name.to_owned()),
            ConfinementTarget::File(name) => Self::File(name.to_owned()),
        }
    }
}

/// A directory the walk stands in, with the path that led there.
#[derive(Debug)]
struct Position {
    dir: DirHandle,
    path: PathBuf,
}

impl Position {
    fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            dir: self.dir.try_clone()?,
            path: self.path.clone(),
        })
    }
}

/// The blocking body of [`resolve_confined_path`].
fn walk(
    base_dir: &Path,
    segment: &str,
    relative_dirs: &Path,
    target: Option<ConfinementTarget<'_>>,
) -> Result<PathBuf, ConfinementError> {
    let name = validate_path_segment(segment)
        .and_then(PlainName::from_component)
        .ok_or_else(|| ConfinementError::InvalidSegment {
            segment: sanitize_untrusted_inline(segment),
        })?;

    std::fs::create_dir_all(base_dir).map_err(|source| ConfinementError::CreateDir {
        path: sanitize_path_for_error(base_dir),
        source,
    })?;
    let canonical_root = std::fs::canonicalize(base_dir)?;
    let root = DirHandle::open(&canonical_root)?;

    let path = canonical_root.join(name.as_os_str());
    let (entry, _) = obtain(&root, name, &path)?;
    let segment = match entry {
        Entry::Dir(dir) => Position { dir, path },
        Entry::Link => {
            return Err(ConfinementError::SegmentIsSymlink {
                path: sanitize_path_for_error(&path),
            });
        }
        Entry::Other => return Err(ConfinementError::not_a_directory(&path)),
    };
    let end = walk_relative(&segment, relative_dirs)?;

    match target {
        None => Ok(end.path),
        Some(target) => resolve_terminal(&end, &segment.path, target),
    }
}

/// Whether [`obtain`] made the directory or found an entry that was there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    Created,
    Found,
}

/// The entry `name` of `parent`, after creating a directory there if nothing was.
fn obtain(
    parent: &DirHandle,
    name: PlainName<'_>,
    path: &Path,
) -> Result<(Entry<DirHandle>, Origin), ConfinementError> {
    if let Some(entry) = parent.child(name)? {
        return Ok((entry, Origin::Found));
    }
    let origin = match parent.create(name) {
        Ok(()) => Origin::Created,
        Err(source) if source.kind() == ErrorKind::AlreadyExists => Origin::Found,
        Err(source) => {
            return Err(ConfinementError::CreateDir {
                path: sanitize_path_for_error(path),
                source,
            });
        }
    };
    // Looked up again whoever created it: a winner of the race is not trusted.
    let entry = parent
        .child(name)?
        .ok_or_else(|| io::Error::from(ErrorKind::NotFound))?;
    Ok((entry, origin))
}

/// Looks again at a directory that was already there, if its handle does not pin it.
fn recheck(dir: &DirHandle, segment_dir: &Path) -> Result<(), ConfinementError> {
    dir.unpinned_path()
        .map_or(Ok(()), |path| check_resolves_inside(path, segment_dir))
}

/// Resolves all of `path` again: it must still be a directory inside `segment_dir`.
fn check_resolves_inside(path: &Path, segment_dir: &Path) -> Result<(), ConfinementError> {
    let resolved = std::fs::canonicalize(path)?;
    if !resolved.starts_with(segment_dir) {
        return Err(ConfinementError::escape(path));
    }
    if !std::fs::metadata(&resolved)?.is_dir() {
        return Err(ConfinementError::not_a_directory(path));
    }
    Ok(())
}

/// Walks `relative_dirs` down from the segment directory, creating what is missing.
fn walk_relative(segment: &Position, relative_dirs: &Path) -> Result<Position, ConfinementError> {
    let mut current = segment.try_clone()?;
    for component in relative_dirs.components() {
        if component == Component::CurDir {
            continue;
        }
        let path = current.path.join(component);
        let Some(name) = PlainName::from_component(component) else {
            return Err(ConfinementError::escape(&path));
        };
        current = match obtain(&current.dir, name, &path)? {
            (Entry::Dir(dir), origin) => {
                if origin == Origin::Found {
                    recheck(&dir, &segment.path)?;
                }
                Position { dir, path }
            }
            (Entry::Link, _) => follow_link(segment, &path)?,
            (Entry::Other, _) => return Err(ConfinementError::not_a_directory(&path)),
        };
    }
    Ok(current)
}

/// Follows the existing link at `link` if it stays inside the segment directory.
///
/// `canonicalize` only says where to go: the way there is walked again from the held segment
/// directory without following links, so a tree that changed in between is refused.
fn follow_link(segment: &Position, link: &Path) -> Result<Position, ConfinementError> {
    let resolved = std::fs::canonicalize(link)?;
    let below = resolved
        .strip_prefix(&segment.path)
        .map_err(|_| ConfinementError::escape(link))?;

    let mut current = segment.try_clone()?;
    for component in below.components() {
        let name =
            PlainName::from_component(component).ok_or_else(|| ConfinementError::escape(link))?;
        let path = current.path.join(component);
        current = match current.dir.child(name)? {
            Some(Entry::Dir(dir)) => Position { dir, path },
            Some(Entry::Other) => return Err(ConfinementError::not_a_directory(link)),
            Some(Entry::Link) | None => return Err(ConfinementError::escape(link)),
        };
    }
    Ok(current)
}

/// Checks the walk's terminal component per `target`, without creating it.
fn resolve_terminal(
    end: &Position,
    segment_dir: &Path,
    target: ConfinementTarget<'_>,
) -> Result<PathBuf, ConfinementError> {
    match target {
        ConfinementTarget::Directory(name) => {
            let path = end.path.join(name);
            if !path.starts_with(segment_dir) {
                return Err(ConfinementError::escape(&path));
            }
            match terminal_entry(&end.dir, name, &path)? {
                None => {}
                Some(Entry::Link) => return Err(ConfinementError::escape(&path)),
                Some(entry) => {
                    // Only a check: the returned path keeps the caller's spelling.
                    if !std::fs::canonicalize(&path)?.starts_with(segment_dir) {
                        return Err(ConfinementError::escape(&path));
                    }
                    if !matches!(entry, Entry::Dir(())) {
                        return Err(ConfinementError::wrong_target_kind(&path));
                    }
                }
            }
            Ok(path)
        }
        ConfinementTarget::File(name) => {
            let path = end.path.join(name);
            match terminal_entry(&end.dir, name, &path)? {
                Some(Entry::Link) => Err(ConfinementError::escape(&path)),
                Some(Entry::Dir(())) => Err(ConfinementError::wrong_target_kind(&path)),
                Some(Entry::Other) | None => Ok(path),
            }
        }
    }
}

/// The entry at the terminal name, looked up in the held directory when the name is one plain
/// component and by path otherwise.
fn terminal_entry(dir: &DirHandle, name: &OsStr, path: &Path) -> io::Result<Option<Entry>> {
    PlainName::exact(name).map_or_else(|| path_entry(path), |name| dir.entry(name))
}

/// Writes `content` to `path`, refusing to follow a symlink planted at `path`'s exact location
/// after a caller's [`ConfinementTarget::File`] confinement check but before this call.
///
/// [`ConfinementTarget::File`]'s own doc comment calls out the gap this closes: resolving and
/// confinement-checking a file target deliberately does not create it, so nothing stops a
/// symlink from being planted at the resolved path between that check and the caller's write -
/// and a plain [`tokio::fs::write`] would follow it, redirecting the write outside the confined
/// directory (issue #496).
///
/// The entire check-then-write sequence runs inside a single [`tokio::task::spawn_blocking`]
/// call, using `std::fs` rather than `tokio::fs`: this preserves the same atomicity a plain
/// `tokio::fs::write` already had - once the blocking task is queued, dropping the returned
/// future (e.g. because a client disconnected and `rmcp` drops the handler future) does not stop
/// or partially undo a write that already started running on the blocking pool. An async-native
/// version built from `tokio::fs::OpenOptions` plus `AsyncWriteExt::write_all` would not have
/// this property: each `.await` point is a place a dropped future can land between `O_TRUNC`
/// truncating the file and the content actually being written, leaving a 0-byte file behind
/// instead of either the old or the new content — worse than not attempting the write at all.
///
/// On Unix, the open that creates or truncates `path` also carries `O_NOFOLLOW`, so the kernel
/// rejects a symlinked terminal component (dangling or not) as part of that same syscall - there
/// is no separate check-then-write step left for a racing process to land in between *for that
/// exact path*. A pre-existing regular file is still opened and truncated normally: `O_NOFOLLOW`
/// only rejects a symlink at the final path component, so this does not change overwrite
/// semantics for a caller that already decided (via its own `exists()`/`overwrite` check) that
/// clobbering an existing file is fine.
///
/// **Residual gaps, even on Unix**: `O_NOFOLLOW` only guards the *terminal* component. Something
/// with write access further up the confined path (e.g. `{server_id}/` itself) could rename that
/// directory aside and drop a symlink in its place after the caller's confinement check but
/// before this call — the open then traverses the symlinked *parent* and still escapes, one
/// directory level up from what a flag on the final `open` call can see. A hardlink planted at
/// `path` (same filesystem) is also not a symlink, so `O_NOFOLLOW` does not reject it, and the
/// write clobbers whatever the hardlink points at. Neither is defended against here. The
/// confinement walk holds directory descriptors on Unix but returns a path, so closing the parent
/// gap would need a write through the walk's descriptor rather than a flag on the terminal open.
///
/// Windows has no usable equivalent for this specific open, even though `custom_flags` is exposed
/// there too (`std::fs::OpenOptions::custom_flags` via `std::os::windows::fs::OpenOptionsExt`):
/// `FILE_FLAG_OPEN_REPARSE_POINT`, the flag that opens a reparse point (Windows's symlink
/// mechanism) itself, is documented by `CreateFileW` as unusable together with `CREATE_ALWAYS` —
/// which is exactly what a `create(true).truncate(true)` open maps to — and even where it can be
/// used, it does not reject on open the way `O_NOFOLLOW` does; it hands back a handle to the link
/// itself, which a plain write would still land on. So Windows relies solely on an
/// immediately-preceding [`std::fs::symlink_metadata`] check, still inside the same blocking
/// closure and so still with no yield point in between - this narrows the window against a
/// symlink already present when the check runs, but remains genuinely open (not just narrowed) to
/// a symlink a racing *process* plants between that check and the `open` call, since there is no
/// single-syscall check-and-open on this platform. This crate's test suite has no Windows symlink
/// coverage — creating a symlink there requires a privilege most CI runners don't grant.
///
/// # Errors
///
/// Returns [`ConfinementError::Io`] if the symlink check (Windows only), the open, or the write
/// failed - including the platform's "too many levels of symbolic links" error on Unix when
/// `path`'s terminal component is a symlink - or if the blocking task itself panicked.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::write_confined_file;
/// use tempfile::TempDir;
///
/// let dir = TempDir::new().unwrap();
/// let path = dir.path().join("SKILL.md");
/// tokio::runtime::Builder::new_current_thread()
///     .build()
///     .unwrap()
///     .block_on(write_confined_file(&path, b"---\nname: demo\n---\n"))
///     .unwrap();
/// assert_eq!(std::fs::read(&path).unwrap(), b"---\nname: demo\n---\n");
/// ```
pub async fn write_confined_file(path: &Path, content: &[u8]) -> Result<(), ConfinementError> {
    let path = path.to_path_buf();
    let content = content.to_vec();
    // The first `?` propagates a `JoinError` (the blocking task panicked or was cancelled,
    // wrapped via `Error::other`); the second propagates `write_confined_file_blocking`'s own
    // `io::Result`. Both convert to `ConfinementError` via its `#[from] std::io::Error` variant.
    tokio::task::spawn_blocking(move || write_confined_file_blocking(&path, &content))
        .await
        .map_err(std::io::Error::other)??;
    Ok(())
}

/// The synchronous body of [`write_confined_file`], run inside a single `spawn_blocking` call so
/// the check-then-write sequence is atomic with respect to the calling future being dropped.
fn write_confined_file_blocking(path: &Path, content: &[u8]) -> std::io::Result<()> {
    let mut file = open_confined_write(path)?;
    file.write_all(content)?;
    file.flush()
}

/// Opens `path` for writing, refusing to follow a pre-existing symlink planted at that exact
/// location.
///
/// The same guard [`write_confined_file`] applies, factored out as its own blocking, synchronous
/// primitive. [`write_confined_file`] stages content in memory and writes it to its *final* path
/// in one call; a caller that instead needs to stage into a separate `.tmp` path and `rename` it into
/// place (e.g. `mcp-execution-files`' `write_file_atomic`) cannot reuse that function directly,
/// since the symlink race it closes is specific to the exact path passed in — here, the `.tmp`
/// staging path rather than the final one (issue #504). Exposing this primitive lets both crates
/// share one guard instead of each hand-rolling its own.
///
/// On Unix, the open that creates or truncates `path` carries `O_NOFOLLOW`, so the kernel rejects
/// a symlinked terminal component (dangling or not) as part of that same syscall: nothing is
/// written through a link at the last name. This is a Unix claim, stated in
/// `specs/formal/spec.md` as `CONF-004` (`writeLandsInHeldDir`, `writeRefusesTerminalLink` in
/// `formal/`): while every entry along the parent still leads to the directory the confinement
/// walk held there, the write lands in that directory. Windows has no
/// equivalent flag usable together with `create(true).truncate(true)` (see
/// [`write_confined_file`]'s doc comment for why), so it relies solely on a
/// [`std::fs::symlink_metadata`] pre-check with no yield point before the open — this narrows but
/// does not close the window against a symlink planted by a racing process between the two.
///
/// A pre-existing regular file is still opened and truncated normally: this only rejects a
/// symlink at the final path component, not an ordinary overwrite.
///
/// **Residual gaps, even on Unix**: `O_NOFOLLOW` only guards the *terminal* component. Something
/// with write access further up the path could swap a parent directory for a symlink after the
/// caller's confinement check but before this call, and the open would then traverse it. A
/// hardlink planted at `path` (same filesystem) is not a symlink either, so it is not rejected:
/// the write clobbers whatever the hardlink points at, and a `rename` of a staged file opened
/// through one would leave the victim holding attacker-controlled content. The two cases are the
/// residual theorems `residualParentSwap` and `residualHardlink` of `CONF-004` in `formal/`. See
/// [`write_confined_file`] for the full discussion.
///
/// # Errors
///
/// Returns an error if the symlink check (Windows only) or the open failed — including the
/// platform's "too many levels of symbolic links" error on Unix when `path`'s terminal component
/// is a symlink.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::open_confined_write;
/// use std::io::Write;
/// use tempfile::TempDir;
///
/// let dir = TempDir::new().unwrap();
/// let path = dir.path().join("staged.tmp");
/// let mut file = open_confined_write(&path).unwrap();
/// file.write_all(b"content").unwrap();
/// ```
pub fn open_confined_write(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(not(unix))]
    if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(std::io::Error::new(
            ErrorKind::AlreadyExists,
            "refusing to write through a pre-existing symlink",
        ));
    }

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    // No Windows equivalent: `FILE_FLAG_OPEN_REPARSE_POINT` is documented as unusable together
    // with `CREATE_ALWAYS` (what `create(true).truncate(true)` maps to), and even where usable it
    // doesn't reject on open the way `O_NOFOLLOW` does - see this function's doc comment. Windows
    // relies solely on the `symlink_metadata` pre-check above.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }

    options.open(path)
}

/// Refusal reasons of [`open_regular_file`]. Messages never name the path.
///
/// # Examples
///
/// ```
/// use std::assert_matches;
/// use mcp_execution_core::{RegularFileError, open_regular_file};
///
/// let dir = tempfile::tempdir().unwrap();
/// assert_matches!(
///     open_regular_file(&dir.path().join("absent")),
///     Err(RegularFileError::NotFound)
/// );
/// ```
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum RegularFileError {
    /// Nothing exists at the path.
    #[error("file not found")]
    NotFound,

    /// The terminal component is a symbolic link.
    #[error("file is a symbolic link")]
    Link,

    /// The path is a directory, FIFO, socket, device, or a reparse point other than a symlink.
    #[error("not a regular file")]
    NotRegularFile,

    /// The file could not be opened or examined.
    #[error("file is unreadable")]
    Io(#[source] io::Error),
}

/// Opens `path` for reading and proves that the opened file is a regular, non-symlink file.
///
/// Use this instead of checking the path and opening it afterwards: here the check is made on the
/// opened handle, so nothing can be swapped in between. On Unix the open carries
/// `O_NOFOLLOW | O_NONBLOCK` and the type check is an `fstat`, so a FIFO never blocks. On Windows
/// the open carries `FILE_FLAG_OPEN_REPARSE_POINT` and the opened handle's attributes are checked,
/// so every reparse point is refused.
///
/// Only the terminal component is guarded: a symlinked parent directory is followed. No size
/// limit applies, so the caller bounds its own read. The call blocks, so async callers must move
/// it off the executor.
///
/// # Errors
///
/// Returns a [`RegularFileError`] naming why `path` was refused.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::open_regular_file;
/// use std::io::Read as _;
///
/// let dir = tempfile::tempdir().unwrap();
/// let path = dir.path().join("data.txt");
/// std::fs::write(&path, "content").unwrap();
///
/// let mut text = String::new();
/// open_regular_file(&path)
///     .unwrap()
///     .take(1024)
///     .read_to_string(&mut text)
///     .unwrap();
/// assert_eq!(text, "content");
/// ```
pub fn open_regular_file(path: &Path) -> Result<File, RegularFileError> {
    let file = open_no_follow(path)?;
    if file.metadata().map_err(open_error)?.is_file() {
        Ok(file)
    } else {
        Err(RegularFileError::NotRegularFile)
    }
}

#[cfg(unix)]
fn open_no_follow(path: &Path) -> Result<File, RegularFileError> {
    use std::os::unix::fs::OpenOptionsExt as _;

    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| match error.raw_os_error() {
            Some(libc::ELOOP) => RegularFileError::Link,
            // A socket cannot be opened at all: `ENXIO` on Linux, `EOPNOTSUPP` on macOS.
            Some(libc::ENXIO | libc::EOPNOTSUPP) => RegularFileError::NotRegularFile,
            _ => open_error(error),
        })
}

// FILE_FLAG_OPEN_REPARSE_POINT opens a link itself instead of its target; the handle is then
// judged by its own attributes, so there is no check-then-open window.
#[cfg(windows)]
fn open_no_follow(path: &Path) -> Result<File, RegularFileError> {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};

    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    // Lets a directory open, so it is reported as `NotRegularFile` instead of an access error.
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map_err(open_error)?;
    let metadata = file.metadata().map_err(open_error)?;
    if metadata.file_type().is_symlink() {
        Err(RegularFileError::Link)
    } else if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        Err(RegularFileError::NotRegularFile)
    } else {
        Ok(file)
    }
}

fn open_error(error: io::Error) -> RegularFileError {
    if error.kind() == ErrorKind::NotFound {
        RegularFileError::NotFound
    } else {
        RegularFileError::Io(error)
    }
}

/// Resolves `relative` under `base_dir` for a read-only scan, confining the result to `base_dir`
/// without creating anything.
///
/// This is the read-only sibling of [`resolve_confined_path`], for callers that address a
/// directory *inside* the base (no per-server `segment`) and only list it. Unlike the writing
/// walk, nothing is created and a missing `base_dir` or target is not an error: a path that does
/// not exist yet is returned lexically joined, so the caller's own existence check yields an
/// empty result. When the joined path exists it is canonicalized and re-checked against the
/// canonicalized `base_dir`, which rejects a symlink planted inside `base_dir` that points
/// outside it. Unlike [`resolve_confined_path`]'s segment directory, an in-base symlink is
/// resolved and reconfirmed rather than rejected outright.
///
/// "Missing" means `tokio::fs::metadata` (which follows symlinks) fails for any reason, as with
/// [`Path::exists`]: a dangling symlink, a non-directory parent, or an unreadable parent
/// (`EACCES`) are all returned lexically joined rather than as errors. This is deliberate: the
/// link is never followed, so nothing escapes, and the caller's own existence check yields an
/// empty result.
///
/// An empty `relative` returns `base_dir` unchanged. An absolute or `..`-containing `relative` is
/// rejected as [`ConfinementError::Escape`], since [`Path::starts_with`] compares components
/// without normalizing `..` and so cannot catch it lexically.
///
/// # Errors
///
/// Returns [`ConfinementError::Escape`] if `relative` is rooted, prefixed, or contains `..`, or
/// if the joined path resolves outside `base_dir`; [`ConfinementError::Io`] if canonicalizing
/// an existing path fails.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::resolve_confined_existing;
/// use std::path::Path;
/// use tempfile::TempDir;
///
/// # tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
/// let base = TempDir::new().unwrap();
/// let missing = resolve_confined_existing(base.path(), Path::new("not/there")).await.unwrap();
/// assert_eq!(missing, base.path().join("not/there"));
/// assert!(!missing.exists());
/// # });
/// ```
pub async fn resolve_confined_existing(
    base_dir: &Path,
    relative: &Path,
) -> Result<PathBuf, ConfinementError> {
    if relative.is_empty() {
        return Ok(base_dir.to_path_buf());
    }
    if relative.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return Err(ConfinementError::escape(relative));
    }

    let joined = base_dir.join(relative);
    if !joined.starts_with(base_dir) {
        return Err(ConfinementError::escape(&joined));
    }
    // Follows symlinks and treats any error as "missing", like `Path::exists`.
    if tokio::fs::metadata(&joined).await.is_err() {
        return Ok(joined);
    }

    let canonical_root = tokio::fs::canonicalize(base_dir).await?;
    let canonical_joined = tokio::fs::canonicalize(&joined).await?;
    if !canonical_joined.starts_with(&canonical_root) {
        return Err(ConfinementError::escape(&joined));
    }
    Ok(canonical_joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #861: a cause is in `source()` only, so walking the chain prints it once.
    #[test]
    fn io_causes_are_not_repeated_in_display() {
        const CAUSE: &str = "the-underlying-cause";
        let io = || std::io::Error::other(CAUSE);
        let errors: [Box<dyn std::error::Error>; 3] = [
            Box::new(ConfinementError::CreateDir {
                path: "p".to_string(),
                source: io(),
            }),
            Box::new(ConfinementError::from(io())),
            Box::new(RegularFileError::Io(io())),
        ];
        for error in errors {
            assert!(!error.to_string().contains(CAUSE), "{error}");
            assert_eq!(error.source().unwrap().to_string(), CAUSE);
        }
    }
    use std::assert_matches;
    use tempfile::TempDir;

    #[test]
    fn open_regular_file_reads_a_regular_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("data");
        std::fs::write(&path, "content").unwrap();

        let text = std::io::read_to_string(open_regular_file(&path).unwrap()).unwrap();

        assert_eq!(text, "content");
    }

    #[test]
    fn open_regular_file_reports_a_missing_file() {
        let dir = TempDir::new().unwrap();

        let outcome = open_regular_file(&dir.path().join("absent"));

        assert_matches!(outcome, Err(RegularFileError::NotFound));
    }

    #[test]
    fn open_regular_file_refuses_a_directory() {
        let dir = TempDir::new().unwrap();

        let outcome = open_regular_file(dir.path());

        assert_matches!(outcome, Err(RegularFileError::NotRegularFile));
    }

    #[cfg(unix)]
    #[test]
    fn open_regular_file_refuses_a_symlink_even_to_a_regular_file() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, "content").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let outcome = open_regular_file(&link);

        assert_matches!(outcome, Err(RegularFileError::Link));
    }

    #[cfg(unix)]
    #[test]
    fn open_regular_file_follows_a_symlinked_parent_directory() {
        let dir = TempDir::new().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("data"), "content").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        assert_matches!(open_regular_file(&link.join("data")), Ok(_));
    }

    #[cfg(unix)]
    #[test]
    fn open_regular_file_refuses_a_fifo_without_blocking() {
        let dir = TempDir::new().unwrap();
        let fifo = dir.path().join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success(), "mkfifo failed");

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(open_regular_file(&fifo));
        });
        let outcome = rx.recv_timeout(std::time::Duration::from_secs(10));

        assert_matches!(outcome, Ok(Err(RegularFileError::NotRegularFile)));
    }

    #[cfg(unix)]
    #[test]
    fn open_regular_file_refuses_a_socket() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("sock");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();

        let outcome = open_regular_file(&path);

        assert_matches!(outcome, Err(RegularFileError::NotRegularFile));
    }

    #[tokio::test]
    async fn empty_relative_returns_base_unchanged() {
        let base = TempDir::new().unwrap();
        let resolved = resolve_confined_existing(base.path(), Path::new(""))
            .await
            .unwrap();
        assert_eq!(resolved, base.path());
    }

    #[tokio::test]
    async fn missing_base_and_target_resolve_without_creating_anything() {
        let base = TempDir::new().unwrap();
        let missing_base = base.path().join("no-base");
        let resolved = resolve_confined_existing(&missing_base, Path::new("a/b"))
            .await
            .unwrap();
        assert_eq!(resolved, missing_base.join("a/b"));
        assert!(!missing_base.exists());
    }

    #[tokio::test]
    async fn existing_directory_is_canonicalized() {
        let base = TempDir::new().unwrap();
        std::fs::create_dir_all(base.path().join("a/b")).unwrap();
        let resolved = resolve_confined_existing(base.path(), Path::new("a/b"))
            .await
            .unwrap();
        assert_eq!(resolved, base.path().canonicalize().unwrap().join("a/b"));
    }

    #[tokio::test]
    async fn parent_and_absolute_components_are_rejected() {
        let base = TempDir::new().unwrap();
        for bad in ["../x", "a/../../x", "/etc"] {
            let err = resolve_confined_existing(base.path(), Path::new(bad))
                .await
                .unwrap_err();
            assert_matches!(err, ConfinementError::Escape { .. }, "{bad}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlink_escaping_base_is_rejected() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        std::os::unix::fs::symlink(outside.path(), base.path().join("link")).unwrap();
        let err = resolve_confined_existing(base.path(), Path::new("link"))
            .await
            .unwrap_err();
        assert_matches!(err, ConfinementError::Escape { .. });
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dangling_symlink_is_treated_as_missing() {
        let base = TempDir::new().unwrap();
        let link = base.path().join("link");
        std::os::unix::fs::symlink(base.path().join("gone"), &link).unwrap();
        let resolved = resolve_confined_existing(base.path(), Path::new("link"))
            .await
            .unwrap();
        assert_eq!(resolved, link);
    }

    #[tokio::test]
    async fn metadata_error_is_treated_as_missing() {
        let base = TempDir::new().unwrap();
        std::fs::write(base.path().join("file"), "x").unwrap();
        let resolved = resolve_confined_existing(base.path(), Path::new("file/child"))
            .await
            .unwrap();
        assert_eq!(resolved, base.path().join("file/child"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlink_staying_inside_base_is_resolved() {
        let base = TempDir::new().unwrap();
        std::fs::create_dir(base.path().join("real")).unwrap();
        std::os::unix::fs::symlink(base.path().join("real"), base.path().join("link")).unwrap();
        let resolved = resolve_confined_existing(base.path(), Path::new("link"))
            .await
            .unwrap();
        assert_eq!(resolved, base.path().canonicalize().unwrap().join("real"));
    }

    #[tokio::test]
    async fn target_none_returns_segment_dir_and_creates_nothing_beyond_it() {
        let base = TempDir::new().unwrap();
        let resolved = resolve_confined_path(base.path(), "my-server", Path::new(""), None)
            .await
            .unwrap();
        let canonical_base = base.path().canonicalize().unwrap();
        assert_eq!(resolved, canonical_base.join("my-server"));
    }

    #[tokio::test]
    async fn leading_cur_dir_resolves_like_its_normalized_form() {
        let base = TempDir::new().unwrap();
        let with_cur_dir = resolve_confined_path(
            base.path(),
            "my-server",
            Path::new("./nested"),
            Some(ConfinementTarget::File(OsStr::new("out.txt"))),
        )
        .await
        .unwrap();
        let normalized = resolve_confined_path(
            base.path(),
            "my-server",
            Path::new("nested"),
            Some(ConfinementTarget::File(OsStr::new("out.txt"))),
        )
        .await
        .unwrap();
        assert_eq!(with_cur_dir, normalized);
    }

    #[tokio::test]
    async fn segment_empty_is_rejected() {
        let base = TempDir::new().unwrap();
        let err = resolve_confined_path(base.path(), "", Path::new(""), None)
            .await
            .unwrap_err();
        assert_matches!(err, ConfinementError::InvalidSegment { .. });
    }

    #[tokio::test]
    async fn segment_with_parent_traversal_is_rejected() {
        let base = TempDir::new().unwrap();
        let err = resolve_confined_path(base.path(), "..", Path::new(""), None)
            .await
            .unwrap_err();
        assert_matches!(err, ConfinementError::InvalidSegment { .. });
    }

    /// Issue #452: a segment rejected for containing a path separator can still carry
    /// printable-but-disallowed characters (`&`, `<`, `>`, emoji) elsewhere in it; none of those
    /// may reach the error message unescaped.
    #[tokio::test]
    async fn segment_with_hostile_characters_is_escaped_in_error() {
        let base = TempDir::new().unwrap();
        for (candidate, escaped) in [
            ("a/b&c", "a/b&amp;c"),
            ("a/b<c", "a/b&lt;c"),
            ("a/b>c", "a/b&gt;c"),
        ] {
            let err = resolve_confined_path(base.path(), candidate, Path::new(""), None)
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
    async fn segment_with_emoji_is_left_unchanged_in_error() {
        let base = TempDir::new().unwrap();
        let err = resolve_confined_path(base.path(), "a/b\u{1F600}c", Path::new(""), None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("a/b\u{1F600}c"));
    }

    /// A legitimate non-ASCII segment must pass through `sanitize_untrusted_inline` unchanged;
    /// only the separator that triggers `InvalidSegment` is the actual problem here.
    #[tokio::test]
    async fn segment_with_legitimate_non_ascii_is_left_unchanged_in_error() {
        let base = TempDir::new().unwrap();
        let err = resolve_confined_path(base.path(), "café/menu_日本語", Path::new(""), None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("café/menu_日本語"));
    }

    /// `sanitize_untrusted_inline` deliberately leaves U+200D (ZERO WIDTH JOINER) untouched (see
    /// its own doc comment), so `InvalidSegment`'s stored `segment` field still carries a raw
    /// ZWJ. This is only safe because `{segment:?}` (`Debug`) formatting escapes it to
    /// `\u{200d}` rather than emitting it verbatim — this test pins that second layer of
    /// defense, mirroring `ServerIdError`'s equivalent regression test.
    #[tokio::test]
    async fn segment_with_zwj_is_debug_escaped_in_error() {
        let base = TempDir::new().unwrap();
        let err = resolve_confined_path(base.path(), "a/b\u{200D}c", Path::new(""), None)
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
    async fn segment_with_path_separator_is_rejected() {
        let base = TempDir::new().unwrap();
        let err = resolve_confined_path(base.path(), "a/b", Path::new(""), None)
            .await
            .unwrap_err();
        assert_matches!(err, ConfinementError::InvalidSegment { .. });
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn segment_dir_symlink_to_outside_is_rejected() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        std::os::unix::fs::symlink(outside.path(), base.path().join("my-server")).unwrap();

        let err = resolve_confined_path(base.path(), "my-server", Path::new(""), None)
            .await
            .unwrap_err();
        assert_matches!(err, ConfinementError::SegmentIsSymlink { .. });
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn segment_dir_symlink_to_sibling_is_rejected() {
        let base = TempDir::new().unwrap();
        tokio::fs::create_dir_all(base.path().join("server-a"))
            .await
            .unwrap();
        std::os::unix::fs::symlink(base.path().join("server-a"), base.path().join("server-b"))
            .unwrap();

        let err = resolve_confined_path(base.path(), "server-b", Path::new(""), None)
            .await
            .unwrap_err();
        assert_matches!(err, ConfinementError::SegmentIsSymlink { .. });
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn segment_dir_that_is_a_regular_file_is_rejected() {
        let base = TempDir::new().unwrap();
        tokio::fs::write(base.path().join("my-server"), "oops")
            .await
            .unwrap();

        let err = resolve_confined_path(base.path(), "my-server", Path::new(""), None)
            .await
            .unwrap_err();
        assert_matches!(err, ConfinementError::NotADirectory { .. });
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn lenient_walk_symlinked_intermediate_escape_is_rejected() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let server_dir = base.path().join("my-server");
        tokio::fs::create_dir_all(&server_dir).await.unwrap();
        std::os::unix::fs::symlink(outside.path(), server_dir.join("escape")).unwrap();

        let err = resolve_confined_path(base.path(), "my-server", Path::new("escape/custom"), None)
            .await
            .unwrap_err();
        assert_matches!(err, ConfinementError::Escape { .. });
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn lenient_walk_regular_file_intermediate_is_rejected() {
        let base = TempDir::new().unwrap();
        let server_dir = base.path().join("my-server");
        tokio::fs::create_dir_all(&server_dir).await.unwrap();
        tokio::fs::write(server_dir.join("not-a-dir"), "oops")
            .await
            .unwrap();

        let err = resolve_confined_path(
            base.path(),
            "my-server",
            Path::new("not-a-dir/custom"),
            None,
        )
        .await
        .unwrap_err();
        assert_matches!(err, ConfinementError::NotADirectory { .. });
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn lenient_walk_symlink_loop_surfaces_as_io() {
        let base = TempDir::new().unwrap();
        let server_dir = base.path().join("my-server");
        tokio::fs::create_dir_all(&server_dir).await.unwrap();
        std::os::unix::fs::symlink("a", server_dir.join("a")).unwrap();

        let err = resolve_confined_path(base.path(), "my-server", Path::new("a/custom"), None)
            .await
            .unwrap_err();
        assert_matches!(err, ConfinementError::Io(_));
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn dangling_symlink_at_terminal_is_rejected_under_both_targets() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let dangling_target = outside.path().join("does-not-exist");

        let server_dir = base.path().join("my-server");
        tokio::fs::create_dir_all(&server_dir).await.unwrap();
        std::os::unix::fs::symlink(&dangling_target, server_dir.join("custom")).unwrap();

        let dir_err = resolve_confined_path(
            base.path(),
            "my-server",
            Path::new(""),
            Some(ConfinementTarget::Directory(OsStr::new("custom"))),
        )
        .await
        .unwrap_err();
        assert_matches!(dir_err, ConfinementError::Escape { .. });

        let file_err = resolve_confined_path(
            base.path(),
            "my-server",
            Path::new(""),
            Some(ConfinementTarget::File(OsStr::new("custom"))),
        )
        .await
        .unwrap_err();
        assert_matches!(file_err, ConfinementError::Escape { .. });
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn symlink_to_existing_outside_file_at_terminal_is_rejected_under_both_targets() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("real");
        tokio::fs::write(&outside_file, "outside").await.unwrap();

        let server_dir = base.path().join("my-server");
        tokio::fs::create_dir_all(&server_dir).await.unwrap();
        std::os::unix::fs::symlink(&outside_file, server_dir.join("custom")).unwrap();

        let dir_err = resolve_confined_path(
            base.path(),
            "my-server",
            Path::new(""),
            Some(ConfinementTarget::Directory(OsStr::new("custom"))),
        )
        .await
        .unwrap_err();
        assert_matches!(dir_err, ConfinementError::Escape { .. });

        let file_err = resolve_confined_path(
            base.path(),
            "my-server",
            Path::new(""),
            Some(ConfinementTarget::File(OsStr::new("custom"))),
        )
        .await
        .unwrap_err();
        assert_matches!(file_err, ConfinementError::Escape { .. });
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn terminal_exists_as_the_other_kind_under_both_targets() {
        let base = TempDir::new().unwrap();
        let server_dir = base.path().join("my-server");
        tokio::fs::create_dir_all(&server_dir).await.unwrap();
        tokio::fs::write(server_dir.join("custom"), "oops")
            .await
            .unwrap();

        // A regular file where a directory was expected.
        let dir_err = resolve_confined_path(
            base.path(),
            "my-server",
            Path::new(""),
            Some(ConfinementTarget::Directory(OsStr::new("custom"))),
        )
        .await
        .unwrap_err();
        assert_matches!(dir_err, ConfinementError::WrongTargetKind { .. });

        // A directory where a file was expected.
        let other_server_dir = base.path().join("other-server");
        tokio::fs::create_dir_all(other_server_dir.join("custom"))
            .await
            .unwrap();
        let file_err = resolve_confined_path(
            base.path(),
            "other-server",
            Path::new(""),
            Some(ConfinementTarget::File(OsStr::new("custom"))),
        )
        .await
        .unwrap_err();
        assert_matches!(file_err, ConfinementError::WrongTargetKind { .. });
    }

    /// Issue #491: two callers racing to resolve the same not-yet-existing segment directory
    /// must both succeed - the loser's `create_dir` failing with `AlreadyExists` must be
    /// tolerated and the winner's directory re-validated, not surfaced as a hard error.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_first_time_segment_creation_both_succeed() {
        let base = TempDir::new().unwrap();
        let base_a = base.path().to_path_buf();
        let base_b = base_a.clone();

        let task_a = tokio::spawn(async move {
            resolve_confined_path(&base_a, "my-server", Path::new(""), None).await
        });
        let task_b = tokio::spawn(async move {
            resolve_confined_path(&base_b, "my-server", Path::new(""), None).await
        });

        let (a, b) = tokio::join!(task_a, task_b);
        assert_eq!(a.unwrap().unwrap(), b.unwrap().unwrap());
    }

    /// Same race as above, one level deeper in the lenient `relative_dirs` walk.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_first_time_relative_dir_creation_both_succeed() {
        let base = TempDir::new().unwrap();
        tokio::fs::create_dir_all(base.path().join("my-server"))
            .await
            .unwrap();
        let base_a = base.path().to_path_buf();
        let base_b = base_a.clone();

        let task_a = tokio::spawn(async move {
            resolve_confined_path(&base_a, "my-server", Path::new("nested"), None).await
        });
        let task_b = tokio::spawn(async move {
            resolve_confined_path(&base_b, "my-server", Path::new("nested"), None).await
        });

        let (a, b) = tokio::join!(task_a, task_b);
        assert_eq!(a.unwrap().unwrap(), b.unwrap().unwrap());
    }

    /// `write_confined_file`'s check-then-write sequence must run inside a single
    /// `spawn_blocking` call so it is atomic with respect to the calling future being dropped
    /// (e.g. `rmcp` dropping `save_skill`'s handler future on client disconnect) - an
    /// async-native version built from `tokio::fs::OpenOptions` plus `AsyncWriteExt::write_all`
    /// has multiple `.await` points, any of which a dropped future can land between `O_TRUNC`
    /// truncating the file and the content being written, leaving a 0-byte file behind. Aborting
    /// the spawned task immediately after starting it and re-reading the file must therefore
    /// always observe either the untouched pre-existing content or the fully written new content
    /// - never a partial or empty file.
    ///
    /// A single iteration only lands the abort inside the vulnerable window often enough to
    /// discriminate the fix from the pre-fix async-await implementation about 60% of the time, so
    /// this loops several times rather than relying on one attempt.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn write_confined_file_survives_future_drop_without_partial_write() {
        const OLD: &[u8] = b"old-content-should-survive-or-be-fully-replaced";
        const NEW: &[u8] = b"new-content-0123456789";

        for _ in 0..8 {
            let base = TempDir::new().unwrap();
            let path = base.path().join("SKILL.md");
            tokio::fs::write(&path, OLD).await.unwrap();

            let spawn_path = path.clone();
            let handle = tokio::spawn(async move { write_confined_file(&spawn_path, NEW).await });
            std::thread::sleep(std::time::Duration::from_micros(1));
            handle.abort();
            let _ = handle.await;

            // Poll briefly rather than a flat settle sleep: a blocking task that was already
            // running when `abort` fired cannot be interrupted mid-flight, but a write this
            // small finishes in well under a millisecond once scheduled, so most iterations
            // don't need to wait at all.
            let mut content = tokio::fs::read(&path).await.unwrap();
            for _ in 0..50 {
                if content.as_slice() == OLD || content.as_slice() == NEW {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
                content = tokio::fs::read(&path).await.unwrap();
            }

            assert!(
                content.as_slice() == OLD || content.as_slice() == NEW,
                "partial/corrupt content observed: {content:?}"
            );
        }
    }

    #[tokio::test]
    async fn write_confined_file_creates_new_file() {
        let base = TempDir::new().unwrap();
        let path = base.path().join("SKILL.md");
        write_confined_file(&path, b"content").await.unwrap();
        assert_eq!(tokio::fs::read(&path).await.unwrap(), b"content");
    }

    /// `write_confined_file` must preserve the overwrite semantics of a plain `tokio::fs::write`
    /// for a pre-existing regular file - only a symlink at the terminal component is rejected.
    #[tokio::test]
    async fn write_confined_file_overwrites_existing_regular_file() {
        let base = TempDir::new().unwrap();
        let path = base.path().join("SKILL.md");
        tokio::fs::write(&path, b"old").await.unwrap();
        write_confined_file(&path, b"new").await.unwrap();
        assert_eq!(tokio::fs::read(&path).await.unwrap(), b"new");
    }

    /// Issue #496: a symlink planted at the confined path after `resolve_confined_path`'s own
    /// `ConfinementTarget::File` check (which deliberately leaves the terminal component
    /// uncreated) must not be followed by the write that lands there.
    #[tokio::test]
    #[cfg(unix)]
    async fn write_confined_file_rejects_a_symlink_planted_at_the_target() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("real.md");

        let confined_path = base.path().join("SKILL.md");
        std::os::unix::fs::symlink(&outside_file, &confined_path).unwrap();

        let err = write_confined_file(&confined_path, b"attacker-controlled")
            .await
            .unwrap_err();
        // Not asserting the specific errno here: `O_NOFOLLOW` on a symlink is `ELOOP` on
        // Linux/macOS, but other Unix flavors (e.g. FreeBSD) surface `EMLINK` instead. The
        // load-bearing assertions are that it's an I/O failure at all, and that the write never
        // reached the symlink's target.
        assert_matches!(err, ConfinementError::Io(_));
        assert!(!outside_file.exists());
    }

    /// A resolved link only says where to go; the way is walked from the held directory.
    #[cfg(unix)]
    #[test]
    fn follow_link_refuses_a_path_the_held_segment_does_not_have() {
        let base = TempDir::new().unwrap();
        let path = base.path().canonicalize().unwrap().join("segment");
        std::fs::create_dir(&path).unwrap();
        let held = Position {
            dir: DirHandle::open(&path).unwrap(),
            path: path.clone(),
        };
        std::fs::rename(&path, path.with_file_name("moved")).unwrap();
        std::fs::create_dir_all(path.join("real")).unwrap();
        std::os::unix::fs::symlink("real", path.join("link")).unwrap();

        let outcome = follow_link(&held, &path.join("link"));

        assert_matches!(outcome, Err(ConfinementError::Escape { .. }));
    }

    /// Where a handle is only a path, an existing directory is confirmed by all of its path.
    #[cfg(unix)]
    #[test]
    fn check_resolves_inside_follows_every_component() {
        let base = TempDir::new().unwrap();
        let root = base.path().canonicalize().unwrap();
        let segment = root.join("segment");
        std::fs::create_dir_all(segment.join("real/child")).unwrap();
        std::fs::create_dir_all(root.join("other/child")).unwrap();
        std::os::unix::fs::symlink(root.join("other"), segment.join("link")).unwrap();

        check_resolves_inside(&segment.join("real/child"), &segment).unwrap();
        let outcome = check_resolves_inside(&segment.join("link/child"), &segment);

        assert_matches!(outcome, Err(ConfinementError::Escape { .. }));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_root_relative_intermediate_cannot_escape_base() {
        let base = TempDir::new().unwrap();
        let err = resolve_confined_path(base.path(), "my-server", Path::new(r"\pwn\evil"), None)
            .await
            .unwrap_err();
        assert_matches!(err, ConfinementError::Escape { .. });
    }
}
