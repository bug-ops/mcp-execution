//! Acceptance tests of the `skill` write path (#912): a symlinked `SKILL.md` is replaced and not
//! followed, and `--output` is reported as spelled.

#![cfg(all(feature = "test-fixtures", unix))]

mod common;

use common::{Sandbox, require_node};

#[test]
fn skill_overwrite_replaces_a_symlinked_skill_md_without_following_it() {
    if !require_node("skill_overwrite_replaces_a_symlinked_skill_md_without_following_it") {
        return;
    }
    let sb = Sandbox::new();
    sb.generate();
    let directory = sb.skills.join("fixture");
    std::fs::create_dir_all(&directory).unwrap();
    let kept = sb.root.join("dotfiles.md");
    std::fs::write(&kept, "kept").unwrap();
    std::os::unix::fs::symlink(&kept, directory.join("SKILL.md")).unwrap();

    let out = sb.cli(&["skill", "--server", "fixture", "--overwrite"]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "kept");
    let written = directory.join("SKILL.md").symlink_metadata().unwrap();
    assert!(written.is_file(), "the link is replaced by a file");
}

#[test]
fn skill_output_through_a_linked_directory_is_reported_as_spelled() {
    if !require_node("skill_output_through_a_linked_directory_is_reported_as_spelled") {
        return;
    }
    let sb = Sandbox::new();
    sb.generate();
    let real = sb.root.join("real");
    std::fs::create_dir(&real).unwrap();
    let alias = sb.root.join("alias");
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    let output = alias.join("SKILL.md").display().to_string();

    let out = sb.cli(&["skill", "--server", "fixture", "--output", &output]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(out.stdout.contains(&output), "{}", out.stdout);
    assert!(real.join("SKILL.md").is_file());
}
