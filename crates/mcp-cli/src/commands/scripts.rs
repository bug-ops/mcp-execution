//! `scripts list` and `scripts check`: inspect the saved scripts of a skill.
//!
//! Neither subcommand executes a script or connects to a server: `list` reads headers only, and
//! `check` compares them with the `_meta.json` recorded at generation.

use std::io::Write as _;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Args, Subcommand};
use mcp_execution_core::ServerId;
use mcp_execution_core::cli::{ExitCode, OutputFormat};
use mcp_execution_core::untrusted::sanitize_untrusted_inline;
use mcp_execution_skill::scripts::{self, CheckReport, ScriptListing, ToolRef, WriteIntent};
use serde::Serialize;

use super::common::{ServersDir, SkillsDir, read_generated_metadata_async};
use crate::cli::parse_server_id;
use crate::formatters::write_stdout;

/// Options shared by the `scripts` subcommands.
#[derive(Debug, Clone, Args)]
pub struct ScriptsArgs {
    /// Server whose skill holds the scripts
    #[arg(short, long, value_parser = parse_server_id)]
    pub server: ServerId,

    /// Base directory of skills (default: ~/.claude/skills)
    #[arg(long)]
    pub skills_dir: Option<PathBuf>,
}

/// Options of `scripts check`: the shared script options plus where the generated server lives.
#[derive(Debug, Clone, Args)]
pub struct CheckArgs {
    /// Options shared with `scripts list`
    #[command(flatten)]
    pub scripts: ScriptsArgs,

    /// Base directory of generated servers (default: ~/.claude/servers)
    #[arg(long)]
    pub servers_dir: Option<PathBuf>,
}

/// Saved-script actions.
#[derive(Debug, Clone, Subcommand)]
pub enum ScriptsAction {
    /// List saved scripts by signature, without their bodies
    List(ScriptsArgs),
    /// Check saved scripts against the metadata recorded at generation (exit 5 on problems)
    ///
    /// Connects to no server. Use `drift` to compare the recorded metadata with the live server.
    Check(CheckArgs),
}

/// Runs a `scripts` subcommand.
///
/// # Errors
///
/// Returns an error when the home directory is unknown, the `scripts/` directory cannot be read
/// or is a symlink, or (for `check`) the server's `_meta.json` is missing or unusable.
///
/// `check` returns [`ExitCode::CHECK_FAILED`] when a script references a missing tool or has an
/// invalid header, and modifies nothing.
pub async fn run(action: ScriptsAction, format: OutputFormat) -> Result<ExitCode> {
    match action {
        ScriptsAction::List(args) => list(&args, format).await,
        ScriptsAction::Check(args) => check(&args, format).await,
    }
}

fn skill_dir(args: &ScriptsArgs) -> Result<PathBuf> {
    Ok(SkillsDir::resolve(args.skills_dir.clone())?.skill(&args.server))
}

#[derive(Serialize)]
struct ListedScript {
    name: String,
    description: String,
    writes: &'static str,
    tools: Vec<String>,
}

#[derive(Serialize)]
struct ListOutput {
    scripts: Vec<ListedScript>,
}

fn tool_label(tool: &ToolRef) -> String {
    format!("{}/{}", tool.server, tool.tool)
}

const fn writes_label(writes: WriteIntent) -> &'static str {
    match writes {
        WriteIntent::ReadOnly => "read_only",
        WriteIntent::Writes => "writes",
    }
}

impl From<&ScriptListing> for ListedScript {
    fn from(listing: &ScriptListing) -> Self {
        Self {
            name: listing.name.as_str().to_owned(),
            description: sanitize_untrusted_inline(&listing.description),
            writes: writes_label(listing.writes),
            tools: listing.tools.iter().map(tool_label).collect(),
        }
    }
}

async fn list(args: &ScriptsArgs, format: OutputFormat) -> Result<ExitCode> {
    let listings = scripts::list(&skill_dir(args)?)
        .await
        .context("Failed to list saved scripts")?;
    let output = ListOutput {
        scripts: listings.iter().map(ListedScript::from).collect(),
    };
    if matches!(format, OutputFormat::Json) {
        return crate::formatters::emit(&output, format, ExitCode::SUCCESS);
    }
    if output.scripts.is_empty() {
        write_stdout(|out| writeln!(out, "No saved scripts for '{}'", args.server))?;
    }
    write_stdout(|out| {
        output.scripts.iter().try_for_each(|script| {
            writeln!(
                out,
                "{} [{}]: {} ({})",
                script.name,
                script.writes,
                script.description,
                script.tools.join(", ")
            )
        })
    })?;
    Ok(ExitCode::SUCCESS)
}

#[derive(Serialize)]
struct MissingToolOutput {
    script: String,
    tool: String,
}

#[derive(Serialize)]
struct InvalidScriptOutput {
    file: String,
    reason: &'static str,
}

#[derive(Serialize)]
struct CheckOutput {
    missing_tools: Vec<MissingToolOutput>,
    invalid_scripts: Vec<InvalidScriptOutput>,
}

impl From<&CheckReport> for CheckOutput {
    fn from(report: &CheckReport) -> Self {
        Self {
            missing_tools: report
                .missing_tools
                .iter()
                .map(|missing| MissingToolOutput {
                    script: missing.script.as_str().to_owned(),
                    tool: tool_label(&missing.tool),
                })
                .collect(),
            invalid_scripts: report
                .invalid_scripts
                .iter()
                .map(|invalid| InvalidScriptOutput {
                    file: sanitize_untrusted_inline(&invalid.file_name),
                    reason: invalid.reason.code(),
                })
                .collect(),
        }
    }
}

async fn check(check_args: &CheckArgs, format: OutputFormat) -> Result<ExitCode> {
    let args = &check_args.scripts;
    let servers_dir = ServersDir::resolve(check_args.servers_dir.clone())?;
    let metadata =
        read_generated_metadata_async(servers_dir.server(&args.server), &args.server).await?;
    let report = scripts::check(&skill_dir(args)?, &metadata).await;
    let exit = if report.is_clean() {
        ExitCode::SUCCESS
    } else {
        ExitCode::CHECK_FAILED
    };
    let output = CheckOutput::from(&report);
    if matches!(format, OutputFormat::Json) {
        return crate::formatters::emit(&output, format, exit);
    }
    write_stdout(|out| {
        for missing in &output.missing_tools {
            writeln!(out, "{}: missing tool {}", missing.script, missing.tool)?;
        }
        for (shown, invalid) in output.invalid_scripts.iter().zip(&report.invalid_scripts) {
            writeln!(out, "{}: {}", shown.file, invalid.reason)?;
        }
        if report.is_clean() {
            writeln!(out, "All saved scripts of '{}' are sound", args.server)?;
        }
        Ok(())
    })?;
    Ok(exit)
}
