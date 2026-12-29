//! Shared path-confinement algorithm for caller-supplied output paths.
//!
//! `mcp-execution-skill`'s `save_skill` and `mcp-execution-server`'s `list_generated_servers`
//! accept an optional caller-supplied relative path (`output_path`, `base_dir`) that must be
//! confined to a trusted base directory, as is each server's own output directory: without
//! confinement, an absolute path, a `..`-relative path, or a path that walks through a symlink
//! planted inside the base directory lets a caller redirect a write anywhere the process can
//! reach (issues #184, #216, #217). The component-by-component resolve-and-confine walk lives
//! here once, so that the callers cannot drift apart.
//!
//! The walk answers with a handle, not with a path (#912): a [`HeldDir`] stays the directory that
//! was walked to, and the caller creates, writes, links and renames relative to it. The private
//! `dir_handle` submodule holds the calls that differ between platforms.
//!
//! The three `resolve_confined_*` functions promise confinement; the types only promise that a
//! held directory does not change. [`FileTarget`] is a file to write, [`DirTarget`] a directory
//! that an export publishes, so that one cannot be passed for the other.
//!
//! The module also holds the symlink-safe terminal opens by path: [`open_confined_write`] for
//! writing and [`open_regular_file`] for reading.
//!
//! The absolute-path, `..`-component, and file-name pre-checks stay in each crate's own
//! `relative_subpath`/`relative_target` helper, since callers disagree on what an *absent* path
//! means (no subdirectory override, vs. the default `SKILL.md`) and on whether an empty result
//! is legitimate. Only the shared filesystem walk lives here.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

mod dir_handle;

use dir_handle::{DirHandle, Entry};

use crate::path::{sanitize_path_for_error, validate_path_segment};
use crate::untrusted::sanitize_untrusted_inline;

/// Errors from walking and confining a path to a base directory.
///
/// The functions of this module construct the variants; callers map this enum into their own
/// crate-specific error type with a total `From` implementation rather
/// than matching on it directly, since two callers give the same failure different names (e.g.
/// [`ConfinementError::WrongTargetKind`] means "not a directory" for one caller and "not a file"
/// for the other).
///
/// # Examples
///
/// ```
/// use std::assert_matches;
/// use mcp_execution_core::{ConfinementError, resolve_confined_dir};
/// use std::path::Path;
///
/// // Segment validation runs before any filesystem access.
/// let err = tokio::runtime::Builder::new_current_thread()
///     .build()
///     .unwrap()
///     .block_on(resolve_confined_dir(Path::new("/base"), "..", Path::new("")))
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
        /// This field is `pub` only because the enum itself is; the `resolve_confined_*`
        /// functions construct this variant, and they always pass an already-sanitized string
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

    /// The name of a file to write already exists as a directory.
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

    /// Opening or writing the file of a [`FileTarget`] failed, after its path was resolved.
    ///
    /// A refusal for what is at the name keeps its [`RegularFileError`] as the inner error of the
    /// [`io::Error`] ([`io::Error::get_ref`]), so a caller can tell it from a fault of its own.
    #[error("failed to write confined file")]
    Write(#[source] std::io::Error),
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
///
/// Only the last component of a path is covered by a no-follow open, so [`HeldDir`] takes nothing
/// longer (#914). Whether the operating system accepts the name (its length, a NUL byte, a Windows
/// stream or device name) is not checked here.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::EntryName;
///
/// assert_eq!(EntryName::new("SKILL.md").unwrap().as_os_str(), "SKILL.md");
/// assert!(EntryName::new("../SKILL.md").is_err());
/// assert!(EntryName::new("nested/").is_err());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryName(OsString);

impl EntryName {
    /// Accepts `name` when it is byte-equal to its single normal component.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidEntryName`] for any other name.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::EntryName;
    ///
    /// assert!(EntryName::new("file").is_ok());
    /// assert!(EntryName::new(".").is_err());
    /// ```
    pub fn new(name: impl Into<OsString>) -> Result<Self, InvalidEntryName> {
        let name = name.into();
        let mut components = Path::new(&name).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(only)), None) if only == name => Ok(Self(name)),
            _ => Err(InvalidEntryName {
                name: sanitize_untrusted_inline(&name.to_string_lossy()),
            }),
        }
    }

    /// The name a component of a path stands for, unless it is `.`, `..`, a root or a prefix.
    fn from_component(component: Component<'_>) -> Option<Self> {
        match component {
            Component::Normal(name) => Some(Self(name.to_owned())),
            _ => None,
        }
    }

    /// The accepted name, unchanged.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::EntryName;
    ///
    /// assert_eq!(EntryName::new("a b").unwrap().as_os_str(), "a b");
    /// ```
    #[must_use]
    pub fn as_os_str(&self) -> &OsStr {
        &self.0
    }
}

/// A name that is not one plain path component.
///
/// The message holds the sanitized form of the refused name.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::EntryName;
///
/// let error = EntryName::new("a/b").unwrap_err();
/// assert!(error.to_string().contains("a/b"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("not a single path component: {name:?}")]
pub struct InvalidEntryName {
    name: String,
}

/// What an existing directory entry is, without following it.
///
/// This is a closed set: adding a variant is a major change.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::{DirTarget, EntryKind};
///
/// let dir = tempfile::tempdir().unwrap();
/// std::fs::create_dir(dir.path().join("server")).unwrap();
///
/// let target = DirTarget::at(&dir.path().join("server")).unwrap();
///
/// assert_eq!(target.dir().entry(target.name()).unwrap(), Some(EntryKind::Dir));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// A directory.
    Dir,
    /// A symlink, or on Windows also a junction.
    Link,
    /// Anything else.
    Other,
}

/// A directory held open: it stays the one that was opened.
///
/// Every method but [`path`](Self::path) names one child of it and blocks, so async callers move
/// it off the executor. On Unix the directory is held by a descriptor: the calls act in it also
/// after it was renamed or a link took its old path. On Windows it and each directory between it
/// and the base it was opened from are held without delete sharing, so they cannot be renamed or
/// removed while this value lives. Not covered there: an empty held directory turned into a
/// junction in place.
///
/// This type does not say where the directory is. Confinement is a promise of the functions that
/// return it, [`resolve_confined_dir`] and its siblings.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::{EntryName, resolve_confined_dir};
/// use std::io::Write as _;
/// use std::path::Path;
///
/// # tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
/// let base = tempfile::tempdir().unwrap();
/// let held = resolve_confined_dir(base.path(), "server", Path::new("tools")).await.unwrap();
///
/// let staged = EntryName::new("index.ts.tmp").unwrap();
/// held.create_new(&staged).unwrap().write_all(b"export {};").unwrap();
/// held.rename(&staged, &EntryName::new("index.ts").unwrap()).unwrap();
///
/// assert!(held.path().join("index.ts").is_file());
/// # });
/// ```
#[derive(Debug)]
pub struct HeldDir {
    dir: DirHandle,
    path: PathBuf,
}

