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
    /// Takes the name of a configured server (a Claude Code registration or an entry in
    /// ~/.claude/mcp.json), not a command line.
    Validate {
        /// Server name as `server list` shows it
        server: String,
    },

    /// Approve a server that a project's .mcp.json declares
    ///
    /// Prints the definition as it is written and asks for confirmation on a terminal. Only
    /// that exact definition may then be started; a change needs a new approval.
    Approve {
        /// Server name as `server list` shows it
        server: String,
    },
}
