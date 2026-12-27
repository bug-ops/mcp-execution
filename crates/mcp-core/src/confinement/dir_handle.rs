//! The directory a confinement walk stands in, and the calls it makes there.
//!
//! On Unix a [`DirHandle`] is an open descriptor and every call names one child of it, so a
//! directory that was opened is never looked up by path again. Elsewhere it is only a path, and
//! each call resolves that path anew.

use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::{Component, Path};

#[cfg(unix)]
pub(super) use unix::DirHandle;

#[cfg(not(unix))]
pub(super) use portable::DirHandle;

/// A name of exactly one child: no separator, root, `.` or `..`.
///
/// Only the last component of a path is covered by a no-follow open, so [`DirHandle`] accepts
/// nothing longer.
#[derive(Debug, Clone, Copy)]
pub(super) struct PlainName<'a>(&'a OsStr);

impl<'a> PlainName<'a> {
    pub(super) const fn from_component(component: Component<'a>) -> Option<Self> {
        match component {
            Component::Normal(name) => Some(Self(name)),
            _ => None,
        }
    }

    /// `name`, when it is byte-equal to its single normal component.
    pub(super) fn exact(name: &'a OsStr) -> Option<Self> {
        let mut components = Path::new(name).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(only)), None) if only == name => Some(Self(name)),
            _ => None,
        }
    }

    pub(super) const fn as_os_str(self) -> &'a OsStr {
        self.0
    }
}

/// What an existing entry is, without following it.
#[derive(Debug)]
pub(super) enum Entry<D = ()> {
    Dir(D),
    Link,
    Other,
}

/// The entry at `path`, without following its last component; `None` when nothing is there.
pub(super) fn path_entry(path: &Path) -> io::Result<Option<Entry>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Ok(Some(Entry::Link)),
        Ok(meta) if meta.is_dir() => Ok(Some(Entry::Dir(()))),
        Ok(_) => Ok(Some(Entry::Other)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
mod unix {
    use std::io::{self, ErrorKind};
    use std::os::fd::{AsFd, OwnedFd};
    use std::path::Path;

    use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, mkdirat, openat, statat};
    use rustix::io::{Errno, retry_on_intr};

    use super::{Entry, PlainName};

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

        /// `None`: the descriptor pins the directory, so no path has to be looked at again.
        #[expect(
            clippy::unused_self,
            reason = "same signature as the path handle, which returns its path"
        )]
        pub(in super::super) const fn unpinned_path(&self) -> Option<&Path> {
            None
        }

        /// The child `name`, opened when it is a directory; `None` when it is missing.
        pub(in super::super) fn child(
            &self,
            name: PlainName<'_>,
        ) -> io::Result<Option<Entry<Self>>> {
            let refused = match open_dir(&self.0, Path::new(name.as_os_str())) {
                Ok(dir) => return Ok(Some(Entry::Dir(Self(dir)))),
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
                Err(error) => error,
            };
            match self.entry(name)? {
                None => Ok(None),
                Some(Entry::Link) => Ok(Some(Entry::Link)),
                Some(Entry::Other) => Ok(Some(Entry::Other)),
                Some(Entry::Dir(())) => Err(refused),
            }
        }

        /// Creates the directory `name`; the umask decides its mode.
        pub(in super::super) fn create(&self, name: PlainName<'_>) -> io::Result<()> {
            let mode = Mode::RWXU | Mode::RWXG | Mode::RWXO;
            Ok(mkdirat(&self.0, name.as_os_str(), mode)?)
        }

        /// What `name` is, without following it; `None` when it is missing.
        pub(in super::super) fn entry(&self, name: PlainName<'_>) -> io::Result<Option<Entry>> {
            match statat(&self.0, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => Ok(Some(match FileType::from_raw_mode(stat.st_mode) {
                    FileType::Symlink => Entry::Link,
                    FileType::Directory => Entry::Dir(()),
                    _ => Entry::Other,
                })),
                Err(Errno::NOENT) => Ok(None),
                Err(error) => Err(error.into()),
            }
        }
    }
}

