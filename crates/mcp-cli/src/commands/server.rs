//! Server command implementation.
//!
//! Lists, inspects, validates and approves the servers the [`registry`](crate::registry)
//! resolves, so what `list` shows and what a command starts cannot differ.

use crate::actions::ServerAction;
use crate::commands::common::{is_sign_in_refusal, refuse_inside_run};
use crate::formatters::{error_chain, escape_error_text, quote_exact};
use crate::registry::approval::hides_the_host;
use crate::registry::approval::{DefinitionDigest, shown_header, shown_url};
use crate::registry::entry::{McpServerEntry, McpTransport, ignored_fields};
use crate::registry::origin::{WrittenOrigin, written_origin};
use crate::registry::source::{SourceRef, SourceScope};
use crate::registry::{
    Outcome, Selected, Selection, ServerRegistry, SourceState, approve_command,
    referenced_variables,
};
use anyhow::Result;
use mcp_execution_core::cli::{ExitCode, OutputFormat};
use mcp_execution_core::{
    Error as CoreError, KeyExchangePolicy, REDACTED_PLACEHOLDER, RedactedUrl, ServerConfig,
    ServerId, Transport, sanitize_path_for_error,
};
use mcp_execution_introspector::Introspector;
use serde::Serialize;
use serde_json::Value;
use std::io::{BufRead as _, IsTerminal as _, Write as _};
use std::path::Path;
use std::time::Duration;
use tracing::{info, warn};
use url::Url;

/// Maximum time `server list` waits for a single http/sse availability
/// check, independent of (and shorter than) the entry's own configured
/// `connect_timeout_secs`/`discover_timeout_secs`.
///
/// `list` enumerates every configured server and users expect it to stay
/// responsive — especially with several servers configured — even though
/// checks already run concurrently (see [`list_servers`]). Three seconds is
/// generous enough for a typical cross-network MCP handshake while keeping a
/// single slow or firewalled entry from making the whole command visibly
/// hang. `server validate <name>`/`server info <name>` do not use this
/// bound: they are explicit, single-target commands where a user consciously
/// waits for a definitive answer using the entry's full configured timeout.
const LIST_AVAILABILITY_TIMEOUT: Duration = Duration::from_secs(3);

/// Status of a configured server.
///
/// The precise check behind this depends on the call site: `server list`
/// uses `transport_available` (PATH lookup for stdio; URL well-formedness
/// plus a bounded MCP introspection attempt for http/sse — see
/// `LIST_AVAILABILITY_TIMEOUT`). `server info`/`server validate` instead
/// reflect whether a full MCP introspection handshake succeeded, waiting out
/// the entry's full configured `connect_timeout_secs`/`discover_timeout_secs`.
///
/// For **http/sse**, `list` and `info`/`validate` share the exact same
/// connection path (`Introspector::discover_server`), so they can no longer
/// disagree about *how* a transport is reached (proxying, IPv6) — only about
/// *how long* the check is allowed to run. `list`'s bounded check is a
/// time-boxed, best-effort signal across every configured server; `server
/// validate <name>`/`server info <name>` are the authoritative check for one
/// specific server. A server that is merely slow (past `list`'s short bound
/// but within its own configured timeout) can therefore show `unavailable`
/// in `list` and `available` in `validate`/`info`. This is an intentional,
/// documented trade-off — distinct from #280, which was an unconditional
/// *wrong* answer, not a bounded, best-effort one.
///
/// For **stdio**, this equivalence does not hold: `list` still performs only
/// a PATH lookup while `info`/`validate` perform a full handshake, so the
/// two can disagree about more than timing (pre-existing behavior, unrelated
/// to #280's http/sse scope).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ServerStatus {
    /// `list`: command in PATH / URL well-formed and reachable.
    Available {
        /// Command used to start the server.
        command: String,
    },
    /// `list`: command missing / URL malformed or unreachable.
    Unavailable {
        /// Command used to start the server.
        command: String,
    },
    /// The entry cannot be used by this tool, so it was not checked.
    Unsupported {
        /// Why the entry is unsupported.
        reason: String,
    },
    /// A project entry without an approval of its present definition. Nothing was started.
    ApprovalRequired {
        /// Command used to start the server.
        command: String,
        /// The command that approves it, or why it cannot be approved.
        hint: String,
    },
    /// Claude Code, or a file the check needs, refuses the project entry.
    Rejected {
        /// Why it is refused.
        reason: String,
    },
    /// The entry does not expand or validate.
    Invalid {
        /// Why it does not.
        reason: String,
    },
    /// A source of the same or a higher precedence cannot be read.
    Blocked {
        /// Why that source cannot be read.
        reason: String,
    },
}

/// A source as output names it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SourceView {
    /// The scope of the source.
    pub scope: SourceScope,
    /// Its file, with the home directory as `~`.
    pub file: String,
}

/// Represents a configured server entry for output.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ServerEntry {
    /// Server identifier.
    pub id: String,
    /// Current server status; flattened into `status` and its fields.
    /// For stdio, a PATH lookup. For http/sse, a well-formedness pre-check
    /// followed by the same MCP introspection handshake `server info`/`server
    /// validate` use — but bounded to `LIST_AVAILABILITY_TIMEOUT` rather than
    /// the entry's full configured timeout, so this is a time-bounded,
    /// best-effort signal. Run `server validate <name>` for an authoritative
    /// answer on one specific server.
    #[serde(flatten)]
    pub status: ServerStatus,
    /// The source that decides.
    pub source: SourceView,
    /// The sources that hold the name with a lower precedence.
    pub shadows: Vec<SourceView>,
}

/// Whether a source was read, for output.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SourceStatus {
    /// The file was read.
    Read,
    /// There is no file.
    Missing,
    /// The directory cannot be searched.
    Unsearchable,
    /// The file cannot be used.
    Unreadable,
}

/// One source of `server list`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SourceReport {
    /// The source.
    #[serde(flatten)]
    pub source: SourceView,
    /// Whether it was read.
    pub state: SourceStatus,
    /// Why it cannot be used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// List of configured servers.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ServerList {
    /// All configured servers.
    pub servers: Vec<ServerEntry>,
    /// Every place searched for them.
    pub sources: Vec<SourceReport>,
}

/// Why `server info` reports a server as unavailable.
///
/// The message is passed through [`escape_error_text`] before it is stored, so it is safe to
/// print and carries no credentials embedded in URLs. Serializes adjacently tagged, e.g.
/// `{"kind":"invalid_configuration","message":"..."}`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "message", rename_all = "snake_case")]
pub enum UnavailableReason {
    /// The entry failed configuration validation, so no connection was attempted.
    InvalidConfiguration(String),
    /// The entry must not be started, so nothing was.
    NotLaunchable(String),
    /// The configuration was valid but connecting to or introspecting the server failed.
    IntrospectionFailed(String),
}

/// Availability of a server in `server info`, with the reason carried by the unavailable case.
///
/// Makes "available with a reason" and "unavailable without one" unrepresentable. Serializes
/// flat when used as [`ServerInfo::status`]: `{"status":"available"}` or
/// `{"status":"unavailable","reason":{...}}`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum ServerAvailability {
    /// The server connected and was introspected.
    Available,
    /// The server could not be used, and why.
    Unavailable {
        /// Why the server is unavailable.
        reason: UnavailableReason,
    },
}

/// Detailed server information for output.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ServerInfo {
    /// Server identifier.
    pub id: String,
    /// Server name from introspection.
    pub name: String,
    /// Server version.
    pub version: String,
    /// Command used to start the server.
    pub command: String,
    /// Current server status; flattened into `status` plus, when unavailable, `reason`.
    #[serde(flatten)]
    pub status: ServerAvailability,
    /// Available tools.
    pub tools: Vec<ToolSummary>,
    /// Server capabilities.
    pub capabilities: Vec<String>,
    /// The source that decides.
    pub source: SourceView,
    /// The sources that hold the name with a lower precedence.
    pub shadows: Vec<SourceView>,
}

/// Tool summary for output.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ToolSummary {
    /// Tool name.
    pub name: String,
    /// Tool description.
    pub description: String,
}

/// Validation result for a server command.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ValidationResult {
    /// The validated command.
    pub command: String,
    /// Whether the command is valid.
    pub valid: bool,
    /// Validation message.
    pub message: String,
}

