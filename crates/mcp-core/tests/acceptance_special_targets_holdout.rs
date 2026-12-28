//! Holdout tests of the write opens (#934).

#![cfg(unix)]
#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::os::unix::net::UnixListener;
use std::path::Path;

use mcp_execution_core::{DirTarget, EntryName, RegularFileError, open_confined_write};
use tempfile::TempDir;

fn name(text: &str) -> EntryName {
    EntryName::new(text).expect("a plain name")
}

fn assert_not_regular(outcome: std::io::Result<std::fs::File>) {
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
fn test_write_opens_refuse_a_socket() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("sock");
    let _listener = UnixListener::bind(&path).expect("socket");
    let target = DirTarget::at(&dir.path().join("unused")).expect("target");

    assert_not_regular(target.dir().open_write(&name("sock")));
    assert_not_regular(open_confined_write(&path));
}

#[test]
fn test_open_confined_write_refuses_a_device() {
    assert_not_regular(open_confined_write(Path::new("/dev/null")));
}
