//! Acceptance tests of the crate README, which is also the crates.io page (#723). That its Rust
//! examples compile is checked by the doctest run, not here.

const README: &str = include_str!("../README.md");

#[test]
fn readme_names_no_item_or_mechanism_the_crate_does_not_have() {
    for stale in [
        "parse_tool_file",
        "ParseError",
        "JSDoc",
        "regex",
        "Path::new(\"~",
    ] {
        assert!(!README.contains(stale), "stale README text: {stale}");
    }
    assert!(
        README.contains("_meta.json"),
        "the README must say what the scan reads"
    );
}

/// A fence without an info string is compiled as Rust once the README is run as doctests.
#[test]
fn readme_tags_every_code_fence() {
    let bare: Vec<usize> = README
        .lines()
        .enumerate()
        .filter(|(_, line)| line.starts_with("```"))
        .step_by(2)
        .filter(|(_, line)| line.trim_end() == "```")
        .map(|(index, _)| index + 1)
        .collect();

    assert!(bare.is_empty(), "untagged fences at lines {bare:?}");
}
