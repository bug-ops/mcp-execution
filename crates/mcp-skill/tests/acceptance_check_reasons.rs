//! Acceptance test of the typed reasons of `scripts::check` (#712).
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use mcp_execution_core::metadata::{METADATA_SCHEMA_VERSION, ServerMetadata};
use mcp_execution_core::provenance::GenerationProvenance;
use mcp_execution_core::{ServerConfig, ServerId};
use mcp_execution_skill::scripts::{InvalidScriptReason, MAX_SCRIPT_BYTES, check};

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
