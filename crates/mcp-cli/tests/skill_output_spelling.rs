//! `skill --output` with a trailing separator or `/.` names a directory, so it never writes or
//! replaces a file of that name.

#![cfg(all(feature = "test-fixtures", unix))]

mod common;

use common::{Sandbox, require_node};

#[test]
fn skill_output_spelled_as_a_directory_never_replaces_a_file() {
    if !require_node("skill_output_spelled_as_a_directory_never_replaces_a_file") {
        return;
    }
    let sb = Sandbox::new();
    sb.generate();
    let thesis = sb.root.join("thesis");
    std::fs::write(&thesis, "user text").unwrap();

    for suffix in ["/", "/."] {
        let output = format!("{}{suffix}", thesis.display());
        for overwrite in [&[][..], &["--overwrite"][..]] {
            let mut args = vec!["skill", "--server", "fixture", "--output", &output];
            args.extend_from_slice(overwrite);

            let out = sb.cli(&args);

            assert_ne!(out.code, Some(0), "{args:?}: {}", out.stdout);
            assert_eq!(std::fs::read_to_string(&thesis).unwrap(), "user text");
        }
    }
}

#[test]
fn skill_output_spelled_as_a_directory_writes_no_file() {
    if !require_node("skill_output_spelled_as_a_directory_writes_no_file") {
        return;
    }
    let sb = Sandbox::new();
    sb.generate();
    let reports = sb.root.join("reports");
    let output = format!("{}/", reports.display());

    let out = sb.cli(&["skill", "--server", "fixture", "--output", &output]);

    assert_ne!(out.code, Some(0), "{}", out.stdout);
    assert!(out.stderr.contains("names a directory"), "{}", out.stderr);
    assert!(!reports.exists());
}

/// #944: a refused `--output` creates nothing, not even the parent directories.
#[test]
fn skill_output_spelled_as_a_directory_creates_no_parent() {
    if !require_node("skill_output_spelled_as_a_directory_creates_no_parent") {
        return;
    }
    let sb = Sandbox::new();
    sb.generate();
    let parent = sb.root.join("a");

    for suffix in ["/", "/."] {
        let output = format!("{}/b/notes{suffix}", parent.display());

        let out = sb.cli(&["skill", "--server", "fixture", "--output", &output]);

        assert_ne!(out.code, Some(0), "{}", out.stdout);
        assert!(out.stderr.contains("names a directory"), "{}", out.stderr);
        assert!(!parent.exists(), "{output}");
    }
}
