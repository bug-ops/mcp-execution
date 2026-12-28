//! The private state directory of this project and the few file operations on it.
//!
//! The script runner (journals, spill files, approvals) and the sign-in store keep their files
//! here:
//!
//! | OS | Root |
//! |----|------|
//! | Linux | `dirs::state_dir()/mcp-execution` |
//! | macOS | `dirs::data_local_dir()/mcp-execution` |
//! | Windows | `%LOCALAPPDATA%/mcp-execution` (absolute), else `dirs::data_local_dir()/mcp-execution` |
//!
//! A missing base directory is an error, never a silent temp-dir fallback. On Unix directories are
//! `0700` and files `0600`; on Windows the profile ACL applies.
//!
//! Workspace-internal: not part of the documented 1.0 API.

use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Name of this project's directory below a platform base directory.
///
/// # Examples
///
/// ```
/// assert_eq!(mcp_execution_core::state_dir::STATE_DIR_NAME, "mcp-execution");
/// ```
pub const STATE_DIR_NAME: &str = "mcp-execution";

/// Which platform base directory a [`StateDirError::NotAbsolute`] is about.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::state_dir::BaseDirKind;
///
/// assert_eq!(BaseDirKind::State.to_string(), "state");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseDirKind {
    /// The base of the state root.
    State,
    /// The base of the configuration files.
    Config,
}

impl fmt::Display for BaseDirKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::State => "state",
            Self::Config => "config",
        })
    }
}

/// Why the state directory, or a private file or directory, cannot be used.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::state_dir::StateDirError;
///
/// assert_eq!(
///     StateDirError::Unknown.to_string(),
///     "cannot determine the state directory for this platform"
/// );
/// ```
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StateDirError {
    /// The platform names no state directory.
    #[error("cannot determine the state directory for this platform")]
    Unknown,
    /// A relative `HOME` or XDG variable made the base directory relative.
    #[error(
        "the {kind} directory '{}' is not an absolute path; check HOME and the XDG base directory variables",
        path.display()
    )]
    NotAbsolute {
        /// Which base directory it is.
        kind: BaseDirKind,
        /// The relative value.
        path: PathBuf,
    },
    /// The directory or file cannot be created.
    #[error("cannot create {}", path.display())]
    Create {
        /// What was to be created.
        path: PathBuf,
        /// The cause.
        #[source]
        source: io::Error,
    },
    /// The created directory cannot be examined.
    #[error("cannot inspect {}", path.display())]
    Inspect {
        /// What was examined.
        path: PathBuf,
        /// The cause.
        #[source]
        source: io::Error,
    },
    /// The permissions cannot be tightened.
    #[error("cannot restrict {}", path.display())]
    Restrict {
        /// What was to be restricted.
        path: PathBuf,
        /// The cause.
        #[source]
        source: io::Error,
    },
    /// Something else than a directory is in the way.
    #[error("{} is not a directory (symlinks are refused)", path.display())]
    NotDirectory {
        /// The refused path.
        path: PathBuf,
    },
    /// The directory is not at or below the root it was to be created under.
    #[error("{} is outside the state root", path.display())]
    OutsideRoot {
        /// The refused path.
        path: PathBuf,
    },
    /// The blocking task that creates a directory did not finish.
    #[error("directory creation task failed")]
    Task(#[source] tokio::task::JoinError),
}

#[cfg(target_os = "linux")]
fn platform_state_base() -> Option<PathBuf> {
    dirs::state_dir()
}

#[cfg(windows)]
fn platform_state_base() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(dirs::data_local_dir)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn platform_state_base() -> Option<PathBuf> {
    dirs::data_local_dir()
}

/// The state root of this project. Creates nothing.
///
/// # Errors
///
/// Returns [`StateDirError::Unknown`] when the platform names no state directory, and
/// [`StateDirError::NotAbsolute`] when it is relative.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::state_dir::state_root;
///
/// if let Ok(root) = state_root() {
///     assert!(root.ends_with("mcp-execution"));
/// }
/// ```
pub fn state_root() -> Result<PathBuf, StateDirError> {
    let base = platform_state_base().ok_or(StateDirError::Unknown)?;
    Ok(absolute_base(base, BaseDirKind::State)?.join(STATE_DIR_NAME))
}