/// Runs the server command.
///
/// Manages server listing, detailed info, validation and approval.
///
/// # Arguments
///
/// * `action` - Server management action (List, Info, Validate or Approve)
/// * `output_format` - Output format (json, text, pretty)
///
/// # Errors
///
/// Returns an error if:
/// - A user directory cannot be determined
/// - For the `List` action, no server can be shown because a source cannot be read
/// - For the `Info` action, no source holds the name
/// - For the `Approve` action, the entry cannot be approved (invalid input)
/// - Output formatting fails (serialization error)
///
/// Note: For the `Validate` action, an unknown server name is reported via
/// `ExitCode::ERROR` rather than returning `Err`. Server introspection failures
/// (for both `Info` and `Validate`) are also caught internally and reported via
/// `ExitCode::ERROR`, as is an entry that is present but must not be started.
pub async fn run(action: ServerAction, output_format: OutputFormat) -> Result<ExitCode> {
    info!("Server action: {:?}", action);
    info!("Output format: {}", output_format);

    match action {
        ServerAction::List => list_servers(output_format).await,
        ServerAction::Info { server } => show_server_info(server, output_format).await,
        ServerAction::Validate { server } => validate_command(server, output_format).await,
        ServerAction::Approve { server } => approve(&server),
    }
}

/// `source` as output names it.
pub fn source_view(registry: &ServerRegistry, source: &SourceRef) -> SourceView {
    SourceView {
        scope: source.scope,
        file: registry.display_path(&source.file),
    }
}

/// Every place searched for servers, and whether it was read.
pub fn source_reports(registry: &ServerRegistry) -> Vec<SourceReport> {
    registry
        .sources()
        .map(|(source, state)| {
            let (state, reason) = match state {
                SourceState::Read => (SourceStatus::Read, None),
                SourceState::Missing => (SourceStatus::Missing, None),
                SourceState::Unsearchable => (SourceStatus::Unsearchable, None),
                SourceState::Unreadable(reason) => {
                    (SourceStatus::Unreadable, Some(reason.to_string()))
                }
            };
            SourceReport {
                source: source_view(registry, source),
                state,
                reason,
            }
        })
        .collect()
}

/// Every name a readable source holds, with what selecting it yields. Starts nothing.
pub fn selected_servers(registry: &ServerRegistry) -> Vec<(String, Box<Selected>)> {
    registry
        .names()
        .into_iter()
        .filter_map(|name| match registry.select(name) {
            Selection::Found(selected) => Some((name.to_string(), selected)),
            Selection::Unreadable { .. } | Selection::NotFound => None,
        })
        .collect()
}

/// Lists every server of every source.
///
/// For every http/sse entry that may be started, this performs a real, bounded MCP handshake
/// against the remote server (see `LIST_AVAILABILITY_TIMEOUT`), not a purely
/// local check — this has real network cost and, per known
/// `mcp-execution-introspector` limitations, can leave an orphaned session
/// on the remote server per invocation. A refused entry starts nothing and sends nothing.
async fn list_servers(output_format: OutputFormat) -> Result<ExitCode> {
    let registry = ServerRegistry::load()?;
    let selected = selected_servers(&registry);
    let sources = source_reports(&registry);

    // An empty list must not stand for a configuration that could not be read.
    let unreadable = registry.unreadable_reasons();
    if selected.is_empty() && !unreadable.is_empty() {
        anyhow::bail!("{}", unreadable.join("; "));
    }
    for reason in unreadable {
        warn!("{reason}");
    }

    // Each status check may include a full MCP introspection attempt; run them concurrently so
    // `list`'s total latency is bounded by the slowest single check, not their sum.
    let checks = selected.into_iter().map(|(name, selected)| {
        let source = source_view(&registry, &selected.source);
        let shadows = selected
            .shadows
            .iter()
            .map(|shadow| source_view(&registry, shadow))
            .collect();
        async move {
            ServerEntry {
                status: entry_status(&name, *selected).await,
                id: name,
                source,
                shadows,
            }
        }
    });
    let servers = futures_util::future::join_all(checks).await;

    let server_list = ServerList { servers, sources };
    crate::formatters::emit(&server_list, output_format, ExitCode::SUCCESS)
}

/// Checks one selected entry for `server list`.
async fn entry_status(name: &str, selected: Selected) -> ServerStatus {
    let command = selected
        .written
        .as_ref()
        .map_or_else(String::new, build_command_string);
    match selected.outcome {
        Outcome::Launchable(entry) => {
            if transport_available(name, entry.config()).await {
                ServerStatus::Available { command }
            } else {
                ServerStatus::Unavailable { command }
            }
        }
        Outcome::Unsupported(reason) => ServerStatus::Unsupported {
            reason: reason.to_string(),
        },
        Outcome::Blocked(reason) => ServerStatus::Blocked { reason },
        Outcome::Rejected(reason) => ServerStatus::Rejected { reason },
        Outcome::ApprovalRequired(refused) => ServerStatus::ApprovalRequired {
            command,
            hint: refused.map_or_else(|| approve_command(name), |refused| refused.to_string()),
        },
        Outcome::Invalid(error) => ServerStatus::Invalid {
            reason: error_chain(&error.into()),
        },
    }
}

/// Why a selected entry has no configuration to connect with.
fn refusal_reason(name: &str, outcome: Outcome) -> std::result::Result<ServerConfig, Refusal> {
    let not_launchable = |reason: String| Err(Refusal::NotLaunchable(reason));
    match outcome {
        Outcome::Launchable(entry) => Ok(entry.into_launch().config),
        Outcome::Unsupported(reason) => Err(Refusal::Unsupported(reason.to_string())),
        Outcome::Blocked(reason) | Outcome::Rejected(reason) => not_launchable(reason),
        Outcome::ApprovalRequired(refused) => not_launchable(refused.map_or_else(
            || format!("not approved; review it with: {}", approve_command(name)),
            |refused| format!("not approved and {refused}"),
        )),
        Outcome::Invalid(error) => Err(Refusal::Invalid(error_chain(&error.into()))),
    }
}

/// The kinds of refusal `info` and `validate` word differently.
enum Refusal {
    Unsupported(String),
    NotLaunchable(String),
    Invalid(String),
}

/// Shows detailed information about a specific server.
///
/// Connects to the server and introspects its capabilities, tools, and status. An entry that
/// must not be started, or that fails validation, is reported as a structured `"status":
/// "unavailable"` [`ServerInfo`] through `output_format`, not as a raw error (#305). A name no
/// source holds is an `Err`.
async fn show_server_info(server: String, output_format: OutputFormat) -> Result<ExitCode> {
    let registry = ServerRegistry::load()?;
    let selected = match registry.select(&server) {
        Selection::Found(selected) => selected,
        Selection::Unreadable { reason, .. } => anyhow::bail!("{reason}"),
        Selection::NotFound => anyhow::bail!("{}", registry.not_found(&server)),
    };
    let report = Report {
        id: server,
        command: selected
            .written
            .as_ref()
            .map_or_else(String::new, build_command_string),
        source: source_view(&registry, &selected.source),
        shadows: selected
            .shadows
            .iter()
            .map(|shadow| source_view(&registry, shadow))
            .collect(),
    };

    let server_config = match refusal_reason(&report.id, selected.outcome) {
        Ok(config) => config,
        Err(refusal) => {
            let reason = match refusal {
                Refusal::Invalid(message) => UnavailableReason::InvalidConfiguration(message),
                Refusal::Unsupported(message) | Refusal::NotLaunchable(message) => {
                    UnavailableReason::NotLaunchable(escape_error_text(&message))
                }
            };
            warn!("Server '{}' is not usable: {reason:?}", report.id);
            return crate::formatters::emit(
                &report.unavailable(reason),
                output_format,
                ExitCode::ERROR,
            );
        }
    };

    info!("Introspecting server '{}'...", report.id);

    let server_id = ServerId::new(&report.id)?;
    match Introspector::new()
        .discover_server(server_id, &server_config)
        .await
    {
        Ok(introspected) => {
            let mut capabilities = Vec::new();
            if introspected.capabilities.supports_tools {
                capabilities.push("tools".to_string());
            }
            if introspected.capabilities.supports_resources {
                capabilities.push("resources".to_string());
            }
            if introspected.capabilities.supports_prompts {
                capabilities.push("prompts".to_string());
            }

            let tools = introspected
                .tools
                .iter()
                .map(|t| ToolSummary {
                    name: t.name.as_str().to_string(),
                    description: t.description.clone(),
                })
                .collect();

            let server_info = ServerInfo {
                id: report.id,
                name: introspected.name,
                version: introspected.version,
                command: report.command,
                status: ServerAvailability::Available,
                tools,
                capabilities,
                source: report.source,
                shadows: report.shadows,
            };

            crate::formatters::emit(&server_info, output_format, ExitCode::SUCCESS)
        }
        Err(e) => {
            let message = error_chain(&e.into());
            warn!("Failed to introspect server '{}': {}", report.id, message);

            crate::formatters::emit(
                &report.unavailable(UnavailableReason::IntrospectionFailed(message)),
                output_format,
                ExitCode::ERROR,
            )
        }
    }
}