impl HeldDir {
    /// Holds the directory `path` leads to, following links.
    fn follow(path: &Path) -> io::Result<Self> {
        Ok(Self {
            dir: DirHandle::open(&std::fs::canonicalize(path)?)?,
            path: path.to_path_buf(),
        })
    }

    fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            dir: self.dir.try_clone()?,
            path: self.path.clone(),
        })
    }

    /// The child an open or a creation found, unless it is no directory to hold.
    fn child(entry: Option<Entry<DirHandle>>, path: PathBuf) -> Result<Self, ConfinementError> {
        match entry {
            Some(Entry::Dir(dir)) => Ok(Self { dir, path }),
            Some(Entry::Link) | None => Err(ConfinementError::escape(&path)),
            Some(Entry::Other) => Err(ConfinementError::not_a_directory(&path)),
        }
    }

    /// The path the directory was reached by, for messages, results, reads and best-effort
    /// cleanup.
    ///
    /// Writing through this path gives up the guarantee of the handle: the path can lead elsewhere
    /// by then.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::FileTarget;
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let target = FileTarget::at(&dir.path().join("file")).unwrap();
    ///
    /// assert_eq!(target.dir().path(), dir.path());
    /// ```
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What `name` is in this directory, without following it; `None` when nothing is there.
    ///
    /// Never holds the child, not even for the duration of the call, so it does not get in the way
    /// of a rename of that child.
    ///
    /// # Errors
    ///
    /// Returns an error if the entry cannot be examined.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::{EntryName, FileTarget};
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let target = FileTarget::at(&dir.path().join("absent")).unwrap();
    ///
    /// assert_eq!(target.dir().entry(target.name()).unwrap(), None);
    /// ```
    pub fn entry(&self, name: &EntryName) -> io::Result<Option<EntryKind>> {
        self.dir.entry(name)
    }

    /// Holds the existing child directory `name`.
    ///
    /// # Errors
    ///
    /// Returns [`ConfinementError::Escape`] for a link or a gap,
    /// [`ConfinementError::NotADirectory`] for anything else that is no directory, and
    /// [`ConfinementError::Io`] if the entry cannot be opened.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::DirTarget;
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// std::fs::create_dir(dir.path().join("server")).unwrap();
    /// let target = DirTarget::at(&dir.path().join("server")).unwrap();
    ///
    /// let held = target.dir().open_dir(target.name()).unwrap();
    ///
    /// assert_eq!(held.path(), dir.path().join("server"));
    /// ```
    pub fn open_dir(&self, name: &EntryName) -> Result<Self, ConfinementError> {
        let path = self.path.join(name.as_os_str());
        Self::child(self.dir.child(name)?, path)
    }

    /// Holds the child directory `name`, creating a missing one first.
    ///
    /// # Errors
    ///
    /// Returns [`ConfinementError::Escape`] for a link, [`ConfinementError::NotADirectory`] for
    /// anything else that is no directory, [`ConfinementError::CreateDir`] if creating it failed,
    /// and [`ConfinementError::Io`] if the entry cannot be opened.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::{DirTarget, EntryName};
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let target = DirTarget::at(&dir.path().join("server")).unwrap();
    ///
    /// let held = target.dir().obtain_dir(target.name()).unwrap();
    ///
    /// assert!(held.path().is_dir());
    /// ```
    pub fn obtain_dir(&self, name: &EntryName) -> Result<Self, ConfinementError> {
        let path = self.path.join(name.as_os_str());
        let entry = obtain(&self.dir, name, &path)?;
        Self::child(Some(entry), path)
    }

    /// Creates or truncates the regular file `name`, never following a link at it.
    ///
    /// A new file gets the mode the umask leaves. An existing file keeps its mode, and an existing
    /// hard link is written through. The type is checked on the opened handle, and nothing else
    /// is written or truncated; the call does not block on a FIFO.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is not a regular file, or if the open failed. The errors are
    /// those of [`open_confined_write`].
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::FileTarget;
    /// use std::io::Write as _;
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let target = FileTarget::at(&dir.path().join("file")).unwrap();
    ///
    /// target.dir().open_write(target.name()).unwrap().write_all(b"new").unwrap();
    ///
    /// assert_eq!(std::fs::read(target.path()).unwrap(), b"new");
    /// ```
    pub fn open_write(&self, name: &EntryName) -> io::Result<File> {
        self.dir.open_write(name)
    }

    /// Creates the file `name`, failing on any existing entry, also a dangling link.
    ///
    /// On Unix the file is readable and writable by its owner only (0600).
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::AlreadyExists`] if the entry exists, and the error of the open
    /// otherwise.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::FileTarget;
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let target = FileTarget::at(&dir.path().join("script.ts")).unwrap();
    ///
    /// target.dir().create_new(target.name()).unwrap();
    ///
    /// assert!(target.dir().create_new(target.name()).is_err());
    /// ```
    pub fn create_new(&self, name: &EntryName) -> io::Result<File> {
        self.dir.create_new(name)
    }

    /// Creates the file `name` as [`Self::create_new`] does, but with the mode the umask gives a
    /// new file, for one that others may read once it is renamed into place.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::AlreadyExists`] if the entry exists, and the error of the open
    /// otherwise.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::FileTarget;
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let target = FileTarget::at(&dir.path().join("SKILL.md")).unwrap();
    ///
    /// target.dir().create_new_umask(target.name()).unwrap();
    ///
    /// assert!(target.dir().create_new_umask(target.name()).is_err());
    /// ```
    pub fn create_new_umask(&self, name: &EntryName) -> io::Result<File> {
        self.dir.create_new_umask(name)
    }

    /// Renames `from` to `to`, both in this directory.
    ///
    /// A source that is no directory replaces a file or a link itself, never the target of the
    /// link. A directory needs a free name or, on Unix, an empty directory; onto a link it fails.
    ///
    /// # Errors
    ///
    /// Returns an error if the rename failed.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::{EntryName, FileTarget};
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// std::fs::write(dir.path().join("old"), "data").unwrap();
    /// let target = FileTarget::at(&dir.path().join("old")).unwrap();
    ///
    /// target.dir().rename(target.name(), &EntryName::new("new").unwrap()).unwrap();
    ///
    /// assert!(dir.path().join("new").is_file());
    /// ```
    pub fn rename(&self, from: &EntryName, to: &EntryName) -> io::Result<()> {
        self.dir.rename(from, to)
    }

    /// Publishes `child`, opened from this directory under `from`, as `to`.
    ///
    /// `child` is consumed, and the caller must hold no other handle on it or below it, so that
    /// the directory can be renamed. An exchange of `from` between the check and the rename goes
    /// unnoticed: `to` is then the exchanged entry, though nothing was written outside this
    /// directory. On Windows the handle is closed before the rename and only the kind of `from`
    /// is checked, so any other directory put there is published.
    ///
    /// # Errors
    ///
    /// Returns [`PublishError`], renaming nothing, if `from` no longer names `child`, and
    /// otherwise for the errors of [`rename`](Self::rename). The error gives `child` back for a
    /// retry unless `from` was found to no longer name it.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::{DirTarget, EntryName};
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let target = DirTarget::at(&dir.path().join("server")).unwrap();
    /// let staging = EntryName::new("staging").unwrap();
    /// let child = target.dir().obtain_dir(&staging).unwrap();
    ///
    /// target.dir().publish_dir(child, &staging, target.name()).unwrap();
    ///
    /// assert!(target.path().is_dir());
    /// ```
    pub fn publish_dir(
        &self,
        child: Self,
        from: &EntryName,
        to: &EntryName,
    ) -> Result<(), PublishError> {
        let Self { dir, path } = child;
        dir.publish(&self.dir, from, to)
            .map_err(|(source, dir)| PublishError {
                source,
                child: dir.map(|dir| Self { dir, path }),
            })
    }

    /// Links the file `from` as `to`, both in this directory, without following `from`.
    ///
    /// # Errors
    ///
    /// Returns an error if `to` exists or the link could not be made.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::{EntryName, FileTarget};
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// std::fs::write(dir.path().join("staged"), "data").unwrap();
    /// let target = FileTarget::at(&dir.path().join("staged")).unwrap();
    ///
    /// target.dir().hard_link(target.name(), &EntryName::new("published").unwrap()).unwrap();
    ///
    /// assert!(dir.path().join("published").is_file());
    /// ```
    pub fn hard_link(&self, from: &EntryName, to: &EntryName) -> io::Result<()> {
        self.dir.hard_link(from, to)
    }

    /// Removes the file or link `name`, never the target of a link.
    ///
    /// # Errors
    ///
    /// Returns an error if the removal failed.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::FileTarget;
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// std::fs::write(dir.path().join("file"), "").unwrap();
    /// let target = FileTarget::at(&dir.path().join("file")).unwrap();
    ///
    /// target.dir().remove_file(target.name()).unwrap();
    ///
    /// assert!(!target.path().exists());
    /// ```
    pub fn remove_file(&self, name: &EntryName) -> io::Result<()> {
        self.dir.remove_file(name)
    }
}

