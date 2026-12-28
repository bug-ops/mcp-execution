//! A held directory and the calls made in it.
//!
//! On Unix a [`DirHandle`] is an open descriptor and every call names one child of it, so a
//! directory that was opened is never looked up by path again. On Windows it is a path together
//! with a handle, opened without delete sharing, for every directory from the one the walk started
//! at down to it, so that none of them can be renamed or removed while the path is used.

#[cfg(unix)]
pub(super) use unix::DirHandle;

#[cfg(windows)]
pub(super) use windows::DirHandle;

/// What a lookup that holds directories found, without following a link.
#[derive(Debug)]
pub(super) enum Entry<D> {
    Dir(D),
    Link,
    Other,
}

#[cfg(unix)]
mod unix {
    use std::fs::File;
    use std::io::{self, ErrorKind};
    use std::os::fd::{AsFd, OwnedFd};
    use std::path::Path;

    use rustix::fs::{
        AtFlags, CWD, FileType, Mode, OFlags, fstat, linkat, mkdirat, openat, renameat, statat,
        unlinkat,
    };
    use rustix::io::{Errno, retry_on_intr};

    use super::super::{EntryKind, EntryName};
    use super::Entry;

    /// Path-only or search-only access where the platform has it, so that a directory without
    /// read permission can still be walked through. Elsewhere the walk needs read permission.
    fn open_flags() -> OFlags {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let access = OFlags::PATH;
        #[cfg(target_vendor = "apple")]
        let access = OFlags::from_bits_retain(libc::O_SEARCH.cast_unsigned());
        #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
        let access = OFlags::RDONLY;

        access | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
    }

    fn open_dir(parent: impl AsFd, path: &Path) -> io::Result<OwnedFd> {
        let flags = open_flags();
        Ok(retry_on_intr(|| {
            openat(parent.as_fd(), path, flags, Mode::empty())
        })?)
    }

    #[derive(Debug)]
    pub(in super::super) struct DirHandle(OwnedFd);

    impl DirHandle {
        /// Opens the directory at `path`, which must not end in a link.
        pub(in super::super) fn open(path: &Path) -> io::Result<Self> {
            open_dir(CWD, path).map(Self)
        }

        pub(in super::super) fn try_clone(&self) -> io::Result<Self> {
            self.0.try_clone().map(Self)
        }

        /// The child `name`, opened when it is a directory; `None` when it is missing.
        pub(in super::super) fn child(&self, name: &EntryName) -> io::Result<Option<Entry<Self>>> {
            let refused = match open_dir(&self.0, Path::new(name.as_os_str())) {
                Ok(dir) => return Ok(Some(Entry::Dir(Self(dir)))),
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
                Err(error) => error,
            };
            match self.entry(name)? {
                None => Ok(None),
                Some(EntryKind::Link) => Ok(Some(Entry::Link)),
                Some(EntryKind::Other) => Ok(Some(Entry::Other)),
                Some(EntryKind::Dir) => Err(refused),
            }
        }

        /// Creates the directory `name`; the umask decides its mode.
        pub(in super::super) fn create(&self, name: &EntryName) -> io::Result<()> {
            let mode = Mode::RWXU | Mode::RWXG | Mode::RWXO;
            Ok(mkdirat(&self.0, name.as_os_str(), mode)?)
        }

        /// What `name` is, without following it; `None` when it is missing.
        pub(in super::super) fn entry(&self, name: &EntryName) -> io::Result<Option<EntryKind>> {
            match statat(&self.0, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => Ok(Some(match FileType::from_raw_mode(stat.st_mode) {
                    FileType::Symlink => EntryKind::Link,
                    FileType::Directory => EntryKind::Dir,
                    _ => EntryKind::Other,
                })),
                Err(Errno::NOENT) => Ok(None),
                Err(error) => Err(error.into()),
            }
        }

        fn open_file(&self, name: &EntryName, flags: OFlags, mode: Mode) -> io::Result<File> {
            let flags =
                flags | OFlags::WRONLY | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let file = retry_on_intr(|| openat(&self.0, name.as_os_str(), flags, mode))?;
            Ok(File::from(file))
        }

        /// Creates or truncates `name`; the umask decides the mode of a new file.
        pub(in super::super) fn open_write(&self, name: &EntryName) -> io::Result<File> {
            let mode = Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::WGRP | Mode::ROTH | Mode::WOTH;
            self.open_file(name, OFlags::TRUNC, mode)
        }