#[cfg(not(unix))]
mod portable {
    use std::io;
    use std::path::{Path, PathBuf};

    use super::{Entry, PlainName, path_entry};

    #[derive(Debug)]
    pub(in super::super) struct DirHandle(PathBuf);

    impl DirHandle {
        #[expect(
            clippy::unnecessary_wraps,
            reason = "same signature as the Unix handle, which can fail here"
        )]
        pub(in super::super) fn open(path: &Path) -> io::Result<Self> {
            Ok(Self(path.to_path_buf()))
        }

        #[expect(
            clippy::unnecessary_wraps,
            reason = "same signature as the Unix handle, which can fail here"
        )]
        pub(in super::super) fn try_clone(&self) -> io::Result<Self> {
            Ok(Self(self.0.clone()))
        }

        /// The path every call resolves anew, with whatever replaced a parent since.
        #[expect(
            clippy::unnecessary_wraps,
            reason = "same signature as the Unix handle, which has no such path"
        )]
        pub(in super::super) fn unpinned_path(&self) -> Option<&Path> {
            Some(&self.0)
        }

        /// The child `name`; `None` when it is missing.
        pub(in super::super) fn child(
            &self,
            name: PlainName<'_>,
        ) -> io::Result<Option<Entry<Self>>> {
            Ok(self.entry(name)?.map(|entry| match entry {
                Entry::Dir(()) => Entry::Dir(Self(self.0.join(name.as_os_str()))),
                Entry::Link => Entry::Link,
                Entry::Other => Entry::Other,
            }))
        }

        pub(in super::super) fn create(&self, name: PlainName<'_>) -> io::Result<()> {
            std::fs::create_dir(self.0.join(name.as_os_str()))
        }

        pub(in super::super) fn entry(&self, name: PlainName<'_>) -> io::Result<Option<Entry>> {
            path_entry(&self.0.join(name.as_os_str()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_accepts_only_a_name_of_one_child() {
        assert!(PlainName::exact(OsStr::new("a")).is_some());
        for name in ["", ".", "..", "a/", "./a", "/a", "a/b"] {
            assert!(PlainName::exact(OsStr::new(name)).is_none(), "{name:?}");
        }
    }

    #[cfg(unix)]
    mod unix {
        use std::assert_matches;
        use std::os::unix::fs::symlink;

        use tempfile::TempDir;

        use super::*;

        fn name(text: &str) -> PlainName<'_> {
            PlainName::exact(OsStr::new(text)).unwrap()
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
            dir.create(name("child")).unwrap();

            assert!(moved.join("child").is_dir());
            assert!(!other.join("child").exists());
            assert_matches!(dir.child(name("child")), Ok(Some(Entry::Dir(_))));
        }

        #[test]
        fn a_link_is_reported_and_nothing_is_created_behind_it() {
            let root = TempDir::new().unwrap();
            symlink("missing", root.path().join("dangling")).unwrap();
            std::fs::create_dir(root.path().join("real")).unwrap();
            symlink("real", root.path().join("linked")).unwrap();
            let dir = DirHandle::open(root.path()).unwrap();

            for link in ["dangling", "linked"] {
                assert_matches!(dir.child(name(link)), Ok(Some(Entry::Link)), "{link}");
                let refused = dir.create(name(link)).unwrap_err();
                assert_eq!(refused.kind(), ErrorKind::AlreadyExists, "{link}");
            }
            assert!(!root.path().join("missing").exists());
        }

        #[test]
        fn child_tells_a_file_from_a_missing_entry() {
            let root = TempDir::new().unwrap();
            std::fs::write(root.path().join("file"), "").unwrap();
            let dir = DirHandle::open(root.path()).unwrap();

            assert_matches!(dir.child(name("file")), Ok(Some(Entry::Other)));
            assert_matches!(dir.child(name("absent")), Ok(None));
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