/// Why [`HeldDir::publish_dir`] published nothing, with the directory it was to publish, so that
/// a retry publishes that same directory instead of looking it up by name again.
///
/// On Unix `child` is the handle the call was given. On Windows it was closed for the rename and
/// opened again by name, so it says nothing about an exchange in between; while it lives, the
/// directory cannot be renamed or removed.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::{DirTarget, EntryName};
///
/// let dir = tempfile::tempdir().unwrap();
/// std::fs::create_dir(dir.path().join("server")).unwrap();
/// std::fs::write(dir.path().join("server/file"), "").unwrap();
/// let target = DirTarget::at(&dir.path().join("server")).unwrap();
/// let staging = EntryName::new("staging").unwrap();
/// let child = target.dir().obtain_dir(&staging).unwrap();
///
/// let error = target.dir().publish_dir(child, &staging, target.name()).unwrap_err();
/// std::fs::remove_dir_all(target.path()).unwrap();
///
/// let child = error.child.expect("`from` still names it");
/// target.dir().publish_dir(child, &staging, target.name()).unwrap();
/// assert!(target.path().is_dir());
/// ```
#[derive(Debug, Error)]
#[error("failed to publish the directory")]
#[non_exhaustive]
pub struct PublishError {
    /// What stopped the publish step.
    #[source]
    pub source: io::Error,
    /// The directory that was to be published, unless `from` was found to no longer name it, or
    /// on Windows could not be opened again.
    pub child: Option<HeldDir>,
}

/// The parent of `path`, held, and the name of `path` in it.
fn hold_parent(path: &Path) -> io::Result<(HeldDir, EntryName)> {
    let name = path
        .file_name()
        .and_then(|name| EntryName::new(name).ok())
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "path has no file name"))?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok((HeldDir::follow(parent)?, name))
}

/// Whether `path` is spelled as a file: it has a file name and ends in it, not in a separator or
/// `/.`, which ask for a directory.
///
/// [`FileTarget::at`] refuses any other spelling, but needs the parent to exist. A caller that
/// creates the parent asks this first, so that a refused path leaves nothing behind.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::spells_a_file;
/// use std::path::Path;
///
/// assert!(spells_a_file(Path::new("skills/demo/SKILL.md")));
/// assert!(!spells_a_file(Path::new("skills/demo/")));
/// assert!(!spells_a_file(Path::new("skills/demo/.")));
/// ```
#[must_use]
pub fn spells_a_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| EntryName::new(name).ok())
        .is_some_and(|name| ends_in_name(path, &name))
}

/// Whether the spelling of `path` ends in `name`, its file name. `file_name` drops a trailing
/// separator or `/.`, which asks for a directory.
fn ends_in_name(path: &Path, name: &EntryName) -> bool {
    path.as_os_str()
        .as_encoded_bytes()
        .ends_with(name.as_os_str().as_encoded_bytes())
}

