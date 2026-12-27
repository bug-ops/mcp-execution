//! `catalog` without a usable home directory reads nothing relative to the working directory.
use std::process::Command;

#[test]
fn catalog_with_a_relative_home_prints_the_notice_and_reads_nothing() {
    let cwd = tempfile::tempdir().unwrap();
    // Where a `~` taken literally would lead, with and without the relative home in front.
    for dir in ["~/.claude/servers/acme", "relative/.claude/servers/acme"] {
        let dir = cwd.path().join(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("catalog.ts"),
            "export interface Catalog {\n  planted(): R;\n}\n",
        )
        .unwrap();
    }

    let out = Command::new(env!("CARGO_BIN_EXE_mcp-execution-cli"))
        .args(["catalog", "--server=acme"])
        .current_dir(cwd.path())
        .env("HOME", "relative")
        .env("USERPROFILE", "relative")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("RUST_LOG")
        .output()
        .unwrap();

    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "{stdout}");
    assert!(!stdout.contains("planted"), "{stdout}");
    assert_eq!(stdout.trim_end().lines().count(), 1, "{stdout}");
    assert!(stdout.contains("catalog.ts"), "{stdout}");
}

#[test]
fn catalog_with_a_relative_config_dir_names_the_variable() {
    let out = Command::new(env!("CARGO_BIN_EXE_mcp-execution-cli"))
        .args(["catalog", "--server=acme"])
        .env("CLAUDE_CONFIG_DIR", "relative")
        .env_remove("RUST_LOG")
        .output()
        .unwrap();

    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "{stdout}");
    assert_eq!(stdout.trim_end().lines().count(), 1, "{stdout}");
    assert!(stdout.contains("CLAUDE_CONFIG_DIR"), "{stdout}");
    assert!(!stdout.contains(".claude"), "{stdout}");
}