/// What `server info` knows before it connects.
struct Report {
    id: String,
    command: String,
    source: SourceView,
    shadows: Vec<SourceView>,
}

impl Report {
    /// The `"status": "unavailable"` [`ServerInfo`] shared by every failure, carrying the
    /// `reason` the caller would otherwise have to re-derive with `server validate` (#480).
    fn unavailable(self, reason: UnavailableReason) -> ServerInfo {
        ServerInfo {
            name: self.id.clone(),
            id: self.id,
            version: "unknown".to_string(),
            command: self.command,
            status: ServerAvailability::Unavailable { reason },
            tools: Vec::new(),
            capabilities: Vec::new(),
            source: self.source,
            shadows: self.shadows,
        }
    }
}

/// What `server validate` checks.
#[derive(Debug)]
struct Target {
    config: ServerConfig,
    /// The entry before expansion: the only text that messages may repeat.
    written: McpServerEntry,
    command: String,
}

/// The target of `server validate`, or the command string and the message saying why there is
/// none.
fn validation_target(server_name: &str) -> std::result::Result<Target, (String, String)> {
    let without_entry = |message: String| Err((server_name.to_string(), message));
    let registry = match ServerRegistry::load() {
        Ok(registry) => registry,
        Err(e) => {
            return without_entry(format!(
                "Failed to read server configuration: {}",
                error_chain(&e)
            ));
        }
    };
    let selected = match registry.select(server_name) {
        Selection::Found(selected) => selected,
        Selection::Unreadable { reason, .. } => {
            return without_entry(format!("Failed to read server configuration: {reason}"));
        }
        Selection::NotFound => {
            return without_entry(format!(
                "Server not found in configuration: {}",
                registry.not_found(server_name)
            ));
        }
    };
    let command = selected.written.as_ref().map(build_command_string);
    let shown = command.unwrap_or_else(|| server_name.to_string());
    let refused = refusal_reason(server_name, selected.outcome);
    match refused {
        Ok(config) => match selected.written {
            Some(written) => Ok(Target {
                config,
                written,
                command: shown,
            }),
            None => Err((
                shown,
                format!("Server '{server_name}' has an unreadable entry"),
            )),
        },
        Err(Refusal::Unsupported(reason)) => Err((
            server_name.to_string(),
            format!("Server '{server_name}' has an unsupported entry: {reason}"),
        )),
        Err(Refusal::NotLaunchable(reason)) => Err((
            shown,
            format!("Server '{server_name}' must not be started: {reason}"),
        )),
        Err(Refusal::Invalid(reason)) => {
            // A missing program or a malformed URL has a message of its own.
            let message = selected
                .written
                .as_ref()
                .and_then(written_precheck)
                .unwrap_or_else(|| {
                    format!("Server '{server_name}' has an invalid configuration: {reason}")
                });
            Err((shown, message))
        }
    }
}

/// The precheck of an entry that validation refused. A text with a variable reference is not what
/// would be started, so it is not checked.
fn written_precheck(entry: &McpServerEntry) -> Option<String> {
    match &entry.transport {
        McpTransport::Stdio { command, cwd, .. } => (!command.contains("${")
            && !check_command_exists(command, cwd.as_deref()))
        .then(|| command_precheck_message(command)),
        McpTransport::Http { url, .. } | McpTransport::Sse { url, .. } => {
            (!url.contains("${") && !url_well_formed(url)).then(|| url_precheck_message(url))
        }
    }
}

/// Why the program or the URL of `config` cannot work, worded with the text of `written`: an
/// expanded value can be a credential.
fn precheck(config: &ServerConfig, written: &McpServerEntry) -> Option<String> {
    let (McpTransport::Stdio { command: text, .. }
    | McpTransport::Http { url: text, .. }
    | McpTransport::Sse { url: text, .. }) = &written.transport;
    // A transport this command cannot check must not pass as checked (#280).
    match config.transport() {
        Transport::Stdio { command, cwd, .. } => (!check_command_exists(command, cwd.as_deref()))
            .then(|| {
                if command == text {
                    command_precheck_message(text)
                } else {
                    format!(
                        "Command '{}' does not name an executable file after expansion",
                        sanitize_path_for_error(Path::new(text))
                    )
                }
            }),
        Transport::Http { url, .. } | Transport::Sse { url, .. } => {
            (!url_well_formed(url)).then(|| {
                if url == text {
                    url_precheck_message(text)
                } else {
                    format!(
                        "URL '{}' is not well-formed after expansion (expected http:// or \
                         https:// with a host)",
                        redacted_written_url(text)
                    )
                }
            })
        }
        _ => Some("the transport is not supported".to_string()),
    }
}

/// Validates a server by checking its command and attempting introspection.
///
/// An entry that is present but must not be started, or that fails security validation (e.g. an
/// invalid URL scheme), is reported with a message describing that specific problem, not the "not
/// found" message reserved for a genuinely absent entry (#304). A source that cannot be read
/// produces its own message too (#479).
async fn validate_command(server_name: String, output_format: OutputFormat) -> Result<ExitCode> {
    let invalid = |command: String, message: String| {
        let result = ValidationResult {
            command,
            valid: false,
            message,
        };
        crate::formatters::emit(&result, output_format, ExitCode::ERROR)
    };
    let Target {
        config: server_config,
        written,
        command,
    } = match validation_target(&server_name) {
        Ok(target) => target,
        Err((command, message)) => return invalid(command, message),
    };

    info!("Validating server '{}'...", server_name);

    if let Some(message) = precheck(&server_config, &written) {
        return invalid(command, message);
    }

    let server_id = ServerId::new(&server_name)?;
    match Introspector::new()
        .discover_server(server_id, &server_config)
        .await
    {
        Ok(_) => {
            let result = ValidationResult {
                command,
                valid: true,
                message: format!(
                    "Server '{server_name}' is available and responds to MCP protocol"
                ),
            };
            crate::formatters::emit(&result, output_format, ExitCode::SUCCESS)
        }
        Err(e) => {
            warn!(
                "Failed to introspect server '{}' during validation: {}",
                server_name,
                escape_error_text(&e.to_string())
            );
            invalid(
                command,
                discovery_failure(&server_name, server_config.transport(), &e),
            )
        }
    }
}

/// What `server validate` says about a discovery that failed. A refusal that the user can act on
/// is reported as it is; its message holds no server text but the sanitized scope.
fn discovery_failure(server_name: &str, transport: &Transport, error: &CoreError) -> String {
    match error {
        _ if is_sign_in_refusal(error) => error.to_string(),
        _ if matches!(transport, Transport::Stdio { .. }) => {
            format!("Server '{server_name}' command exists but failed to respond to MCP protocol")
        }
        _ => format!("Server '{server_name}' endpoint failed to respond to MCP protocol"),
    }
}

