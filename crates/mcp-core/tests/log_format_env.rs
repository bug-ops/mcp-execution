//! `LogFormat::from_flag_and_env` reading the process environment. An integration test because
//! setting a variable needs `unsafe`, which the library forbids.
#![expect(
    unsafe_code,
    reason = "edition 2024 env::set_var in tests, each block documents its SAFETY"
)]

use mcp_execution_core::cli::{LOG_FORMAT_ENV_VAR, LogFormat};
use std::sync::{Mutex, PoisonError};

/// Serializes the tests below under plain `cargo test`, which shares one process.
static LOG_FORMAT_ENV_LOCK: Mutex<()> = Mutex::new(());

fn choice_with_env(value: Option<&str>, flag: Option<LogFormat>) -> (LogFormat, bool) {
    let _guard = LOG_FORMAT_ENV_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let original = std::env::var_os(LOG_FORMAT_ENV_VAR);
    // SAFETY: guarded by `LOG_FORMAT_ENV_LOCK`; no other test reads or writes the variable.
    unsafe {
        match value {
            Some(value) => std::env::set_var(LOG_FORMAT_ENV_VAR, value),
            None => std::env::remove_var(LOG_FORMAT_ENV_VAR),
        }
    }
    let choice = LogFormat::from_flag_and_env(flag);
    // SAFETY: see above.
    unsafe {
        match original {
            Some(value) => std::env::set_var(LOG_FORMAT_ENV_VAR, value),
            None => std::env::remove_var(LOG_FORMAT_ENV_VAR),
        }
    }
    (choice.format, choice.rejected_env_value)
}

#[test]
fn from_flag_and_env_reads_the_environment_variable() {
    let cases = [
        (Some("json"), None, LogFormat::Json, false),
        (Some("xml"), None, LogFormat::Text, true),
        (Some("xml"), Some(LogFormat::Json), LogFormat::Json, false),
        (Some("  "), None, LogFormat::Text, false),
        (None, None, LogFormat::Text, false),
    ];

    for (value, flag, format, rejected_env_value) in cases {
        assert_eq!(
            choice_with_env(value, flag),
            (format, rejected_env_value),
            "{value:?} {flag:?}"
        );
    }
}
