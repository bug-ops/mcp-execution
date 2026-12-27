//! Differential tests of the workspace against the Lean oracle in `formal/`.
//!
//! The crate has no API: the tests are in `tests/oracle_diff.rs` and are ignored unless run with
//! `-- --ignored` after `lake build` in `formal/`. `FORMAL_ORACLE` overrides the oracle path and
//! `PROPTEST_CASES` the number of generated cases.
