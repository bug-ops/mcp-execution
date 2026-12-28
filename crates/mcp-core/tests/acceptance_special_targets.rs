//! Acceptance tests of the write opens (#934, #931): only a regular file is written, a refusal
//! never blocks, and on Windows the open itself refuses a link.

#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

#[cfg(unix)]
mod unix {
    use std::io::{self, Read as _};
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::mpsc;
    use std::time::Duration;

    use mcp_execution_core::{
        DirTarget, EntryName, RegularFileError, open_confined_write, write_confined_file,
    };
    use tempfile::TempDir;

    const LIMIT: Duration = Duration::from_secs(10);

    fn reader(fifo: &Path) -> std::fs::File {
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(fifo)
            .expect("reader")
    }

    fn fifo() -> (TempDir, PathBuf) {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("fifo");
        let status = Command::new("mkfifo").arg(&path).status().expect("mkfifo");
        assert!(status.success());
        (dir, path)
    }

    /// Runs `op`, failing instead of hanging when it blocks on `fifo`.
    fn within<T: Send + 'static>(fifo: &Path, op: impl FnOnce() -> T + Send + 'static) -> T {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || sender.send(op()));
        receiver.recv_timeout(LIMIT).unwrap_or_else(|_| {
            let _release = reader(fifo);
            panic!("the write open blocked on a FIFO")
        })
    }

    fn held_open_write(dir: &Path, name: &str) -> io::Result<std::fs::File> {
        let target = DirTarget::at(&dir.join("unused")).expect("target");
        target
            .dir()
            .open_write(&EntryName::new(name).expect("name"))
    }

    fn assert_not_regular(outcome: io::Result<std::fs::File>) {
        let error = outcome.expect_err("a special file is refused");
        let reason = error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<RegularFileError>());
        assert!(
            matches!(reason, Some(RegularFileError::NotRegularFile)),
            "{error:?}"
        );
    }

    #[test]
    fn test_open_write_fifo_without_reader_is_refused_without_blocking() {
        let (dir, path) = fifo();
        let parent = dir.path().to_path_buf();

        assert_not_regular(within(&path, move || held_open_write(&parent, "fifo")));
    }

    #[test]
    fn test_open_write_fifo_with_reader_is_refused_and_gets_nothing() {
        let (dir, path) = fifo();
        let mut reading = reader(&path);
        let parent = dir.path().to_path_buf();

        assert_not_regular(within(&path, move || held_open_write(&parent, "fifo")));

        let mut received = Vec::new();
        reading.read_to_end(&mut received).expect("read");
        assert_eq!(received, Vec::<u8>::new());
    }

    #[test]
    fn test_open_confined_write_fifo_without_reader_is_refused_without_blocking() {
        let (_dir, path) = fifo();
        let target = path.clone();

        assert_not_regular(within(&path, move || open_confined_write(&target)));
    }

    #[test]
    fn test_open_confined_write_fifo_with_reader_is_refused() {
        let (_dir, path) = fifo();
        let _reading = reader(&path);
        let target = path.clone();

        assert_not_regular(within(&path, move || open_confined_write(&target)));
    }

    #[test]
    fn test_write_confined_file_fifo_is_refused_without_blocking() {
        let (_dir, path) = fifo();
        let target = path.clone();

        let outcome = within(&path, move || {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("runtime")
                .block_on(write_confined_file(&target, b"data"))
        });

        assert!(outcome.is_err());
    }

    #[test]
    fn test_open_confined_write_directory_keeps_its_content() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("taken");
        std::fs::create_dir(&path).expect("directory");
        std::fs::write(path.join("kept"), "kept").expect("content");

        let error = open_confined_write(&path).expect_err("refused");

        assert_eq!(error.raw_os_error(), Some(libc::EISDIR), "{error:?}");
        assert_eq!(
            std::fs::read_to_string(path.join("kept")).expect("kept"),
            "kept"
        );
    }

    #[test]
    fn test_open_write_truncates_an_existing_regular_file() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("file");
        std::fs::write(&path, "old content").expect("old");

        let file = held_open_write(dir.path(), "file").expect("regular file");

        assert_eq!(file.metadata().expect("metadata").len(), 0);
    }
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::os::windows::fs::{symlink_dir, symlink_file};
    use std::path::Path;
    use std::process::Command;

    use mcp_execution_core::{DirTarget, EntryName, RegularFileError, open_confined_write};
    use tempfile::TempDir;

    /// Whether the link was made. Without the privilege the test is skipped, but never in CI.
    fn linked(outcome: io::Result<()>) -> bool {
        if let Err(error) = outcome {
            assert!(
                std::env::var_os("CI").is_none(),
                "no symlink in CI: {error}"
            );
            return false;
        }
        true
    }

    fn both_opens(path: &Path) -> [io::Result<std::fs::File>; 2] {
        let parent = path.parent().expect("parent");
        let name = EntryName::new(path.file_name().expect("name")).expect("entry name");
        let target = DirTarget::at(&parent.join("unused")).expect("target");
        [open_confined_write(path), target.dir().open_write(&name)]
    }

    fn assert_link(outcome: io::Result<std::fs::File>) {
        let error = outcome.expect_err("a link is refused");
        let reason = error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<RegularFileError>());
        assert!(matches!(reason, Some(RegularFileError::Link)), "{error:?}");
    }

    #[test]
    fn test_write_opens_file_symlink_is_link_and_target_untouched() {
        let dir = TempDir::new().expect("temp dir");
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "kept").expect("victim");
        let link = dir.path().join("link");
        if !linked(symlink_file(&victim, &link)) {
            return;
        }

        for outcome in both_opens(&link) {
            assert_link(outcome);
        }
        assert_eq!(std::fs::read_to_string(&victim).expect("victim"), "kept");
    }

    #[test]
    fn test_write_opens_dangling_file_symlink_creates_nothing() {
        let dir = TempDir::new().expect("temp dir");
        let missing = dir.path().join("missing");
        let link = dir.path().join("link");
        if !linked(symlink_file(&missing, &link)) {
            return;
        }

        for outcome in both_opens(&link) {
            assert_link(outcome);
        }
        assert!(!missing.exists());
    }

    #[test]
    fn test_write_opens_directory_symlink_is_refused() {
        let dir = TempDir::new().expect("temp dir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("real");
        let link = dir.path().join("link");
        if !linked(symlink_dir(&real, &link)) {
            return;
        }

        for outcome in both_opens(&link) {
            assert!(outcome.is_err());
        }
        assert_eq!(std::fs::read_dir(&real).expect("real").count(), 0);
    }

    #[test]
    fn test_write_opens_junction_is_refused() {
        let dir = TempDir::new().expect("temp dir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("real");
        let junction = dir.path().join("junction");
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&real)
            .status()
            .expect("mklink");
        assert!(status.success());

        for outcome in both_opens(&junction) {
            assert!(outcome.is_err());
        }
        assert_eq!(std::fs::read_dir(&real).expect("real").count(), 0);
    }
}
