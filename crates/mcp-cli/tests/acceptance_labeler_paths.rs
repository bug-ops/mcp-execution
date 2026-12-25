//! The `adr` label of the pull request labeler matches the directory of the decision records
//! (#858).

use std::path::Path;

#[test]
fn the_adr_label_matches_the_decision_records() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // Not part of a published crate.
    let Ok(labeler) = std::fs::read_to_string(root.join(".github/labeler.yml")) else {
        return;
    };
    let (_, rule) = labeler.split_once("\n'adr':").unwrap();
    let rule = rule.split("\n\n").next().unwrap();

    assert!(rule.contains("'specs/decisions/**/*'"), "{rule}");
    assert!(root.join("specs/decisions").is_dir());
}