/// A file to write: a held directory and a name in it.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::resolve_confined_file;
/// use mcp_execution_core::EntryName;
/// use std::path::Path;
///
/// # tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
/// let base = tempfile::tempdir().unwrap();
/// let name = EntryName::new("SKILL.md").unwrap();
/// let target = resolve_confined_file(base.path(), "github", Path::new(""), name)
///     .await
///     .unwrap();
/// let path = target.path();
///
/// target.write(b"# Skill").await.unwrap();
///
/// assert_eq!(std::fs::read(path).unwrap(), b"# Skill");
/// # });
/// ```
#[derive(Debug)]
pub struct FileTarget {
    dir: HeldDir,
    name: EntryName,
    path: PathBuf,
}

impl FileTarget {
    /// Holds the parent of `path`, following links in it. **No confinement is promised**: the
    /// caller trusts the parent path.
    ///
    /// Blocks.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::InvalidInput`] if `path` has no file name or does not end in it
    /// (a trailing separator or `/.` names a directory), and the error of the open if the parent
    /// cannot be held.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::FileTarget;
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let path = dir.path().join("out.md");
    ///
    /// assert_eq!(FileTarget::at(&path).unwrap().path(), path);
    /// assert!(FileTarget::at(&dir.path().join("out.md/")).is_err());
    /// ```
    pub fn at(path: &Path) -> io::Result<Self> {
        let (dir, name) = hold_parent(path)?;
        if !ends_in_name(path, &name) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "path names a directory, not a file",
            ));
        }
        Ok(Self {
            dir,
            name,
            path: path.to_path_buf(),
        })
    }

    /// The held directory.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::FileTarget;
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let target = FileTarget::at(&dir.path().join("file")).unwrap();
    ///
    /// assert_eq!(target.dir().path(), dir.path());
    /// ```
    #[must_use]
    pub const fn dir(&self) -> &HeldDir {
        &self.dir
    }

    /// The name of the file in it.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::FileTarget;
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let target = FileTarget::at(&dir.path().join("file")).unwrap();
    ///
    /// assert_eq!(target.name().as_os_str(), "file");
    /// ```
    #[must_use]
    pub const fn name(&self) -> &EntryName {
        &self.name
    }

    /// The path of the file, for messages and reads.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::FileTarget;
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let target = FileTarget::at(&dir.path().join("file")).unwrap();
    ///
    /// assert!(target.path().ends_with("file"));
    /// ```
    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }

    /// Creates or truncates the file and writes `content`, never following a link at its name.
    ///
    /// Open and write run in one blocking task, so dropping the returned future does not leave a
    /// truncated file behind.
    ///
    /// # Errors
    ///
    /// Returns [`ConfinementError::Write`] if the open or the write failed, also for anything but
    /// a regular file at the name, which is left unchanged, as is the target of a link. Returns
    /// [`ConfinementError::Io`] if the blocking task itself failed.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::FileTarget;
    ///
    /// # tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
    /// let dir = tempfile::tempdir().unwrap();
    /// let path = dir.path().join("file");
    ///
    /// FileTarget::at(&path).unwrap().write(b"content").await.unwrap();
    ///
    /// assert_eq!(std::fs::read(path).unwrap(), b"content");
    /// # });
    /// ```
    pub async fn write(self, content: &[u8]) -> Result<(), ConfinementError> {
        let content = content.to_vec();
        blocking(move || {
            self.dir
                .open_write(&self.name)
                .and_then(|file| write_and_flush(file, &content))
                .map_err(ConfinementError::Write)
        })
        .await
    }
}

/// A directory an export publishes: its held parent and its name there.
///
/// The directory itself is not held, since it is renamed.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::resolve_confined_segment;
///
/// # tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
/// let base = tempfile::tempdir().unwrap();
///
/// let target = resolve_confined_segment(base.path(), "github").await.unwrap();
///
/// assert_eq!(target.path(), base.path().join("github"));
/// assert!(!target.path().exists());
/// # });
/// ```
#[derive(Debug)]
pub struct DirTarget {
    dir: HeldDir,
    name: EntryName,
    path: PathBuf,
}

impl DirTarget {
    /// Holds the parent of `path`, following links in it. **No confinement is promised**: the
    /// caller trusts the parent path.
    ///
    /// Blocks.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::InvalidInput`] if `path` has no file name,
    /// [`io::ErrorKind::NotADirectory`] if it ends in a separator or `/.` and a file or a link is
    /// there, and the error of the open if the parent cannot be held.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::DirTarget;
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let path = dir.path().join("server");
    ///
    /// assert_eq!(DirTarget::at(&path).unwrap().path(), path);
    /// ```
    pub fn at(path: &Path) -> io::Result<Self> {
        let (dir, name) = hold_parent(path)?;
        if !ends_in_name(path, &name) && !matches!(dir.entry(&name)?, None | Some(EntryKind::Dir)) {
            return Err(io::Error::new(
                ErrorKind::NotADirectory,
                "path names a directory, but a file or a link is there",
            ));
        }
        Ok(Self {
            dir,
            name,
            path: path.to_path_buf(),
        })
    }

    /// The held parent directory.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::DirTarget;
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let target = DirTarget::at(&dir.path().join("server")).unwrap();
    ///
    /// assert_eq!(target.dir().path(), dir.path());
    /// ```
    #[must_use]
    pub const fn dir(&self) -> &HeldDir {
        &self.dir
    }

    /// The name of the published directory in it.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::DirTarget;
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let target = DirTarget::at(&dir.path().join("server")).unwrap();
    ///
    /// assert_eq!(target.name().as_os_str(), "server");
    /// ```
    #[must_use]
    pub const fn name(&self) -> &EntryName {
        &self.name
    }

    /// The path of the published directory, for messages and reads.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::DirTarget;
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let target = DirTarget::at(&dir.path().join("server")).unwrap();
    ///
    /// assert!(target.path().ends_with("server"));
    /// ```
    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }
}

/// Runs a walk on the blocking pool: dropping the returned future does not stop it.
async fn blocking<T: Send + 'static>(
    call: impl FnOnce() -> Result<T, ConfinementError> + Send + 'static,
) -> Result<T, ConfinementError> {
    tokio::task::spawn_blocking(call)
        .await
        .map_err(io::Error::other)?
}

