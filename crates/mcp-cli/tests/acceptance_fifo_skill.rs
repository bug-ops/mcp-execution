//! Acceptance test of `skill --overwrite` with a FIFO at `SKILL.md.tmp`, the name it staged
//! `SKILL.md` under until #941 gave each writer a temporary file of its own (#934).

#![cfg(all(feature = "test-fixtures", unix))]

mod common;

use std::process::Command;

use common::{Sandbox, require_node};

#[test]
fn skill_overwrite_with_a_fifo_at_the_old_temporary_name_writes_without_hanging() {
    if !require_node("skill_overwrite_with_a_fifo_at_the_old_temporary_name_writes_without_hanging")
    {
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

    assert_eq!(out.code, Some(0), "after {:?}: {}", out.elapsed, out.stderr);
    assert!(directory.join("SKILL.md").is_file());
}
