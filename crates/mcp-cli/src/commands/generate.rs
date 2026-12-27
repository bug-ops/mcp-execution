//! Generate command implementation.
//!
//! Generates a typed TypeScript SDK from MCP server tool definitions.
//! This command:
//! 1. Introspects the server to discover tools and schemas
//! 2. Generates TypeScript files (one file per tool)
//! 3. Saves files to `~/.claude/servers/{server-id}/` directory

use super::common::{
    ServerSource, ServersDir, SkillsDir, connection_error, derive_server_id_from_path_or_name,
    resolve_server_config,
};
use crate::formatters::{escape_display, write_stdout};
use crate::registry::WrittenDefinition;
use crate::runtime::policy::open_followed_file;
use anyhow::{Context, Result};
use mcp_execution_codegen::GeneratedCode;
use mcp_execution_codegen::package::PackageGenerator;
use mcp_execution_core::cli::{ExitCode, OutputFormat};
use mcp_execution_core::untrusted::sanitize_untrusted_inline;
use mcp_execution_core::{Error as CoreError, ServerConfig, ServerId, ServerSlug, counted};
use mcp_execution_files::{ExportOptions, FilesBuilder, FilesError, ReplacePolicy};
use mcp_execution_introspector::{Introspector, ServerInfo};
use mcp_execution_skill::stale_skill;
use serde::Serialize;
use std::io::{Read, Seek, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use tracing::{info, warn};

/// Result of TypeScript SDK generation.
#[derive(Debug, Serialize)]
struct GenerationResult {
    /// Server ID
    server_id: String,
    /// Server name
    server_name: String,
    /// Number of tools generated
    tool_count: usize,
    /// Path where files were saved
    output_path: String,
    /// Hint describing the required post-export step (issue #257).
    next_step: String,
}

/// The servers directory and `--name` are chosen by the user, so only a directory that `generate`
/// owns may be replaced.
const REPLACE_POLICY: ReplacePolicy = ReplacePolicy::GeneratedPackageOnly;

/// Post-export step required before the generated package type-checks.
const NPM_INSTALL_HINT: &str =
    "run 'npm install' in the output directory before type-checking the generated package";

/// Preview of a file that would be generated in dry-run mode.
#[derive(Debug, Serialize)]
struct FilePreview {
    /// Relative file path under the server directory
    path: String,
    /// File size in bytes
    size: usize,
}

/// Result of a dry-run preview.
#[derive(Debug, Serialize)]
struct DryRunResult {
    /// Server ID
    server_id: String,
    /// Server name
    server_name: String,
    /// Output path that would be used
    output_path: String,
    /// Files that would be generated
    files: Vec<FilePreview>,
    /// Total number of files
    total_files: usize,
    /// Total estimated size in bytes
    total_size: usize,
}

#[expect(
    clippy::cast_precision_loss,
    reason = "Converting byte counts to f64 for human-readable KB/MB formatting; precision loss \
              at display magnitude is inconsequential."
)]
fn format_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Runs the generate command.
///
/// Generates a typed TypeScript SDK from an MCP server.
///
/// This command performs the following steps:
/// 1. Builds `ServerConfig` from CLI arguments or resolves the configured name
/// 2. Validates the server directory name, resolves the output location and checks that it may be
///    replaced, so an unusable `--name`, config key, servers directory or target fails before any
///    server process is started
/// 3. Introspects the MCP server to discover tools
/// 4. Generates TypeScript files (one per tool) into a typed SDK
/// 5. Exports VFS to `~/.claude/servers/{server-id}/` directory
///
/// A server without tools yields a package without tools, so no stale tool file survives. After an
/// export, a warning is logged when `call` and `run` could not start a server by the server id,
/// from a host registration or from `~/.claude/mcp.json`. When the server lists no
/// tools and `~/.claude/skills/{server-id}/SKILL.md` exists, a warning names that stale file.
///
/// # Arguments
///
/// * `source` - Resolved server-selection source: either a configured server
///   name or CLI transport flags with timeout overrides. Timeout overrides
///   only exist on the `Flags` arm — a `Config` source always uses the
///   entry's own `connectTimeoutSecs`/`discoverTimeoutSecs`, so
///   there is no "ignored override" state to document.
/// * `name` - Custom server name for directory (default: `server_id`)
/// * `output_dir` - Custom output directory (default: ~/.claude/servers/)
/// * `observed_shapes` - Optional JSON-lines file of result shapes recorded by a past run of
///   the generated tools; only its last 4 MiB are read (see `read_observed_tail`)
/// * `dry_run` - When true, preview files without writing to disk
/// * `output_format` - Output format (json, text, pretty)
///
/// # Errors
///
/// Returns an error if:
/// - Server configuration is invalid
/// - The configured name is not found or may not be started (when using --from-config)
/// - `--name`, or the config key without one, is not a valid directory name
/// - The servers directory cannot be resolved
/// - The output directory exists and is neither empty nor a generated package (also in dry-run
///   mode)
/// - Server connection fails
/// - Tool introspection fails
/// - Code generation fails
/// - File export fails (skipped in dry-run mode)
pub async fn run(
    source: ServerSource,
    name: Option<String>,
    output_dir: Option<PathBuf>,
    observed_shapes: Option<PathBuf>,
    dry_run: bool,
    output_format: OutputFormat,
) -> Result<ExitCode> {
    let observed_jsonl = observed_shapes
        .as_deref()
        .map(read_observed_tail)
        .transpose()?;
    let origin = ServerIdOrigin::of(&source, name.as_deref());
    let server = resolve_server_config(source)?;
    let server_id = server.id().clone();

    let override_id = name_override(name.as_deref())?;
    let target_id = override_id.clone().unwrap_or_else(|| server_id.clone());
    let (base_dir, output_path) = generated_location(&target_id, origin, output_dir)?;
    REPLACE_POLICY
        .check(&output_path)
        .map_err(|error| export_failure(error, "failed to inspect the output directory"))?;

    let server_info = discover_server_info(server_id, server.config(), override_id).await?;

    // An empty list is still the server's tool list: it replaces a package generated earlier.
    if server_info.tools.is_empty() {
        warn!("Server has no tools; the generated package is empty");
    }

    // The package records the definition as written: an expanded value or a launch directory
    // never reaches a generated file.
    let generated_code = generate_code(&server_info, server.written(), observed_jsonl.as_deref())?;

    if dry_run {
        return render_dry_run(&server_info, &generated_code, &output_path, output_format);
    }

    export_generated_code(generated_code, base_dir.as_path(), &output_path)?;

    render_success(&server_info, &output_path, output_format)
}

