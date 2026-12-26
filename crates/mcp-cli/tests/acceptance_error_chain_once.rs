//! A file system failure is reported with its cause once (#852, #861).
//!
//! Unix only: file modes.

#![cfg(all(feature = "test-fixtures", unix))]
mod common;

use std::os::unix::fs::PermissionsExt as _;

use common::{SERVER, Sandbox};

#[test]
fn skill_prints_permission_denied_once_for_an_unreadable_sidecar() {
    let sb = Sandbox::new();
    sb.generate();
    let meta = sb.servers.join(SERVER).join("_meta.json");
    std::fs::set_permissions(&meta, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&meta).is_ok() {
        return; // root reads everything
    }

    let out = sb.cli(&["skill", "--server", SERVER]);

    assert_ne!(out.code, Some(0), "{}", out.stdout);
    assert_eq!(
        out.stderr.matches("Permission denied").count(),
        1,
        "{}",
        out.stderr
    );
}

#[test]
fn skill_prints_permission_denied_once_for_an_unwritable_skills_directory() {
    let sb = Sandbox::new();
    sb.generate();
    std::fs::create_dir_all(&sb.skills).unwrap();
    std::fs::set_permissions(&sb.skills, std::fs::Permissions::from_mode(0o500)).unwrap();
    if std::fs::create_dir(sb.skills.join("probe")).is_ok() {
        return; // root writes everywhere
    }

    let out = sb.cli(&["skill", "--server", SERVER]);
    std::fs::set_permissions(&sb.skills, std::fs::Permissions::from_mode(0o700)).unwrap();

    assert_ne!(out.code, Some(0), "{}", out.stdout);
    assert_eq!(
        out.stderr.matches("Permission denied").count(),
        1,
        "{}",
        out.stderr
    );
}
