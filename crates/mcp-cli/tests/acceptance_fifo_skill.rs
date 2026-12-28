//! Acceptance test of `skill --overwrite` meeting a FIFO where it stages `SKILL.md` (#934).

#![cfg(all(feature = "test-fixtures", unix))]

mod common;

use std::process::Command;

use common::{Sandbox, require_node};

#[test]
fn skill_overwrite_with_a_fifo_at_the_temporary_name_fails_without_hanging() {
    if !require_node("skill_overwrite_with_a_fifo_at_the_temporary_name_fails_without_hanging") {
        return;
    }
    let sb = Sandbox::new();
    sb.generate();
    let directory = sb.skills.join("fixture");
    std::fs::create_dir_all(&directory).unwrap();
    let status = Command::new("mkfifo")
        .arg(directory.join("SKILL.md.tmp"))
        .status()
        .unwrap();
    assert!(status.success());

    let out = sb.cli(&["skill", "--server", "fixture", "--overwrite"]);

    assert!(
        out.code.is_some_and(|code| code != 0),
        "{:?} after {:?}: {}",
        out.code,
        out.elapsed,
        out.stderr
    );
    assert!(!directory.join("SKILL.md").exists());
}