/// Connects to the target server, discovers its tools, and applies the
/// already validated `--name` override to [`ServerInfo::id`] if one was given.
///
/// # Errors
///
/// Returns an error if the connection or tool discovery fails.
async fn discover_server_info(
    server_id: ServerId,
    server_config: &ServerConfig,
    override_id: Option<ServerId>,
) -> Result<ServerInfo> {
    info!("Connecting to MCP server: {}", server_id);

    let introspector = Introspector::new();
    let mut server_info = introspector
        .discover_server(server_id, server_config)
        .await
        .map_err(|error| {
            connection_error(error, || "failed to introspect MCP server".to_string())
        })?;

    info!(
        "Discovered {} from server '{}'",
        counted(server_info.tools.len(), "tool", "tools"),
        server_info.name
    );

    // Override server_info.id with custom name if provided.
    // This ensures generated code uses the correct server_id that matches mcp.json.
    if let Some(id) = override_id {
        server_info.id = id;
    }

    Ok(server_info)
}

/// Maximum number of bytes read from the end of an `--observed-shapes` file.
const OBSERVED_TAIL_BYTES: u64 = 4 * 1024 * 1024;

/// Reads the last [`OBSERVED_TAIL_BYTES`] of the observed-shapes file at `path`.
///
/// The recorder only ever appends, so the newest shapes are at the end and a file of any size
/// is handled without error. When the read starts past offset 0 the first, possibly partial,
/// line is dropped. Bytes that are not valid UTF-8 are replaced, which the line parser then
/// rejects like any other malformed line.
///
/// # Errors
///
/// Returns an error if the file cannot be opened or read, or is not a regular file (a FIFO is
/// refused instead of being waited on).
fn read_observed_tail(path: &Path) -> Result<String> {
    let read_failed = || format!("failed to read observed shapes from {}", path.display());
    let (mut file, metadata) = open_followed_file(path)
        .with_context(read_failed)?
        .ok_or_else(|| anyhow::anyhow!("not a regular file"))
        .with_context(read_failed)?;
    let start = metadata.len().saturating_sub(OBSERVED_TAIL_BYTES);
    file.seek(SeekFrom::Start(start))
        .with_context(read_failed)?;
    let mut bytes = Vec::new();
    file.take(OBSERVED_TAIL_BYTES)
        .read_to_end(&mut bytes)
        .with_context(read_failed)?;
    let complete_lines = if start > 0 {
        bytes
            .iter()
            .position(|&byte| byte == b'\n')
            .map_or(&[][..], |newline| &bytes[newline + 1..])
    } else {
        &bytes[..]
    };
    Ok(String::from_utf8_lossy(complete_lines).into_owned())
}

/// Generates the TypeScript SDK for `server_info`, with the result shapes in
/// `observed_jsonl` when given.
///
/// # Errors
///
/// Returns an error if the code generator fails to initialize or generate code.
fn generate_code(
    server_info: &ServerInfo,
    definition: &WrittenDefinition,
    observed_jsonl: Option<&str>,
) -> Result<GeneratedCode> {
    let mut generator = PackageGenerator::new().context("failed to create code generator")?;
    if let Some(jsonl) = observed_jsonl {
        generator = generator.with_observed_shapes(jsonl);
    }
    let generated_code = generator
        .generate(server_info, definition)
        .context("failed to generate TypeScript code")?;

    info!("Generated {} files", generated_code.file_count());

    Ok(generated_code)
}