/// Walks to `base_dir/segment/relative_dirs`, creating what is missing, and holds that directory.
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
/// rejected. [`HeldDir::path`] keeps the caller's spelling below the base, which matters on a
/// case-insensitive filesystem; past a followed link it is the resolved one.
///
/// # What holds while another process changes the tree
///
/// The walk holds a handle on each directory it stands in and names one child of it at a time. It
/// never creates a directory through a link, also one that appears during the call. As long as no
/// real directory is moved during the call, every directory it creates is inside
/// `base_dir/segment` when it is created. A directory that is renamed while the walk holds it
/// takes what the walk creates in it along, and takes later writes through the returned handle
/// along. On Windows the held directories cannot be renamed while the handle lives. The
/// requirements `CONF-001` and `CONF-003` of `specs/formal/spec.md` state this for Unix; the model
/// and the statements are in `formal/`.
///
/// On Unix targets other than Linux, Android and Apple platforms the walk needs read permission
/// on each directory it goes through, not only search permission.
///
/// Concurrent callers may resolve the same not-yet-existing path: a directory that another caller
/// created first is looked up and checked like any existing one (issue #491).
///
/// # Errors
///
/// Returns [`ConfinementError`] if `segment` is empty or not a single plain path segment, if
/// `segment`'s own directory already exists as a symlink, if the resolved path escapes
/// `base_dir/segment` at any step, if a required directory could not be created, or if a path
/// component that must be a directory already exists as something else. An entry that cannot be
/// examined, for example in an unsearchable directory, is [`ConfinementError::Io`]: only "not
/// found" counts as absent.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::resolve_confined_dir;
/// use std::path::Path;
///
/// # tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
/// let base = tempfile::tempdir().unwrap();
///
/// let held = resolve_confined_dir(base.path(), "github", Path::new("tools")).await.unwrap();
///
/// assert!(held.path().ends_with("github/tools"));
/// # });
/// ```
pub async fn resolve_confined_dir(
    base_dir: &Path,
    segment: &str,
    relative_dirs: &Path,
) -> Result<HeldDir, ConfinementError> {
    let base_dir = base_dir.to_path_buf();
    let segment = segment.to_owned();
    let relative_dirs = relative_dirs.to_path_buf();
    blocking(move || walk(&base_dir, &segment, &relative_dirs)).await
}

/// Walks as [`resolve_confined_dir`] does and checks the file `name` in the directory, without
/// creating it.
///
/// The name must be absent, or be neither a link nor a directory. What appears there later is
/// for [`FileTarget::write`] to decide.
///
/// # Errors
///
/// Returns the errors of [`resolve_confined_dir`], [`ConfinementError::Escape`] if `name` is a
/// link, dangling or not, and [`ConfinementError::WrongTargetKind`] if it is a directory.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::{EntryName, resolve_confined_file};
/// use std::path::Path;
///
/// # tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
/// let base = tempfile::tempdir().unwrap();
/// let name = EntryName::new("SKILL.md").unwrap();
///
/// let target = resolve_confined_file(base.path(), "github", Path::new(""), name)
///     .await
///     .unwrap();
///
/// assert!(!target.path().exists());
/// # });
/// ```
pub async fn resolve_confined_file(
    base_dir: &Path,
    segment: &str,
    relative_dirs: &Path,
    name: EntryName,
) -> Result<FileTarget, ConfinementError> {
    let base_dir = base_dir.to_path_buf();
    let segment = segment.to_owned();
    let relative_dirs = relative_dirs.to_path_buf();
    blocking(move || {
        let dir = walk(&base_dir, &segment, &relative_dirs)?;
        let path = dir.path.join(name.as_os_str());
        match dir.entry(&name)? {
            Some(EntryKind::Link) => Err(ConfinementError::escape(&path)),
            Some(EntryKind::Dir) => Err(ConfinementError::wrong_target_kind(&path)),
            Some(EntryKind::Other) | None => Ok(FileTarget { dir, name, path }),
        }
    })
    .await
}

/// Holds `base_dir`, creating it when missing, and checks the directory `segment` in it without
/// creating or holding it.
///
/// This is the target of an export, which publishes `segment` by a rename. The entry can change
/// after this call. [`DirTarget::path`] keeps `base_dir` as the caller spelled it, joined with
/// `segment`: it is not canonicalized, so reporting it shows the configured path.
///
/// # Errors
///
/// Returns [`ConfinementError::InvalidSegment`] for a bad segment,
/// [`ConfinementError::SegmentIsSymlink`] for a link, [`ConfinementError::NotADirectory`] for
/// anything else that is no directory, and [`ConfinementError::CreateDir`] or
/// [`ConfinementError::Io`] if `base_dir` cannot be created or held.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::resolve_confined_segment;
///
/// # tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
/// let base = tempfile::tempdir().unwrap();
///
/// let target = resolve_confined_segment(base.path(), "github").await.unwrap();
///
/// assert_eq!(target.name().as_os_str(), "github");
/// assert_eq!(target.path(), base.path().join("github"));
/// # });
/// ```
pub async fn resolve_confined_segment(
    base_dir: &Path,
    segment: &str,
) -> Result<DirTarget, ConfinementError> {
    let base_dir = base_dir.to_path_buf();
    let segment = segment.to_owned();
    blocking(move || {
        let name = segment_name(&segment)?;
        let canonical_root = obtain_base(&base_dir)?;
        let base = HeldDir {
            dir: DirHandle::open(&canonical_root)?,
            path: base_dir,
        };
        let path = canonical_root.join(name.as_os_str());
        match base.entry(&name)? {
            None | Some(EntryKind::Dir) => Ok(DirTarget {
                path: base.path.join(name.as_os_str()),
                dir: base,
                name,
            }),
            Some(EntryKind::Link) => Err(ConfinementError::SegmentIsSymlink {
                path: sanitize_path_for_error(&path),
            }),
            Some(EntryKind::Other) => Err(ConfinementError::not_a_directory(&path)),
        }
    })
    .await
}

fn segment_name(segment: &str) -> Result<EntryName, ConfinementError> {
    validate_path_segment(segment)
        .and_then(EntryName::from_component)
        .ok_or_else(|| ConfinementError::InvalidSegment {
            segment: sanitize_untrusted_inline(segment),
        })
}

/// Creates the trusted `base_dir` when it is missing and returns its canonical form.
fn obtain_base(base_dir: &Path) -> Result<PathBuf, ConfinementError> {
    std::fs::create_dir_all(base_dir).map_err(|source| ConfinementError::CreateDir {
        path: sanitize_path_for_error(base_dir),
        source,
    })?;
    Ok(std::fs::canonicalize(base_dir)?)
}

