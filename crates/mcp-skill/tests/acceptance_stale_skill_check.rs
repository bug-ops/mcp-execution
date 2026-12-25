//! `stale_skill` reports a skill only when its `SKILL.md` exists (#851).

use mcp_execution_core::ServerId;
use mcp_execution_skill::stale_skill;

#[test]
fn an_existing_skill_file_is_reported_by_its_path() {
    let skills = tempfile::tempdir().unwrap();
    let dir = skills.path().join("acme");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), "x").unwrap();

    let stale = stale_skill(skills.path(), &ServerId::new("acme").unwrap());

    let warning = stale.unwrap().to_string();
    assert!(warning.contains("SKILL.md"), "{warning}");
}

#[test]
fn a_skill_directory_without_skill_file_is_not_reported() {
    let skills = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(skills.path().join("acme/scripts")).unwrap();

    assert!(stale_skill(skills.path(), &ServerId::new("acme").unwrap()).is_none());
}