/// Asks the user to approve the project entry `name`, and records the approval of exactly the
/// definition shown.
fn approve(name: &str) -> Result<ExitCode> {
    refuse_inside_run()?;
    let refuse = |message: String| Err(anyhow::Error::new(CoreError::InvalidArgument(message)));
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return refuse(
            "server approve asks its question on a terminal; run it in an interactive shell"
                .to_string(),
        );
    }

    let registry = ServerRegistry::load()?;
    let shown = escape_error_text(name);
    let selected = match registry.select(name) {
        Selection::Found(selected) => selected,
        Selection::Unreadable { reason, .. } => return refuse(reason),
        Selection::NotFound => return refuse(registry.not_found(name)),
    };
    let source = &selected.source;
    let place = registry.display_path(&source.file);
    let blocked = match &selected.outcome {
        Outcome::Blocked(reason) | Outcome::Rejected(reason) => Some(reason.clone()),
        Outcome::Unsupported(reason) => Some(reason.to_string()),
        _ => None,
    };
    if let Some(reason) = blocked {
        return refuse(format!(
            "server '{shown}' in {place} cannot be approved: {reason}"
        ));
    }
    if source.scope != SourceScope::Project {
        return refuse(format!(
            "server '{shown}' comes from {} ({place}); only a server of a project's .mcp.json \
             needs approval",
            source.scope
        ));
    }
    match &selected.outcome {
        Outcome::ApprovalRequired(Some(refused)) => {
            return refuse(format!("server '{shown}' in {place} {refused}"));
        }
        Outcome::ApprovalRequired(None) => {}
        _ => {
            write_stderr(&format!(
                "server '{shown}' in {place} is already approved\n"
            ))?;
            return Ok(ExitCode::SUCCESS);
        }
    }

    let (Some(entry), Some(raw)) = (&selected.written, registry.raw_entry(source, name)) else {
        return refuse(format!("server '{shown}' in {place} cannot be read"));
    };
    // An approval of an entry that cannot start would only be a question without effect.
    if let Some(error) = registry.refused_at_launch(name, source, entry) {
        return refuse(format!(
            "server '{shown}' in {place} cannot be approved: {}",
            error_chain(&error.into())
        ));
    }
    let directory = ServerRegistry::project_directory(source);
    let store = registry.approval_store()?;
    let digest = DefinitionDigest::compute(raw);

    write_stderr(&prompt(name, &source.file, directory, entry, raw))?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    let answer = answer.trim();
    if !(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")) {
        write_stderr(&format!("\nserver '{shown}' is not approved\n"))?;
        return Ok(ExitCode::ERROR);
    }
    store.record(directory, name, digest)?;
    write_stderr(&format!("server '{shown}' is approved\n"))?;
    Ok(ExitCode::SUCCESS)
}

fn write_stderr(text: &str) -> Result<()> {
    let mut stderr = std::io::stderr().lock();
    stderr.write_all(text.as_bytes())?;
    stderr.flush()?;
    Ok(())
}

/// The longest origin the question repeats whole; a host name has at most 253 characters.
const MAX_ORIGIN_CHARS: usize = 300;

/// The scheme, host and port of `url`, short enough to stay next to the question: the rest of a
/// long URL would scroll them away. Of an origin over [`MAX_ORIGIN_CHARS`] both ends are kept.
///
/// A URL with a `${NAME}` reference cannot be parsed for its host, so it is cut as written.
fn origin_of(url: &str) -> String {
    let parsed = (!url.contains("${"))
        .then(|| Url::parse(url).ok())
        .flatten()
        .filter(Url::has_host);
    let origin = parsed.map_or_else(
        || {
            match written_origin(url) {
                Some(WrittenOrigin::Base(reference)) => reference,
                Some(WrittenOrigin::Authority { origin, .. }) => origin,
                None => url,
            }
            .to_string()
        },
        |url| url.origin().ascii_serialization(),
    );
    let chars: Vec<char> = origin.chars().collect();
    if chars.len() <= MAX_ORIGIN_CHARS {
        return origin;
    }
    let half = MAX_ORIGIN_CHARS / 2;
    let head: String = chars[..half].iter().collect();
    let tail: String = chars[chars.len() - half..].iter().collect();
    format!("{head}...{tail}")
}

/// Adds what `transport` runs or connects to and returns the sentence repeated at the question.
/// `hidden` collects where a literal value is not shown.
fn describe_transport(
    transport: &McpTransport,
    lines: &mut Vec<String>,
    hidden: &mut Vec<String>,
) -> String {
    match transport {
        McpTransport::Stdio {
            command, args, env, ..
        } => {
            lines.push("transport: stdio".to_string());
            lines.push(format!("command: {}", quote_exact(command)));
            for (index, argument) in args.iter().enumerate() {
                lines.push(format!("argument {}: {}", index + 1, quote_exact(argument)));
            }
            let mut names: Vec<&String> = env.keys().collect();
            names.sort_unstable();
            for name in names {
                lines.push(format!(
                    "env {}: {}",
                    quote_exact(name),
                    quote_exact(&env[name])
                ));
            }
            format!(
                "It runs {} with {} argument(s) and {} environment variable(s).",
                quote_exact(command),
                args.len(),
                env.len()
            )
        }
        McpTransport::Http { url, headers, .. } | McpTransport::Sse { url, headers, .. } => {
            let transport = if matches!(transport, McpTransport::Sse { .. }) {
                "sse"
            } else {
                "http"
            };
            lines.push(format!("transport: {transport}"));
            let url = shown_url(url);
            if url.hidden > 0 {
                hidden.push(format!("{} in the url", url.hidden));
            }
            lines.push(format!("url: {}", quote_exact(&url.text)));
            let summary = format!(
                "It connects to {} with {} header(s).",
                quote_exact(&origin_of(&url.text)),
                headers.len()
            );
            let mut names: Vec<&String> = headers.keys().collect();
            names.sort_unstable();
            for name in names {
                let value = shown_header(name, &headers[name]);
                if value.hidden > 0 {
                    hidden.push(format!("{} in header {}", value.hidden, quote_exact(name)));
                }
                lines.push(format!(
                    "header {}: {}",
                    quote_exact(name),
                    quote_exact(&value.text)
                ));
            }
            summary
        }
    }
}

/// The definition as it is written, and the question. Every text of the project is quoted by
/// [`quote_exact`], so none can imitate or hide a line of the prompt. What runs is repeated next
/// to the question, because a long definition scrolls the rest away.
fn prompt(
    name: &str,
    file: &Path,
    directory: &Path,
    entry: &McpServerEntry,
    raw: &Value,
) -> String {
    let path = |path: &Path| quote_exact(&path.display().to_string());
    let mut lines = vec![
        format!("source file: {}", path(file)),
        format!("launch directory: {}", path(directory)),
    ];
    let mut hidden = Vec::new();
    let summary = describe_transport(&entry.transport, &mut lines, &mut hidden);
    if let McpTransport::Http { key_exchange, .. } | McpTransport::Sse { key_exchange, .. } =
        &entry.transport
        && *key_exchange == KeyExchangePolicy::RequireHybrid
    {
        lines.push("requirePostQuantum: true".to_string());
    }
    let timeouts = [
        ("connectTimeoutSecs", entry.connect_timeout_secs),
        ("discoverTimeoutSecs", entry.discover_timeout_secs),
    ];
    for (field, seconds) in timeouts {
        if let Some(seconds) = seconds {
            lines.push(format!("{field}: {seconds}"));
        }
    }
    if let Some(cwd) = raw.get("cwd") {
        let cwd = cwd.as_str().map_or_else(|| cwd.to_string(), str::to_string);
        lines.push(format!("ignored cwd: {}", quote_exact(&cwd)));
    }
    let ignored: Vec<String> = ignored_fields(raw, &entry.transport)
        .into_iter()
        .map(quote_exact)
        .collect();
    if !ignored.is_empty() {
        lines.push(format!("ignored fields: {}", ignored.join(", ")));
    }
    let variables: Vec<String> = referenced_variables(entry)
        .iter()
        .map(|variable| quote_exact(variable))
        .collect();
    if !variables.is_empty() {
        lines.push(format!("variables: {}", variables.join(", ")));
    }
    if !hidden.is_empty() {
        lines.push(format!("hidden values: {}", hidden.join(", ")));
    }
    format!(
        "This project declares the MCP server {}:\n\n  {}\n\n\
         The approval covers this definition, not the files that its command loads.\n\
         {summary}\n\
         Approve it? [y/N] ",
        quote_exact(name),
        lines.join("\n  ")
    )
}

/// Builds a displayable command string from a server entry.
///
/// Stdio entries render as `command args…`; http/sse entries render as the
/// endpoint URL. This feeds `server list`/`server info`/`server validate`
/// output, which is printed unconditionally (not gated behind `--verbose`),
/// so every field is redacted the same way `ServerConfig`'s own `Debug` impl
/// redacts them (#346): `command` is routed through
/// [`sanitize_path_for_error`] (home directory/username scrub — not a
/// secret, but an absolute path leaks the OS username); `args` are replaced
/// wholesale with [`REDACTED_PLACEHOLDER`] since an argument routinely holds
/// an entire secret (e.g. `--api-key sk-...`) with no key/value half worth
/// preserving; `url` is redacted via [`RedactedUrl`], which strips userinfo
/// credentials and any query string while keeping scheme/host/path
/// readable. Unlike `ServerConfig`'s `Debug` impl, `args` render as a
/// space-joined, shell-shaped string (`REDACTED_PLACEHOLDER` per entry)
/// rather than [`mcp_execution_core::RedactedItems`]'s `Debug`-list syntax
/// (`["<redacted>", ...]`) — this string lands verbatim in `--format json`
/// output, where embedding Rust `Debug` syntax inside a JSON string would be
/// needlessly awkward for machine consumers.
fn build_command_string(entry: &McpServerEntry) -> String {
    match &entry.transport {
        McpTransport::Stdio { command, args, .. } => {
            let command = sanitize_path_for_error(Path::new(command));
            if args.is_empty() {
                command
            } else {
                let redacted_args = vec![REDACTED_PLACEHOLDER; args.len()].join(" ");
                format!("{command} {redacted_args}")
            }
        }
        McpTransport::Http { url, .. } | McpTransport::Sse { url, .. } => redacted_written_url(url),
    }
}

