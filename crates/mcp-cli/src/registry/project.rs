//! The project the working directory belongs to, found without running git.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Largest `.git` pointer file that is read.
const MAX_POINTER_BYTES: u64 = 4096;

/// The directories that decide which registrations and settings apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRoot {
    /// The physical working directory.
    cwd: PathBuf,
    /// The top level of the checkout, or the working directory outside one.
    top: PathBuf,
    /// The main checkout of a linked worktree, else the same as `top`.
    main: PathBuf,
}

impl ProjectRoot {
    /// Finds the project of `cwd`, which must be a physical path.
    ///
    /// The `.git` of each directory upwards is inspected without following links. A directory is
    /// the top level. A regular file selects the main checkout only when both directions of the
    /// worktree link agree, so that an unpacked archive cannot claim the local scope of another
    /// repository.
    pub fn discover(cwd: PathBuf) -> Self {
        for dir in cwd.ancestors() {
            let marker = dir.join(".git");
            let Ok(metadata) = fs::symlink_metadata(&marker) else {
                continue;
            };
            let top = dir.to_path_buf();
            let main = metadata
                .is_file()
                .then(|| main_checkout(&marker))
                .flatten()
                .unwrap_or_else(|| top.clone());
            return Self { cwd, top, main };
        }
        Self {
            top: cwd.clone(),
            main: cwd.clone(),
            cwd,
        }
    }

    /// The physical working directory.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// The top level of the checkout.
    pub fn top(&self) -> &Path {
        &self.top
    }

    /// The main checkout, whose path keys the registrations of the project.
    pub fn main(&self) -> &Path {
        &self.main
    }

    /// The directories whose `.claude` settings apply, without repeats.
    pub fn settings_dirs(&self) -> Vec<&Path> {
        let mut dirs = vec![self.cwd.as_path()];
        for dir in [self.top(), self.main()] {
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        dirs
    }
}

/// The main checkout that the worktree pointer file `marker` belongs to, when the repository
/// confirms it.
fn main_checkout(marker: &Path) -> Option<PathBuf> {
    let text = read_pointer(marker)?;
    let gitdir = resolve(marker.parent()?, text.strip_prefix("gitdir:")?.trim())?;
    let common = resolve(&gitdir, read_pointer(&gitdir.join("commondir"))?.trim())?;
    let back = resolve(&gitdir, read_pointer(&gitdir.join("gitdir"))?.trim())?;

    let confirmed = common.file_name().is_some_and(|name| name == ".git")
        && gitdir.parent() == Some(common.join("worktrees").as_path())
        && back == fs::canonicalize(marker).ok()?;
    confirmed
        .then(|| common.parent().map(Path::to_path_buf))
        .flatten()
}

fn read_pointer(path: &Path) -> Option<String> {
    let file = mcp_execution_core::open_regular_file(path).ok()?;
    let read = || -> io::Result<_> { mcp_execution_core::read_bounded(file, MAX_POINTER_BYTES) };
    match read().ok()? {
        mcp_execution_core::BoundedBytes::Complete(bytes) => String::from_utf8(bytes).ok(),
        mcp_execution_core::BoundedBytes::Truncated(_) => None,
    }
}

/// The canonical form of `path`, relative to `base` when relative. A network path is refused
/// before it is opened, since opening one sends credentials to the host it names.
fn resolve(base: &Path, path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    if path.as_os_str().is_empty() || is_network_path(path) {
        return None;
    }
    fs::canonicalize(base.join(path)).ok()
}

fn is_network_path(path: &Path) -> bool {
    use std::path::Prefix;

    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if !matches!(
            prefix.kind(),
            Prefix::Disk(_) | Prefix::VerbatimDisk(_)
        )
    )
}

/// `path` without the `\\?\` prefix of a drive path, which programs and the keys of
/// `.claude.json` do not use. Every other path is unchanged.
pub fn simplified(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::path::Prefix;

        let mut components = path.components();
        if let Some(Component::Prefix(prefix)) = components.next()
            && let Prefix::VerbatimDisk(letter) = prefix.kind()
        {
            let mut plain = PathBuf::from(format!("{}:\\", char::from(letter)));
            plain.extend(components.filter(|c| !matches!(c, Component::RootDir)));
            return plain;
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Worktree {
        _dir: tempfile::TempDir,
        main: PathBuf,
        linked: PathBuf,
        gitdir: PathBuf,
    }

    fn worktree() -> Worktree {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let main = root.join("main");
        let linked = root.join("linked");
        let gitdir = main.join(".git/worktrees/linked");
        fs::create_dir_all(&gitdir).unwrap();
        fs::create_dir_all(linked.join("sub")).unwrap();
        fs::write(gitdir.join("commondir"), "../..\n").unwrap();
        fs::write(
            gitdir.join("gitdir"),
            format!("{}\n", linked.join(".git").display()),
        )
        .unwrap();
        fs::write(
            linked.join(".git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();
        Worktree {
            _dir: dir,
            main,
            linked,
            gitdir,
        }
    }

    #[test]
    fn a_linked_worktree_selects_the_main_checkout_from_any_subdirectory() {
        let tree = worktree();

        let root = ProjectRoot::discover(tree.linked.join("sub"));

        assert_eq!(root.top(), tree.linked);
        assert_eq!(root.main(), tree.main);
    }

    #[test]
    fn a_pointer_that_the_repository_does_not_confirm_selects_its_own_directory() {
        let tree = worktree();
        fs::write(tree.gitdir.join("gitdir"), "/elsewhere/.git\n").unwrap();

        let root = ProjectRoot::discover(tree.linked.clone());

        assert_eq!(root.main(), tree.linked);
    }

    #[test]
    fn a_gitdir_outside_the_worktrees_directory_is_refused() {
        let tree = worktree();
        let forged = tree.linked.join("forged");
        fs::create_dir_all(&forged).unwrap();
        fs::write(
            forged.join("commondir"),
            format!("{}\n", tree.main.join(".git").display()),
        )
        .unwrap();
        fs::write(
            forged.join("gitdir"),
            format!("{}\n", tree.linked.join(".git").display()),
        )
        .unwrap();
        fs::write(tree.linked.join(".git"), "gitdir: forged\n").unwrap();

        let root = ProjectRoot::discover(tree.linked.clone());

        assert_eq!(root.main(), tree.linked);
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_as_marker_is_not_followed() {
        let tree = worktree();
        let marker = tree.linked.join(".git");
        let real = tree.linked.join("pointer");
        fs::rename(&marker, &real).unwrap();
        std::os::unix::fs::symlink(&real, &marker).unwrap();

        let root = ProjectRoot::discover(tree.linked.clone());

        assert_eq!(root.main(), tree.linked);
    }

    #[test]
    fn outside_a_checkout_the_working_directory_is_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = fs::canonicalize(dir.path()).unwrap();

        let root = ProjectRoot::discover(cwd.clone());

        assert_eq!((root.top(), root.main()), (cwd.as_path(), cwd.as_path()));
    }
}
