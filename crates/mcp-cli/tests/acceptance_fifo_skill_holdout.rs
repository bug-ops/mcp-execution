//! Holdout test of #934: a FIFO with a reader at `SKILL.md.tmp`, the staging name until #941,
//! receives nothing.

#![cfg(all(feature = "test-fixtures", unix))]

mod common;

use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::process::Command;

use common::{Sandbox, require_node};

#[test]
fn skill_overwrite_writes_nothing_into_a_fifo_that_has_a_reader() {
    if !require_node("skill_overwrite_writes_nothing_into_a_fifo_that_has_a_reader") {
        return;
    }
    let sb = Sandbox::new();
    sb.generate();
    let directory = sb.skills.join("fixture");
    std::fs::create_dir_all(&directory).unwrap();
    let fifo = directory.join("SKILL.md.tmp");
    let status = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(status.success());
    let mut reader = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&fifo)
        .unwrap();

    let out = sb.cli(&["skill", "--server", "fixture", "--overwrite"]);

    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let mut received = Vec::new();
    // A FIFO with no writer ends; one with unread data returns it first.
    let _ = reader.read_to_end(&mut received);
    assert_eq!(received, Vec::<u8>::new());
}