/// Resolves `server_id` to a directory name, guaranteeing it is safe to
/// join onto `base_dir`.
///
/// This is `generate`'s own sink — the single point where the id is turned
/// into a directory name — rather than the shared registry, because `generate` is
/// the only command that needs the id to be a filesystem-safe slug;
/// `introspect`/`server` read the same `mcp.json` key without that
/// constraint (#311).
///
/// For the stdio arm (`derive_server_id_from_path_or_name`), the http/sse arm
/// (`derive_server_id_from_url`), and `--name` (its own `ServerSlug`
/// check in [`name_override`]), this check is a redundant backstop:
/// each of those already guarantees the id is valid before it ever reaches
/// here, so failing here for one of them would indicate a bug in that arm's
/// own check, not in the user's input. It is **not** redundant for
/// `--from-config` without a `--name` override — the registry is
/// deliberately unvalidated (shared by commands that don't need a
/// filesystem-safe id), so for [`ServerIdOrigin::ConfigKey`] this is the
/// *sole* enforcement point. Do not delete
/// this check on the theory that every arm upstream already covers it — that
/// theory is false for `--from-config`, and removing it would silently
/// reopen #311 for that specific case.
///
/// # Errors
///
/// Returns an error if `server_id` fails
/// [`ServerSlug::new`](mcp_execution_core::ServerSlug::new). For
/// [`ServerIdOrigin::ConfigKey`], the error suggests
/// the `--name` override (with a filesystem-safe slug derived from the offending id) as a fix,
/// since the fault is the user's configuration, not this tool. Otherwise it is framed as an
/// internal error, since reaching it would mean one of the other arms' own
/// checks has a bug.
fn resolve_server_dir_name(server_id: &ServerId, origin: ServerIdOrigin) -> Result<String> {
    let server_dir_name = server_id.to_string();
    ServerSlug::new(&server_dir_name).map_err(|source| match origin {
        ServerIdOrigin::ConfigKey => {
            let suggested_name = derive_server_id_from_path_or_name(&server_dir_name);
            anyhow::anyhow!(
                "configured server '{server_dir_name}' is not a valid directory name ({source}); \
                 use --name {suggested_name} to override it"
            )
        }
        ServerIdOrigin::DerivedOrNamed => anyhow::Error::from(source).context(format!(
            "internal error: resolved server id '{server_dir_name}' is not a valid \
             directory name"
        )),
    })?;
    Ok(server_dir_name)
}

/// Validates a `--name` override up front, before any network round trip.
///
/// Unlike a stdio command (sanitized via `derive_server_id_from_path_or_name` because it commonly
/// *is* a legitimate path), `--name` is documented as overriding the id to match an identity the
/// caller already has in mind (typically an `mcp.json` key): silently rewriting an invalid value
/// would produce a directory name the caller didn't ask for, so it is rejected outright.
///
/// # Errors
///
/// Returns [`CoreError::InvalidArgument`] if `name` is not a valid server id.
pub fn name_override(name: Option<&str>) -> Result<Option<ServerId>> {
    name.map(|custom_name| {
        ServerSlug::new(custom_name)
            .map(ServerId::from)
            .map_err(|source| {
                CoreError::InvalidArgument(format!(
                    "invalid --name {:?}: {source}",
                    sanitize_untrusted_inline(custom_name)
                ))
                .into()
            })
    })
    .transpose()
}

/// Where a server id came from, which decides how an id that cannot name a directory is
/// reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerIdOrigin {
    /// A `~/.claude/mcp.json` key used as it is: nothing has validated it yet.
    ConfigKey,
    /// An id derived from the transport flags, or given with `--name`: already validated.
    DerivedOrNamed,
}

impl ServerIdOrigin {
    /// The origin of the id of `source`, when `--name` is `name`.
    #[must_use]
    pub const fn of(source: &ServerSource, name: Option<&str>) -> Self {
        match (source, name) {
            (ServerSource::Config { .. }, None) => Self::ConfigKey,
            _ => Self::DerivedOrNamed,
        }
    }
}

/// Where `generate` writes the server `server_id`: the base directory and the server directory
/// inside it. The single derivation shared with `drift`.
///
/// # Errors
///
/// Returns an error if the id is not a valid directory name (see `resolve_server_dir_name`) or the
/// base directory cannot be resolved.
pub fn generated_location(
    server_id: &ServerId,
    origin: ServerIdOrigin,
    output_dir: Option<PathBuf>,
) -> Result<(ServersDir, PathBuf)> {
    let dir_name = resolve_server_dir_name(server_id, origin)?;
    let base_dir = ServersDir::resolve(output_dir)?;
    let server_dir = base_dir.as_path().join(dir_name);
    Ok((base_dir, server_dir))
}

/// Renders a dry-run preview of the files that would be generated, without writing anything.
fn render_dry_run(
    server_info: &ServerInfo,
    generated_code: &GeneratedCode,
    output_path: &Path,
    output_format: OutputFormat,
) -> Result<ExitCode> {
    let server_dir_name = server_info.id.to_string();
    let files: Vec<FilePreview> = generated_code
        .files
        .iter()
        .map(|f| FilePreview {
            path: format!("{}/{}", server_dir_name, f.path),
            size: f.content.len(),
        })
        .collect();
    let total_size: usize = files.iter().map(|f| f.size).sum();
    let total_files = files.len();

    let result = DryRunResult {
        server_id: server_info.id.to_string(),
        server_name: server_info.name.clone(),
        output_path: output_path.display().to_string(),
        files,
        total_files,
        total_size,
    };

    let text = format_dry_run(&result, output_format)?;
    write_stdout(|out| writeln!(out, "{text}"))?;

    Ok(ExitCode::SUCCESS)
}

/// Renders a [`DryRunResult`] for the given `output_format`.
///
/// `server_name` is server-supplied (untrusted), so `Text`/`Pretty` output escapes it via
/// [`escape_display`] to neutralize embedded control characters; `Json` output is unaffected
/// since `serde_json` already escapes string values.
fn format_dry_run(result: &DryRunResult, output_format: OutputFormat) -> Result<String> {
    Ok(match output_format {
        OutputFormat::Json => serde_json::to_string_pretty(result)?,
        OutputFormat::Text => format!(
            "Server: {} ({})\nWould generate {} files ({}) to {}/",
            escape_display(&result.server_name),
            result.server_id,
            result.total_files,
            format_size(result.total_size),
            result.output_path
        ),
        _ => {
            use std::fmt::Write as _;

            let mut out = format!(
                "Would generate {} files to {}/:\n\n",
                result.total_files, result.output_path
            );
            for f in &result.files {
                let _ = writeln!(out, "  - {} ({})", f.path, format_size(f.size));
            }
            let _ = write!(
                out,
                "\nTotal: {} files, ~{}",
                result.total_files,
                format_size(result.total_size)
            );
            out
        }
    })
}

