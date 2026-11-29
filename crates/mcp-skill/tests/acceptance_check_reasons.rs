//! Acceptance tests of the typed reasons of `scripts::check` (#712, #718).
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use mcp_execution_core::metadata::{METADATA_SCHEMA_VERSION, ServerMetadata};
use mcp_execution_core::provenance::GenerationProvenance;
use mcp_execution_core::{ServerConfig, ServerId};
use mcp_execution_skill::scripts::{InvalidScriptReason, MAX_SCRIPT_BYTES, check, list};

fn metadata() -> ServerMetadata {
    let config = ServerConfig::builder()
        .command("docker".to_string())
        .build()
        .unwrap();
    ServerMetadata::new(
        METADATA_SCHEMA_VERSION,
        ServerId::new("acme").unwrap(),
        "Acme".to_string(),
        "1.0.0".to_string(),
        vec![],
        GenerationProvenance::capture(&config, &[]),
    )
}

fn header(name: &str) -> String {
    format!(
        "/*! mcp-script\n{{\"v\":1,\"name\":\"{name}\",\"description\":\"d\",\"parameters\":[],\
         \"tools\":[],\"writes\":\"read_only\"}}\n*/\n"
    )
}

#[tokio::test]
async fn check_gives_each_invalid_file_one_typed_reason() {
    let skill = tempfile::tempdir().unwrap();
    let scripts = skill.path().join("scripts");
    std::fs::create_dir(&scripts).unwrap();
    for (file, text) in [
        ("Upper.ts", header("upper")),
        ("headerless.ts", "export {};\n".to_string()),
        ("renamed.ts", header("other")),
        (
            "oversize.ts",
            header("oversize") + &"/".repeat(MAX_SCRIPT_BYTES),
        ),
        ("sound.ts", header("sound")),
    ] {
        std::fs::write(scripts.join(file), text).unwrap();
    }

    let report = check(skill.path(), &metadata()).await;

    let mut found: Vec<(&str, &str)> = report
        .invalid_scripts
        .iter()
        .map(|invalid| {
            let reason = match invalid.reason {
                InvalidScriptReason::InvalidName => "name",
                InvalidScriptReason::InvalidHeader => "header",
                InvalidScriptReason::Unreadable => "unreadable",
                _ => "other",
            };
            (invalid.file_name.as_str(), reason)
        })
        .collect();
    found.sort_unstable();
    assert_eq!(
        found,
        [
            ("Upper.ts", "name"),
            ("headerless.ts", "header"),
            ("oversize.ts", "unreadable"),
            ("renamed.ts", "header"),
        ]
    );
}

#[tokio::test]
async fn check_names_the_scripts_directory_when_it_cannot_be_inspected() {
    let skill = tempfile::tempdir().unwrap();
    std::fs::write(skill.path().join("scripts"), "not a directory").unwrap();

    let report = check(skill.path(), &metadata()).await;

    assert_eq!(report.invalid_scripts.len(), 1);
    assert_eq!(report.invalid_scripts[0].file_name, "scripts");
    assert!(matches!(
        report.invalid_scripts[0].reason,
        InvalidScriptReason::Unreadable
    ));
}

#[tokio::test]
async fn check_reports_every_ts_entry_that_is_not_a_regular_file() {
    let skill = tempfile::tempdir().unwrap();
    let scripts = skill.path().join("scripts");
    std::fs::create_dir(&scripts).unwrap();
    std::fs::write(scripts.join("sound.ts"), header("sound")).unwrap();
    std::fs::create_dir(scripts.join("dir.ts")).unwrap();
    std::fs::create_dir(scripts.join("notes")).unwrap();
    // A regular invalid file between irregular names pins the file-name order across both.
    std::fs::write(scripts.join("mid.ts"), "export {};\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(scripts.join("sound.ts"), scripts.join("link.ts")).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(scripts.join("pipe.ts"))
            .status()
            .unwrap();
        assert!(made.success(), "mkfifo failed");
    }
    let unreadable = InvalidScriptReason::Unreadable;
    let headerless = ("mid.ts", InvalidScriptReason::InvalidHeader);
    let expected = if cfg!(unix) {
        vec![
            ("dir.ts", unreadable),
            ("link.ts", unreadable),
            headerless,
            ("pipe.ts", unreadable),
        ]
    } else {
        vec![("dir.ts", unreadable), headerless]
    };

    let report = check(skill.path(), &metadata()).await;
    let listed = list(skill.path()).await.unwrap();

    let reported: Vec<(&str, InvalidScriptReason)> = report
        .invalid_scripts
        .iter()
        .map(|invalid| (invalid.file_name.as_str(), invalid.reason))
        .collect();
    assert_eq!(reported, expected);
    assert!(!report.is_clean());
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].name.as_str(), "sound");
}
