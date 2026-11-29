//! Acceptance tests of the custom servers directory in the serialized form of a skill context
//! (#724): a round trip keeps it, and a value that is not such a directory is refused.
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::assert_matches;
use std::path::{Path, PathBuf};

use mcp_execution_core::ServerSlug;
use mcp_execution_skill::{
    CatalogInsertion, GenerateSkillResult, ServersDirText, TemplateError, build_skill_context,
    render_skill_md,
};
use serde_json::{Value, json};

fn custom_root(name: &str) -> PathBuf {
    let root = if cfg!(windows) { r"C:\srv" } else { "/srv" };
    PathBuf::from(root).join(name)
}

fn context(servers_dir: Option<&Path>) -> GenerateSkillResult {
    let text = servers_dir.map(|dir| ServersDirText::new(dir).unwrap());
    build_skill_context(
        &ServerSlug::new("acme").unwrap(),
        &[],
        None,
        None,
        text.as_ref(),
    )
}

#[test]
fn serialized_result_has_a_servers_dir_key_only_for_a_custom_directory() {
    let dir = custom_root("mcp servers");

    let custom = serde_json::to_value(context(Some(&dir))).unwrap();
    let default = serde_json::to_value(context(None)).unwrap();

    assert_eq!(custom["servers_dir"], json!(dir.to_str().unwrap()));
    assert!(default.get("servers_dir").is_none(), "{default}");
}

#[test]
fn round_trip_renders_the_same_custom_directory_and_still_refuses_at_load() {
    let original = context(Some(&custom_root("mcp servers")));

    let restored: GenerateSkillResult =
        serde_json::from_value(serde_json::to_value(&original).unwrap()).unwrap();

    assert_eq!(
        render_skill_md(&restored, CatalogInsertion::Static).unwrap(),
        render_skill_md(&original, CatalogInsertion::Static).unwrap()
    );
    assert_matches!(
        render_skill_md(&restored, CatalogInsertion::AtLoad),
        Err(TemplateError::AtLoadWithServersDir)
    );
}

#[test]
fn deserializing_an_invalid_servers_dir_fails_without_echoing_it() {
    let marker = "zzmarker";
    let absolute = |name: String| custom_root(&name).display().to_string();
    let wire = serde_json::to_value(context(None)).unwrap();
    let restore = |servers_dir: Value| {
        let mut value = wire.clone();
        value["servers_dir"] = servers_dir;
        serde_json::from_value::<GenerateSkillResult>(value)
    };

    for invalid in [
        format!("{marker}/relative"),
        absolute(format!("{marker}`tick")),
        absolute(format!("{marker}'quote")),
        absolute(format!("{marker} @mention")),
        absolute(format!("{marker}{}", "d".repeat(501))),
    ] {
        let error = restore(json!(invalid)).unwrap_err().to_string();
        assert!(!error.contains(marker), "{error}");
    }
    assert!(restore(json!(7)).is_err());
    assert!(restore(Value::Null).is_ok());
}
