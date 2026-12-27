//! Compares the code with the Lean oracle on generated and fixed inputs.

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code reports a broken harness or a divergence by panicking"
)]

mod oracle;
