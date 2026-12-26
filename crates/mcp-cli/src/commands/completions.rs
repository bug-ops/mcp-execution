//! Shell completion generation command.
//!
//! Generates shell completion scripts for bash, zsh, fish, and `PowerShell`.

use anyhow::Result;
use clap::Command;
use clap_complete::{Shell, generate};
use mcp_execution_core::cli::ExitCode;
use std::io::Write as _;
use tracing::info;

use crate::formatters::write_stdout;

/// Generates shell completion script for the specified shell.
///
/// Prints the completion script to stdout, which can be sourced or saved
/// to the appropriate location for the shell.
///
/// # Arguments
///
/// * `shell` - Target shell (bash, zsh, fish, powershell, elvish)
/// * `cmd` - Command to generate completions for
///
/// # Errors
///
/// Returns an error when standard output cannot take the script.
pub fn generate_completions(shell: Shell, cmd: &mut Command) -> Result<()> {
    info!("Generating {} completions", shell);
    // `generate` panics on a failed write, so it fills a buffer first.
    let mut script = Vec::new();
    generate(shell, cmd, cmd.get_name().to_string(), &mut script);
    write_stdout(|out| out.write_all(&script))
}

/// Runs the completions command.
///
/// Generates shell completion scripts for the specified shell type.
///
/// # Arguments
///
/// * `shell` - Target shell to generate completions for
/// * `cmd` - CLI command structure for generating completions
///
/// # Returns
///
/// Returns `Ok(ExitCode::SUCCESS)` on successful generation.
///
/// # Errors
///
/// Returns an error when standard output cannot take the script.
#[expect(
    clippy::unused_async,
    reason = "every command handler is dispatched through the same async signature"
)]
pub async fn run(shell: Shell, cmd: &mut Command) -> Result<ExitCode> {
    info!("Completions command for shell: {shell}");
    generate_completions(shell, cmd)?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Command;

    #[test]
    fn test_generate_completions_bash() {
        let mut cmd = Command::new("test-cli");
        // This should not panic
        generate_completions(Shell::Bash, &mut cmd).unwrap();
    }

    #[test]
    fn test_generate_completions_zsh() {
        let mut cmd = Command::new("test-cli");
        generate_completions(Shell::Zsh, &mut cmd).unwrap();
    }

    #[test]
    fn test_generate_completions_fish() {
        let mut cmd = Command::new("test-cli");
        generate_completions(Shell::Fish, &mut cmd).unwrap();
    }

    #[test]
    fn test_generate_completions_powershell() {
        let mut cmd = Command::new("test-cli");
        generate_completions(Shell::PowerShell, &mut cmd).unwrap();
    }

    #[tokio::test]
    async fn test_run_bash() {
        let mut cmd = Command::new("test-cli");
        let result = run(Shell::Bash, &mut cmd).await;
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), ExitCode::SUCCESS);
    }

    #[tokio::test]
    async fn test_run_zsh() {
        let mut cmd = Command::new("test-cli");
        let result = run(Shell::Zsh, &mut cmd).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_run_fish() {
        let mut cmd = Command::new("test-cli");
        let result = run(Shell::Fish, &mut cmd).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_run_powershell() {
        let mut cmd = Command::new("test-cli");
        let result = run(Shell::PowerShell, &mut cmd).await;
        assert!(result.is_ok());
    }
}