/// The blocking body of [`resolve_confined_dir`].
fn walk(base_dir: &Path, segment: &str, relative_dirs: &Path) -> Result<HeldDir, ConfinementError> {
    let name = segment_name(segment)?;
    let canonical_root = obtain_base(base_dir)?;
    let root = DirHandle::open(&canonical_root)?;

    let path = canonical_root.join(name.as_os_str());
    let segment = match obtain(&root, &name, &path)? {
        Entry::Dir(dir) => HeldDir { dir, path },
        Entry::Link => {
            return Err(ConfinementError::SegmentIsSymlink {
                path: sanitize_path_for_error(&path),
            });
        }
        Entry::Other => return Err(ConfinementError::not_a_directory(&path)),
    };
    walk_relative(&segment, relative_dirs)
}

/// The entry `name` of `parent`, after creating a directory there if nothing was.
fn obtain(
    parent: &DirHandle,
    name: &EntryName,
    path: &Path,
) -> Result<Entry<DirHandle>, ConfinementError> {
    if let Some(entry) = parent.child(name)? {
        return Ok(entry);
    }
    match parent.create(name) {
        Ok(()) => {}
        Err(source) if source.kind() == ErrorKind::AlreadyExists => {}
        Err(source) => {
            return Err(ConfinementError::CreateDir {
                path: sanitize_path_for_error(path),
                source,
            });
        }
    }
    // Looked up again whoever created it: a winner of the race is not trusted.
    Ok(parent
        .child(name)?
        .ok_or_else(|| io::Error::from(ErrorKind::NotFound))?)
}

/// Walks `relative_dirs` down from the segment directory, creating what is missing.
fn walk_relative(segment: &HeldDir, relative_dirs: &Path) -> Result<HeldDir, ConfinementError> {
    let mut current = segment.try_clone()?;
    for component in relative_dirs.components() {
        if component == Component::CurDir {
            continue;
        }
        let path = current.path.join(component);
        let Some(name) = EntryName::from_component(component) else {
            return Err(ConfinementError::escape(&path));
        };
        current = match obtain(&current.dir, &name, &path)? {
            Entry::Dir(dir) => HeldDir { dir, path },
            Entry::Link => follow_link(segment, &path)?,
            Entry::Other => return Err(ConfinementError::not_a_directory(&path)),
        };
    }
    Ok(current)
}

/// Follows the existing link at `link` if it stays inside the segment directory.
///
/// `canonicalize` only says where to go: the way there is walked again from the held segment
/// directory without following links, so a tree that changed in between is refused. Both sides
/// are canonicalized, since the segment path keeps the caller's spelling and a case-insensitive
/// filesystem resolves to another one (#918).
fn follow_link(segment: &HeldDir, link: &Path) -> Result<HeldDir, ConfinementError> {
    let resolved = std::fs::canonicalize(link)?;
    let root = std::fs::canonicalize(&segment.path)?;
    let below = resolved
        .strip_prefix(&root)
        .map_err(|_| ConfinementError::escape(link))?;

    let mut current = segment.try_clone()?;
    for component in below.components() {
        let name =
            EntryName::from_component(component).ok_or_else(|| ConfinementError::escape(link))?;
        let path = current.path.join(component);
        current = match current.dir.child(&name)? {
            Some(Entry::Dir(dir)) => HeldDir { dir, path },
            Some(Entry::Other) => return Err(ConfinementError::not_a_directory(link)),
            Some(Entry::Link) | None => return Err(ConfinementError::escape(link)),
        };
    }
    Ok(current)
}

/// Writes `content` to `path`, refusing to follow a symlink planted at `path`'s exact location.
///
/// For a caller that walked nothing and only has a path. After a confinement walk use
/// [`FileTarget::write`], which also stays in the walked directory; this function follows a link
/// planted in place of a parent (issue #496, #912).
///
/// Open and write run inside a single [`tokio::task::spawn_blocking`]
/// call, using `std::fs` rather than `tokio::fs`: this preserves the same atomicity a plain
/// `tokio::fs::write` already had - once the blocking task is queued, dropping the returned
/// future (e.g. because a client disconnected and `rmcp` drops the handler future) does not stop
/// or partially undo a write that already started running on the blocking pool. An async-native
/// version built from `tokio::fs::OpenOptions` plus `AsyncWriteExt::write_all` would not have
/// this property: each `.await` point is a place a dropped future can land between `O_TRUNC`
/// truncating the file and the content actually being written, leaving a 0-byte file behind
/// instead of either the old or the new content — worse than not attempting the write at all.
///
/// The open is that of [`open_confined_write`]: only a regular file is written, the link and type
/// checks are made by or on the open itself, and a FIFO never blocks it. A pre-existing regular
/// file is truncated and overwritten, so a caller has to decide on its own whether that is fine.
///
/// **Residual gaps**: only the *terminal* component is guarded. Something with write access further
/// up the confined path (e.g. `{server_id}/` itself) could rename that directory aside and drop a
/// symlink in its place after the caller's confinement check but before this call — the open then
/// traverses the symlinked *parent* and still escapes. A hardlink planted at `path` (same
/// filesystem) is a regular file, so the write clobbers whatever it points at. Neither is defended
/// against here; [`FileTarget::write`] closes the first.
///
/// # Errors
///
/// Returns [`ConfinementError::Io`] if the open failed (see [`open_confined_write`]), if the
/// write failed, or if the blocking task itself panicked.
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
/// open and write are not separated by a point where the calling future can be dropped.
fn write_confined_file_blocking(path: &Path, content: &[u8]) -> std::io::Result<()> {
    write_and_flush(open_confined_write(path)?, content)
}

fn write_and_flush(mut file: File, content: &[u8]) -> io::Result<()> {
    file.write_all(content)?;
    file.flush()
}

