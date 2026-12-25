//! Action type definitions for CLI commands.
//!
//! Defines the action enums used by various commands.

use clap::Subcommand;

/// Server management actions.
#[derive(Subcommand, Debug)]
pub enum ServerAction {
    /// List all configured servers
    ///
    /// Performs a brief, bounded live check against each http/sse server.
    List,

    /// Show detailed information about a server
    Info {
        /// Server name
        server: String,
    },

    /// Validate a configured server
    ///
    /// Takes a server name from ~/.claude/mcp.json, not a command line.
    Validate {
        /// Server name as configured in ~/.claude/mcp.json
        server: String,
    },
}