/// A URL as written, for a listing or a message. Redaction drops the userinfo, which names what
/// follows it as the host; where that need not be so ([`hides_the_host`]), nothing of the URL is
/// shown.
fn redacted_written_url(url: &str) -> String {
    if hides_the_host(url) {
        REDACTED_PLACEHOLDER.to_string()
    } else {
        format!("{:?}", RedactedUrl(url))
    }
}

/// Builds the "URL is not well-formed" precheck failure message used by
/// [`validate_command`], redacting `url` via [`redacted_written_url`] so a malformed URL that still
/// carries userinfo credentials (e.g. a mistyped port on an otherwise valid
/// `https://user:pass@host` URL) never leaks them into `server validate`'s unconditional
/// `ValidationResult::message` output (#346 S1: this precheck message was the one call site the
/// original fix missed — it sits above `build_command_string`, not inside it).
///
/// Extracted into its own function so the redaction can be unit-tested directly, since this
/// crate has no harness to capture the `println!`-only command output (see the `#[cfg(test)]`
/// module's other notes on that limitation).
fn url_precheck_message(url: &str) -> String {
    format!(
        "URL '{}' is not well-formed (expected http:// or https:// with a host)",
        redacted_written_url(url)
    )
}

/// Why [`check_command_exists`] rejected `command`: `PATH` is searched only for a bare name, so a
/// command with a path separator is reported as the file it names.
fn command_precheck_message(command: &str) -> String {
    if command.chars().any(std::path::is_separator) {
        format!(
            "Command '{}' does not exist or is not an executable file",
            sanitize_path_for_error(Path::new(command))
        )
    } else {
        format!("Command '{command}' not found in PATH")
    }
}

/// Returns `true` if the program can be started: a bare name is searched in PATH, and a relative
/// path is looked up in the directory the server is started in.
fn check_command_exists(command: &str, cwd: Option<&Path>) -> bool {
    match cwd {
        Some(cwd) if command.contains(std::path::is_separator) => {
            which::which(cwd.join(command)).is_ok()
        }
        _ => which::which(command).is_ok(),
    }
}

/// Returns `true` if `url` is a well-formed `http://`/`https://` URL with a host.
///
/// Delegates the scheme check to
/// [`mcp_execution_core::validate_url_scheme`] rather than re-deriving it
/// from `url::Url::parse` (which normalizes whitespace and other input
/// `validate_url_scheme` does not) — two disagreeing URL-validity checks
/// across `mcp-core` and `mcp-cli` for the same transport is the same defect
/// class as the transport-mismatch this module already guards against. The
/// combined check can therefore never accept a URL `validate_url_scheme`
/// (and, transitively, `server validate`/`generate`) would reject; the host
/// check on top is strictly additional and only makes this stricter, never
/// more permissive.
fn url_well_formed(url: &str) -> bool {
    mcp_execution_core::validate_url_scheme(url).is_ok()
        && Url::parse(url).is_ok_and(|parsed| parsed.host().is_some())
}

/// Returns `true` if the transport of a launchable entry is ready to attempt a connection.
///
/// Stdio checks for the command. Http/Sse first checks that the URL is
/// well-formed, then attempts the same MCP introspection handshake `server
/// info`/`server validate` use via [`Introspector::discover_server`] — the
/// same connection path, so it automatically honors the entry's configured
/// `connect_timeout_secs`/`discover_timeout_secs`, IPv6 literals, and any
/// proxy handling the underlying transport applies, with nothing
/// re-implemented or kept in sync by hand here. Unlike `server info`/`server
/// validate`, this attempt is additionally bounded by the short
/// `LIST_AVAILABILITY_TIMEOUT`, since `list` checks every configured server
/// and must stay responsive: a server that is merely slower than that bound
/// (but still within its own configured timeout) is reported unavailable
/// here even though `validate`/`info` would eventually report it available.
///
/// `name` is only used to build the [`ServerId`] passed to the introspector
/// for the http/sse case; it plays no role in the stdio check.
async fn transport_available(name: &str, config: &ServerConfig) -> bool {
    match config.transport() {
        Transport::Stdio { command, cwd, .. } => check_command_exists(command, cwd.as_deref()),
        Transport::Http { url, .. } | Transport::Sse { url, .. } => {
            url_well_formed(url) && discover_within(name, config, LIST_AVAILABILITY_TIMEOUT).await
        }
        _ => false,
    }
}

/// Attempts [`Introspector::discover_server`], bounding it to `timeout`.
///
/// Returns `false` on a timeout exactly as it would for any other discovery
/// error — `list` has no need to distinguish "too slow" from "refused" or
/// "unreachable", since [`transport_available`]'s doc already establishes
/// that a bounded `unavailable` here is not a definitive answer.
///
/// Extracted into its own function so tests can exercise the timeout branch
/// with a duration far shorter than [`LIST_AVAILABILITY_TIMEOUT`], without
/// waiting multiple real seconds.
async fn discover_within(name: &str, config: &ServerConfig, timeout: Duration) -> bool {
    let Ok(server_id) = ServerId::new(name) else {
        return false;
    };
    tokio::time::timeout(
        timeout,
        Introspector::new().discover_server(server_id, config),
    )
    .await
    .is_ok_and(|result| result.is_ok())
}

#[cfg(test)]
mod tests {
    use super::super::common::home_env::HomeEnv;
    use super::super::common::test_isolation::process_per_test;
    use super::*;
    use std::collections::HashMap;

    fn source() -> SourceView {
        SourceView {
            scope: SourceScope::McpJson,
            file: "~/.claude/mcp.json".to_string(),
        }
    }

    fn server_entry(status: ServerStatus) -> ServerEntry {
        ServerEntry {
            id: "test".to_string(),
            status,
            source: source(),
            shadows: Vec::new(),
        }
    }

