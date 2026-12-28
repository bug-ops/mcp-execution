//! Acceptance tests of #917: the hand-bumped pins of the formal gate are named for contributors,
//! and an added approval event is an item of pull request review.

#![expect(
    clippy::expect_used,
    reason = "test, bench and example code may panic on failure"
)]

fn repository_file(path: &str) -> String {
    let full = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path);
    std::fs::read_to_string(full).expect(path)
}

#[test]
fn contributing_names_the_three_pins_of_the_formal_gate() {
    let text = repository_file("CONTRIBUTING.md");

    for pin in [
        ".config/mise/tasks/formal/fetch-gate",
        ".config/mise/mise.lock",
        "formal/gate-requirements.txt",
    ] {
        assert!(text.contains(pin), "CONTRIBUTING.md does not name {pin}");
    }
}

#[test]
fn pull_request_template_has_an_item_for_approval_events() {
    let text = repository_file(".github/pull_request_template.md");

    let item = text
        .lines()
        .find(|line| line.trim_start().starts_with("- [ ]") && line.contains("formal/events/"))
        .expect("a checklist item that names formal/events/");

    assert!(item.contains("approv"), "{item}");
}
