//! MCP Code Execution CLI binary entry point.
//!
//! Command-line interface for executing code in MCP sandbox,
//! inspecting servers, and generating virtual filesystems.
//!
//! # Architecture
//!
//! The CLI is organized around subcommands:
//! - `introspect` - Analyze MCP servers and display capabilities
//! - `generate` - Generate a typed TypeScript SDK
//! - `server` - Manage MCP server connections
//! - `completions` - Generate shell completions
//!
//! # Examples
//!
//! ```bash
//! # Introspect a server
//! mcp-execution-cli introspect github-mcp-server
//!
//! # Generate the TypeScript SDK
//! mcp-execution-cli generate github-mcp-server --env GITHUB_TOKEN=ghp_xxx
//! ```

use std::time::Duration;

use anyhow::{Context as _, Result};
use clap::Parser as _;
use mcp_execution_cli::{Cli, run};

/// How long tasks the command left behind get to be dropped, which kills their stdio servers.
const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);

fn main() -> Result<()> {
    // `--format` is typed as `OutputFormat` directly (a `PossibleValuesParser`-based value
    // parser, see `cli.rs`), so an invalid value (e.g. `--format xml`) is already rejected by
    // clap itself before this point.
    let cli = Cli::parse();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("cannot start the async runtime")?;
    let exit_code = runtime.block_on(run(cli))?;
    // Not a plain drop, which waits without bound for a blocked read of standard input.
    runtime.shutdown_timeout(SHUTDOWN_GRACE);
    // A task stuck outside an await survives the shutdown, and its processes are in groups of
    // their own, so nothing else would stop them.
    mcp_execution_introspector::kill_spawned_processes();

    std::process::exit(exit_code.as_i32());
}
