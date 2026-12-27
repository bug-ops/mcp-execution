//! Acceptance tests of `skill --servers-dir` (#715): the written `SKILL.md` names the custom
//! directory by its absolute path, and a path it cannot write verbatim is refused before any
//! write.

#![cfg(feature = "test-fixtures")]

mod common;

use common::{Sandbox, require_node};

fn generate_into(sb: &Sandbox, servers_dir: &str) {
    let out = sb.cli(&[
        "generate",
        "--from-config",
        "fixture",
        "--servers-dir",
        servers_dir,
    ]);
    assert_eq!(out.code, Some(0), "generate: {}", out.stderr);
}

#[test]
fn skill_names_a_relative_custom_servers_directory_by_its_absolute_path() {
    if !require_node("skill_names_a_relative_custom_servers_directory_by_its_absolute_path") {
        return;
    }
    let sb = Sandbox::new();
    let custom = sb.root.join("custom servers");
    generate_into(&sb, &custom.display().to_string());
    let mut command = sb.command();
    command.current_dir(&sb.root).args([
        "skill",
        "--server",
        "fixture",
        "--servers-dir",
        "custom servers",
    ]);

    let out = common::run_with_watchdog(&mut command, None, common::WATCHDOG);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let text = std::fs::read_to_string(sb.skills.join("fixture").join("SKILL.md")).unwrap();
    let catalog = custom.join("fixture").join("catalog.ts");
    assert!(text.contains(&format!("`{}`", catalog.display())), "{text}");
    let run = format!(
        "mcp-execution-cli run --servers-dir '{}' script.ts",
        custom.display()
    );
    assert!(text.contains(&run), "{text}");
    assert!(!text.contains(r"\\?\"), "{text}");
    assert!(!text.contains("~/.claude/servers"), "{text}");
}

#[test]
fn skill_refuses_a_servers_directory_it_cannot_name_before_writing() {
    if !require_node("skill_refuses_a_servers_directory_it_cannot_name_before_writing") {
        return;
    }
    let sb = Sandbox::new();
    let custom = sb.root.join("o'brien").display().to_string();
    generate_into(&sb, &custom);

    let out = sb.cli(&["skill", "--server", "fixture", "--servers-dir", &custom]);

    assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    assert!(out.stderr.contains("--servers-dir"), "{}", out.stderr);
    assert!(
        !sb.skills.join("fixture").exists(),
        "nothing may be written"
    );
}

#[test]
fn skill_names_a_custom_servers_directory_with_an_at_inside_a_component() {
    if !require_node("skill_names_a_custom_servers_directory_with_an_at_inside_a_component") {
        return;
    }
    let sb = Sandbox::new();
    let custom = sb.root.join("jdoe@corp.example.com").join("servers");
    let argument = custom.display().to_string();
    generate_into(&sb, &argument);

    let out = sb.cli(&["skill", "--server", "fixture", "--servers-dir", &argument]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let text = std::fs::read_to_string(sb.skills.join("fixture").join("SKILL.md")).unwrap();
    let catalog = custom.join("fixture").join("catalog.ts");
    assert!(text.contains(&format!("`{}`", catalog.display())), "{text}");
}

#[test]
fn skill_help_states_which_servers_directories_are_refused() {
    let sb = Sandbox::new();

    let out = sb.cli(&["skill", "--help"]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let help = out.stdout.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(help.contains("single quote"), "{help}");
    assert!(help.contains("mention"), "{help}");
}

fn with_claude_dir(sb: &Sandbox, claude: &std::path::Path, args: &[&str]) -> common::Out {
    let mut command = sb.command();
    command.env("CLAUDE_CONFIG_DIR", claude).args(args);
    common::run_with_watchdog(&mut command, None, common::WATCHDOG)
}

#[test]
fn skill_names_the_directory_claude_config_dir_gives() {
    if !require_node("skill_names_the_directory_claude_config_dir_gives") {
        return;
    }
    let sb = Sandbox::new();
    let claude = sb.root.join("work claude");
    let generated = with_claude_dir(&sb, &claude, &["generate", "--from-config", "fixture"]);
    assert_eq!(generated.code, Some(0), "generate: {}", generated.stderr);

    let out = with_claude_dir(&sb, &claude, &["skill", "--server", "fixture"]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let written = claude.join("skills").join("fixture").join("SKILL.md");
    let text = std::fs::read_to_string(written).unwrap();
    let catalog = claude.join("servers").join("fixture").join("catalog.ts");
    assert!(text.contains(&format!("`{}`", catalog.display())), "{text}");
    assert!(!text.contains("~/.claude/servers"), "{text}");
    assert!(!text.contains("~/.claude/skills"), "{text}");
}

#[test]
fn skill_refuses_a_claude_config_dir_it_cannot_name_before_writing() {
    let sb = Sandbox::new();
    let claude = sb.root.join("o'brien");

    let out = with_claude_dir(&sb, &claude, &["skill", "--server", "fixture"]);

    assert_eq!(out.code, Some(2), "stderr: {}", out.stderr);
    assert!(out.stderr.contains("CLAUDE_CONFIG_DIR"), "{}", out.stderr);
    assert!(!out.stderr.contains("brien"), "{}", out.stderr);
    assert!(!claude.exists(), "nothing may be written");
}