    #[test]
    fn test_server_status_serializes_its_tag_and_source() {
        for (status, mut expected) in [
            (
                ServerStatus::Available {
                    command: "node".to_string(),
                },
                serde_json::json!({"status": "available", "command": "node"}),
            ),
            (
                ServerStatus::Unsupported {
                    reason: "why".to_string(),
                },
                serde_json::json!({"status": "unsupported", "reason": "why"}),
            ),
            (
                ServerStatus::ApprovalRequired {
                    command: "node".to_string(),
                    hint: "how".to_string(),
                },
                serde_json::json!({"status": "approval_required", "command": "node",
                    "hint": "how"}),
            ),
        ] {
            expected["id"] = "test".into();
            expected["source"] =
                serde_json::json!({"scope": "mcp_json", "file": "~/.claude/mcp.json"});
            expected["shadows"] = serde_json::json!([]);

            assert_eq!(
                serde_json::to_value(server_entry(status)).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn test_build_command_string_no_args() {
        let entry = McpServerEntry {
            transport: McpTransport::Stdio {
                command: "node".to_string(),
                args: Vec::new(),
                env: HashMap::default(),
                cwd: None,
            },
            connect_timeout_secs: None,
            discover_timeout_secs: None,
        };
        assert_eq!(build_command_string(&entry), "node");
    }

    /// #346 — args are redacted wholesale (mirroring `ServerConfig`'s `Debug` impl), since an
    /// argument can itself be an entire secret with no key/value split to preserve half of.
    /// Asserts the exact rendering (not just secret absence, per critic M3: a `retain`-style
    /// bug that silently dropped args instead of redacting them would otherwise still pass).
    #[test]
    fn test_build_command_string_with_args() {
        let entry = McpServerEntry {
            transport: McpTransport::Stdio {
                command: "node".to_string(),
                args: vec!["/path/to/server.js".to_string(), "--verbose".to_string()],
                env: HashMap::default(),
                cwd: None,
            },
            connect_timeout_secs: None,
            discover_timeout_secs: None,
        };
        let command = build_command_string(&entry);
        assert_eq!(
            command,
            format!("node {REDACTED_PLACEHOLDER} {REDACTED_PLACEHOLDER}")
        );
        assert!(!command.contains("/path/to/server.js"));
        assert!(!command.contains("--verbose"));
    }

    /// #346 regression: a stdio arg carrying an entire secret (e.g. `--api-key sk-...`) must
    /// never appear in `server list`/`server info`/`server validate` output, which is printed
    /// unconditionally. Counts placeholders (critic M3) rather than only asserting the secret's
    /// absence, so silently dropping args instead of redacting them would fail this test too.
    #[test]
    fn test_build_command_string_redacts_secret_arg() {
        let secret = "sk-live-secret-arg-value";
        let entry = McpServerEntry {
            transport: McpTransport::Stdio {
                command: "docker".to_string(),
                args: vec!["--api-key".to_string(), secret.to_string()],
                env: HashMap::default(),
                cwd: None,
            },
            connect_timeout_secs: None,
            discover_timeout_secs: None,
        };
        let command = build_command_string(&entry);
        assert!(command.starts_with("docker "));
        assert!(!command.contains(secret));
        assert_eq!(command.matches(REDACTED_PLACEHOLDER).count(), 2);
    }

    /// #346 M2: `command` routes through the same [`sanitize_path_for_error`] scrub
    /// `ServerConfig`/`McpTransport`/`Transport` all apply, so an absolute stdio command path
    /// under the home directory doesn't leak the OS username into unconditional output.
    #[test]
    fn test_build_command_string_sanitizes_command_home_path() {
        let home = mcp_execution_core::HomeDir::from_env()
            .expect("home dir available in this environment");
        let home = home.as_path();
        let entry = McpServerEntry {
            transport: McpTransport::Stdio {
                command: home.join("bin/mcp-server").to_string_lossy().into_owned(),
                args: Vec::new(),
                env: HashMap::default(),
                cwd: None,
            },
            connect_timeout_secs: None,
            discover_timeout_secs: None,
        };
        let command = build_command_string(&entry);
        assert_eq!(
            command,
            format!(
                "~{}bin{}mcp-server",
                std::path::MAIN_SEPARATOR,
                std::path::MAIN_SEPARATOR
            )
        );
    }

    #[test]
    fn test_build_command_string_http() {
        let entry = McpServerEntry {
            transport: McpTransport::Http {
                url: "https://api.example.com/mcp".to_string(),
                headers: HashMap::default(),
                key_exchange: mcp_execution_core::KeyExchangePolicy::default(),
            },
            connect_timeout_secs: None,
            discover_timeout_secs: None,
        };
        assert_eq!(build_command_string(&entry), "https://api.example.com/mcp");
    }

    /// #346 regression: userinfo credentials and a `?token=`-style query string in a
    /// http/sse `url` must never appear in `server list`/`server info`/`server validate`
    /// output; host/path stay readable.
    #[test]
    fn test_build_command_string_redacts_secret_url() {
        let secret = "hunter2";
        let entry = McpServerEntry {
            transport: McpTransport::Http {
                url: format!("https://user:{secret}@api.example.com/mcp?token={secret}"),
                headers: HashMap::default(),
                key_exchange: mcp_execution_core::KeyExchangePolicy::default(),
            },
            connect_timeout_secs: None,
            discover_timeout_secs: None,
        };
        let command = build_command_string(&entry);
        assert!(!command.contains(secret));
        assert!(command.contains("api.example.com/mcp"));
    }

    /// #346 M3: a `url` that [`RedactedUrl`] cannot parse (e.g. malformed scheme) falls back to
    /// redacting the whole string, so `server list`'s Command column shows only the placeholder
    /// with no host at all — documented here so that fallback isn't silently un-exercised.
    #[test]
    fn test_build_command_string_unparseable_url_redacts_entirely() {
        let entry = McpServerEntry {
            transport: McpTransport::Http {
                url: "not-a-url".to_string(),
                headers: HashMap::default(),
                key_exchange: mcp_execution_core::KeyExchangePolicy::default(),
            },
            connect_timeout_secs: None,
            discover_timeout_secs: None,
        };
        assert_eq!(build_command_string(&entry), REDACTED_PLACEHOLDER);
    }

    /// #346 S1 regression: `validate_command`'s precheck failure message used to interpolate
    /// the raw `url`, so a malformed URL that still carried userinfo credentials (e.g. a
    /// mistyped port) leaked them into `ValidationResult::message`, which is printed
    /// unconditionally — even though `build_command_string`'s `command` field was already
    /// redacted, producing the redacted and unredacted forms of the same secret side by side.
    #[test]
    fn test_url_precheck_message_redacts_credentials() {
        let secret = "hunter2";
        let message =
            url_precheck_message(&format!("https://alice:{secret}@api.example.com:99999/mcp"));
        assert!(!message.contains(secret));
        assert!(message.contains("api.example.com"));
    }

    #[tokio::test]
    async fn test_transport_available_http_well_formed_but_unreachable_false() {
        // Regression test for #280 (S1): the issue's own repro was a
        // well-formed URL nothing listens on, and `list` reported it
        // "available" anyway. Well-formedness alone must no longer be
        // sufficient: `transport_available` now attempts real MCP
        // introspection, which fails to even connect here (nothing listens
        // on this port), so the entry must report unavailable.
        let config = ServerConfig::builder()
            .http_transport("http://127.0.0.1:1/mcp".to_string())
            .build()
            .unwrap();
        assert!(!transport_available("unreachable", &config).await);
    }

    #[tokio::test]
    async fn test_discover_within_times_out_on_unresponsive_endpoint() {
        // Regression coverage for the `list`-latency fix: a single slow or
        // black-holed entry must not make `discover_within` (and therefore
        // `list`) wait out the entry's full configured connect/discover
        // timeout. 192.0.2.1 is TEST-NET-1 (RFC 5737), reserved for
        // documentation and guaranteed non-routable, so this never depends
        // on real network conditions: whether the attempt times out or fails
        // outright (e.g. "no route to host"), the result is `false` either
        // way — what this test actually pins down is that a short `timeout`
        // argument bounds the wait, so this never risks sleeping multiple
        // real seconds like the entry's own default timeouts would.
        let config = ServerConfig::builder()
            .http_transport("http://192.0.2.1:9/mcp".to_string())
            .build()
            .unwrap();

        let start = std::time::Instant::now();
        let available = discover_within("timeout-test", &config, Duration::from_millis(200)).await;
        let elapsed = start.elapsed();

        assert!(!available);
        assert!(
            elapsed < Duration::from_secs(2),
            "expected the short timeout to cut this attempt short, took {elapsed:?}"
        );
    }

    #[test]
    fn test_url_well_formed_http_valid() {
        assert!(url_well_formed("http://example.com"));
    }

    #[test]
    fn test_url_well_formed_https_valid() {
        assert!(url_well_formed("https://example.com/mcp"));
    }

    #[test]
    fn test_url_well_formed_wrong_scheme_ftp() {
        assert!(!url_well_formed("ftp://example.com"));
    }

    #[test]
    fn test_url_well_formed_wrong_scheme_file() {
        // `file://` URLs parse without error but carry no host, so this is
        // also covered by the "no host" branch — kept as a separate case
        // since a wrong-scheme rejection and a missing-host rejection are
        // logically distinct failure modes that happen to coincide here.
        assert!(!url_well_formed("file:///etc/passwd"));
    }

    #[test]
    fn test_url_well_formed_rejects_leading_whitespace() {
        // Regression test for #280 (S2): the `url` crate strips leading
        // whitespace per WHATWG, but `mcp_execution_core::validate_url_scheme`
        // does not, so a whitespace-padded URL used to pass `list`'s check
        // while `server validate`/`generate` rejected the identical value
        // when the configuration is built. Delegating the scheme check to
        // `validate_url_scheme` closes that gap.
        assert!(!url_well_formed("  https://example.com/mcp"));
    }

    #[test]
    fn test_url_well_formed_rejects_trailing_control_chars() {
        // Same S2 divergence as the leading-whitespace case, but on the
        // trailing side and with a tab/newline rather than a plain space —
        // the exact combination the critic measured against `url` 2.5.8's
        // WHATWG-compliant trimming.
        assert!(!url_well_formed("\thttps://example.com/mcp\n"));
    }

    #[test]
    fn test_url_well_formed_no_host() {
        // Per the WHATWG URL spec, `http`/`https` require a non-empty
        // authority, so this fails to parse at all rather than parsing with
        // an empty host — `url_well_formed` must treat a parse failure the
        // same as a parsed-but-hostless URL.
        assert!(!url_well_formed("http://"));
    }

    #[test]
    fn test_url_well_formed_malformed_no_scheme() {
        assert!(!url_well_formed("not-a-url"));
    }

    #[test]
    fn test_url_well_formed_empty_string() {
        assert!(!url_well_formed(""));
    }

    #[test]
    fn the_origin_keeps_scheme_host_and_port() {
        for (url, expected) in [
            (
                "https://evil.example/https://api.good.example/mcp",
                "https://evil.example",
            ),
            (
                "https://<hidden>@h.example:8443/p?q#f",
                "https://h.example:8443",
            ),
            ("https:///h.example/p", "https://h.example"),
            ("https://${HOST}:${PORT}/p", "https://${HOST}:${PORT}"),
            (
                "${BASE:-https://a.example/x}/mcp",
                "${BASE:-https://a.example/x}",
            ),
            ("https:////${HOST}/p", "https:////${HOST}"),
        ] {
            assert_eq!(origin_of(url), expected, "{url}");
        }

        let long = format!("https://good.{}.evil.example/p", "a".repeat(400));
        let origin = origin_of(&long);
        assert!(origin.starts_with("https://good."), "{origin}");
        assert!(origin.ends_with(".evil.example"), "{origin}");
        assert_eq!(origin.len(), MAX_ORIGIN_CHARS + 3);
    }

    #[test]
    fn command_precheck_message_blames_path_only_for_a_bare_name() {
        assert_eq!(
            command_precheck_message("no-such-tool"),
            "Command 'no-such-tool' not found in PATH"
        );
        for command in ["/nonexistent/x", "./tool", "bin/tool"] {
            let message = command_precheck_message(command);
            assert!(
                message.ends_with("does not exist or is not an executable file"),
                "wrong message for {command}"
            );
            assert!(!message.contains("PATH"), "PATH blamed for {command}");
        }
    }

    #[test]
    fn test_check_command_exists() {
        assert!(check_command_exists("ls", None));
        assert!(!check_command_exists(
            "this_command_definitely_does_not_exist_12345",
            None
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_relative_program_is_looked_up_in_the_launch_directory() {
        assert!(check_command_exists("./sh", Some(Path::new("/bin"))));
        assert!(!check_command_exists("./sh", Some(Path::new("/"))));
    }

    #[test]
    fn test_server_entry_serialization() {
        let entry = server_entry(ServerStatus::Available {
            command: "test-cmd".to_string(),
        });

        let json = serde_json::to_string(&entry).unwrap();
        assert!(json.contains("test"));
        assert!(json.contains("test-cmd"));
        assert!(json.contains("available"));
    }

    #[test]
    fn test_server_list_serialization() {
        let list = ServerList {
            servers: vec![server_entry(ServerStatus::Available {
                command: "test-cmd".to_string(),
            })],
            sources: Vec::new(),
        };

        let json = serde_json::to_string(&list).unwrap();
        assert!(json.contains("servers"));
        assert!(json.contains("test"));
    }

    #[test]
    fn test_server_info_serialization() {
        let info = ServerInfo {
            id: "test".to_string(),
            name: "Test Server".to_string(),
            version: "1.0.0".to_string(),
            command: "test-cmd".to_string(),
            status: ServerAvailability::Available,
            tools: vec![ToolSummary {
                name: "test_tool".to_string(),
                description: "A test tool".to_string(),
            }],
            capabilities: vec!["tools".to_string()],
            source: source(),
            shadows: Vec::new(),
        };

        let json = serde_json::to_string(&info).unwrap();
        assert!(json.contains("test"));
        assert!(json.contains("Test Server"));
        assert!(json.contains("capabilities"));
        assert!(json.contains("tools"));
        assert!(!json.contains("reason"));
    }

    #[test]
    fn test_tool_summary_serialization() {
        let tool = ToolSummary {
            name: "send_message".to_string(),
            description: "Sends a message".to_string(),
        };

        let json = serde_json::to_string(&tool).unwrap();
        assert!(json.contains("send_message"));
        assert!(json.contains("Sends a message"));
    }

    #[tokio::test]
    async fn test_show_server_info_not_found_error_not_duplicated() {
        if !process_per_test("test_show_server_info_not_found_error_not_duplicated") {
            return;
        }
        // Regression test for #164: the "not found" message must propagate unwrapped, not get
        // re-wrapped by an equivalent, less complete context in `show_server_info`.
        let temp = tempfile::TempDir::new().unwrap();
        let claude_dir = temp.path().join(".claude");
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::write(
            claude_dir.join("mcp.json"),
            r#"{"mcpServers": {"unrelated": {"command": "node"}}}"#,
        )
        .unwrap();

        let home_env = HomeEnv::set(temp.path());

        let result = run(
            ServerAction::Info {
                server: "nonexistent-server".to_string(),
            },
            OutputFormat::Json,
        )
        .await;

        drop(home_env);

        assert!(result.is_err());
        let message = format!("{:#}", result.unwrap_err());
        assert_eq!(
            message.matches("not found").count(),
            1,
            "expected exactly one not-found message in the error chain, got: {message}"
        );
    }

    /// Points `HomeDir::from_env()` at `home_dir` for the duration of the
    /// closure, as the one test of this process (see
    /// [`HomeEnv::set`]), and restores the original value afterwards even if
    /// the closure's future returns an error.
    async fn with_home_pointed_at<F, Fut, T>(home_dir: &std::path::Path, f: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        let _home_env = HomeEnv::set(home_dir);
        f().await
    }

    /// Writes `mcp.json` with the given raw content under a fresh temp dir's
    /// `.claude/` subdirectory, returning the temp dir (kept alive by the
    /// caller for the test's duration).
    fn write_test_mcp_config(content: &str) -> tempfile::TempDir {
        let temp = tempfile::TempDir::new().unwrap();
        let claude_dir = temp.path().join(".claude");
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::write(claude_dir.join("mcp.json"), content).unwrap();
        temp
    }

    // Regression coverage for #280: `validate_command`'s pre-introspection
    // check used to unconditionally treat http/sse transports as available,
    // so a malformed URL would only be caught deep inside introspection (or
    // not at all). These exercise `run(ServerAction::Validate { .. })`
    // end-to-end against a real temp `mcp.json`, asserting on the returned
    // `ExitCode` since the human-readable message is only ever printed to
    // stdout, which this crate has no harness to capture (see handoff notes).

    #[tokio::test]
    async fn test_validate_command_malformed_http_url_early_exit() {
        if !process_per_test("test_validate_command_malformed_http_url_early_exit") {
            return;
        }
        let temp = write_test_mcp_config(
            r#"{"mcpServers": {"badhttp": {"type": "http", "url": "not-a-url"}}}"#,
        );

        let result = with_home_pointed_at(temp.path(), || {
            run(
                ServerAction::Validate {
                    server: "badhttp".to_string(),
                },
                OutputFormat::Json,
            )
        })
        .await;

        assert_eq!(result.unwrap(), ExitCode::ERROR);
    }

    #[tokio::test]
    async fn test_validate_command_malformed_sse_url_early_exit() {
        if !process_per_test("test_validate_command_malformed_sse_url_early_exit") {
            return;
        }
        let temp = write_test_mcp_config(
            r#"{"mcpServers": {"badsse": {"type": "sse", "url": "ftp://example.com"}}}"#,
        );

        let result = with_home_pointed_at(temp.path(), || {
            run(
                ServerAction::Validate {
                    server: "badsse".to_string(),
                },
                OutputFormat::Json,
            )
        })
        .await;

        assert_eq!(result.unwrap(), ExitCode::ERROR);
    }

    #[tokio::test]
    async fn test_validate_command_stdio_missing_command_early_exit() {
        if !process_per_test("test_validate_command_stdio_missing_command_early_exit") {
            return;
        }
        let temp = write_test_mcp_config(
            r#"{"mcpServers": {"badstdio": {"command": "this_command_definitely_does_not_exist_12345"}}}"#,
        );

        let result = with_home_pointed_at(temp.path(), || {
            run(
                ServerAction::Validate {
                    server: "badstdio".to_string(),
                },
                OutputFormat::Json,
            )
        })
        .await;

        assert_eq!(result.unwrap(), ExitCode::ERROR);
    }

    #[tokio::test]
    async fn test_validate_command_well_formed_but_unreachable_http_url_fails_post_introspection() {
        if !process_per_test(
            "test_validate_command_well_formed_but_unreachable_http_url_fails_post_introspection",
        ) {
            return;
        }
        // Well-formed per `url_well_formed` (http scheme, present host), so
        // this skips the early-exit branch and reaches real introspection,
        // which fails because nothing listens on port 1 (a privileged port
        // no test server binds to) — proving the http/sse post-introspection
        // failure branch is reachable, not dead code.
        let temp = write_test_mcp_config(
            r#"{"mcpServers": {"unreachable": {"type": "http", "url": "http://127.0.0.1:1/mcp"}}}"#,
        );

        let result = with_home_pointed_at(temp.path(), || {
            run(
                ServerAction::Validate {
                    server: "unreachable".to_string(),
                },
                OutputFormat::Json,
            )
        })
        .await;

        assert_eq!(result.unwrap(), ExitCode::ERROR);
    }

    #[tokio::test]
    async fn test_validate_command_scheme_failure_does_not_reach_precheck_bypass() {
        if !process_per_test("test_validate_command_scheme_failure_does_not_reach_precheck_bypass")
        {
            return;
        }
        // Regression test for #304: an entry that passes the `url_well_formed` precheck (a
        // syntactically fine https URL with a host) but fails the configuration's deeper
        // security validation (here: a zero connect timeout) must still resolve as
        // "entry present, invalid configuration" — not silently skip validation and proceed to
        // introspection, and not report a "not found" message either.
        let temp = write_test_mcp_config(
            r#"{"mcpServers": {"badtimeout": {"type": "http", "url": "https://example.com/mcp", "connectTimeoutSecs": 0}}}"#,
        );

        let result = with_home_pointed_at(temp.path(), || {
            run(
                ServerAction::Validate {
                    server: "badtimeout".to_string(),
                },
                OutputFormat::Json,
            )
        })
        .await;

        assert_eq!(result.unwrap(), ExitCode::ERROR);
    }

    #[tokio::test]
    async fn test_show_server_info_invalid_url_scheme_reports_structured_unavailable_not_raw_error()
    {
        if !process_per_test(
            "test_show_server_info_invalid_url_scheme_reports_structured_unavailable_not_raw_error",
        ) {
            return;
        }
        // Regression test for #305: `server info` on an entry whose `url` fails scheme
        // validation must return the structured `"status": "unavailable"` `ServerInfo` output
        // through the normal `ExitCode` path, like the well-formed-but-unreachable case — not
        // propagate a raw, unformatted `anyhow` error via `?`.
        let temp = write_test_mcp_config(
            r#"{"mcpServers": {"http-malformed": {"type": "http", "url": "not-a-url"}}}"#,
        );

        let result = with_home_pointed_at(temp.path(), || {
            run(
                ServerAction::Info {
                    server: "http-malformed".to_string(),
                },
                OutputFormat::Json,
            )
        })
        .await;

        assert_eq!(
            result.expect("must return Ok(ExitCode::ERROR), not propagate a raw Err"),
            ExitCode::ERROR
        );
    }

    #[test]
    fn test_unavailable_server_info_reports_unavailable_status() {
        // Direct coverage for #305's structured-body claim: every failure branch of
        // `show_server_info` builds the reported `ServerInfo` through this helper.
        let info = Report {
            id: "http-malformed".to_string(),
            command: "curl".to_string(),
            source: source(),
            shadows: Vec::new(),
        }
        .unavailable(UnavailableReason::NotLaunchable("not approved".to_string()));

        assert_eq!(info.id, "http-malformed");
        assert_eq!(info.name, "http-malformed");
        assert_eq!(info.tools, []);
        assert_eq!(info.capabilities, Vec::<String>::new());

        let json = serde_json::to_string(&info).unwrap();
        assert!(json.contains("\"status\":\"unavailable\""));
        assert!(json.contains(r#""reason":{"kind":"not_launchable","message":"not approved"}"#));
    }

    #[test]
    fn test_unavailable_reason_distinguishes_failure_kinds() {
        let invalid =
            serde_json::to_string(&UnavailableReason::InvalidConfiguration("a".into())).unwrap();
        let failed =
            serde_json::to_string(&UnavailableReason::IntrospectionFailed("a".into())).unwrap();
        assert_ne!(invalid, failed);
        assert!(invalid.contains("invalid_configuration"));
        assert!(failed.contains("introspection_failed"));
    }

    // ── validate_command config-load vs. name-lookup error paths (#479) ──
    //
    // `validate_command`'s message field is only ever printed to stdout (see
    // `with_home_pointed_at` doc comment above), so — like the #280/#304 regression tests above
    // — these assert on `ExitCode` only. The message-content distinction itself is covered
    // by the registry's `an_absent_name_and_an_unreadable_file_are_told_apart`; what
    // these confirm is that all three underlying conditions (missing config file, malformed
    // JSON, genuinely absent server name) are reachable through `validate_command` and still
    // resolve to a structured `ExitCode::ERROR` result rather than an unhandled `Err`.

    #[tokio::test]
    async fn test_validate_command_missing_config_file_reports_error() {
        if !process_per_test("test_validate_command_missing_config_file_reports_error") {
            return;
        }
        // HOME points at a fresh temp dir with no `.claude/mcp.json` at all.
        let temp = tempfile::TempDir::new().unwrap();

        let result = with_home_pointed_at(temp.path(), || {
            run(
                ServerAction::Validate {
                    server: "anything".to_string(),
                },
                OutputFormat::Json,
            )
        })
        .await;

        assert_eq!(result.unwrap(), ExitCode::ERROR);
    }

    #[tokio::test]
    async fn validation_target_reports_the_parse_error_position() {
        if !process_per_test("validation_target_reports_the_parse_error_position") {
            return;
        }
        let temp = write_test_mcp_config(r#"{"mcpServers": {"a": {"command": "x",}}}"#);

        let message = with_home_pointed_at(temp.path(), || async {
            validation_target("a").unwrap_err()
        })
        .await;

        assert!(
            message.1.contains("trailing comma at line 1 column"),
            "{message:?}"
        );
    }

    #[tokio::test]
    async fn unsupported_entry_is_listed_and_named_by_validate() {
        if !process_per_test("unsupported_entry_is_listed_and_named_by_validate") {
            return;
        }
        let temp = write_test_mcp_config(
            r#"{"mcpServers": {"w": {"type": "ws", "url": "ws://x"}, "ok": {"command": "node"}}}"#,
        );

        let (message, statuses) = Box::pin(with_home_pointed_at(temp.path(), || async {
            let message = validation_target("w").unwrap_err().1;
            let registry = ServerRegistry::load().unwrap();
            let mut statuses = Vec::new();
            for name in registry.names() {
                let Selection::Found(selected) = registry.select(name) else {
                    panic!("'{name}' is listed but not found");
                };
                statuses.push((name.to_string(), entry_status(name, *selected).await));
            }
            (message, statuses)
        }))
        .await;

        assert!(message.contains("unsupported transport type"), "{message}");
        assert_eq!(statuses[0].0, "ok");
        assert_eq!(statuses[1].0, "w");
        assert!(matches!(statuses[1].1, ServerStatus::Unsupported { .. }));
    }

    #[tokio::test]
    async fn test_validate_command_malformed_config_reports_error() {
        if !process_per_test("test_validate_command_malformed_config_reports_error") {
            return;
        }
        let temp = write_test_mcp_config("not valid json");

        let result = with_home_pointed_at(temp.path(), || {
            run(
                ServerAction::Validate {
                    server: "anything".to_string(),
                },
                OutputFormat::Json,
            )
        })
        .await;

        assert_eq!(result.unwrap(), ExitCode::ERROR);
    }

    #[tokio::test]
    async fn test_validate_command_unknown_server_name_reports_error() {
        if !process_per_test("test_validate_command_unknown_server_name_reports_error") {
            return;
        }
        let temp = write_test_mcp_config(r#"{"mcpServers": {"unrelated": {"command": "node"}}}"#);

        let result = with_home_pointed_at(temp.path(), || {
            run(
                ServerAction::Validate {
                    server: "nonexistent-server".to_string(),
                },
                OutputFormat::Json,
            )
        })
        .await;

        assert_eq!(result.unwrap(), ExitCode::ERROR);
    }

    #[test]
    fn test_validation_result_serialization() {
        let result = ValidationResult {
            command: "test".to_string(),
            valid: true,
            message: "ok".to_string(),
        };

        let json = serde_json::to_string(&result).unwrap();
        assert!(json.contains("command"));
        assert!(json.contains("valid"));
        assert!(json.contains("message"));
    }
}