/// Creates or truncates the regular file at `path`, never following a link at that last name.
///
/// The open [`write_confined_file`] uses, for a caller that stages into a file of its own and
/// renames it into place (e.g. `mcp-execution-files`' `write_file_atomic`, issue #504).
///
/// What the open reached is judged on the handle, so nothing can be swapped in between, and
/// anything but a regular file keeps its content:
///
/// - Unix: the open carries `O_NOFOLLOW | O_NONBLOCK` and the type check is an `fstat`, so a FIFO
///   never blocks, with or without a reader.
/// - Windows: the open carries `FILE_FLAG_OPEN_REPARSE_POINT`, which reaches a reparse point
///   itself, and truncates only after the check. A directory, directory symlink or junction is
///   refused by the open with an access error.
///
/// **Residual gaps**: only the *terminal* component is guarded. Something with write access further
/// up the path could swap a parent directory for a symlink after the caller's confinement check but
/// before this call, and the open would then traverse it; [`HeldDir::open_write`] does not have
/// this gap. A hardlink planted at `path` (same filesystem) is a regular file, so the write
/// clobbers whatever it points at.
///
/// # Errors
///
/// A refusal for what is at `path` carries a [`RegularFileError`] as the inner error
/// ([`io::Error::get_ref`]): [`RegularFileError::NotRegularFile`] for a FIFO, socket, device or,
/// on Windows, a reparse point other than a symlink, and on Windows [`RegularFileError::Link`] for
/// a file symlink. On Unix a symlink is the platform's "too many levels of symbolic links" error
/// and a directory `EISDIR`. Any other failure is the error of the open.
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
pub fn open_confined_write(path: &Path) -> io::Result<File> {
    open_for_write(path)
}

#[cfg(unix)]
fn open_for_write(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;

    regular_for_write(
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path),
    )
}

/// Judges what a write open reached; the open must not block and must not follow the last name.
#[cfg(unix)]
fn regular_for_write(opened: io::Result<File>) -> io::Result<File> {
    match opened {
        Ok(file) if file.metadata()?.is_file() => Ok(file),
        Ok(_) => Err(refused_write(RegularFileError::NotRegularFile)),
        // A socket, or a FIFO without a reader: `ENXIO`, for a socket on macOS `EOPNOTSUPP`.
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENXIO | libc::EOPNOTSUPP)) => {
            Err(refused_write(RegularFileError::NotRegularFile))
        }
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn open_for_write(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};

    // No `truncate`: what was opened is judged first.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if metadata.file_type().is_symlink() {
        return Err(refused_write(RegularFileError::Link));
    }
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !metadata.is_file() {
        return Err(refused_write(RegularFileError::NotRegularFile));
    }
    file.set_len(0)?;
    Ok(file)
}

