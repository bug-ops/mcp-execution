//! Holdout of #925: the runtime probe of `setup` writes nothing through a linked state root, and
//! `run` with a linked, otherwise empty, state root names the refusal.

#![cfg(all(feature = "test-fixtures", unix))]
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

mod common;

use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::PathBuf;

use common::{Sandbox, WATCHDOG, require_node, run_with_watchdog};

fn linked_root(sb: &Sandbox) -> PathBuf {
    let target = sb.root.join("victim");
    std::fs::create_dir(&target).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(sb.state_root().parent().unwrap()).unwrap();
    symlink(&target, sb.state_root()).unwrap();
    target
}

fn assert_untouched(target: &std::path::Path) {
    assert_eq!(std::fs::read_dir(target).unwrap().count(), 0);
    let mode = std::fs::metadata(target).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
}

#[test]
fn setup_probe_refuses_a_linked_state_root() {
    let sb = Sandbox::new();
    let target = linked_root(&sb);
    let bin = sb.root.join("fakebin");
    std::fs::create_dir(&bin).unwrap();
    let bun = bin.join("bun");
    std::fs::write(&bun, "#!/bin/sh\necho 'mcp-execution-probe 1.3.0'\n").unwrap();
    std::fs::set_permissions(&bun, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut command = sb.command();
    command.env("PATH", &bin).current_dir(&sb.root).arg("setup");

    let out = run_with_watchdog(&mut command, None, WATCHDOG);

    assert_ne!(out.code, Some(0), "{out:?}");
    assert_untouched(&target);
}

#[test]
fn run_names_the_refused_state_root() {
    if !require_node("run_names_the_refused_state_root") {
        return;
    }
    let sb = Sandbox::new();
    let target = linked_root(&sb);
    let script = sb.script("ok.mts", "console.log('ok');\n");

    let out = sb.run_script(&script, &[]);

    assert_ne!(out.code, Some(0), "{out:?}");
    assert!(
        out.stderr.contains("symlinks are refused"),
        "{}",
        out.stderr
    );
    assert_untouched(&target);
}