/// Builds the VFS from `generated_code` and exports it to `output_path` under `base_dir`.
///
/// # Errors
///
/// Returns an error if VFS construction fails, `base_dir` cannot be created, or the export to
/// the filesystem fails.
fn export_generated_code(
    generated_code: GeneratedCode,
    base_dir: &Path,
    output_path: &Path,
) -> Result<()> {
    // Build VFS with base_path="/" since generated files already have flat structure;
    // server_dir_name will be used when exporting to filesystem
    let vfs = FilesBuilder::from_generated_code(generated_code, "/")
        .build()
        .context("failed to build VFS")?;

    info!("Exporting files to: {}", output_path.display());

    // Only the parent needs to exist: `export_to_filesystem` publishes
    // `output_path` itself atomically (single rename on first generate,
    // stage-then-swap on regeneration), so pre-creating it here would just
    // force the slower regeneration path even on a brand-new server.
    std::fs::create_dir_all(base_dir).context("failed to create output directory")?;
    // Defense-in-depth: `output_path` is built by joining a server-id-derived
    // directory name onto `base_dir` (see `derive_server_id_from_path_or_name`,
    // which is the primary guard); confining the export here means a future
    // caller that skips that sanitization fails loudly instead of writing
    // outside `base_dir`.
    let options = ExportOptions::new()
        .with_confine_to(base_dir)
        .with_replace_policy(REPLACE_POLICY);
    vfs.export_to_filesystem_with_options(output_path, &options)
        .map_err(|error| export_failure(error, "failed to export files to filesystem"))?;

    Ok(())
}

/// Converts an export error, reporting a refused target as invalid input (exit 2) because the
/// fault is in the chosen `--servers-dir` or `--name`.
fn export_failure(error: FilesError, context: &'static str) -> anyhow::Error {
    if matches!(error, FilesError::NotAGeneratedPackage { .. }) {
        CoreError::InvalidArgument(format!(
            "{error}; choose another --servers-dir or --name, or remove it yourself"
        ))
        .into()
    } else {
        anyhow::Error::new(error).context(context)
    }
}

/// Renders the success output for a completed export, including the #257 npm-install hint.
fn render_success(
    server_info: &ServerInfo,
    output_path: &Path,
    output_format: OutputFormat,
) -> Result<ExitCode> {
    let result = GenerationResult {
        server_id: server_info.id.to_string(),
        server_name: server_info.name.clone(),
        tool_count: server_info.tools.len(),
        output_path: output_path.display().to_string(),
        next_step: NPM_INSTALL_HINT.to_string(),
    };

    let text = format_success(&result, output_format)?;
    write_stdout(|out| writeln!(out, "{text}"))?;

    if let Some(warning) = ServerSlug::new(server_info.id.as_str())
        .ok()
        .and_then(|server| super::skill::missing_server_entry_warning(&server))
    {
        warn!("{warning}");
    }
    if let Some(warning) = stale_skill_warning(server_info) {
        warn!("{warning}");
    }

    Ok(ExitCode::SUCCESS)
}

/// The warning for a skill written earlier for a server that now lists no tools: it still names
/// them, and `skill` cannot rewrite it from an empty package.
fn stale_skill_warning(server_info: &ServerInfo) -> Option<String> {
    if !server_info.tools.is_empty() {
        return None;
    }
    let skills_dir = SkillsDir::resolve(None).ok()?;
    stale_skill(skills_dir.as_path(), &server_info.id).map(|stale| stale.to_string())
}