/// The error of a write open that reached something it does not write.
fn refused_write(reason: RegularFileError) -> io::Error {
    let kind = match reason {
        RegularFileError::Link => ErrorKind::AlreadyExists,
        _ => ErrorKind::InvalidInput,
    };
    io::Error::new(kind, reason)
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
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

#[cfg(windows)]
fn open_no_follow(path: &Path) -> Result<File, RegularFileError> {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};

    // Lets a directory open, so it is reported as `NotRegularFile` instead of an access error.
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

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
/// This is the read-only sibling of [`resolve_confined_dir`], for callers that address a
/// directory *inside* the base (no per-server `segment`) and only list it. Unlike the writing
/// walk, nothing is created and a missing `base_dir` or target is not an error: a path that does
/// not exist yet is returned lexically joined, so the caller's own existence check yields an
/// empty result. When the joined path exists it is canonicalized and re-checked against the
/// canonicalized `base_dir`, which rejects a symlink planted inside `base_dir` that points
/// outside it. Unlike [`resolve_confined_dir`]'s segment directory, an in-base symlink is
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

    /// The path of the directory a walk ends in.
    async fn walk_path(
        base: &Path,
        segment: &str,
        relative: &Path,
    ) -> Result<PathBuf, ConfinementError> {
        resolve_confined_dir(base, segment, relative)
            .await
            .map(|held| held.path().to_path_buf())
    }

    /// The path of the file `name` after a walk.
    async fn file_path(
        base: &Path,
        segment: &str,
        relative: &str,
        name: &str,
    ) -> Result<PathBuf, ConfinementError> {
        let name = EntryName::new(name).unwrap();
        resolve_confined_file(base, segment, Path::new(relative), name)
            .await
            .map(|target| target.path())
    }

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
        let resolved = walk_path(base.path(), "my-server", Path::new(""))
            .await
            .unwrap();
        let canonical_base = base.path().canonicalize().unwrap();
        assert_eq!(resolved, canonical_base.join("my-server"));
    }

    #[tokio::test]
    async fn leading_cur_dir_resolves_like_its_normalized_form() {
        let base = TempDir::new().unwrap();
        let with_cur_dir = file_path(base.path(), "my-server", "./nested", "out.txt")
            .await
            .unwrap();
        let normalized = file_path(base.path(), "my-server", "nested", "out.txt")
            .await
            .unwrap();
        assert_eq!(with_cur_dir, normalized);
    }

    #[tokio::test]
    async fn segment_empty_is_rejected() {
        let base = TempDir::new().unwrap();
        let err = walk_path(base.path(), "", Path::new("")).await.unwrap_err();
        assert_matches!(err, ConfinementError::InvalidSegment { .. });
    }

    #[tokio::test]
    async fn segment_with_parent_traversal_is_rejected() {
        let base = TempDir::new().unwrap();
        let err = walk_path(base.path(), "..", Path::new(""))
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
            let err = walk_path(base.path(), candidate, Path::new(""))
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
        let err = walk_path(base.path(), "a/b\u{1F600}c", Path::new(""))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("a/b\u{1F600}c"));
    }

    /// A legitimate non-ASCII segment must pass through `sanitize_untrusted_inline` unchanged;
    /// only the separator that triggers `InvalidSegment` is the actual problem here.
    #[tokio::test]
    async fn segment_with_legitimate_non_ascii_is_left_unchanged_in_error() {
        let base = TempDir::new().unwrap();
        let err = walk_path(base.path(), "café/menu_日本語", Path::new(""))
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
        let err = walk_path(base.path(), "a/b\u{200D}c", Path::new(""))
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
        let err = walk_path(base.path(), "a/b", Path::new(""))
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

        let err = walk_path(base.path(), "my-server", Path::new(""))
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

        let err = walk_path(base.path(), "server-b", Path::new(""))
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

        let err = walk_path(base.path(), "my-server", Path::new(""))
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

        let err = walk_path(base.path(), "my-server", Path::new("escape/custom"))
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

        let err = walk_path(base.path(), "my-server", Path::new("not-a-dir/custom"))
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

        let err = walk_path(base.path(), "my-server", Path::new("a/custom"))
            .await
            .unwrap_err();
        assert_matches!(err, ConfinementError::Io(_));
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn a_link_at_the_file_name_is_rejected_dangling_or_not() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("real");
        tokio::fs::write(&outside_file, "outside").await.unwrap();

        let server_dir = base.path().join("my-server");
        tokio::fs::create_dir_all(&server_dir).await.unwrap();
        std::os::unix::fs::symlink(&outside_file, server_dir.join("existing")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("missing"), server_dir.join("dangling"))
            .unwrap();

        for name in ["existing", "dangling"] {
            let err = file_path(base.path(), "my-server", "", name)
                .await
                .unwrap_err();
            assert_matches!(err, ConfinementError::Escape { .. }, "{name}");
        }
    }

    #[tokio::test]
    async fn a_directory_at_the_file_name_is_the_wrong_kind() {
        let base = TempDir::new().unwrap();
        tokio::fs::create_dir_all(base.path().join("my-server/custom"))
            .await
            .unwrap();

        let err = file_path(base.path(), "my-server", "", "custom")
            .await
            .unwrap_err();

        assert_matches!(err, ConfinementError::WrongTargetKind { .. });
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn segment_target_refuses_a_link_and_a_file() {
        let base = TempDir::new().unwrap();
        std::fs::write(base.path().join("file"), "").unwrap();
        std::os::unix::fs::symlink("missing", base.path().join("link")).unwrap();

        assert_matches!(
            resolve_confined_segment(base.path(), "link").await,
            Err(ConfinementError::SegmentIsSymlink { .. })
        );
        assert_matches!(
            resolve_confined_segment(base.path(), "file").await,
            Err(ConfinementError::NotADirectory { .. })
        );
        assert_matches!(
            resolve_confined_segment(base.path(), "a/b").await,
            Err(ConfinementError::InvalidSegment { .. })
        );
    }

    #[test]
    fn a_target_without_a_file_name_is_refused() {
        for path in ["..", "/", ""] {
            let error = FileTarget::at(Path::new(path)).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{path:?}");
        }
    }

    #[test]
    fn a_file_target_spelled_as_a_directory_is_refused() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("file"), "kept").unwrap();
        std::fs::create_dir(dir.path().join("dir")).unwrap();

        for name in ["file", "dir", "missing"] {
            for suffix in ["/", "//", "/.", "/./"] {
                let path = format!("{}/{name}{suffix}", dir.path().display());
                let error = FileTarget::at(Path::new(&path)).unwrap_err();
                assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{path}");
            }
        }
    }

    #[test]
    fn a_directory_target_spelled_as_a_directory_accepts_only_a_directory_or_nothing() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("file"), "kept").unwrap();
        std::fs::create_dir(dir.path().join("dir")).unwrap();

        for suffix in ["/", "//", "/.", "/./"] {
            let spelled = |name: &str| format!("{}/{name}{suffix}", dir.path().display());
            for name in ["dir", "missing"] {
                let target = DirTarget::at(Path::new(&spelled(name))).unwrap();
                assert_eq!(target.name().as_os_str(), name);
            }
            let error = DirTarget::at(Path::new(&spelled("file"))).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::NotADirectory, "{suffix}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_target_spelled_as_a_directory_refuses_a_link() {
        let dir = TempDir::new().unwrap();
        std::fs::create_dir(dir.path().join("real")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("link")).unwrap();

        let path = format!("{}/link/", dir.path().display());
        let error = DirTarget::at(Path::new(&path)).unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::NotADirectory);
    }

    #[test]
    fn a_bare_name_is_held_in_the_current_directory_and_keeps_its_spelling() {
        let target = DirTarget::at(Path::new("out")).unwrap();

        assert_eq!(target.path(), Path::new("out"));
        assert_eq!(target.dir().path(), Path::new("."));
    }

    /// Issue #491: two callers racing to resolve the same not-yet-existing segment directory
    /// must both succeed - the loser's `create_dir` failing with `AlreadyExists` must be
    /// tolerated and the winner's directory re-validated, not surfaced as a hard error.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_first_time_segment_creation_both_succeed() {
        let base = TempDir::new().unwrap();
        let base_a = base.path().to_path_buf();
        let base_b = base_a.clone();

        let task_a =
            tokio::spawn(async move { walk_path(&base_a, "my-server", Path::new("")).await });
        let task_b =
            tokio::spawn(async move { walk_path(&base_b, "my-server", Path::new("")).await });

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

        let task_a =
            tokio::spawn(async move { walk_path(&base_a, "my-server", Path::new("nested")).await });
        let task_b =
            tokio::spawn(async move { walk_path(&base_b, "my-server", Path::new("nested")).await });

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
        // Longer than the new content, so a missing truncation shows, also on Windows.
        tokio::fs::write(&path, b"old and longer content")
            .await
            .unwrap();
        write_confined_file(&path, b"new").await.unwrap();
        assert_eq!(tokio::fs::read(&path).await.unwrap(), b"new");
    }

    /// #934: neither open hands out a socket or a device, and both say why.
    #[cfg(unix)]
    #[test]
    fn write_opens_refuse_a_socket_and_a_device() {
        let dir = TempDir::new().unwrap();
        let _listener = std::os::unix::net::UnixListener::bind(dir.path().join("sock")).unwrap();
        let held = HeldDir::follow(dir.path()).unwrap();
        let dev = HeldDir::follow(Path::new("/dev")).unwrap();

        for outcome in [
            open_confined_write(&dir.path().join("sock")),
            held.open_write(&EntryName::new("sock").unwrap()),
            open_confined_write(Path::new("/dev/null")),
            dev.open_write(&EntryName::new("null").unwrap()),
        ] {
            let error = outcome.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error:?}");
            let reason = error.get_ref().and_then(|inner| inner.downcast_ref());
            assert_matches!(reason, Some(RegularFileError::NotRegularFile), "{error:?}");
        }
    }

    /// Issue #496: a symlink planted at the confined path after a confinement check (which leaves
    /// the file uncreated) must not be followed by the write that lands there.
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
        let held = HeldDir::follow(&path).unwrap();
        std::fs::rename(&path, path.with_file_name("moved")).unwrap();
        std::fs::create_dir_all(path.join("real")).unwrap();
        std::os::unix::fs::symlink("real", path.join("link")).unwrap();

        let outcome = follow_link(&held, &path.join("link"));

        assert_matches!(outcome, Err(ConfinementError::Escape { .. }));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_root_relative_intermediate_cannot_escape_base() {
        let base = TempDir::new().unwrap();
        let err = walk_path(base.path(), "my-server", Path::new(r"\pwn\evil"))
            .await
            .unwrap_err();
        assert_matches!(err, ConfinementError::Escape { .. });
    }
}