        pub(in super::super) fn create_new(&self, name: &EntryName) -> io::Result<File> {
            self.open_file(name, OFlags::EXCL, Mode::RUSR | Mode::WUSR)
        }

        pub(in super::super) fn rename(&self, from: &EntryName, to: &EntryName) -> io::Result<()> {
            Ok(renameat(
                &self.0,
                from.as_os_str(),
                &self.0,
                to.as_os_str(),
            )?)
        }

        pub(in super::super) fn hard_link(
            &self,
            from: &EntryName,
            to: &EntryName,
        ) -> io::Result<()> {
            Ok(linkat(
                &self.0,
                from.as_os_str(),
                &self.0,
                to.as_os_str(),
                AtFlags::empty(),
            )?)
        }

        pub(in super::super) fn remove_file(&self, name: &EntryName) -> io::Result<()> {
            Ok(unlinkat(&self.0, name.as_os_str(), AtFlags::empty())?)
        }

        /// Gives up the handle before a rename, unless `name` of `parent` is no longer it.
        pub(in super::super) fn release_as_entry(
            self,
            parent: &Self,
            name: &EntryName,
        ) -> io::Result<()> {
            let held = fstat(&self.0)?;
            let named = statat(&parent.0, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)?;
            if (held.st_dev, held.st_ino) == (named.st_dev, named.st_ino) {
                Ok(())
            } else {
                Err(super::exchanged())
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::fs::{File, OpenOptions};
    use std::io::{self, ErrorKind};
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use super::super::{EntryKind, EntryName, open_confined_write};
    use super::Entry;

    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    // Lets a directory open.
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

    /// Opens what is at `path` itself, so that it cannot be renamed or removed until the handle is
    /// closed.
    fn pin(path: &Path) -> io::Result<File> {
        // Data access, since an attributes-only handle takes no part in share checks. Without
        // FILE_SHARE_WRITE, renames into the directory would fail; FILE_SHARE_DELETE is what is
        // withheld.
        OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    fn path_entry(path: &Path) -> io::Result<Option<EntryKind>> {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => Ok(Some(EntryKind::Link)),
            Ok(meta) if meta.is_dir() => Ok(Some(EntryKind::Dir)),
            Ok(_) => Ok(Some(EntryKind::Other)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    #[derive(Debug)]
    pub(in super::super) struct DirHandle {
        /// From the directory the walk started at down to this one.
        pins: Vec<Arc<File>>,
        path: PathBuf,
    }

    impl DirHandle {
        /// Opens the directory at `path`, which must not end in a link.
        pub(in super::super) fn open(path: &Path) -> io::Result<Self> {
            let file = pin(path)?;
            let meta = file.metadata()?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    ErrorKind::NotADirectory,
                    "not a directory to hold",
                ));
            }
            Ok(Self {
                pins: vec![Arc::new(file)],
                path: path.to_path_buf(),
            })
        }

        #[expect(
            clippy::unnecessary_wraps,
            reason = "same signature as the Unix handle, which can fail here"
        )]
        pub(in super::super) fn try_clone(&self) -> io::Result<Self> {
            Ok(Self {
                pins: self.pins.clone(),
                path: self.path.clone(),
            })
        }

        fn join(&self, name: &EntryName) -> PathBuf {
            self.path.join(name.as_os_str())
        }

        /// The child `name`, held when it is a directory; `None` when it is missing.
        pub(in super::super) fn child(&self, name: &EntryName) -> io::Result<Option<Entry<Self>>> {
            let path = self.join(name);
            let refused = match pin(&path) {
                Ok(file) => {
                    let meta = file.metadata()?;
                    // `is_symlink` first: it covers junctions, which are also directories.
                    return Ok(Some(if meta.file_type().is_symlink() {
                        Entry::Link
                    } else if meta.is_dir() {
                        let mut pins = self.pins.clone();
                        pins.push(Arc::new(file));
                        Entry::Dir(Self { pins, path })
                    } else {
                        Entry::Other
                    }));
                }
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
                Err(error) => error,
            };
            match self.entry(name)? {
                None => Ok(None),
                Some(EntryKind::Link) => Ok(Some(Entry::Link)),
                Some(EntryKind::Other) => Ok(Some(Entry::Other)),
                Some(EntryKind::Dir) => Err(refused),
            }
        }

        pub(in super::super) fn create(&self, name: &EntryName) -> io::Result<()> {
            std::fs::create_dir(self.join(name))
        }

        /// What `name` is, without following or holding it.
        pub(in super::super) fn entry(&self, name: &EntryName) -> io::Result<Option<EntryKind>> {
            path_entry(&self.join(name))
        }

        pub(in super::super) fn open_write(&self, name: &EntryName) -> io::Result<File> {
            open_confined_write(&self.join(name))
        }

        pub(in super::super) fn create_new(&self, name: &EntryName) -> io::Result<File> {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(self.join(name))
        }

        pub(in super::super) fn rename(&self, from: &EntryName, to: &EntryName) -> io::Result<()> {
            std::fs::rename(self.join(from), self.join(to))
        }

        pub(in super::super) fn hard_link(
            &self,
            from: &EntryName,
            to: &EntryName,
        ) -> io::Result<()> {
            std::fs::hard_link(self.join(from), self.join(to))
        }

        pub(in super::super) fn remove_file(&self, name: &EntryName) -> io::Result<()> {
            std::fs::remove_file(self.join(name))
        }

        /// Gives up the handle before a rename, which the pin would refuse; then `name` of
        /// `parent` must still be a real directory.
        pub(in super::super) fn release_as_entry(
            self,
            parent: &Self,
            name: &EntryName,
        ) -> io::Result<()> {
            drop(self);
            match parent.entry(name)? {
                Some(EntryKind::Dir) => Ok(()),
                _ => Err(super::exchanged()),
            }
        }
    }
}

fn exchanged() -> std::io::Error {
    std::io::Error::other("the staged directory is no longer at its name")
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    mod unix {
        use std::assert_matches;
        use std::io::ErrorKind;
        use std::os::unix::fs::symlink;

        use tempfile::TempDir;

        use super::super::super::EntryName;
        use super::super::{DirHandle, Entry};

        fn name(text: &str) -> EntryName {
            EntryName::new(text).unwrap()
        }

        #[test]
        fn a_held_directory_is_not_looked_up_by_path_again() {
            let root = TempDir::new().unwrap();
            let [held, moved, other] = ["held", "moved", "other"].map(|n| root.path().join(n));
            std::fs::create_dir(&held).unwrap();
            std::fs::create_dir(&other).unwrap();
            let dir = DirHandle::open(&held).unwrap();

            std::fs::rename(&held, &moved).unwrap();
            symlink(&other, &held).unwrap();
            dir.create(&name("child")).unwrap();

            assert!(moved.join("child").is_dir());
            assert!(!other.join("child").exists());
            assert_matches!(dir.child(&name("child")), Ok(Some(Entry::Dir(_))));
        }

        #[test]
        fn a_link_is_reported_and_nothing_is_created_behind_it() {
            let root = TempDir::new().unwrap();
            symlink("missing", root.path().join("dangling")).unwrap();
            std::fs::create_dir(root.path().join("real")).unwrap();
            symlink("real", root.path().join("linked")).unwrap();
            let dir = DirHandle::open(root.path()).unwrap();

            for link in ["dangling", "linked"] {
                assert_matches!(dir.child(&name(link)), Ok(Some(Entry::Link)), "{link}");
                let refused = dir.create(&name(link)).unwrap_err();
                assert_eq!(refused.kind(), ErrorKind::AlreadyExists, "{link}");
            }
            assert!(!root.path().join("missing").exists());
        }

        #[test]
        fn child_tells_a_file_from_a_missing_entry() {
            let root = TempDir::new().unwrap();
            std::fs::write(root.path().join("file"), "").unwrap();
            let dir = DirHandle::open(root.path()).unwrap();

            assert_matches!(dir.child(&name("file")), Ok(Some(Entry::Other)));
            assert_matches!(dir.child(&name("absent")), Ok(None));
        }

        #[test]
        fn open_refuses_a_link_to_a_directory() {
            let root = TempDir::new().unwrap();
            std::fs::create_dir(root.path().join("real")).unwrap();
            symlink("real", root.path().join("linked")).unwrap();

            assert!(DirHandle::open(&root.path().join("linked")).is_err());
        }
    }
}