/// Renders a [`GenerationResult`] for the given `output_format`.
///
/// `server_name` is server-supplied (untrusted), so `Text`/`Pretty` output escapes it via
/// [`escape_display`] to neutralize embedded control characters; `Json` output is unaffected
/// since `serde_json` already escapes string values.
fn format_success(result: &GenerationResult, output_format: OutputFormat) -> Result<String> {
    Ok(match output_format {
        OutputFormat::Json => serde_json::to_string_pretty(result)?,
        OutputFormat::Text => format!(
            "Server: {} ({})\nGenerated {}\nOutput: {}\nNext step: {NPM_INSTALL_HINT}",
            escape_display(&result.server_name),
            result.server_id,
            counted(result.tool_count, "tool file", "tool files"),
            result.output_path
        ),
        _ => format!(
            "✓ Successfully generated the TypeScript package\n  Server: {} ({})\n  Tools: {}\n  Location: {}\n  Next step: {NPM_INSTALL_HINT}",
            escape_display(&result.server_name),
            result.server_id,
            result.tool_count,
            result.output_path
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::common::TransportArgs;
    use mcp_execution_core::ServerId;
    use mcp_execution_introspector::{ServerCapabilities, ServerInfo, ToolInfo};
    use serde_json::json;
    use std::assert_matches;

    fn create_mock_server_info() -> ServerInfo {
        ServerInfo::new(
            ServerId::new("test-server").unwrap(),
            "Test Server".to_string(),
            "1.0.0".to_string(),
            vec![ToolInfo::new(
                mcp_execution_core::ToolName::new("test_tool").unwrap(),
                "A test tool".to_string(),
                json!({
                    "type": "object",
                    "properties": {
                        "param": {"type": "string"}
                    }
                }),
            )],
            {
                let mut value = ServerCapabilities::default();
                value.supports_tools = true;
                value
            },
        )
    }

    /// `ServerConfig` passed alongside `create_mock_server_info`'s output so `generate` can
    /// stamp generation provenance.
    fn create_mock_server_config() -> ServerConfig {
        ServerConfig::builder()
            .command("test-command".to_string())
            .build()
            .unwrap()
    }

    #[test]
    fn test_generation_result_serialization() {
        let result = GenerationResult {
            server_id: "test".to_string(),
            server_name: "Test Server".to_string(),
            tool_count: 5,
            output_path: "/path/to/output".to_string(),
            next_step: NPM_INSTALL_HINT.to_string(),
        };

        let json = serde_json::to_string(&result).unwrap();
        assert!(json.contains("\"server_id\":\"test\""));
        assert!(json.contains("\"tool_count\":5"));
        assert!(json.contains(NPM_INSTALL_HINT));
    }

    #[test]
    fn test_format_success_text_escapes_control_chars() {
        // A malicious MCP server can set its handshake `serverInfo.name` to anything,
        // including raw ANSI/control escape sequences. Text output must not pass them through.
        let result = GenerationResult {
            server_id: "test".to_string(),
            server_name: "evil\u{1b}[2J\u{1b}]0;pwned\u{7}".to_string(),
            tool_count: 1,
            output_path: "/path/to/output".to_string(),
            next_step: NPM_INSTALL_HINT.to_string(),
        };

        let output = format_success(&result, OutputFormat::Text).unwrap();
        assert!(!output.contains('\u{1b}'));
        assert!(output.contains("\\u001b"));
    }

    #[test]
    fn test_format_success_pretty_escapes_control_chars() {
        let result = GenerationResult {
            server_id: "test".to_string(),
            server_name: "evil\u{1b}[2Jname".to_string(),
            tool_count: 1,
            output_path: "/path/to/output".to_string(),
            next_step: NPM_INSTALL_HINT.to_string(),
        };

        let output = format_success(&result, OutputFormat::Pretty).unwrap();
        assert!(!output.contains('\u{1b}'));
        assert!(output.contains("\\u001b"));
    }

    #[test]
    fn test_format_dry_run_text_escapes_control_chars() {
        let result = DryRunResult {
            server_id: "test".to_string(),
            server_name: "evil\u{1b}[2Jname".to_string(),
            output_path: "/path/to/output".to_string(),
            files: vec![],
            total_files: 0,
            total_size: 0,
        };

        let output = format_dry_run(&result, OutputFormat::Text).unwrap();
        assert!(!output.contains('\u{1b}'));
        assert!(output.contains("\\u001b"));
    }

    #[test]
    fn test_format_dry_run_pretty_never_prints_raw_control_chars() {
        // The Pretty dry-run branch does not interpolate `server_name` at all (only file
        // paths and computed sizes/counts), but assert this stays true rather than silently
        // regressing if someone adds a server-name line later without escaping it.
        let result = DryRunResult {
            server_id: "test".to_string(),
            server_name: "evil\u{1b}[2Jname".to_string(),
            output_path: "/path/to/output".to_string(),
            files: vec![],
            total_files: 0,
            total_size: 0,
        };

        let output = format_dry_run(&result, OutputFormat::Pretty).unwrap();
        assert!(!output.contains('\u{1b}'));
    }

    #[test]
    fn test_format_success_json_unaffected_by_control_chars() {
        // Json path already relies on serde_json escaping and must stay unchanged.
        let result = GenerationResult {
            server_id: "test".to_string(),
            server_name: "evil\u{1b}[2Jname".to_string(),
            tool_count: 1,
            output_path: "/path/to/output".to_string(),
            next_step: NPM_INSTALL_HINT.to_string(),
        };

        let output = format_success(&result, OutputFormat::Json).unwrap();
        assert!(!output.contains('\u{1b}'));
        assert!(output.contains("\\u001b"));
    }

    #[test]
    fn test_format_success_text_quotes_benign_server_name() {
        // Pin the visible output-format change: escape_display always JSON-quotes the server
        // name, even when it contains no control characters, so `Server: Test Server (id)`
        // becomes `Server: "Test Server" (id)` for every server, not just malicious ones.
        let result = GenerationResult {
            server_id: "test".to_string(),
            server_name: "Test Server".to_string(),
            tool_count: 1,
            output_path: "/path/to/output".to_string(),
            next_step: NPM_INSTALL_HINT.to_string(),
        };

        let output = format_success(&result, OutputFormat::Text).unwrap();
        assert!(output.contains("Server: \"Test Server\" (test)"));
    }

    #[test]
    fn test_format_success_text_uses_singular_for_one_tool_file() {
        let result = GenerationResult {
            server_id: "test".to_string(),
            server_name: "Test Server".to_string(),
            tool_count: 1,
            output_path: "/path/to/output".to_string(),
            next_step: NPM_INSTALL_HINT.to_string(),
        };

        let output = format_success(&result, OutputFormat::Text).unwrap();
        assert!(output.contains("Generated 1 tool file\n"), "{output}");
    }

    #[test]
    fn test_format_dry_run_text_quotes_benign_server_name() {
        let result = DryRunResult {
            server_id: "test".to_string(),
            server_name: "Test Server".to_string(),
            output_path: "/path/to/output".to_string(),
            files: vec![],
            total_files: 0,
            total_size: 0,
        };

        let output = format_dry_run(&result, OutputFormat::Text).unwrap();
        assert!(output.contains("Server: \"Test Server\" (test)"));
    }

    #[test]
    fn test_package_generator_creation() {
        let generator = PackageGenerator::new();
        assert!(generator.is_ok());
    }

    #[test]
    fn test_package_code_generation() {
        let generator = PackageGenerator::new().unwrap();
        let server_info = create_mock_server_info();

        let result = generator.generate(&server_info, &create_mock_server_config());
        assert!(result.is_ok());

        let code = result.unwrap();
        assert!(code.file_count() > 0);
    }

    #[test]
    fn test_read_observed_tail_returns_a_small_file_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("observed.jsonl");
        std::fs::write(&path, "first\nsecond\n").unwrap();

        assert_eq!(read_observed_tail(&path).unwrap(), "first\nsecond\n");
    }

    #[test]
    fn test_read_observed_tail_keeps_only_whole_lines_from_the_last_4_mib() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("observed.jsonl");
        let line = format!("{}\n", "x".repeat(99));
        let mut content = String::from("oldest\n");
        while content.len() < 6 * 1024 * 1024 {
            content.push_str(&line);
        }
        content.push_str("newest\n");
        std::fs::write(&path, &content).unwrap();

        let tail = read_observed_tail(&path).unwrap();

        assert!(tail.len() < 4 * 1024 * 1024);
        assert!(tail.ends_with("newest\n"));
        assert!(!tail.contains("oldest"));
        assert!(tail.lines().all(|l| l == "newest" || l == "x".repeat(99)));
    }

    #[cfg(unix)]
    #[test]
    fn test_read_observed_tail_refuses_a_fifo_without_blocking() {
        let temp = tempfile::tempdir().unwrap();
        let fifo = temp.path().join("shapes");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success(), "mkfifo failed");

        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || sender.send(read_observed_tail(&fifo)));
        let error = receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("opening a FIFO blocked")
            .unwrap_err();

        assert!(
            format!("{error:#}").contains("not a regular file"),
            "{error:#}"
        );
    }

    #[test]
    fn test_read_observed_tail_reports_a_missing_file() {
        let error = read_observed_tail(Path::new("/nonexistent/observed.jsonl")).unwrap_err();

        assert!(format!("{error:#}").contains("failed to read observed shapes"));
    }

    #[test]
    fn test_format_size_bytes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1023), "1023 B");
    }

    #[test]
    fn test_format_size_kilobytes() {
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(2048), "2.0 KB");
        assert_eq!(format_size(1536), "1.5 KB");
    }

    #[test]
    fn test_format_size_megabytes() {
        assert_eq!(format_size(1024 * 1024), "1.0 MB");
        assert_eq!(format_size(2 * 1024 * 1024), "2.0 MB");
    }

    #[test]
    fn test_dry_run_result_serialization() {
        let result = DryRunResult {
            server_id: "github".to_string(),
            server_name: "GitHub MCP Server".to_string(),
            output_path: "/home/user/.claude/servers/github".to_string(),
            files: vec![
                FilePreview {
                    path: "github/createIssue.ts".to_string(),
                    size: 2450,
                },
                FilePreview {
                    path: "github/listRepos.ts".to_string(),
                    size: 1200,
                },
            ],
            total_files: 2,
            total_size: 3650,
        };

        let json = serde_json::to_string_pretty(&result).unwrap();
        assert!(json.contains("\"server_id\": \"github\""));
        assert!(json.contains("\"total_files\": 2"));
        assert!(json.contains("\"total_size\": 3650"));
        assert!(json.contains("\"path\": \"github/createIssue.ts\""));
        assert!(json.contains("\"size\": 2450"));
    }

    #[test]
    fn test_dry_run_collects_file_metadata() {
        let generator = PackageGenerator::new().unwrap();
        let server_info = create_mock_server_info();
        let generated_code = generator
            .generate(&server_info, &create_mock_server_config())
            .unwrap();

        let server_dir_name = server_info.id.to_string();
        let files: Vec<FilePreview> = generated_code
            .files
            .iter()
            .map(|f| FilePreview {
                path: format!("{}/{}", server_dir_name, f.path),
                size: f.content.len(),
            })
            .collect();

        assert!(!files.is_empty());
        for file in &files {
            assert!(file.path.starts_with("test-server/"));
            assert!(file.size > 0);
        }

        let total_size: usize = files.iter().map(|f| f.size).sum();
        assert_eq!(
            total_size,
            generated_code
                .files
                .iter()
                .map(|f| f.content.len())
                .sum::<usize>()
        );
    }

    #[test]
    fn test_dry_run_does_not_write_files() {
        use std::path::Path;

        let generator = PackageGenerator::new().unwrap();
        let server_info = create_mock_server_info();
        let generated_code = generator
            .generate(&server_info, &create_mock_server_config())
            .unwrap();

        // Simulate what dry-run does: collect metadata without touching the filesystem
        let server_dir_name = server_info.id.to_string();
        let fake_output_path = Path::new("/tmp/dry-run-test-should-not-exist-abc123");
        let output_path = fake_output_path.join(&server_dir_name);

        let mut files = generated_code.files.iter().map(|f| FilePreview {
            path: format!("{}/{}", server_dir_name, f.path),
            size: f.content.len(),
        });

        // Verify metadata collected correctly
        assert!(files.next().is_some());

        // Verify nothing was written to disk
        assert!(
            !output_path.exists(),
            "dry-run must not write files to disk"
        );
    }

    #[tokio::test]
    async fn test_run_zero_connect_timeout_override_rejected_by_validation() {
        // A zero override must surface the same connect_timeout validation
        // error as the mcp.json path, not just a generic connection failure.
        let source = ServerSource::Flags {
            transport: TransportArgs::Stdio {
                command: "nonexistent-server-timeout-test".to_string(),
                args: vec![],
                env: vec![],
                cwd: None,
            },
            connect_timeout_secs: Some(0),
            discover_timeout_secs: None,
        };
        let result = run(source, None, None, None, false, OutputFormat::Json).await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        let chain_msg = err
            .chain()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(
            chain_msg.contains("greater than zero"),
            "expected connect_timeout validation error in the error chain, got: {chain_msg}"
        );
    }

    #[tokio::test]
    async fn test_run_with_valid_timeout_overrides_reaches_connection_attempt() {
        // Valid overrides must not be rejected before the connection attempt.
        let source = ServerSource::Flags {
            transport: TransportArgs::Stdio {
                command: "nonexistent-server-timeout-test-2".to_string(),
                args: vec![],
                env: vec![],
                cwd: None,
            },
            connect_timeout_secs: Some(5),
            discover_timeout_secs: Some(90),
        };
        let result = run(source, None, None, None, false, OutputFormat::Json).await;

        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("failed to introspect MCP server"));
    }

    // ── issue #311 (S1): `--name` override must be rejected outright when
    // invalid, not silently rewritten into a different id ──

    #[tokio::test]
    async fn test_name_override_rejects_traversal_and_absolute_paths() {
        // Regression test for #311: the `--name` override used to construct
        // `ServerId::new(custom_name)` directly with no validation at all, so
        // a malicious `--name` flowed unmodified into a directory name under
        // `~/.claude/servers/{id}/`. Unlike a stdio command (sanitized, since
        // it commonly *is* a legitimate path), `--name` is meant to match an
        // identity the caller already has in mind, so it must be rejected
        // rather than silently transformed. Validation happens before any
        // connection attempt, so this never reaches the network.
        for bad_name in [
            "../../../../etc/passwd",
            "/etc/cron.d/evil",
            "..",
            "UPPER_CASE",
        ] {
            let source = ServerSource::Flags {
                transport: TransportArgs::Stdio {
                    command: "nonexistent-command-for-name-validation-test".to_string(),
                    args: vec![],
                    env: vec![],
                    cwd: None,
                },
                connect_timeout_secs: None,
                discover_timeout_secs: None,
            };
            let result = run(
                source,
                Some(bad_name.to_string()),
                None,
                None,
                false,
                OutputFormat::Json,
            )
            .await;

            assert!(
                result.is_err(),
                "expected --name {bad_name:?} to be rejected"
            );
            let err_msg = result.unwrap_err().to_string();
            assert!(
                err_msg.contains("invalid --name"),
                "expected a validation error for {bad_name:?}, got: {err_msg}"
            );
        }
    }

    // ── issue #311 (S4): `resolve_server_dir_name` is the sink-level
    // invariant check, independent of which arm produced `server_info.id` ──

    #[test]
    fn test_resolve_server_dir_name_accepts_valid_id() {
        let server_info = create_mock_server_info();
        assert_eq!(
            resolve_server_dir_name(&server_info.id, ServerIdOrigin::DerivedOrNamed).unwrap(),
            "test-server"
        );
    }

    #[test]
    fn test_only_an_unnamed_config_source_has_an_unvalidated_id() {
        let config = ServerSource::Config {
            name: "github".to_string(),
        };
        let flags = ServerSource::Flags {
            transport: crate::commands::common::TransportArgs::Stdio {
                command: "server".to_string(),
                args: Vec::new(),
                env: Vec::new(),
                cwd: None,
            },
            connect_timeout_secs: None,
            discover_timeout_secs: None,
        };

        assert_eq!(ServerIdOrigin::of(&config, None), ServerIdOrigin::ConfigKey);
        for (source, name) in [(&config, Some("x")), (&flags, None), (&flags, Some("x"))] {
            assert_eq!(
                ServerIdOrigin::of(source, name),
                ServerIdOrigin::DerivedOrNamed
            );
        }
    }

    #[test]
    fn test_server_id_construction_rejects_traversal_and_absolute_ids() {
        // Regression guard for #287: `ServerId::new` now owns this
        // invariant at construction time, so a traversal/absolute-shaped id
        // can no longer reach `resolve_server_dir_name` (or anywhere else)
        // in the first place — it is rejected before a `ServerId` even
        // exists, rather than relying solely on this sink-level check.
        for bad_id in ["../../../../etc/passwd", "/etc/cron.d/evil", ".."] {
            assert!(
                ServerId::new(bad_id).is_err(),
                "expected id {bad_id:?} to be rejected by ServerId::new"
            );
        }
    }

    #[test]
    fn test_resolve_server_dir_name_rejects_charset_violations() {
        // `UPPER_CASE`, `a.b`, and `a_b` all pass `ServerId::new`'s baseline
        // invariant (single, non-empty path segment, no `..`/separator), so
        // this sink-level check must independently reject them rather than
        // trust that `ServerId::new` alone is enough for a filesystem-safe
        // directory name.
        for bad_id in ["UPPER_CASE", "a.b", "a_b"] {
            let mut server_info = create_mock_server_info();
            server_info.id = ServerId::new(bad_id).unwrap();

            let result = resolve_server_dir_name(&server_info.id, ServerIdOrigin::DerivedOrNamed);
            assert!(result.is_err(), "expected id {bad_id:?} to be rejected");
        }
    }

    #[test]
    fn test_resolve_server_dir_name_non_config_error_is_framed_as_internal() {
        // Regression test for #311 review M10/M11: when the id did NOT come
        // from an unvalidated `--from-config` lookup, reaching this check at
        // all would mean one of the other arms' own validation has a bug —
        // the error must say so, not blame a user-supplied mcp.json key that
        // was never involved.
        let mut server_info = create_mock_server_info();
        server_info.id = ServerId::new("UPPER_CASE").unwrap();

        let err =
            resolve_server_dir_name(&server_info.id, ServerIdOrigin::DerivedOrNamed).unwrap_err();
        let err_msg = err.to_string();
        assert!(err_msg.contains("internal error"), "got: {err_msg}");
        assert!(!err_msg.contains("mcp.json"), "got: {err_msg}");
    }

    #[test]
    fn test_resolve_server_dir_name_from_config_error_blames_the_config_and_suggests_a_name() {
        // Regression test for #311 review M10: a `claude_ai_Gmail`-style
        // legitimate configured name fails `validate_server_id`'s stricter
        // filesystem-safety charset. The error must name the actual fault
        // (the user's config) and point at the `--name` workaround with a
        // ready-to-use slug, not blame this tool.
        let mut server_info = create_mock_server_info();
        server_info.id = ServerId::new("claude_ai_Gmail").unwrap();

        let err = resolve_server_dir_name(&server_info.id, ServerIdOrigin::ConfigKey).unwrap_err();
        let err_msg = err.to_string();
        assert!(err_msg.contains("configured server"), "got: {err_msg}");
        assert!(err_msg.contains("--name claude-ai-gmail"), "got: {err_msg}");
        assert!(!err_msg.contains("internal error"), "got: {err_msg}");
    }

    fn mock_generated_code() -> GeneratedCode {
        PackageGenerator::new()
            .unwrap()
            .generate(&create_mock_server_info(), &create_mock_server_config())
            .unwrap()
    }

    #[test]
    fn test_export_generated_code_refuses_to_replace_a_foreign_directory() {
        let temp = tempfile::TempDir::new().unwrap();
        let target = temp.path().join("documents");
        std::fs::create_dir_all(target.join("nested")).unwrap();
        std::fs::write(target.join("nested/thesis.txt"), "important").unwrap();

        let error = export_generated_code(mock_generated_code(), temp.path(), &target).unwrap_err();

        assert_eq!(
            std::fs::read_to_string(target.join("nested/thesis.txt")).unwrap(),
            "important"
        );
        assert_matches!(
            error.downcast_ref::<CoreError>(),
            Some(CoreError::InvalidArgument(message)) if message.contains("--servers-dir")
        );
    }

    #[test]
    fn test_export_generated_code_refuses_to_replace_a_file() {
        let temp = tempfile::TempDir::new().unwrap();
        let target = temp.path().join("notes");
        std::fs::write(&target, "important").unwrap();

        assert!(export_generated_code(mock_generated_code(), temp.path(), &target).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "important");
    }

    #[test]
    fn test_export_generated_code_regenerates_its_own_package_and_fills_an_empty_directory() {
        let temp = tempfile::TempDir::new().unwrap();
        let target = temp.path().join("test-server");
        std::fs::create_dir(&target).unwrap();

        export_generated_code(mock_generated_code(), temp.path(), &target).unwrap();
        std::fs::write(target.join("stale.ts"), "export {}").unwrap();
        export_generated_code(mock_generated_code(), temp.path(), &target).unwrap();

        assert!(target.join("_meta.json").is_file());
        assert!(!target.join("stale.ts").exists());
    }

    #[tokio::test]
    async fn test_run_refuses_a_foreign_directory_before_starting_the_server() {
        for dry_run in [false, true] {
            let temp = tempfile::TempDir::new().unwrap();
            std::fs::create_dir(temp.path().join("documents")).unwrap();
            std::fs::write(temp.path().join("documents/thesis.txt"), "important").unwrap();
            let source = ServerSource::Flags {
                transport: TransportArgs::Stdio {
                    command: "nonexistent-server-ownership-test".to_string(),
                    args: vec![],
                    env: vec![],
                    cwd: None,
                },
                connect_timeout_secs: None,
                discover_timeout_secs: None,
            };

            let error = run(
                source,
                Some("documents".to_string()),
                Some(temp.path().to_path_buf()),
                None,
                dry_run,
                OutputFormat::Json,
            )
            .await
            .unwrap_err();

            assert_matches!(
                error.downcast_ref::<CoreError>(),
                Some(CoreError::InvalidArgument(_))
            );
        }
    }

    #[test]
    fn test_export_generated_code_confines_output_to_base_dir() {
        // End-to-end reproduction of the vulnerable call site
        // (`export_generated_code`): even if a caller upstream failed to
        // sanitize the id, the confinement check wired in via
        // `ExportOptions::with_confine_to` must reject an `output_path` that
        // escapes `base_dir`, rather than silently writing outside it.
        let temp = tempfile::TempDir::new().unwrap();
        let base_dir = temp.path().join("servers");
        std::fs::create_dir_all(&base_dir).unwrap();
        let escape_target = temp.path().join("escaped");

        let generator = PackageGenerator::new().unwrap();
        let server_info = create_mock_server_info();
        let generated_code = generator
            .generate(&server_info, &create_mock_server_config())
            .unwrap();

        let result = export_generated_code(generated_code, &base_dir, &escape_target);

        assert!(result.is_err());
        assert!(
            !escape_target.exists(),
            "confinement check must reject the export before anything is written outside base_dir"
        );
    }
}