/// Refuses a relative platform base, which a relative `HOME` or XDG variable would make depend on
/// the working directory.
///
/// # Errors
///
/// Returns [`StateDirError::NotAbsolute`] for a relative `base`.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::state_dir::{BaseDirKind, absolute_base};
///
/// assert!(absolute_base("relative/home".into(), BaseDirKind::Config).is_err());
/// ```
pub fn absolute_base(base: PathBuf, kind: BaseDirKind) -> Result<PathBuf, StateDirError> {
    if base.is_absolute() {
        Ok(base)
    } else {
        Err(StateDirError::NotAbsolute { kind, path: base })
    }
}

/// Creates `path` (and parents) as a private directory and refuses a symlink there.
///
/// On Unix the leaf is forced to `0700`, also when it pre-existed with looser bits. A trailing
/// separator or `/.` is ignored.
///
/// # Errors
///
/// Returns a [`StateDirError`] when the directory cannot be created, is a symlink, or is not a
/// directory.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::state_dir::ensure_private_dir_blocking;
///
/// let temp = tempfile::tempdir().unwrap();
/// ensure_private_dir_blocking(&temp.path().join("state")).unwrap();
/// ```
pub fn ensure_private_dir_blocking(path: &Path) -> Result<(), StateDirError> {
    // `symlink_metadata` follows a link before a trailing separator or `/.` (#938).
    let path = path.components().collect::<PathBuf>();
    let path = path.as_path();

    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .map_err(|source| StateDirError::Create {
            path: path.to_path_buf(),
            source,
        })?;

    let meta = fs::symlink_metadata(path).map_err(|source| StateDirError::Inspect {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.is_dir() {
        return Err(StateDirError::NotDirectory {
            path: path.to_path_buf(),
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if meta.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|source| {
                StateDirError::Restrict {
                    path: path.to_path_buf(),
                    source,
                }
            })?;
        }
    }
    Ok(())
}

/// Async form of [`ensure_private_dir_blocking`].
///
/// # Errors
///
/// As [`ensure_private_dir_blocking`].
///
/// # Examples
///
/// ```
/// use mcp_execution_core::state_dir::ensure_private_dir;
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() {
/// let temp = tempfile::tempdir().unwrap();
/// ensure_private_dir(&temp.path().join("state")).await.unwrap();
/// # }
/// ```
pub async fn ensure_private_dir(path: &Path) -> Result<(), StateDirError> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || ensure_private_dir_blocking(&path))
        .await
        .map_err(StateDirError::Task)?
}

/// Creates `root` and every directory from it down to `dir` as private directories.
///
/// [`ensure_private_dir_blocking`] examines only the leaf, so a symlinked parent is followed. This
/// function applies it to `root` and then to each level below, so a linked level is refused before
/// anything below it is created or changed. The directories above `root` are not examined. `dir`
/// may be `root` itself.
///
/// # Errors
///
/// Returns [`StateDirError::NotAbsolute`] for a relative `root` and
/// [`StateDirError::OutsideRoot`] when `dir` is not at or below `root` or holds `..` below it, both
/// creating nothing, and otherwise the error of [`ensure_private_dir_blocking`] for the
/// first level that fails.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::state_dir::ensure_private_dir_below_blocking;
///
/// let temp = tempfile::tempdir().unwrap();
/// let root = temp.path().join("state");
/// ensure_private_dir_below_blocking(&root, &root.join("runs/one")).unwrap();
/// assert!(ensure_private_dir_below_blocking(&root, temp.path()).is_err());
/// ```
pub fn ensure_private_dir_below_blocking(root: &Path, dir: &Path) -> Result<(), StateDirError> {
    absolute_base(root.to_path_buf(), BaseDirKind::State)?;
    let below = dir
        .strip_prefix(root)
        .ok()
        .filter(|below| {
            below
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        })
        .ok_or_else(|| StateDirError::OutsideRoot {
            path: dir.to_path_buf(),
        })?;

    ensure_private_dir_blocking(root)?;
    let mut level = root.to_path_buf();
    for part in below.components() {
        level.push(part);
        ensure_private_dir_blocking(&level)?;
    }
    Ok(())
}

/// Async form of [`ensure_private_dir_below_blocking`].
///
/// # Errors
///
/// As [`ensure_private_dir_below_blocking`].
///
/// # Examples
///
/// ```
/// use mcp_execution_core::state_dir::ensure_private_dir_below;
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() {
/// let temp = tempfile::tempdir().unwrap();
/// let root = temp.path().join("state");
/// ensure_private_dir_below(&root, &root.join("journals"))
///     .await
///     .unwrap();
/// # }
/// ```
pub async fn ensure_private_dir_below(root: &Path, dir: &Path) -> Result<(), StateDirError> {
    let root = root.to_path_buf();
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || ensure_private_dir_below_blocking(&root, &dir))
        .await
        .map_err(StateDirError::Task)?
}

/// Creates (truncating) a regular file at `path` without following a symlink, mode `0600` on
/// Unix.
///
/// # Errors
///
/// Returns a [`StateDirError`] when the file cannot be created or restricted.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::state_dir::create_private_file;
///
/// let temp = tempfile::tempdir().unwrap();
/// create_private_file(&temp.path().join("spill.txt")).unwrap();
/// ```
pub fn create_private_file(path: &Path) -> Result<File, StateDirError> {
    let file = crate::open_confined_write(path).map_err(|source| StateDirError::Create {
        path: path.to_path_buf(),
        source,
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|source| StateDirError::Restrict {
                path: path.to_path_buf(),
                source,
            })?;
    }
    Ok(file)
}

fn private_write_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
}

/// Opens the lock file at `path`, creating it with mode `0600` on Unix.
///
/// A symlink or a file of another kind is refused, and the call never blocks on a FIFO.
///
/// The caller takes the lock and chooses how long to wait. The file must never be deleted, or two
/// processes could hold locks on different files of one name.
///
/// # Errors
///
/// Returns the error of opening the file, or one for a file that is not a regular file.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::state_dir::open_private_lock_file;
///
/// let temp = tempfile::tempdir().unwrap();
/// let lock = open_private_lock_file(&temp.path().join("store.lock")).unwrap();
/// lock.try_lock().unwrap();
/// ```
pub fn open_private_lock_file(path: &Path) -> io::Result<File> {
    #[cfg(not(unix))]
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(io::Error::other("the lock file is a symbolic link"));
    }
    let mut options = private_write_options();
    options.create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("the lock file is not a regular file"));
    }
    Ok(file)
}

/// Replaces the file at `path` with a private file holding `bytes`.
///
/// The bytes are written and synced to a new file that is then renamed over `path`, so a reader
/// sees the old content or the new one. The directory is not synced; see [`sync_dir`].
///
/// # Errors
///
/// Returns the first failure; `path` is then unchanged.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::state_dir::replace_private_file;
///
/// let temp = tempfile::tempdir().unwrap();
/// let path = temp.path().join("store.json");
/// replace_private_file(&path, b"{}").unwrap();
/// assert_eq!(std::fs::read(&path).unwrap(), b"{}");
/// ```
pub fn replace_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);

    // A name of this process that a crashed one may have left behind is skipped.
    let (temp, mut file) = loop {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_added_extension(format!("{}-{number}.tmp", std::process::id()));
        match private_write_options().create_new(true).open(&temp) {
            Ok(file) => break (temp, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    };
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let replaced = written.and_then(|()| fs::rename(&temp, path));
    if replaced.is_err() {
        // The write error is the one to report.
        let _ = fs::remove_file(&temp);
    }
    replaced
}

/// Deletes the temporary files that a killed [`replace_private_file`] of `path` left next to it.
///
/// The caller makes sure that no replacement of `path` is running, or its file is deleted too.
///
/// # Errors
///
/// Returns the first error of listing the directory or deleting a file.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::state_dir::remove_replacement_leftovers;
///
/// let temp = tempfile::tempdir().unwrap();
/// let leftover = temp.path().join("store.json.1-0.tmp");
/// std::fs::write(&leftover, "").unwrap();
/// remove_replacement_leftovers(&temp.path().join("store.json")).unwrap();
/// assert!(!leftover.exists());
/// ```
pub fn remove_replacement_leftovers(path: &Path) -> io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(OsStr::to_str)) else {
        return Ok(());
    };
    let prefix = format!("{name}.");
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let leftover = entry.file_name().to_str().is_some_and(|found| {
            found.starts_with(&prefix) && Path::new(found).extension() == Some(OsStr::new("tmp"))
        });
        if leftover {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Makes the entries of the directory `path` durable. Does nothing off Unix, where a directory
/// cannot be synced this way.
///
/// # Errors
///
/// Returns the error of opening or syncing the directory.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::state_dir::sync_dir;
///
/// let temp = tempfile::tempdir().unwrap();
/// sync_dir(temp.path()).unwrap();
/// ```
#[cfg_attr(
    not(unix),
    expect(
        clippy::missing_const_for_fn,
        reason = "only the Unix body cannot be const, and the signature is one"
    )
)]
pub fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(path)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_base_refuses_a_relative_directory_and_names_it() {
        let error = absolute_base(
            PathBuf::from("relative/home/.local/state"),
            BaseDirKind::State,
        )
        .expect_err("a relative base must be refused");
        let message = error.to_string();
        assert!(message.contains("relative/home/.local/state"), "{message}");
        assert!(message.contains("not an absolute path"), "{message}");
    }

    #[test]
    fn absolute_base_keeps_an_absolute_directory() {
        let base = std::env::current_dir().unwrap();
        assert_eq!(
            absolute_base(base.clone(), BaseDirKind::Config).unwrap(),
            base
        );
    }

    #[tokio::test]
    async fn ensure_private_dir_creates_and_rejects_a_file() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("a").join("b");
        ensure_private_dir(&dir).await.unwrap();
        assert!(dir.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0);
        }

        let file = temp.path().join("file");
        fs::write(&file, "x").unwrap();
        assert!(ensure_private_dir(&file).await.is_err());
    }

    #[test]
    fn replace_private_file_replaces_and_leaves_no_temp_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("store.json");
        replace_private_file(&path, b"old").unwrap();

        replace_private_file(&path, b"new").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn remove_replacement_leftovers_keeps_every_other_file() {
        let temp = tempfile::tempdir().unwrap();
        let kept = ["a.json", "a.lock", "b.json.1-0.tmp"];
        for name in kept.iter().chain(&["a.json.1-0.tmp", "a.json.2-7.tmp"]) {
            fs::write(temp.path().join(name), "").unwrap();
        }

        remove_replacement_leftovers(&temp.path().join("a.json")).unwrap();

        let mut left: Vec<_> = fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, kept);
    }

    /// A trailing separator or `/.` follows a link, so the link check must not see either (#938).
    #[cfg(unix)]
    #[test]
    fn a_linked_directory_spelled_with_a_trailing_separator_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real");
        fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, temp.path().join("state")).unwrap();

        for suffix in ["/", "/.", "//", "/./"] {
            let root = PathBuf::from(format!("{}/state{suffix}", temp.path().display()));
            for outcome in [
                ensure_private_dir_blocking(&root),
                ensure_private_dir_below_blocking(&root, &root.join("sign-in")),
            ] {
                assert!(
                    matches!(outcome, Err(StateDirError::NotDirectory { .. })),
                    "{suffix}: {outcome:?}"
                );
            }
        }
        assert_eq!(fs::read_dir(&real).unwrap().count(), 0);
    }

    #[test]
    fn a_relative_state_root_is_refused_and_creates_nothing() {
        let root = Path::new("relative-state-root-that-must-not-appear");

        let outcome = ensure_private_dir_below_blocking(root, &root.join("sign-in"));

        assert!(
            matches!(outcome, Err(StateDirError::NotAbsolute { .. })),
            "{outcome:?}"
        );
        assert!(!root.exists());
    }

    #[cfg(unix)]
    #[test]
    fn open_private_lock_file_refuses_a_symlink_and_a_directory() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        fs::write(&target, "").unwrap();
        let link = temp.path().join("link.lock");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert!(open_private_lock_file(&link).is_err());
        assert!(open_private_lock_file(temp.path()).is_err());
    }

    #[test]
    fn replace_private_file_over_a_directory_fails_and_cleans_up() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("taken");
        fs::create_dir(&path).unwrap();

        assert!(replace_private_file(&path, b"new").is_err());

        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}
