//! Common utilities shared across CLI commands.
//!
//! Provides shared functionality for building server configurations from CLI arguments
//! and loading MCP server definitions from `~/.claude/mcp.json`.

use crate::formatters::escape_error_text;
use anyhow::{Context, Result, anyhow};
use mcp_execution_core::helper_protocol::RUN_MARKER_ENV;
use mcp_execution_core::metadata::{
    METADATA_FILE_NAME, MetadataReadError, ServerMetadata, read_server_metadata,
    read_server_metadata_async,
};
use mcp_execution_core::provenance::DefinitionFingerprint;
use mcp_execution_core::{
    Error as CoreError, HomeDir, KeyExchangePolicy, REDACTED_PLACEHOLDER, RedactedItems,
    RedactedMapValues, RedactedUrl, ServerConfig, ServerConfigBuilder, ServerId, ServerIdSlugError,
    ServerSlug, sanitize_path_for_error,
};
pub use mcp_execution_core::{ServersDir, SkillsDir};
use mcp_execution_skill::MAX_SERVER_ID_LENGTH;
use serde::Deserialize;
use serde_json::Value;
use serde_json::error::Category;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::Duration;
use tracing::{debug, warn};
use url::Url;

/// Fallback slug used when a URL sanitizes down to nothing (e.g. no host).
const FALLBACK_SERVER_ID_SLUG: &str = "http-server";

/// MCP configuration file structure (`~/.claude/mcp.json`).
///
/// The `mcp_servers` field defaults to an empty map so that an absent file or
/// a file containing only `{}` does not produce a deserialization error.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpConfig {
    /// Map of server name → server configuration entry, ordered by name.
    #[serde(default, deserialize_with = "deserialize_entries")]
    pub mcp_servers: BTreeMap<String, ConfigEntry>,
}

/// One `mcp.json` entry: usable, or the reason this tool cannot use it.
///
/// The file is shared with other MCP clients, so an unsupported entry must not
/// make the other entries unusable.
pub type ConfigEntry = std::result::Result<McpServerEntry, UnsupportedEntry>;

/// Why an `mcp.json` entry cannot be used by this tool.
///
/// No variant holds a value from the entry other than a short transport name or
/// a known field name, so it is safe to print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsupportedEntry {
    /// The entry is not a JSON object.
    NotAnObject,
    /// `type` is not `stdio`, `http` or `sse`; holds it when it is a short identifier.
    Transport(Option<String>),
    /// A known field holds a value of the wrong JSON type.
    MistypedField(Option<String>),
    /// The fields do not form a valid transport.
    InvalidShape(String),
}

impl fmt::Display for UnsupportedEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAnObject => f.write_str("entry is not a JSON object"),
            Self::Transport(Some(tag)) => write!(f, "unsupported transport type \"{tag}\""),
            Self::Transport(None) => f.write_str("unsupported transport type"),
            Self::MistypedField(Some(field)) => {
                write!(f, "field \"{field}\" has a value of the wrong type")
            }
            Self::MistypedField(None) => f.write_str("a field has a value of the wrong type"),
            Self::InvalidShape(message) => f.write_str(message),
        }
    }
}

fn deserialize_entries<'de, D>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, ConfigEntry>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let entries = BTreeMap::<String, Value>::deserialize(deserializer)?;
    Ok(entries
        .into_iter()
        .map(|(name, value)| (name, parse_entry(&value)))
        .collect())
}

/// Parses one entry without ever repeating its values: serde's own type errors quote them.
fn parse_entry(value: &Value) -> ConfigEntry {
    let Some(fields) = value.as_object() else {
        return Err(UnsupportedEntry::NotAnObject);
    };
    if let Some(tag) = fields.get("type")
        && Option::<TransportTag>::deserialize(tag).is_err()
    {
        let printable = tag.as_str().filter(|tag| {
            tag.len() <= 32
                && tag
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        });
        return Err(UnsupportedEntry::Transport(printable.map(str::to_string)));
    }
    let raw = RawMcpServerEntry::deserialize(value)
        .map_err(|_| UnsupportedEntry::MistypedField(mistyped_field(fields)))?;
    McpServerEntry::try_from(raw).map_err(UnsupportedEntry::InvalidShape)
}

/// Finds the field that fails on its own. Unknown fields accept any value, so
/// only a known field name can be returned.
fn mistyped_field(fields: &serde_json::Map<String, Value>) -> Option<String> {
    fields.iter().find_map(|(key, value)| {
        let single = Value::Object(std::iter::once((key.clone(), value.clone())).collect());
        RawMcpServerEntry::deserialize(&single)
            .is_err()
            .then(|| key.clone())
    })
}

/// Canonical in-crate representation of an MCP server's transport.
///
/// This is the single source of truth for "stdio vs http vs sse", shared by
/// both the `mcp.json` config path ([`McpServerEntry`]) and the CLI-flag path
/// ([`TransportArgs`] converts into this via `TryFrom`).
#[derive(Clone)]
pub enum McpTransport {
    /// Stdio transport: spawn a subprocess and speak MCP over stdin/stdout.
    Stdio {
        /// Command to execute (binary name or absolute path).
        command: String,
        /// Arguments to pass to the command.
        args: Vec<String>,
        /// Environment variables for the server process.
        env: HashMap<String, String>,
        /// Working directory for the server process.
        cwd: Option<PathBuf>,
    },
    /// Streamable HTTP transport.
    Http {
        /// Server endpoint URL.
        url: String,
        /// HTTP headers sent with every request (e.g. `Authorization`).
        headers: HashMap<String, String>,
        /// Which TLS key exchange the connection accepts.
        key_exchange: KeyExchangePolicy,
    },
    /// Server-Sent Events transport.
    Sse {
        /// Server endpoint URL.
        url: String,
        /// HTTP headers sent with every request (e.g. `Authorization`).
        headers: HashMap<String, String>,
        /// Which TLS key exchange the connection accepts.
        key_exchange: KeyExchangePolicy,
    },
}

impl fmt::Debug for McpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stdio {
                command,
                args,
                env,
                cwd,
            } => f
                .debug_struct("Stdio")
                .field("command", &sanitize_path_for_error(Path::new(command)))
                .field("args", &RedactedItems(args))
                .field("env", &RedactedMapValues(env))
                .field("cwd", &cwd.as_deref().map(sanitize_path_for_error))
                .finish(),
            Self::Http {
                url,
                headers,
                key_exchange,
            } => f
                .debug_struct("Http")
                .field("url", &RedactedUrl(url))
                .field("headers", &RedactedMapValues(headers))
                .field("key_exchange", key_exchange)
                .finish(),
            Self::Sse {
                url,
                headers,
                key_exchange,
            } => f
                .debug_struct("Sse")
                .field("url", &RedactedUrl(url))
                .field("headers", &RedactedMapValues(headers))
                .field("key_exchange", key_exchange)
                .finish(),
        }
    }
}

/// Individual MCP server configuration entry from `mcp.json`.
#[derive(Debug, Clone)]
pub struct McpServerEntry {
    /// The server's transport and its transport-specific settings.
    pub transport: McpTransport,
    /// Connection (handshake) timeout in seconds, overriding the 30-second
    /// default when set. JSON key: `connectTimeoutSecs`.
    pub connect_timeout_secs: Option<u64>,
    /// Tool discovery timeout in seconds, overriding the 30-second default
    /// when set. JSON key: `discoverTimeoutSecs`.
    pub discover_timeout_secs: Option<u64>,
}

/// Discriminant for the optional `"type"` field in an `mcp.json` server entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum TransportTag {
    Stdio,
    Http,
    Sse,
}

impl TransportTag {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
            Self::Sse => "sse",
        }
    }
}

/// The policy that `--require-post-quantum` and the `requirePostQuantum` key stand for.
#[must_use]
pub const fn key_exchange_policy(require_post_quantum: bool) -> KeyExchangePolicy {
    if require_post_quantum {
        KeyExchangePolicy::RequireHybrid
    } else {
        KeyExchangePolicy::PreferHybrid
    }
}

/// Whether `key` spells `requirePostQuantum` differently in case, `_` or `-` only.
fn misspells_require_post_quantum(key: &str) -> bool {
    key.chars()
        .filter(|c| !matches!(c, '_' | '-'))
        .map(|c| c.to_ascii_lowercase())
        .eq("requirepostquantum".chars())
}

/// Flat, all-optional serde landing zone for a raw `mcp.json` server entry.
///
/// Every field is optional so that stdio, http, and sse shapes can share one
/// deserialization pass; `parse_entry` converts this into a [`McpServerEntry`]
/// via `TryFrom` and raises precise, field-naming errors for
/// cross-field violations that a derived `Deserialize` can't express (e.g.
/// "http entries must not set `command`"). Unknown keys land in `extra`
/// rather than hard-failing, since `~/.claude/mcp.json` is shared with other
/// MCP clients that store keys this project doesn't model (`disabled`,
/// `alwaysAllow`, ...).
///
/// This is a raw landing zone for the same `mcp.json` data [`McpTransport`]
/// carries, so its hand-written [`Debug`] impl applies the identical
/// redaction: `command`/`cwd` sanitized, `args` redacted wholesale, `url`
/// stripped of userinfo/query, `env`/`headers` values redacted (keys kept),
/// and `extra` values redacted (keys kept) since they are arbitrary JSON
/// this project has not validated.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", rename = "McpServerEntry")]
struct RawMcpServerEntry {
    #[serde(rename = "type")]
    transport_type: Option<TransportTag>,
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: HashMap<String, String>,
    cwd: Option<String>,
    url: Option<String>,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default)]
    require_post_quantum: bool,
    connect_timeout_secs: Option<u64>,
    discover_timeout_secs: Option<u64>,
    #[serde(flatten)]
    extra: HashMap<String, Value>,
}

/// Debug-formats an `extra`-style unknown-fields map with keys visible and
/// every value replaced by [`REDACTED_PLACEHOLDER`].
///
/// `extra` holds arbitrary JSON from a shared `mcp.json` this project
/// doesn't validate — treated as secret-shaped for the same reason
/// [`RedactedMapValues`] treats `env`/`headers` values that way.
struct RedactedExtra<'a>(&'a HashMap<String, Value>);

impl fmt::Debug for RedactedExtra<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.0.keys().map(|key| (key, REDACTED_PLACEHOLDER)))
            .finish()
    }
}

impl fmt::Debug for RawMcpServerEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawMcpServerEntry")
            .field("transport_type", &self.transport_type)
            .field(
                "command",
                &self
                    .command
                    .as_deref()
                    .map(|command| sanitize_path_for_error(Path::new(command))),
            )
            .field("args", &RedactedItems(&self.args))
            .field("env", &RedactedMapValues(&self.env))
            .field(
                "cwd",
                &self
                    .cwd
                    .as_deref()
                    .map(|cwd| sanitize_path_for_error(Path::new(cwd))),
            )
            .field("url", &self.url.as_deref().map(RedactedUrl))
            .field("headers", &RedactedMapValues(&self.headers))
            .field("require_post_quantum", &self.require_post_quantum)
            .field("connect_timeout_secs", &self.connect_timeout_secs)
            .field("discover_timeout_secs", &self.discover_timeout_secs)
            .field("extra", &RedactedExtra(&self.extra))
            .finish()
    }
}

/// Resolves the `url`/`command` pair for an http-like (`http` or `sse`)
/// transport tag, rejecting a `command` field and requiring `url`.
fn http_like_transport(
    tag_name: &str,
    command: Option<&str>,
    url: Option<String>,
    headers: HashMap<String, String>,
) -> Result<(String, HashMap<String, String>), String> {
    if command.is_some() {
        return Err(format!("{tag_name} server entry must not set \"command\""));
    }
    let url = url.ok_or_else(|| format!("{tag_name} server entry requires \"url\""))?;
    Ok((url, headers))
}

impl TryFrom<RawMcpServerEntry> for McpServerEntry {
    type Error = String;

    fn try_from(raw: RawMcpServerEntry) -> Result<Self, Self::Error> {
        // Ignoring it, as other unknown keys are, would silently allow a classical key exchange.
        if raw
            .extra
            .keys()
            .any(|key| misspells_require_post_quantum(key))
        {
            return Err(
                "server entry misspells \"requirePostQuantum\" (check case, \"_\" and \"-\")"
                    .to_string(),
            );
        }
        if !raw.extra.is_empty() {
            let mut keys: Vec<&str> = raw.extra.keys().map(String::as_str).collect();
            keys.sort_unstable();
            warn!(
                "mcp.json server entry has unrecognized field(s), ignoring: {}",
                keys.join(", ")
            );
        }

        let tag = match raw.transport_type {
            Some(tag) => tag,
            None if raw.command.is_some() => TransportTag::Stdio,
            None if raw.url.is_some() => TransportTag::Http,
            None => {
                return Err(
                    "server entry must set either \"command\" (stdio) or \"type\" and \"url\" \
                     (http/sse)"
                        .to_string(),
                );
            }
        };

        let transport = match tag {
            TransportTag::Stdio => {
                if raw.url.is_some() {
                    return Err("stdio server entry must not set \"url\"".to_string());
                }
                if raw.require_post_quantum {
                    return Err(
                        "stdio server entry must not set \"requirePostQuantum\"".to_string()
                    );
                }
                let command = raw
                    .command
                    .ok_or_else(|| "stdio server entry requires \"command\"".to_string())?;
                McpTransport::Stdio {
                    command,
                    args: raw.args,
                    env: raw.env,
                    cwd: raw.cwd.map(PathBuf::from),
                }
            }
            TransportTag::Http => {
                let (url, headers) = http_like_transport(
                    tag.as_str(),
                    raw.command.as_deref(),
                    raw.url,
                    raw.headers,
                )?;
                McpTransport::Http {
                    url,
                    headers,
                    key_exchange: key_exchange_policy(raw.require_post_quantum),
                }
            }
            TransportTag::Sse => {
                let (url, headers) = http_like_transport(
                    tag.as_str(),
                    raw.command.as_deref(),
                    raw.url,
                    raw.headers,
                )?;
                McpTransport::Sse {
                    url,
                    headers,
                    key_exchange: key_exchange_policy(raw.require_post_quantum),
                }
            }
        };

        Ok(Self {
            transport,
            connect_timeout_secs: raw.connect_timeout_secs,
            discover_timeout_secs: raw.discover_timeout_secs,
        })
    }
}

/// serde's type errors quote values from the file, so those report only the position; its
/// syntax errors are fixed strings.
fn parse_error(error: serde_json::Error) -> anyhow::Error {
    let cause = if error.classify() == Category::Data {
        anyhow!(
            "unexpected value type at line {} column {}",
            error.line(),
            error.column()
        )
    } else {
        anyhow::Error::new(error)
    };
    cause.context("failed to parse MCP config JSON")
}

/// One command can load `mcp.json` more than once.
static WARN_UNSUPPORTED: Once = Once::new();

/// Loads MCP configuration from the given path.
///
/// This is the primary, testable entry point. [`load_mcp_config`] is a thin
/// wrapper that resolves the default `~/.claude/mcp.json` location.
///
/// # Errors
///
/// Returns an error if the file cannot be read or the JSON is malformed. An
/// unsupported entry is not an error: it is kept as [`ConfigEntry`]'s `Err` case and
/// logged by the first load of the process.
fn load_mcp_config_from(path: &Path) -> Result<McpConfig> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read MCP config from {}", path.display()))?;

    let config: McpConfig = serde_json::from_str(&content).map_err(parse_error)?;
    WARN_UNSUPPORTED.call_once(|| {
        for (name, entry) in &config.mcp_servers {
            if let Err(reason) = entry {
                warn!(
                    "skipping unsupported server '{}' in mcp.json: {reason}",
                    escape_error_text(name)
                );
            }
        }
    });
    Ok(config)
}

/// Loads MCP configuration from `~/.claude/mcp.json`.
///
/// Delegates to [`load_mcp_config_from`] after resolving the default path.
///
/// `pub(crate)` (rather than private) so callers that must distinguish "config file itself is
/// missing/malformed" from "the config loaded but doesn't have this server" — `server
/// validate` (#479) — can call this and [`lookup_server_entry`] separately instead of treating
/// both failure modes as the same generic error the way [`get_mcp_server_entry`] does.
///
/// # Errors
///
/// Returns an error if the home directory cannot be determined, the file
/// cannot be read, or the JSON is malformed.
pub fn load_mcp_config() -> Result<McpConfig> {
    load_mcp_config_from(&mcp_config_path()?)
}

/// Path of `~/.claude/mcp.json`, the one place every command looks for the MCP configuration.
///
/// # Errors
///
/// Returns an error if the home directory is unknown or relative.
pub fn mcp_config_path() -> Result<PathBuf> {
    Ok(HomeDir::from_env()?
        .as_path()
        .join(".claude")
        .join("mcp.json"))
}

/// Whether there is a file at the `mcp.json` path `path`.
///
/// Only a missing file counts as absent: a path that cannot be inspected is not an empty
/// configuration (#819).
///
/// # Errors
///
/// Returns an error naming `path` if it cannot be inspected.
pub fn mcp_config_exists(path: &Path) -> Result<bool> {
    path.try_exists()
        .with_context(|| format!("failed to read MCP config from {}", path.display()))
}

/// Lists all servers defined in the given `mcp.json` file, ordered by name.
///
/// Returns an empty list when the file does not exist — the primary testable
/// entry point for the "fresh machine" code path (no config file yet).
///
/// # Errors
///
/// Returns an error if the path cannot be inspected, or the file cannot be read or parsed.
fn list_mcp_servers_from(path: &Path) -> Result<Vec<(String, ConfigEntry)>> {
    if !mcp_config_exists(path)? {
        return Ok(Vec::new());
    }
    let config = load_mcp_config_from(path)?;
    Ok(config.mcp_servers.into_iter().collect())
}

/// Lists all servers defined in `~/.claude/mcp.json`.
///
/// Returns an empty list when the config file does not exist so that
/// `server list` shows a clear empty result rather than hard-failing.
///
/// Delegates to [`list_mcp_servers_from`] after resolving the default path.
///
/// Callers may print an entry's `transport` field directly:
/// [`McpTransport`]'s `Debug` impl redacts `headers`/`env` values (keeping
/// keys), so doing so can never leak a secret read from `mcp.json`.
///
/// # Errors
///
/// Returns an error if the home directory cannot be determined, or the config
/// file exists but cannot be read or parsed.
pub fn list_mcp_servers() -> Result<Vec<(String, ConfigEntry)>> {
    list_mcp_servers_from(&mcp_config_path()?)
}

/// Retrieves a named server from `~/.claude/mcp.json`.
///
/// # Arguments
///
/// * `name` - Server name as defined under `mcpServers` in `mcp.json`
///
/// # Returns
///
/// A tuple of `(ServerId, ServerConfig, McpServerEntry)`:
/// - [`ServerId`] — typed server identifier
/// - [`ServerConfig`] — ready-to-use connection config for `Introspector`
/// - [`McpServerEntry`] — raw entry for display purposes
///
/// # Errors
///
/// Returns an error if the config file is missing, malformed, the named
/// server is not present, or the entry fails [`build_core_config`]'s
/// security validation. Callers that must distinguish "entry absent" from
/// "entry present but invalid" (e.g. to route the latter through a
/// format-aware error path instead of a raw `Err`) should call
/// [`get_mcp_server_entry`] and [`build_core_config`] separately instead.
///
/// Deliberately does *not* validate `name` against
/// [`validate_server_id`](mcp_execution_skill::validate_server_id): this
/// function is shared by `introspect` and `server list`/`server show`, which
/// have no need for `name` to be a filesystem-safe slug — only `generate`
/// turns it into a directory name, so that check lives at `generate`'s own
/// sink (`resolve_server_dir_name`) instead. Enforcing the stricter
/// `[a-z0-9-]` charset here would hard-fail `introspect --from-config` for
/// entirely legitimate `mcp.json` keys that aren't already in that charset
/// (e.g. `claude_ai_Gmail`). [`ServerId::new`]'s own baseline invariants
/// (non-empty, no `..`/path separator, and — since issue #433 — every
/// character UTS #39 `Identifier_Status=Allowed`) still apply
/// unconditionally, since they're enforced at construction rather than
/// being opt-in. An `mcp.json` key containing a character outside that
/// Unicode-identifier-safe set (e.g. a space) is no longer usable as a
/// `ServerId` at all, and this function surfaces that as an ordinary
/// `ServerId::new` error rather than a silent pass-through.
pub fn get_mcp_server(name: &str) -> Result<(ServerId, ServerConfig, McpServerEntry)> {
    let (server_id, entry) = get_mcp_server_entry(name)?;
    let server_config = build_core_config(&entry)?;
    Ok((server_id, server_config, entry))
}

/// Looks up a named server's raw [`McpServerEntry`] in `~/.claude/mcp.json`, without running
/// `build_core_config`'s security validation.
///
/// Split out from `get_mcp_server` so callers whose own error handling depends on knowing
/// whether the entry is present at all — regardless of whether it would later pass validation —
/// can perform that check first. `server info`/`server validate` need this: previously, calling
/// `get_mcp_server` made an entry present but failing URL-scheme (or other) validation
/// indistinguishable from an entry that does not exist at all, since both surfaced through the
/// same `with_context` "not found" wrapping.
///
/// # Errors
///
/// Returns an error if the config file is missing or malformed, or the named server is not
/// present.
pub fn get_mcp_server_entry(name: &str) -> Result<(ServerId, McpServerEntry)> {
    let config = load_mcp_config()?;
    lookup_server_entry(&config, name)
}

/// Looks up `name` within an already-loaded [`McpConfig`], returning its [`ServerId`] and entry.
///
/// Split out from [`get_mcp_server_entry`] so callers that need "config file itself is
/// missing/malformed" and "the config loaded but doesn't have this server" to produce distinct
/// messages — `server validate` (#479) — can call [`load_mcp_config`] and this function
/// separately instead of collapsing both failure modes into one generic error.
///
/// # Errors
///
/// Returns an error if the named server is not present in `config`, its entry is unsupported, or
/// its name is not a valid [`ServerId`].
pub fn lookup_server_entry(config: &McpConfig, name: &str) -> Result<(ServerId, McpServerEntry)> {
    let entry = config
        .mcp_servers
        .get(name)
        .with_context(|| {
            format!(
                "server '{name}' not found in ~/.claude/mcp.json\n\
                 Hint: ensure the server is defined in ~/.claude/mcp.json under \"mcpServers\""
            )
        })?
        .clone()
        .map_err(|reason| {
            anyhow::anyhow!("server '{name}' in ~/.claude/mcp.json is not supported: {reason}")
        })?;

    let server_id = ServerId::new(name).with_context(|| {
        format!("server '{name}' in ~/.claude/mcp.json is not a valid server id")
    })?;
    Ok((server_id, entry))
}

/// Loads server configuration from `~/.claude/mcp.json` by server name.
///
/// Convenience wrapper around the crate-internal server lookup that drops
/// the raw entry.
///
/// # Arguments
///
/// * `name` - Server name from `mcp.json` (e.g., `"github"`)
///
/// # Errors
///
/// Returns an error if the config file is missing, malformed, or the server
/// name is not present.
pub fn load_server_from_config(name: &str) -> Result<(ServerId, ServerConfig)> {
    let (id, config, _) = get_mcp_server(name)?;
    Ok((id, config))
}

/// Applies transport-specific settings onto a fresh [`ServerConfig`] builder.
///
/// The single place where [`ServerConfig::builder()`] is invoked; both the
/// `mcp.json` path ([`build_core_config`]) and the CLI-flag path
/// ([`build_server_config`]) funnel through this.
fn builder_for_transport(transport: McpTransport) -> ServerConfigBuilder {
    match transport {
        McpTransport::Stdio {
            command,
            args,
            env,
            cwd,
        } => {
            let mut builder = ServerConfig::builder().command(command);
            if !args.is_empty() {
                builder = builder.args(args);
            }
            for (key, value) in env {
                builder = builder.env(key, value);
            }
            if let Some(dir) = cwd {
                builder = builder.cwd(dir);
            }
            builder
        }
        McpTransport::Http {
            url,
            headers,
            key_exchange,
        } => {
            let mut builder = ServerConfig::builder()
                .http_transport(url)
                .key_exchange(key_exchange);
            for (key, value) in headers {
                builder = builder.header(key, value);
            }
            builder
        }
        McpTransport::Sse {
            url,
            headers,
            key_exchange,
        } => {
            let mut builder = ServerConfig::builder()
                .sse_transport(url)
                .key_exchange(key_exchange);
            for (key, value) in headers {
                builder = builder.header(key, value);
            }
            builder
        }
    }
}

/// Builds a core [`ServerConfig`] from an [`McpServerEntry`].
///
/// `pub(crate)` rather than private: `commands::server`'s `list_servers` also
/// needs it, to build the same `(ServerId, ServerConfig)` pair
/// [`get_mcp_server`] builds internally, without re-reading `mcp.json` for
/// every entry it already has in hand.
///
/// # Errors
///
/// Returns an error if the entry fails [`ServerConfigBuilder::build`]'s
/// security validation (e.g. a shell metacharacter or forbidden environment
/// variable in a hand-edited `mcp.json`).
pub fn build_core_config(entry: &McpServerEntry) -> Result<ServerConfig> {
    let mut builder = builder_for_transport(entry.transport.clone());

    if let Some(secs) = entry.connect_timeout_secs {
        builder = builder.connect_timeout(Duration::from_secs(secs));
    }

    if let Some(secs) = entry.discover_timeout_secs {
        builder = builder.discover_timeout(Duration::from_secs(secs));
    }

    Ok(builder.build()?)
}

/// Parses repeated `--env`/`--header` arguments, refusing a name given twice.
///
/// The error names neither the key nor the value, since either may be a secret.
fn parse_key_values(items: &[String], kind: &str) -> Result<HashMap<String, String>> {
    let mut pairs = HashMap::with_capacity(items.len());
    for item in items {
        let (key, value) = parse_key_value(item, kind)?;
        if pairs.insert(key, value).is_some() {
            return Err(CoreError::InvalidArgument(format!(
                "duplicate {kind} name: each name may be given only once"
            ))
            .into());
        }
    }
    Ok(pairs)
}

/// Parses a single `KEY=VALUE` CLI argument (used for `--env` and `--header`).
///
/// Security: `s` routinely carries secrets (tokens, API keys) in the value
/// portion, so it must never be echoed into an error message verbatim —
/// mirrors the discipline in `mcp_execution_core::command::validate_header_value_string`.
/// Every error here is a `CoreError::InvalidArgument` (rather than a bare
/// anyhow string) so it classifies as `ExitCode::INVALID_INPUT` downstream
/// in `runner::classify_exit_code`.
fn parse_key_value(s: &str, kind: &str) -> Result<(String, String)> {
    // No `=` at all: the whole string could itself be the secret with no
    // discernible key, so it is never echoed, not even its length (which
    // would narrow the secret's type/format for free in CI logs).
    let Some((key, value)) = s.split_once('=') else {
        return Err(CoreError::InvalidArgument(format!(
            "invalid {kind} format: no '=' separator found (expected KEY=VALUE)"
        ))
        .into());
    };
    if key.is_empty() {
        return Err(CoreError::InvalidArgument(format!(
            "invalid {kind} format: key cannot be empty (expected KEY=VALUE)"
        ))
        .into());
    }
    // A real header/env key never legitimately contains whitespace, `:`, or
    // control characters. Their presence is the signature of the `=` having
    // matched somewhere inside the value instead of acting as the separator
    // — e.g. a header written `Name: Value` by mistake, where the value
    // happens to contain `=` (base64 padding, a JWT). Reject without echoing
    // `key`, since in that scenario it *is* the secret.
    if key
        .chars()
        .any(|c| c.is_whitespace() || c == ':' || c.is_control())
    {
        return Err(CoreError::InvalidArgument(format!(
            "invalid {kind} format: text before '=' contains characters that are never valid \
             in a key, suggesting '=' matched inside a value rather than as the separator; \
             refusing to echo it since it may contain a secret (expected KEY=VALUE)"
        ))
        .into());
    }
    Ok((key.to_string(), value.to_string()))
}

/// CLI-flag mirror of [`McpTransport`], holding the raw, unvalidated
/// `Option`/`Vec<String>` values clap hands back.
///
/// Every variant is a legal state by construction — there is no all-`None`
/// or "both http and sse" shape to represent, unlike the flat flag surface
/// this type is built from. In the real CLI path, values come from
/// [`TryFrom<ServerFlags> for ServerSource`](crate::cli::ServerFlags), the
/// single place "exactly one transport selected" is enforced (backed by
/// clap's `server_source` argument group at parse time); since this type and
/// its fields are `pub`, a direct caller can also construct one by hand
/// (e.g. as a library), which is exactly why every variant already being
/// well-formed matters. `TryFrom<TransportArgs> for McpTransport` does the
/// `KEY=VALUE` parsing for environment variables and headers.
#[derive(Clone)]
pub enum TransportArgs {
    /// Stdio transport (default): raw CLI flags.
    Stdio {
        /// Command to execute (binary name or path).
        command: String,
        /// Arguments to pass to the command.
        args: Vec<String>,
        /// Environment variables in `KEY=VALUE` format.
        env: Vec<String>,
        /// Working directory for the server process.
        cwd: Option<String>,
    },
    /// HTTP transport: raw CLI flags.
    Http {
        /// Server endpoint URL.
        url: String,
        /// HTTP headers in `KEY=VALUE` format.
        headers: Vec<String>,
        /// Which TLS key exchange the connection accepts (`--require-post-quantum`).
        key_exchange: KeyExchangePolicy,
    },
    /// SSE transport: raw CLI flags.
    Sse {
        /// Server endpoint URL.
        url: String,
        /// HTTP headers in `KEY=VALUE` format.
        headers: Vec<String>,
        /// Which TLS key exchange the connection accepts (`--require-post-quantum`).
        key_exchange: KeyExchangePolicy,
    },
}

impl fmt::Debug for TransportArgs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stdio {
                command,
                args,
                env,
                cwd,
            } => f
                .debug_struct("Stdio")
                .field("command", &sanitize_path_for_error(Path::new(command)))
                .field("args", &RedactedItems(args))
                .field("env", &RedactedItems(env))
                .field(
                    "cwd",
                    &cwd.as_deref()
                        .map(|cwd| sanitize_path_for_error(Path::new(cwd))),
                )
                .finish(),
            Self::Http {
                url,
                headers,
                key_exchange,
            } => f
                .debug_struct("Http")
                .field("url", &RedactedUrl(url))
                .field("headers", &RedactedItems(headers))
                .field("key_exchange", key_exchange)
                .finish(),
            Self::Sse {
                url,
                headers,
                key_exchange,
            } => f
                .debug_struct("Sse")
                .field("url", &RedactedUrl(url))
                .field("headers", &RedactedItems(headers))
                .field("key_exchange", key_exchange)
                .finish(),
        }
    }
}

impl TryFrom<TransportArgs> for McpTransport {
    type Error = anyhow::Error;

    fn try_from(args: TransportArgs) -> Result<Self> {
        match args {
            TransportArgs::Stdio {
                command,
                args,
                env,
                cwd,
            } => Ok(Self::Stdio {
                command,
                args,
                env: parse_key_values(&env, "environment variable")?,
                cwd: cwd.map(PathBuf::from),
            }),
            TransportArgs::Http {
                url,
                headers,
                key_exchange,
            } => Ok(Self::Http {
                url,
                headers: parse_key_values(&headers, "header")?,
                key_exchange,
            }),
            TransportArgs::Sse {
                url,
                headers,
                key_exchange,
            } => Ok(Self::Sse {
                url,
                headers: parse_key_values(&headers, "header")?,
                key_exchange,
            }),
        }
    }
}

/// Builds `ServerConfig` from CLI transport arguments.
///
/// # Arguments
///
/// * `transport` - The selected transport and its raw CLI flags, from a
///   [`ServerSource::Flags`] arm.
/// * `connect_timeout_secs` - Connection (handshake) timeout override, in
///   seconds. Same semantics as `mcp.json`'s `connectTimeoutSecs`: must be
///   greater than zero and at most 600 seconds, enforced by
///   [`ServerConfigBuilder::build`](mcp_execution_core::ServerConfigBuilder::build)
///   at construction time.
/// * `discover_timeout_secs` - Tool discovery timeout override, in seconds.
///   Same semantics as `mcp.json`'s `discoverTimeoutSecs`.
///
/// # Errors
///
/// Returns an error if environment variables or headers are not in
/// `KEY=VALUE` format or repeat a name, or if the resulting [`ServerConfig`] fails security
/// validation (shell metacharacters, forbidden environment variables,
/// invalid URL scheme, unsafe headers, or out-of-bounds timeouts).
pub fn build_server_config(
    transport: TransportArgs,
    connect_timeout_secs: Option<u64>,
    discover_timeout_secs: Option<u64>,
) -> Result<(ServerId, ServerConfig)> {
    let server_id = match &transport {
        TransportArgs::Stdio { command, .. } => derive_server_id_from_path_or_name(command),
        TransportArgs::Http { url, .. } | TransportArgs::Sse { url, .. } => {
            derive_server_id_from_url(url)
        }
    };

    let mut builder = builder_for_transport(McpTransport::try_from(transport)?);

    if let Some(secs) = connect_timeout_secs {
        builder = builder.connect_timeout(Duration::from_secs(secs));
    }

    if let Some(secs) = discover_timeout_secs {
        builder = builder.discover_timeout(Duration::from_secs(secs));
    }

    Ok((server_id, builder.build()?))
}

/// Fully-resolved "how do I reach this server" selection for `introspect` and
/// `generate`.
///
/// The output of [`TryFrom<ServerFlags> for
/// ServerSource`](crate::cli::ServerFlags), converted from clap's parsed
/// argv once the `server_source` argument group has already guaranteed
/// exactly one selector was set. Unlike the former `RawServerArgs` landing
/// zone, every value of this type is a legal state: `--from-config` and the
/// timeout overrides are folded into the same enum because they belong to
/// the same exclusivity group (a `from_config` selection can never carry a
/// meaningless `connect_timeout_secs`/`discover_timeout_secs` override, since
/// those live on the `Flags` arm only).
#[derive(Debug, Clone)]
pub enum ServerSource {
    /// Load server configuration from `~/.claude/mcp.json` by name.
    Config {
        /// Server name as defined under `mcpServers` in `mcp.json`.
        name: String,
    },
    /// Build server configuration directly from CLI transport flags.
    Flags {
        /// Selected transport and its raw CLI flags.
        transport: TransportArgs,
        /// Connection (handshake) timeout override, in seconds.
        connect_timeout_secs: Option<u64>,
        /// Tool discovery timeout override, in seconds.
        discover_timeout_secs: Option<u64>,
    },
}

/// A server selected by name or by flags, with the digest of its definition.
///
/// The digest is computed from the configuration when the value is made and neither can be
/// changed afterwards, so the two always describe the same definition.
#[derive(Debug, Clone)]
pub struct ResolvedServer {
    id: ServerId,
    config: ServerConfig,
    definition: DefinitionFingerprint,
}

/// Where the generated package being checked lives, for the `generate` command a refusal prints.
#[derive(Debug, Clone, Copy)]
pub enum PackageDirectory<'a> {
    /// The default servers directory.
    Default,
    /// The directory given with `--servers-dir`.
    Given(&'a Path),
    /// The caller does not know the directory: the helper only receives the digest.
    Unknown,
}

impl ResolvedServer {
    /// Pairs `config` with the digest of its definition.
    #[must_use]
    pub fn new(id: ServerId, config: ServerConfig) -> Self {
        let definition = DefinitionFingerprint::compute(&config);
        Self {
            id,
            config,
            definition,
        }
    }

    /// The id the server was selected by.
    #[must_use]
    pub const fn id(&self) -> &ServerId {
        &self.id
    }

    /// The configuration to connect with.
    #[must_use]
    pub const fn config(&self) -> &ServerConfig {
        &self.config
    }

    /// Splits the value for a caller that needs no definition check.
    #[must_use]
    pub fn into_parts(self) -> (ServerId, ServerConfig) {
        (self.id, self.config)
    }

    /// Compares the definition a generated package recorded with this one.
    ///
    /// `None` is accepted: a package that recorded nothing can only have been made from the one
    /// named source there is, `mcp.json`.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::InvalidArgument`] when the two differ. The message names the server
    /// and the `generate` command that repairs it, and no value of either definition.
    pub fn check_definition(
        &self,
        recorded: Option<&DefinitionFingerprint>,
        package: PackageDirectory<'_>,
    ) -> std::result::Result<(), CoreError> {
        if recorded.is_none_or(|recorded| *recorded == self.definition) {
            return Ok(());
        }
        // A server id holds none of the characters `shell_word` refuses.
        let name =
            shell_word(self.id.as_str(), ShellSyntax::HOST).unwrap_or(Cow::Borrowed("<name>"));
        let directory = match package {
            PackageDirectory::Default => String::new(),
            PackageDirectory::Given(dir) => {
                shell_word(&dir.to_string_lossy(), ShellSyntax::HOST).map_or_else(
                    || {
                        " (add --servers-dir with the directory given to this command; it cannot be \
                         quoted for both cmd.exe and PowerShell)"
                            .to_string()
                    },
                    |dir| format!(" --servers-dir {dir}"),
                )
            }
            PackageDirectory::Unknown => {
                " (add --servers-dir <directory> for a package outside the default directory)"
                    .to_string()
            }
        };
        Err(CoreError::InvalidArgument(format!(
            "server '{}' in ~/.claude/mcp.json is not defined as it was when its package was \
             generated; check the definition, then run: \
             mcp-execution-cli generate --from-config {name}{directory}",
            self.id
        )))
    }
}

/// The quoting rules of the shell a printed command is pasted into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellSyntax {
    Posix,
    /// `cmd.exe` and `PowerShell`: only double quotes mean the same in both.
    Windows,
}

impl ShellSyntax {
    const HOST: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Posix
    };
}

/// `text` as one word of a command for `syntax`, quoted only when it has to be.
///
/// `None` when no Windows form suits both shells: `cmd.exe` expands `%` inside double quotes, and
/// `PowerShell` expands `$` and a backtick there and also ends the string at a typographic quote.
fn shell_word(text: &str, syntax: ShellSyntax) -> Option<Cow<'_, str>> {
    // `\` is not plain: Git Bash drops it from an unquoted word.
    let plain = !text.is_empty()
        && text.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '-' | '.' | '/')
                || syntax == ShellSyntax::Windows && c == ':'
        });
    if plain {
        return Some(Cow::Borrowed(text));
    }
    Some(Cow::Owned(match syntax {
        ShellSyntax::Posix => format!("'{}'", text.replace('\'', r"'\''")),
        ShellSyntax::Windows
            if text.contains(['%', '$', '`', '"', '\u{201c}', '\u{201d}', '\u{201e}']) =>
        {
            return None;
        }
        ShellSyntax::Windows => {
            // Backslashes before the closing quote would escape it, so they are doubled.
            let trailing = &text[text.trim_end_matches('\\').len()..];
            format!("\"{text}{trailing}\"")
        }
    }))
}

/// Resolves a server's [`ServerId`] and [`ServerConfig`] from an
/// already-validated [`ServerSource`], either loading `~/.claude/mcp.json`
/// (`ServerSource::Config`) or building directly from CLI transport flags
/// (`ServerSource::Flags`).
///
/// The single place `generate` and `introspect` share for this "config file
/// vs. CLI flags" branch, since both commands accept the identical flag
/// surface.
///
/// # Errors
///
/// Returns an error if `source` is `Config` and the named server is missing
/// from the config file or the file is malformed, or if `source` is `Flags`
/// and the resulting [`ServerConfig`] fails security validation.
pub fn resolve_server_config(source: ServerSource) -> Result<ResolvedServer> {
    let (id, config) = match source {
        ServerSource::Config { name } => {
            debug!("Loading server configuration from ~/.claude/mcp.json: {name}");
            load_server_from_config(&name)?
        }
        ServerSource::Flags {
            transport,
            connect_timeout_secs,
            discover_timeout_secs,
        } => build_server_config(transport, connect_timeout_secs, discover_timeout_secs)?,
    };
    Ok(ResolvedServer::new(id, config))
}

/// Lowercases `input`, collapses every run of characters outside
/// `[a-z0-9-]` to a single `-`, and trims leading/trailing `-`, producing a
/// filesystem- and `validate_server_id`-safe [`ServerId`] slug.
///
/// Shared by [`derive_server_id_from_url`] (applied to a URL's host+path) and
/// [`derive_server_id_from_path_or_name`] (applied directly to a stdio
/// command or `--name` override). Since path separators (`/`, `\`) and `.`
/// are outside the whitelist, they can never survive into the slug — a
/// leading `/` or a `..` segment is dropped entirely rather than preserved,
/// which is what makes this safe to use directly on untrusted filesystem-path-shaped
/// input. Falls back to [`FALLBACK_SERVER_ID_SLUG`] if the result would
/// otherwise be empty, truncates to `MAX_SERVER_ID_LENGTH`, and appends `-server` to a Windows
/// reserved device name so the result is always a valid `ServerSlug`.
#[expect(
    clippy::expect_used,
    reason = "slugify only produces valid path-segment ids"
)]
fn slugify(input: &str) -> ServerId {
    let mut slug = String::with_capacity(input.len());
    for ch in input.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            slug.push(lower);
        } else if slug.chars().next_back().is_some_and(|last| last != '-') {
            slug.push('-');
        }
    }

    let slug = slug.trim_matches('-');
    let slug = &slug[..slug.len().min(MAX_SERVER_ID_LENGTH)];
    let slug = slug.trim_end_matches('-');

    let slug = if slug.is_empty() {
        FALLBACK_SERVER_ID_SLUG.to_string()
    } else if ServerSlug::new(slug) == Err(ServerIdSlugError::ReservedName) {
        format!("{slug}-server")
    } else {
        slug.to_string()
    };

    // The whitelist loop above only ever produces `[a-z0-9-]` characters (or the constant
    // fallback), so the result is always non-empty and free of `..`/path separators, and every
    // character is ASCII alphanumeric or `-` — all UTS #39 `Identifier_Status=Allowed` — so this
    // always satisfies `ServerId::new`'s full invariant (issue #433).
    ServerId::new(&slug).expect("slugify only ever produces a valid path-segment ServerId")
}

/// Derives a filesystem- and `validate_server_id`-safe [`ServerId`] slug from
/// an Http/Sse transport URL.
///
/// Using the raw URL as the id (the previous behavior) is unsafe once Http/Sse
/// configs can actually reach `generate`: the id flows into a directory name
/// under `~/.claude/servers/{id}/` and into generated `tool.ts` literals, so a
/// raw URL there breaks `mcp_execution_skill::validate_server_id`'s
/// lowercase/digit/hyphen requirement, can smuggle `..` path segments through
/// `PathBuf::join`, and — if the URL carries `user:token@host` userinfo —
/// leaks the credential into a directory name and generated source.
///
/// Only `host` and `path` are used (never `userinfo`, so credentials are
/// structurally excluded) before delegating to [`slugify`].
fn derive_server_id_from_url(url: &str) -> ServerId {
    // On parse failure, fall through to the empty-slug case below rather than
    // sanitizing the raw string: a URL that failed to parse is about to be
    // rejected by `validate_url_scheme`/the connection attempt anyway, and
    // preserving any part of it here would defeat the credential-exclusion
    // guarantee above for inputs like `https://user:pass@evil.com:99999/x`
    // (a mistyped port is a realistic `Url::parse` failure, not just an
    // adversarial one).
    let host_and_path = Url::parse(url).ok().map_or_default(|parsed| {
        format!("{}{}", parsed.host_str().unwrap_or_default(), parsed.path())
    });

    slugify(&host_and_path)
}

/// Derives a filesystem- and `validate_server_id`-safe [`ServerId`] slug from
/// a stdio transport command or a `--name` override.
///
/// `command`/`name` are attacker-influenced (a CLI argument, or free text an
/// operator might paste from a shared script) and — unlike an Http/Sse URL —
/// commonly *are* legitimate filesystem paths (e.g. `./bin/my-server` or
/// `/usr/local/bin/mcp-server`). Constructing `ServerId` directly from them
/// (the previous behavior) is unsafe because the id flows unmodified into a
/// directory name under `~/.claude/servers/{id}/`
/// (`base_dir.join(&server_dir_name)`): a leading `/` makes `PathBuf::join`
/// discard `base_dir` entirely, and `..` segments walk back out of it.
/// Delegates to [`slugify`], which strips path separators and `..` by
/// construction.
pub fn derive_server_id_from_path_or_name(raw: &str) -> ServerId {
    slugify(raw)
}

/// Refuses to run when this process was started inside `mcp-execution-cli run`.
///
/// `run` sets [`RUN_MARKER_ENV`] for the script and everything it starts. A nested `call` or
/// `helper` would reach servers without the run's journal and dry-run policy, so it exits with
/// invalid input before connecting to anything.
///
/// # Errors
///
/// Returns an invalid-input error when the marker is set to a non-empty value.
pub fn refuse_inside_run() -> Result<()> {
    if std::env::var_os(RUN_MARKER_ENV).is_some_and(|value| !value.is_empty()) {
        return Err(anyhow::Error::new(
            mcp_execution_core::Error::InvalidArgument(
                "not supported inside `mcp-execution-cli run`; call tools from the main script"
                    .to_string(),
            ),
        ));
    }
    Ok(())
}

/// Reads the `_meta.json` of the generated package in `dir` through the single core reader.
///
/// A missing sidecar asks for `generate`; a schema mismatch is `InvalidArgument` (exit 2) and asks
/// for regeneration; every other refusal keeps the reader's message.
///
/// # Errors
///
/// Returns an error for every [`MetadataReadError`] of the reader.
pub fn read_generated_metadata(dir: &Path, server: &ServerId) -> Result<ServerMetadata> {
    read_server_metadata(dir).map_err(|error| metadata_error(error, server))
}

/// Async form of [`read_generated_metadata`] that keeps the blocking read off the executor.
///
/// # Errors
///
/// Same as [`read_generated_metadata`].
pub async fn read_generated_metadata_async(
    dir: PathBuf,
    server: &ServerId,
) -> Result<ServerMetadata> {
    read_server_metadata_async(dir)
        .await
        .map_err(|error| metadata_error(error, server))
}

fn metadata_error(error: MetadataReadError, server: &ServerId) -> anyhow::Error {
    match error {
        MetadataReadError::NotFound => anyhow::anyhow!(
            "Metadata not found for '{server}'. Run 'mcp-execution-cli generate' for this server first."
        ),
        MetadataReadError::SchemaMismatch { found, expected } => {
            CoreError::InvalidArgument(format!(
                "{METADATA_FILE_NAME} of '{server}' has schema version {found}, expected {expected}; \
                 regenerate it with 'mcp-execution-cli generate' for this server"
            ))
            .into()
        }
        other => anyhow::Error::new(other)
            .context(format!("Cannot use {METADATA_FILE_NAME} of '{server}'")),
    }
}

/// Collects formatted log output in memory for assertions.
#[cfg(test)]
pub mod log_capture {
    use std::sync::{Arc, Mutex};

    /// A `tracing_subscriber` writer whose output the test reads back.
    #[derive(Clone, Default)]
    pub struct LogBuffer(Arc<Mutex<Vec<u8>>>);

    impl LogBuffer {
        /// Installs a subscriber writing here for the current thread, until the guard drops.
        #[must_use]
        pub fn capture(&self) -> tracing::subscriber::DefaultGuard {
            let sink = self.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_writer(move || sink.clone())
                .with_ansi(false)
                .finish();
            tracing::subscriber::set_default(subscriber)
        }

        /// Everything logged so far.
        ///
        /// # Panics
        ///
        /// Panics if the output is not UTF-8 or a writer panicked.
        #[must_use]
        pub fn contents(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    impl std::io::Write for LogBuffer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
}

/// Gate for unit tests that change process-global state (environment variables, signals).
///
/// Such tests are safe only when every test runs in its own process, which `cargo nextest` does.
#[cfg(test)]
pub mod test_isolation {
    /// Whether this process runs one test only (`cargo nextest`'s process-per-test mode).
    #[must_use]
    pub fn is_process_per_test() -> bool {
        std::env::var("NEXTEST_EXECUTION_MODE").is_ok_and(|mode| mode == "process-per-test")
    }

    /// Whether the calling test may change process-global state. Under plain `cargo test`, where
    /// tests share one process, prints a skip line and returns `false`.
    ///
    /// # Panics
    ///
    /// Panics under `cargo nextest` without `NEXTEST_EXECUTION_MODE=process-per-test`, so a
    /// runner setup that does not isolate tests cannot silently skip them.
    #[must_use]
    pub fn process_per_test(test: &str) -> bool {
        if is_process_per_test() {
            return true;
        }
        assert!(
            std::env::var_os("NEXTEST").is_none(),
            "{test} runs under cargo nextest without NEXTEST_EXECUTION_MODE=process-per-test; \
             refusing to skip it silently"
        );
        eprintln!("skipping {test}: it changes process-global state, run it with cargo nextest");
        false
    }
}

/// In-process home redirection for unit tests, shared by every command's tests.
#[cfg(test)]
#[expect(
    unsafe_code,
    reason = "edition 2024 env::set_var in tests, each block documents its SAFETY"
)]
pub mod home_env {
    use std::ffi::OsString;
    use std::path::Path;

    use super::test_isolation::is_process_per_test;

    /// Variables that name the home directory; set to the redirect target.
    const HOME_VARS: [&str; 2] = ["HOME", "USERPROFILE"];

    /// XDG base-directory overrides; removed so state and config paths follow the redirected home.
    const XDG_VARS: [&str; 2] = ["XDG_STATE_HOME", "XDG_CONFIG_HOME"];

    /// Points the home directory (`HOME`, and `USERPROFILE` on Windows) at a directory and clears
    /// the XDG state/config overrides until dropped, then restores every variable, even on panic.
    #[derive(Debug)]
    pub struct HomeEnv {
        saved: Vec<(&'static str, Option<OsString>)>,
    }

    impl HomeEnv {
        /// Redirects the home for the rest of the test.
        ///
        /// # Panics
        ///
        /// Panics outside `cargo nextest`'s process-per-test mode: the caller must first pass
        /// `test_isolation::process_per_test`.
        #[must_use]
        pub fn set(home: &Path) -> Self {
            assert!(
                is_process_per_test(),
                "HomeEnv needs one process per test; gate the test with process_per_test"
            );
            let saved = HOME_VARS
                .into_iter()
                .chain(XDG_VARS)
                .map(|name| (name, std::env::var_os(name)))
                .collect();
            // SAFETY: the assert above guarantees this process runs one test only, and the test
            // owns its thread and any tasks it spawns, so nothing reads or writes these
            // variables concurrently.
            unsafe {
                for name in HOME_VARS {
                    std::env::set_var(name, home);
                }
                for name in XDG_VARS {
                    std::env::remove_var(name);
                }
            }
            Self { saved }
        }
    }

    impl Drop for HomeEnv {
        fn drop(&mut self) {
            // SAFETY: see `set`.
            unsafe {
                for (name, value) in &self.saved {
                    match value {
                        Some(value) => std::env::set_var(name, value),
                        None => std::env::remove_var(name),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::home_env::HomeEnv;
    use super::test_isolation::process_per_test;
    use super::*;
    use mcp_execution_core::Transport;
    use std::assert_matches;
    use std::io::Write;

    fn resolved(id: &str, package: &str) -> ResolvedServer {
        let config = ServerConfig::builder()
            .command("npx".to_string())
            .arg(package.to_string())
            .build()
            .unwrap();
        ResolvedServer::new(ServerId::new(id).unwrap(), config)
    }

    #[test]
    fn check_definition_accepts_the_same_definition_and_none() {
        let server = resolved("fixture", "pkg-a");
        let recorded = DefinitionFingerprint::compute(server.config());

        for recorded in [None, Some(&recorded)] {
            server
                .check_definition(recorded, PackageDirectory::Default)
                .unwrap();
        }
    }

    #[test]
    fn check_definition_prints_a_command_that_is_safe_to_run() {
        let server = resolved("it's", "pkg-b");
        let recorded = DefinitionFingerprint::compute(resolved("it's", "pkg-a").config());
        let message = |package| match server.check_definition(Some(&recorded), package) {
            Err(CoreError::InvalidArgument(message)) => message,
            other => panic!("expected a refusal, got {other:?}"),
        };

        let (name, dir) = if cfg!(windows) {
            (r#""it's""#, r#""/tmp/a b""#)
        } else {
            (r"'it'\''s'", "'/tmp/a b'")
        };
        let default = message(PackageDirectory::Default);
        assert!(
            default.ends_with(&format!("mcp-execution-cli generate --from-config {name}")),
            "{default}"
        );
        assert!(!default.contains("pkg-"), "{default}");
        assert!(
            message(PackageDirectory::Given(Path::new("/tmp/a b")))
                .ends_with(&format!("--servers-dir {dir}"))
        );
        assert!(message(PackageDirectory::Unknown).contains("--servers-dir"));
    }

    #[test]
    fn shell_word_quotes_for_cmd_and_powershell_on_windows() {
        for (text, expected) in [
            ("demo", "demo"),
            (r"C:\tmp\servers", r#""C:\tmp\servers""#),
            ("C:/tmp/servers", "C:/tmp/servers"),
            (r"C:\tmp\a b", r#""C:\tmp\a b""#),
            (r"C:\a b\", r#""C:\a b\\""#),
            (r"C:\a&b", r#""C:\a&b""#),
            ("it's", r#""it's""#),
            ("", r#""""#),
        ] {
            assert_eq!(
                shell_word(text, ShellSyntax::Windows).as_deref(),
                Some(expected),
                "{text}"
            );
        }
        for text in [
            r"C:\%TEMP%",
            r"C:\a$(calc)",
            r"C:\a`n",
            r#"a"b"#,
            "a\u{201d}b",
        ] {
            assert_eq!(shell_word(text, ShellSyntax::Windows), None, "{text}");
        }
    }

    #[test]
    fn shell_word_quotes_for_a_posix_shell() {
        for (text, expected) in [
            ("/tmp/servers", "/tmp/servers"),
            (r"C:\tmp", r"'C:\tmp'"),
            ("it's", r"'it'\''s'"),
            ("", "''"),
        ] {
            assert_eq!(
                shell_word(text, ShellSyntax::Posix).as_deref(),
                Some(expected),
                "{text}"
            );
        }
    }

    #[test]
    fn metadata_error_marks_a_schema_mismatch_as_invalid_input() {
        let server = ServerId::new("github").unwrap();

        let error = metadata_error(
            MetadataReadError::SchemaMismatch {
                found: 1,
                expected: 3,
            },
            &server,
        );

        assert_matches!(
            error.downcast_ref::<CoreError>(),
            Some(CoreError::InvalidArgument(message)) if message.contains("regenerate"));
    }

    /// Creates a temporary mcp.json file for testing.
    fn create_test_config(content: &str) -> tempfile::NamedTempFile {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(content.as_bytes()).unwrap();
        file.flush().unwrap();
        file
    }

    fn stdio_transport(
        command: &str,
        args: Vec<&str>,
        env: Vec<&str>,
        cwd: Option<&str>,
    ) -> TransportArgs {
        TransportArgs::Stdio {
            command: command.to_string(),
            args: args.into_iter().map(String::from).collect(),
            env: env.into_iter().map(String::from).collect(),
            cwd: cwd.map(String::from),
        }
    }

    fn http_transport(url: &str, headers: Vec<&str>) -> TransportArgs {
        TransportArgs::Http {
            url: url.to_string(),
            headers: headers.into_iter().map(String::from).collect(),
            key_exchange: mcp_execution_core::KeyExchangePolicy::default(),
        }
    }

    fn sse_transport(url: &str, headers: Vec<&str>) -> TransportArgs {
        TransportArgs::Sse {
            url: url.to_string(),
            headers: headers.into_iter().map(String::from).collect(),
            key_exchange: mcp_execution_core::KeyExchangePolicy::default(),
        }
    }

    fn entry<'a>(config: &'a McpConfig, name: &str) -> &'a McpServerEntry {
        config.mcp_servers[name]
            .as_ref()
            .expect("entry is supported")
    }

    /// Loads an entry that must be unsupported and returns the printed reason.
    fn unsupported_reason(entry_json: &str) -> String {
        let file = create_test_config(&format!(r#"{{"mcpServers": {{"x": {entry_json}}}}}"#));
        let config = load_mcp_config_from(file.path()).unwrap();
        config.mcp_servers["x"].as_ref().unwrap_err().to_string()
    }

    #[test]
    fn test_load_mcp_config_from_valid() {
        let json = r#"{"mcpServers": {"github": {"command": "node", "args": ["server.js"]}}}"#;
        let file = create_test_config(json);

        let config = load_mcp_config_from(file.path()).unwrap();
        assert_eq!(config.mcp_servers.len(), 1);
        assert!(config.mcp_servers.contains_key("github"));
    }

    #[test]
    fn test_load_mcp_config_from_empty_servers() {
        // mcp_servers defaults to empty map when key is absent
        let json = r"{}";
        let file = create_test_config(json);

        let config = load_mcp_config_from(file.path()).unwrap();
        assert!(config.mcp_servers.is_empty());
    }

    #[test]
    fn test_load_mcp_config_from_minimal_server() {
        // Server with only command (args and env should default), no "type" key
        let json = r#"{"mcpServers": {"minimal": {"command": "python"}}}"#;
        let file = create_test_config(json);

        let config = load_mcp_config_from(file.path()).unwrap();
        let entry = entry(&config, "minimal");
        match &entry.transport {
            McpTransport::Stdio {
                command, args, env, ..
            } => {
                assert_eq!(command, "python");
                assert_eq!(args, &Vec::<String>::new());
                assert!(env.is_empty());
            }
            other => panic!("expected Stdio transport, got {other:?}"),
        }
    }

    #[test]
    fn test_load_mcp_config_from_multiple_servers() {
        let json = r#"{
            "mcpServers": {
                "server1": {"command": "node", "args": ["s1.js"]},
                "server2": {"command": "python", "args": ["s2.py"]}
            }
        }"#;
        let file = create_test_config(json);

        let config = load_mcp_config_from(file.path()).unwrap();
        assert_eq!(config.mcp_servers.len(), 2);
        assert!(config.mcp_servers.contains_key("server1"));
        assert!(config.mcp_servers.contains_key("server2"));
    }

    #[test]
    fn test_load_mcp_config_from_not_found() {
        let result = load_mcp_config_from(Path::new("/nonexistent/path/mcp.json"));
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("failed to read"));
    }

    #[test]
    fn test_load_mcp_config_from_malformed_json() {
        let file = create_test_config("not valid json");
        let result = load_mcp_config_from(file.path());
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("parse MCP config"));
    }

    #[test]
    fn unsupported_entries_are_warned_about_once_per_process() {
        if !process_per_test("unsupported_entries_are_warned_about_once_per_process") {
            return;
        }
        let file = create_test_config(r#"{"mcpServers": {"w": {"type": "ws", "url": "ws://x"}}}"#);
        let logs = log_capture::LogBuffer::default();
        let _guard = logs.capture();

        load_mcp_config_from(file.path()).unwrap();
        load_mcp_config_from(file.path()).unwrap();

        let output = logs.contents();
        assert_eq!(
            output.matches("skipping unsupported server 'w'").count(),
            1,
            "{output}"
        );
    }

    #[test]
    fn config_parse_errors_report_the_position_and_never_a_value() {
        for (content, kind) in [
            (r#"{"mcpServers":"dummy-secret"}"#, "unexpected value type"),
            (r#""dummy-secret""#, "unexpected value type"),
            (r#"{"mcpServers": dummy-secret}"#, "expected value"),
            (r#"{"mcpServers": "#, "EOF while parsing"),
        ] {
            let file = create_test_config(content);

            let message = format!("{:#}", load_mcp_config_from(file.path()).unwrap_err());

            assert!(message.contains("parse MCP config"), "{message}");
            assert!(message.contains(kind), "{message}");
            assert!(message.contains("at line 1 column"), "{message}");
            assert!(!message.contains("dummy-secret"), "{message}");
        }
    }

    // ── config-load vs. name-lookup error distinction (#479) ──

    #[test]
    fn test_lookup_server_entry_absent_name_errors_not_found() {
        let json = r#"{"mcpServers": {"github": {"command": "node"}}}"#;
        let file = create_test_config(json);
        let config = load_mcp_config_from(file.path()).unwrap();

        let result = lookup_server_entry(&config, "nonexistent");
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("not found in ~/.claude/mcp.json")
        );
    }

    #[test]
    fn test_config_load_and_lookup_errors_are_distinguishable() {
        // Regression test for #479: `server validate` used to unconditionally label every
        // `get_mcp_server_entry` failure as "not found", even when the real problem was that
        // `~/.claude/mcp.json` itself was missing or malformed. Config-load failures (missing
        // file, malformed JSON) and a genuinely absent server name must produce distinct,
        // non-overlapping messages when handled as the two separate steps `load_mcp_config`/
        // `lookup_server_entry` now allow.
        let missing = load_mcp_config_from(Path::new("/nonexistent/path/mcp.json"))
            .unwrap_err()
            .to_string();
        assert!(missing.contains("failed to read"));
        assert!(!missing.contains("not found in ~/.claude/mcp.json"));

        let malformed_file = create_test_config("not valid json");
        let malformed = load_mcp_config_from(malformed_file.path())
            .unwrap_err()
            .to_string();
        assert!(malformed.contains("parse MCP config"));
        assert!(!malformed.contains("not found in ~/.claude/mcp.json"));

        let json = r#"{"mcpServers": {"github": {"command": "node"}}}"#;
        let ok_file = create_test_config(json);
        let config = load_mcp_config_from(ok_file.path()).unwrap();
        let not_found = lookup_server_entry(&config, "missing")
            .unwrap_err()
            .to_string();
        assert!(not_found.contains("not found in ~/.claude/mcp.json"));
        assert!(!not_found.contains("failed to read"));
        assert!(!not_found.contains("parse MCP config"));
    }

    // ── mixed stdio/http/sse configs (#210) ──

    #[test]
    fn test_load_mcp_config_mixed_stdio_http_sse() {
        let json = r#"{
            "mcpServers": {
                "local": {"command": "node", "args": ["server.js"]},
                "remote-http": {"type": "http", "url": "https://api.example.com/mcp", "headers": {"Authorization": "Bearer x"}},
                "remote-sse": {"type": "sse", "url": "https://example.com/sse"}
            }
        }"#;
        let file = create_test_config(json);

        let config = load_mcp_config_from(file.path()).unwrap();
        assert_eq!(config.mcp_servers.len(), 3);

        assert_matches!(
            entry(&config, "local").transport,
            McpTransport::Stdio { .. }
        );
        assert_matches!(
            entry(&config, "remote-http").transport,
            McpTransport::Http { .. }
        );
        assert_matches!(
            entry(&config, "remote-sse").transport,
            McpTransport::Sse { .. }
        );
    }

    #[test]
    fn test_load_mcp_config_http_entry_type_absent_but_url_present() {
        // "type" is optional: a bare `url` key alone resolves to Http.
        let json = r#"{"mcpServers": {"remote": {"url": "https://api.example.com/mcp"}}}"#;
        let file = create_test_config(json);

        let config = load_mcp_config_from(file.path()).unwrap();
        assert_matches!(
            entry(&config, "remote").transport,
            McpTransport::Http { .. }
        );
    }

    #[test]
    fn test_load_mcp_config_http_entry_missing_url_errors_naming_url() {
        assert!(unsupported_reason(r#"{"type": "http"}"#).contains("url"));
    }

    #[test]
    fn test_load_mcp_config_entry_with_neither_command_nor_type_errors() {
        for json in [r"{}", r#"{"disabled": true}"#] {
            let reason = unsupported_reason(json);
            assert!(reason.contains("command"), "{reason}");
            assert!(reason.contains("url"), "{reason}");
        }
    }

    #[test]
    fn test_load_mcp_config_http_entry_with_command_errors() {
        let json = r#"{"type": "http", "url": "https://x.com", "command": "node"}"#;
        assert!(unsupported_reason(json).contains("command"));
    }

    #[test]
    fn test_load_mcp_config_stdio_entry_with_url_errors() {
        let json = r#"{"command": "node", "url": "https://x.com"}"#;
        assert!(unsupported_reason(json).contains("url"));
    }

    #[test]
    fn unsupported_entries_leave_the_other_entries_usable() {
        let json = r#"{"mcpServers": {
            "ok": {"command": "echo"},
            "ws": {"type": "ws", "url": "ws://x"},
            "streamable": {"type": "streamable-http", "url": "https://x"},
            "off": {"disabled": true},
            "text": "nonsense"
        }}"#;
        let file = create_test_config(json);

        let config = load_mcp_config_from(file.path()).unwrap();

        assert!(lookup_server_entry(&config, "ok").is_ok());
        for (name, reason) in [
            ("ws", "unsupported transport type \"ws\""),
            (
                "streamable",
                "unsupported transport type \"streamable-http\"",
            ),
            ("off", "must set either"),
            ("text", "not a JSON object"),
        ] {
            let error = lookup_server_entry(&config, name).unwrap_err().to_string();
            assert!(error.contains(name), "{error}");
            assert!(error.contains(reason), "{error}");
        }
    }

    #[test]
    fn unsupported_reason_never_repeats_an_entry_value() {
        let secret = "sk-verySECRETtoken";
        for json in [
            format!(r#"{{"command": "node", "env": "TOKEN={secret}"}}"#),
            format!(r#"{{"command": "node", "args": "{secret}"}}"#),
            format!(r#"{{"type": "Bearer {secret}"}}"#),
            format!(r#""{secret}""#),
        ] {
            let reason = unsupported_reason(&json);
            assert!(!reason.contains(secret), "{reason}");
        }
    }

    #[test]
    fn unsupported_reason_names_the_mistyped_field() {
        let reason = unsupported_reason(r#"{"command": "node", "args": "x"}"#);
        assert_eq!(reason, "field \"args\" has a value of the wrong type");
    }

    #[cfg(unix)]
    #[test]
    fn list_mcp_servers_from_reports_an_uninspectable_path() {
        let file = create_test_config("{}");
        let below_a_file = file.path().join("mcp.json");

        let error = list_mcp_servers_from(&below_a_file).unwrap_err();

        assert!(
            format!("{error:#}").contains(&below_a_file.display().to_string()),
            "{error:#}"
        );
    }

    #[test]
    fn list_mcp_servers_from_orders_by_name() {
        let json = r#"{"mcpServers": {
            "d": {"command": "node"}, "b": {"type": "ws"},
            "c": {"command": "node"}, "a": {"command": "node"}
        }}"#;
        let file = create_test_config(json);

        let names: Vec<String> = list_mcp_servers_from(file.path())
            .unwrap()
            .into_iter()
            .map(|(name, _)| name)
            .collect();

        assert_eq!(names, ["a", "b", "c", "d"]);
    }

    #[test]
    fn repeated_env_or_header_name_is_refused_without_echoing_it() {
        for transport in [
            stdio_transport("docker", vec![], vec!["X_A=one", "X_A=two"], None),
            http_transport("https://example.com/mcp", vec!["X-A=one", "X-A=two"]),
            sse_transport("https://example.com/sse", vec!["X-A=one", "X-A=two"]),
        ] {
            let error = build_server_config(transport, None, None).unwrap_err();

            assert_matches!(
                error.downcast_ref::<CoreError>(),
                Some(CoreError::InvalidArgument(message))
                    if message.starts_with("duplicate")
                        && !message.contains("X_A")
                        && !message.contains("X-A")
                        && !message.contains("two")
            );
        }
    }

    #[test]
    fn test_load_mcp_config_unknown_field_still_parses() {
        // Unrecognized keys (owned by other MCP clients sharing the file,
        // e.g. Claude Code's "disabled") must warn, not fail the whole file.
        let json = r#"{"mcpServers": {"github": {"command": "node", "disabled": false, "description": "x"}}}"#;
        let file = create_test_config(json);

        let config = load_mcp_config_from(file.path()).unwrap();
        assert_matches!(
            entry(&config, "github").transport,
            McpTransport::Stdio { .. }
        );
    }

    /// The key exchange policy of the configuration's http/sse transport.
    fn key_exchange_of(config: &ServerConfig) -> Option<KeyExchangePolicy> {
        if let Transport::Http { key_exchange, .. } | Transport::Sse { key_exchange, .. } =
            config.transport()
        {
            Some(*key_exchange)
        } else {
            None
        }
    }

    #[test]
    fn the_mcp_json_key_reaches_the_server_config_of_http_and_sse() {
        for kind in ["http", "sse"] {
            for (fields, expected) in [
                (
                    r#""requirePostQuantum": true,"#,
                    KeyExchangePolicy::RequireHybrid,
                ),
                (
                    r#""requirePostQuantum": false,"#,
                    KeyExchangePolicy::PreferHybrid,
                ),
                ("", KeyExchangePolicy::PreferHybrid),
            ] {
                let json = format!(r#"{{{fields} "type": "{kind}", "url": "https://h/mcp"}}"#);
                let entry = parse_entry(&serde_json::from_str(&json).unwrap()).unwrap();

                let config = build_core_config(&entry).unwrap();

                assert_eq!(key_exchange_of(&config), Some(expected), "{json}");
            }
        }
    }

    #[test]
    fn the_flag_policy_reaches_the_server_config() {
        let transport = TransportArgs::Http {
            url: "https://h/mcp".to_string(),
            headers: vec![],
            key_exchange: key_exchange_policy(true),
        };

        let (_, config) = build_server_config(transport, None, None).unwrap();

        assert_eq!(
            key_exchange_of(&config),
            Some(KeyExchangePolicy::RequireHybrid)
        );
    }

    #[test]
    fn a_required_hybrid_exchange_is_a_stdio_entry_error_only_when_true() {
        let strict = r#"{"command": "node", "requirePostQuantum": true}"#;
        assert!(unsupported_reason(strict).contains("requirePostQuantum"));

        let relaxed = r#"{"command": "node", "requirePostQuantum": false}"#;
        assert!(parse_entry(&serde_json::from_str(relaxed).unwrap()).is_ok());
    }

    #[test]
    fn a_misspelled_require_post_quantum_key_makes_the_entry_unsupported() {
        for key in [
            "requirePostquantum",
            "require_post_quantum",
            "require-post-quantum",
            "REQUIREPOSTQUANTUM",
        ] {
            for entry in [
                format!(r#"{{"type": "http", "url": "https://x.test/mcp", "{key}": true}}"#),
                format!(r#"{{"command": "node", "{key}": false}}"#),
            ] {
                let reason = unsupported_reason(&entry);
                assert!(
                    reason.contains(r#"misspells "requirePostQuantum""#),
                    "{reason}"
                );
            }
        }
    }

    #[test]
    fn test_build_server_config_stdio() {
        let (id, config) = build_server_config(
            stdio_transport(
                "github-mcp-server",
                vec!["stdio"],
                vec!["TOKEN=abc123"],
                None,
            ),
            None,
            None,
        )
        .unwrap();

        assert_eq!(id.as_str(), "github-mcp-server");
        assert_eq!(config.command(), Some("github-mcp-server"));
        assert_eq!(config.args(), &["stdio"]);
        assert_eq!(config.env().get("TOKEN"), Some(&"abc123".to_string()));
    }

    #[test]
    fn test_build_server_config_docker() {
        let (id, config) = build_server_config(
            stdio_transport(
                "docker",
                vec!["run", "-i", "--rm", "ghcr.io/github/github-mcp-server"],
                vec!["GITHUB_PERSONAL_ACCESS_TOKEN=ghp_xxx"],
                None,
            ),
            None,
            None,
        )
        .unwrap();

        assert_eq!(id.as_str(), "docker");
        assert_eq!(config.command(), Some("docker"));
        assert_eq!(
            config.args(),
            &["run", "-i", "--rm", "ghcr.io/github/github-mcp-server"]
        );
        assert_eq!(
            config.env().get("GITHUB_PERSONAL_ACCESS_TOKEN"),
            Some(&"ghp_xxx".to_string())
        );
    }

    #[test]
    fn test_build_server_config_http() {
        let (id, config) = build_server_config(
            http_transport(
                "https://api.githubcopilot.com/mcp/",
                vec!["Authorization=Bearer token123"],
            ),
            None,
            None,
        )
        .unwrap();

        assert_eq!(id.as_str(), "api-githubcopilot-com-mcp");
        assert_eq!(config.url(), Some("https://api.githubcopilot.com/mcp/"));
        assert_eq!(
            config.headers().get("Authorization"),
            Some(&"Bearer token123".to_string())
        );
    }

    #[test]
    fn test_build_server_config_sse() {
        let (id, config) = build_server_config(
            sse_transport("https://example.com/sse", vec!["X-API-Key=secret"]),
            None,
            None,
        )
        .unwrap();

        assert_eq!(id.as_str(), "example-com-sse");
        assert_eq!(config.url(), Some("https://example.com/sse"));
        assert_eq!(
            config.headers().get("X-API-Key"),
            Some(&"secret".to_string())
        );
    }

    #[test]
    fn test_build_server_config_with_cwd() {
        let (_, config) = build_server_config(
            stdio_transport("server", vec![], vec![], Some("/tmp/workdir")),
            None,
            None,
        )
        .unwrap();

        assert_eq!(config.cwd(), Some(PathBuf::from("/tmp/workdir")).as_ref());
    }

    #[test]
    fn test_build_server_config_invalid_env() {
        // Regression test for #190: a malformed `--env` value with no `=` is
        // itself indistinguishable from a raw secret and must never be
        // echoed — checked against the `{:?}` chain, since that's what
        // `runner::execute_command` actually prints to stderr.
        let secret = "ghp_verySECRETtoken1234567890abcdef";
        let result = build_server_config(
            stdio_transport("server", vec![], vec![secret], None),
            None,
            None,
        );

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(format!("{err:?}").contains("expected KEY=VALUE"));
        assert!(
            !format!("{err:?}").contains(secret),
            "error chain leaked the raw secret: {err:?}"
        );
    }

    #[test]
    fn test_build_server_config_invalid_header() {
        // Regression test for #190: same guarantee for `--header` values,
        // which routinely carry bearer tokens / API keys.
        let secret = "Bearer sk-live-supersecretvalue1234567890";
        let result = build_server_config(
            http_transport("https://example.com", vec![secret]),
            None,
            None,
        );

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(format!("{err:?}").contains("expected KEY=VALUE"));
        assert!(
            !format!("{err:?}").contains(secret),
            "error chain leaked the raw secret: {err:?}"
        );
    }

    #[test]
    fn test_mcp_transport_debug_redacts_headers_http() {
        // Regression test for #229: `McpTransport::Http`/`Sse` carry real
        // bearer tokens read from `~/.claude/mcp.json`; the plain derived
        // `Debug` used to echo them verbatim. Asserting on the bare
        // `sk-...` substring (not just the exact original string) catches
        // an impl that truncates instead of replacing the value.
        let secret_body = "sk-verySECRETtoken1234567890";
        let secret = format!("Bearer {secret_body}");
        let transport = McpTransport::Http {
            url: "https://api.example.com/mcp".to_string(),
            headers: HashMap::from([("Authorization".to_string(), secret.clone())]),
            key_exchange: mcp_execution_core::KeyExchangePolicy::default(),
        };

        let debug_output = format!("{transport:?}");
        assert!(debug_output.contains("Authorization"));
        assert!(debug_output.contains("<redacted>"));
        assert!(!debug_output.contains(&secret));
        assert!(!debug_output.contains(secret_body));
    }

    #[test]
    fn test_mcp_transport_debug_redacts_headers_sse() {
        // Regression test for #229/M1: the `Sse` arm is copy-pasted from
        // `Http` and had no dedicated coverage.
        let secret_body = "sk-verySECRETtoken1234567890";
        let secret = format!("Bearer {secret_body}");
        let transport = McpTransport::Sse {
            url: "https://api.example.com/sse".to_string(),
            headers: HashMap::from([("Authorization".to_string(), secret.clone())]),
            key_exchange: mcp_execution_core::KeyExchangePolicy::default(),
        };

        let debug_output = format!("{transport:?}");
        assert!(debug_output.contains("Authorization"));
        assert!(debug_output.contains("<redacted>"));
        assert!(!debug_output.contains(&secret));
        assert!(!debug_output.contains(secret_body));
    }

    #[test]
    fn test_mcp_transport_debug_redacts_env() {
        let secret_body = "ghp_verySECRETtoken1234567890abcdef";
        let transport = McpTransport::Stdio {
            command: "node".to_string(),
            args: vec![],
            env: HashMap::from([("GITHUB_TOKEN".to_string(), secret_body.to_string())]),
            cwd: None,
        };

        let debug_output = format!("{transport:?}");
        assert!(debug_output.contains("GITHUB_TOKEN"));
        assert!(debug_output.contains("<redacted>"));
        assert!(!debug_output.contains(secret_body));
    }

    #[test]
    fn test_mcp_server_entry_debug_redacts_via_transport() {
        // `McpServerEntry` derives `Debug`, so it must inherit the
        // redaction through `McpTransport`'s custom impl rather than
        // needing its own.
        let secret_body = "sk-verySECRETtoken1234567890";
        let secret = format!("Bearer {secret_body}");
        let entry = McpServerEntry {
            transport: McpTransport::Http {
                url: "https://api.example.com/mcp".to_string(),
                headers: HashMap::from([("Authorization".to_string(), secret.clone())]),
                key_exchange: mcp_execution_core::KeyExchangePolicy::default(),
            },
            connect_timeout_secs: None,
            discover_timeout_secs: None,
        };

        let debug_output = format!("{entry:?}");
        assert!(debug_output.contains("Authorization"));
        assert!(!debug_output.contains(&secret));
        assert!(!debug_output.contains(secret_body));
    }

    #[test]
    fn test_server_source_debug_redacts_via_transport() {
        // `ServerSource` derives `Debug`, so it must inherit the redaction
        // through `TransportArgs`'s custom impl rather than needing its own —
        // same pattern as `McpServerEntry` inheriting from `McpTransport`.
        let secret_body = "sk-verySECRETtoken1234567890";
        let secret = format!("Bearer {secret_body}");
        let source = ServerSource::Flags {
            transport: TransportArgs::Http {
                url: "https://api.example.com/mcp".to_string(),
                headers: vec![format!("Authorization={secret}")],
                key_exchange: mcp_execution_core::KeyExchangePolicy::default(),
            },
            connect_timeout_secs: None,
            discover_timeout_secs: None,
        };

        let debug_output = format!("{source:?}");
        assert!(!debug_output.contains(&secret));
        assert!(!debug_output.contains(secret_body));
        assert!(debug_output.contains("<redacted>"));
    }

    #[test]
    fn test_transport_args_debug_redacts_headers_and_env() {
        // Regression test for #229/S1: `TransportArgs` is the CLI-flag
        // mirror of `McpTransport` and holds raw, unparsed `KEY=VALUE`
        // strings; its derived `Debug` used to echo them verbatim.
        let secret_body = "sk-verySECRETtoken1234567890";
        let header_entry = format!("Authorization=Bearer {secret_body}");
        let http = TransportArgs::Http {
            url: "https://api.example.com/mcp".to_string(),
            headers: vec![header_entry.clone()],
            key_exchange: mcp_execution_core::KeyExchangePolicy::default(),
        };
        let http_debug = format!("{http:?}");
        assert!(!http_debug.contains(&header_entry));
        assert!(!http_debug.contains(secret_body));
        assert!(!http_debug.contains("Authorization"));
        assert!(http_debug.contains("<redacted>"));

        let sse = TransportArgs::Sse {
            url: "https://api.example.com/sse".to_string(),
            headers: vec![header_entry.clone()],
            key_exchange: mcp_execution_core::KeyExchangePolicy::default(),
        };
        let sse_debug = format!("{sse:?}");
        assert!(!sse_debug.contains(&header_entry));
        assert!(!sse_debug.contains(secret_body));

        let env_entry = format!("GITHUB_TOKEN={secret_body}");
        let stdio = TransportArgs::Stdio {
            command: "node".to_string(),
            args: vec![],
            env: vec![env_entry.clone()],
            cwd: None,
        };
        let stdio_debug = format!("{stdio:?}");
        assert!(!stdio_debug.contains(&env_entry));
        assert!(!stdio_debug.contains(secret_body));
        assert!(!stdio_debug.contains("GITHUB_TOKEN"));
        assert!(stdio_debug.contains("<redacted>"));
    }

    #[test]
    fn test_mcp_transport_debug_redacts_args() {
        let secret = "sk-live-secret";
        let transport = McpTransport::Stdio {
            command: "node".to_string(),
            args: vec!["--api-key".to_string(), secret.to_string()],
            env: HashMap::new(),
            cwd: None,
        };

        let debug_output = format!("{transport:?}");
        assert!(!debug_output.contains(secret));
    }

    #[test]
    fn test_mcp_transport_debug_redacts_url_userinfo_and_query() {
        let secret = "hunter2";
        let http = McpTransport::Http {
            url: format!("https://user:{secret}@api.example.com/mcp?token={secret}"),
            headers: HashMap::new(),
            key_exchange: mcp_execution_core::KeyExchangePolicy::default(),
        };
        let http_debug = format!("{http:?}");
        assert!(!http_debug.contains(secret));
        assert!(http_debug.contains("api.example.com/mcp"));

        let sse = McpTransport::Sse {
            url: format!("https://user:{secret}@api.example.com/sse?token={secret}"),
            headers: HashMap::new(),
            key_exchange: mcp_execution_core::KeyExchangePolicy::default(),
        };
        let sse_debug = format!("{sse:?}");
        assert!(!sse_debug.contains(secret));
        assert!(sse_debug.contains("api.example.com/sse"));
    }

    #[test]
    fn test_transport_args_debug_redacts_args() {
        let secret = "sk-live-secret";
        let stdio = TransportArgs::Stdio {
            command: "node".to_string(),
            args: vec!["--api-key".to_string(), secret.to_string()],
            env: vec![],
            cwd: None,
        };

        let debug_output = format!("{stdio:?}");
        assert!(!debug_output.contains(secret));
    }

    #[test]
    fn test_transport_args_debug_redacts_url_userinfo_and_query() {
        let secret = "hunter2";
        let http = TransportArgs::Http {
            url: format!("https://user:{secret}@api.example.com/mcp?token={secret}"),
            headers: vec![],
            key_exchange: mcp_execution_core::KeyExchangePolicy::default(),
        };
        let http_debug = format!("{http:?}");
        assert!(!http_debug.contains(secret));
        assert!(http_debug.contains("api.example.com/mcp"));
    }

    #[test]
    fn test_raw_mcp_server_entry_debug_redacts_secret_shaped_fields() {
        let secret = "sk-live-secret";
        let entry = RawMcpServerEntry {
            transport_type: Some(TransportTag::Stdio),
            command: Some("node".to_string()),
            args: vec!["--api-key".to_string(), secret.to_string()],
            env: HashMap::from([("GITHUB_TOKEN".to_string(), secret.to_string())]),
            cwd: None,
            url: None,
            headers: HashMap::new(),
            connect_timeout_secs: None,
            discover_timeout_secs: None,
            extra: HashMap::from([(
                "someUnknownSecret".to_string(),
                serde_json::Value::String(secret.to_string()),
            )]),
            require_post_quantum: false,
        };

        let debug_output = format!("{entry:?}");
        assert!(!debug_output.contains(secret));
        // Keys stay visible for debugging.
        assert!(debug_output.contains("GITHUB_TOKEN"));
        assert!(debug_output.contains("someUnknownSecret"));
        assert!(debug_output.contains("node"));
    }

    #[test]
    fn test_build_server_config_header_name_value_typo_does_not_leak_secret() {
        // Regression test for #190/S1: a header written with the conventional
        // `Name: Value` syntax (colon) instead of `Name=Value`, where the
        // value contains `=` (e.g. base64 padding), previously put the whole
        // secret into the "key" slot. That key then reached
        // `mcp_execution_core::command::validate_header_name_string`, whose
        // error message assumes header names are never secret and echoes
        // them verbatim — leaking the credential one function downstream of
        // the original fix.
        let secret = "c2VjcmV0dG9rZW4=";
        let header = format!("Authorization: Bearer {secret}");
        let result = build_server_config(
            http_transport("https://example.com", vec![&header]),
            None,
            None,
        );

        let err = result.unwrap_err();
        assert!(
            !format!("{err:?}").contains(secret),
            "error chain leaked the raw secret: {err:?}"
        );
        assert!(
            !format!("{err:?}").contains(&header),
            "error chain leaked the raw header argument: {err:?}"
        );
    }

    #[test]
    fn test_build_server_config_invalid_env_classifies_as_invalid_argument() {
        // Regression test for #195/S3: malformed `--env`/`--header` values are
        // the most common invalid-input path for `introspect`/`generate`. The
        // error must carry a `CoreError::InvalidArgument` so
        // `runner::classify_exit_code` maps it to `ExitCode::INVALID_INPUT`
        // instead of silently falling through to the generic `ExitCode::ERROR`.
        let result = build_server_config(
            stdio_transport("server", vec![], vec!["INVALID_FORMAT"], None),
            None,
            None,
        );

        let err = result.unwrap_err();
        assert_matches!(
            err.downcast_ref::<CoreError>(),
            Some(CoreError::InvalidArgument(_))
        );
    }

    #[test]
    fn test_build_server_config_multiple_env_vars() {
        let (_, config) = build_server_config(
            stdio_transport(
                "server",
                vec![],
                vec!["TOKEN=abc123", "API_KEY=secret456", "DEBUG=true"],
                None,
            ),
            None,
            None,
        )
        .unwrap();

        assert_eq!(config.env().get("TOKEN"), Some(&"abc123".to_string()));
        assert_eq!(config.env().get("API_KEY"), Some(&"secret456".to_string()));
        assert_eq!(config.env().get("DEBUG"), Some(&"true".to_string()));
        assert_eq!(config.env().len(), 3);
    }

    #[test]
    fn test_build_server_config_env_with_special_chars() {
        // Test environment variable values containing equals signs
        let (_, config) = build_server_config(
            stdio_transport(
                "server",
                vec![],
                vec![
                    "TOKEN=abc=def=123",
                    "URL=https://example.com?key=value",
                    "ENCODED=a=b=c=d",
                ],
                None,
            ),
            None,
            None,
        )
        .unwrap();

        assert_eq!(config.env().get("TOKEN"), Some(&"abc=def=123".to_string()));
        assert_eq!(
            config.env().get("URL"),
            Some(&"https://example.com?key=value".to_string())
        );
        assert_eq!(config.env().get("ENCODED"), Some(&"a=b=c=d".to_string()));
    }

    #[test]
    fn test_build_server_config_empty_args_stdio() {
        let (id, config) = build_server_config(
            stdio_transport("simple-server", vec![], vec![], None),
            None,
            None,
        )
        .unwrap();

        assert_eq!(id.as_str(), "simple-server");
        assert_eq!(config.command(), Some("simple-server"));
        assert_eq!(config.args(), [] as [String; 0]);
        assert!(config.env().is_empty());
    }

    #[test]
    fn test_build_server_config_http_multiple_headers() {
        let (_, config) = build_server_config(
            http_transport(
                "https://api.example.com",
                vec![
                    "Authorization=Bearer token123",
                    "X-API-Key=secret",
                    "Content-Type=application/json",
                ],
            ),
            None,
            None,
        )
        .unwrap();

        assert_eq!(
            config.headers().get("Authorization"),
            Some(&"Bearer token123".to_string())
        );
        assert_eq!(
            config.headers().get("X-API-Key"),
            Some(&"secret".to_string())
        );
        assert_eq!(
            config.headers().get("Content-Type"),
            Some(&"application/json".to_string())
        );
        assert_eq!(config.headers().len(), 3);
    }

    #[test]
    fn test_build_server_config_header_with_special_chars() {
        // Test header values containing equals signs
        let (_, config) = build_server_config(
            http_transport(
                "https://api.example.com",
                vec!["X-Custom=value=with=equals", "X-Query=a=b&c=d"],
            ),
            None,
            None,
        )
        .unwrap();

        assert_eq!(
            config.headers().get("X-Custom"),
            Some(&"value=with=equals".to_string())
        );
        assert_eq!(
            config.headers().get("X-Query"),
            Some(&"a=b&c=d".to_string())
        );
    }

    #[test]
    fn test_build_server_config_sse_with_headers() {
        let (id, config) = build_server_config(
            sse_transport(
                "https://sse.example.com/events",
                vec!["Authorization=Bearer xyz"],
            ),
            None,
            None,
        )
        .unwrap();

        assert_eq!(id.as_str(), "sse-example-com-events");
        assert_eq!(config.url(), Some("https://sse.example.com/events"));
        assert_eq!(
            config.headers().get("Authorization"),
            Some(&"Bearer xyz".to_string())
        );
    }

    #[test]
    fn test_build_server_config_empty_value_in_env() {
        // Test environment variable with empty value after equals
        let (_, config) = build_server_config(
            stdio_transport("server", vec![], vec!["EMPTY="], None),
            None,
            None,
        )
        .unwrap();

        assert_eq!(config.env().get("EMPTY"), Some(&String::new()));
    }

    #[test]
    fn test_build_server_config_empty_value_in_header() {
        // Test header with empty value after equals
        let (_, config) = build_server_config(
            http_transport("https://example.com", vec!["X-Empty="]),
            None,
            None,
        )
        .unwrap();

        assert_eq!(config.headers().get("X-Empty"), Some(&String::new()));
    }

    #[test]
    fn test_build_server_config_complex_docker_scenario() {
        let (id, config) = build_server_config(
            stdio_transport(
                "docker",
                vec!["run", "-i", "--rm", "--network=host", "my-image:latest"],
                vec!["API_TOKEN=secret123", "LOG_LEVEL=debug"],
                Some("/app/workdir"),
            ),
            None,
            None,
        )
        .unwrap();

        assert_eq!(id.as_str(), "docker");
        assert_eq!(config.command(), Some("docker"));
        assert_eq!(
            config.args(),
            &["run", "-i", "--rm", "--network=host", "my-image:latest"]
        );
        assert_eq!(
            config.env().get("API_TOKEN"),
            Some(&"secret123".to_string())
        );
        assert_eq!(config.env().get("LOG_LEVEL"), Some(&"debug".to_string()));
        assert_eq!(config.cwd(), Some(PathBuf::from("/app/workdir")).as_ref());
    }

    #[test]
    fn test_build_server_config_empty_key_in_env() {
        // Regression test for #190: the pre-fix message echoed the raw `s`
        // (e.g. "=secretvalue"), leaking the value even though the key was
        // reported empty.
        let secret = "topsecretvalue";
        let env_arg = format!("={secret}");
        let result = build_server_config(
            stdio_transport("server", vec![], vec![&env_arg], None),
            None,
            None,
        );

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(format!("{err:?}").contains("key cannot be empty"));
        assert!(
            !format!("{err:?}").contains(secret),
            "error chain leaked the raw secret: {err:?}"
        );
    }

    #[test]
    fn test_build_server_config_empty_key_in_header() {
        let secret = "topsecretheadervalue";
        let header_arg = format!("={secret}");
        let result = build_server_config(
            http_transport("https://example.com", vec![&header_arg]),
            None,
            None,
        );

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(format!("{err:?}").contains("key cannot be empty"));
        assert!(
            !format!("{err:?}").contains(secret),
            "error chain leaked the raw secret: {err:?}"
        );
    }

    #[test]
    fn test_build_server_config_timeout_override_reaches_core_validation() {
        // The manual CLI-flag path must fail identically to the mcp.json path:
        // both end up calling the same `ServerConfigBuilder::build`, so a zero
        // override must trip the same `connect_timeout` ValidationError — now
        // surfaced directly by `build_server_config` itself, since
        // `ServerConfig` can no longer be constructed unvalidated (#177).
        let result = build_server_config(
            stdio_transport("docker", vec![], vec![], None),
            Some(0),
            None,
        );

        let err = result.unwrap_err();
        let core_err = err.downcast::<mcp_execution_core::Error>().unwrap();
        if let mcp_execution_core::Error::ValidationError { field, reason } = core_err {
            assert_eq!(field, "connect_timeout");
            assert!(reason.contains("greater than zero"));
        } else {
            panic!("expected ValidationError for connect_timeout");
        }
    }

    #[test]
    fn test_build_server_config_timeout_overrides() {
        let (_, config) = build_server_config(
            stdio_transport("server", vec![], vec![], None),
            Some(5),
            Some(90),
        )
        .unwrap();

        assert_eq!(config.connect_timeout(), Duration::from_secs(5));
        assert_eq!(config.discover_timeout(), Duration::from_secs(90));
    }

    #[test]
    fn test_build_server_config_default_timeouts_without_overrides() {
        let (_, config) =
            build_server_config(stdio_transport("server", vec![], vec![], None), None, None)
                .unwrap();

        assert_eq!(config.connect_timeout(), Duration::from_secs(30));
        assert_eq!(config.discover_timeout(), Duration::from_secs(30));
    }

    #[test]
    fn test_load_server_from_config_not_found() {
        // Should fail because either config doesn't exist or server not in it
        let result = load_server_from_config("nonexistent");
        assert!(result.is_err());
    }

    #[test]
    fn test_load_mcp_config_no_file() {
        // Should fail gracefully when config file doesn't exist
        let result = load_mcp_config_from(Path::new("/nonexistent/mcp.json"));

        if let Err(error) = result {
            let error = error.to_string();
            assert!(
                error.contains("failed to read MCP config"),
                "Expected config read error, got: {error}"
            );
        }
    }

    #[test]
    fn test_list_mcp_servers_from_missing_file_returns_empty() {
        // GAP-1: the primary UX fix for #81 — missing config → empty list, not error.
        let result = list_mcp_servers_from(Path::new("/nonexistent/path/mcp.json"));
        assert!(result.is_ok());
        assert!(result.unwrap().is_empty());
    }

    #[test]
    fn test_list_mcp_servers_from_valid_file() {
        let json = r#"{"mcpServers": {"github": {"command": "node"}}}"#;
        let file = create_test_config(json);

        let servers = list_mcp_servers_from(file.path()).unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].0, "github");
        assert_matches!(
            servers[0].1.as_ref().expect("supported").transport,
            McpTransport::Stdio { ref command, .. } if command == "node");
    }

    #[test]
    fn test_list_mcp_servers_from_empty_servers_key() {
        let json = r#"{"mcpServers": {}}"#;
        let file = create_test_config(json);

        let servers = list_mcp_servers_from(file.path()).unwrap();
        assert!(servers.is_empty());
    }

    #[test]
    fn test_load_mcp_config_without_timeout_keys_uses_defaults() {
        let json = r#"{"mcpServers": {"github": {"command": "node"}}}"#;
        let file = create_test_config(json);

        let config = load_mcp_config_from(file.path()).unwrap();
        let entry = entry(&config, "github");
        assert_eq!(entry.connect_timeout_secs, None);
        assert_eq!(entry.discover_timeout_secs, None);

        let server_config = build_core_config(entry).unwrap();
        assert_eq!(server_config.connect_timeout(), Duration::from_secs(30));
        assert_eq!(server_config.discover_timeout(), Duration::from_secs(30));
    }

    #[test]
    fn test_load_mcp_config_with_timeout_keys_reaches_server_config() {
        let json = r#"{"mcpServers": {"github": {
            "command": "node",
            "connectTimeoutSecs": 5,
            "discoverTimeoutSecs": 90
        }}}"#;
        let file = create_test_config(json);

        let config = load_mcp_config_from(file.path()).unwrap();
        let entry = entry(&config, "github");
        assert_eq!(entry.connect_timeout_secs, Some(5));
        assert_eq!(entry.discover_timeout_secs, Some(90));

        let server_config = build_core_config(entry).unwrap();
        assert_eq!(server_config.connect_timeout(), Duration::from_secs(5));
        assert_eq!(server_config.discover_timeout(), Duration::from_secs(90));
    }

    #[test]
    fn test_build_core_config_http_entry_reaches_server_config() {
        // The mcp.json -> ServerConfig path (what #210 is literally about),
        // as opposed to the CLI-flag path already covered by
        // `test_build_server_config_http`.
        let json = r#"{"mcpServers": {"remote": {"type": "http", "url": "https://api.example.com/mcp", "headers": {"Authorization": "Bearer x"}}}}"#;
        let file = create_test_config(json);

        let config = load_mcp_config_from(file.path()).unwrap();
        let entry = entry(&config, "remote");

        let server_config = build_core_config(entry).unwrap();
        assert_eq!(server_config.url(), Some("https://api.example.com/mcp"));
        assert_eq!(
            server_config.headers().get("Authorization"),
            Some(&"Bearer x".to_string())
        );
    }

    #[test]
    fn test_build_core_config_stdio_cwd_reaches_server_config() {
        let json = r#"{"mcpServers": {"local": {"command": "node", "cwd": "/tmp/workdir"}}}"#;
        let file = create_test_config(json);

        let config = load_mcp_config_from(file.path()).unwrap();
        let entry = entry(&config, "local");

        let server_config = build_core_config(entry).unwrap();
        assert_eq!(server_config.cwd(), Some(&PathBuf::from("/tmp/workdir")));
    }

    #[test]
    fn test_load_mcp_config_serde_default_on_missing_mcp_servers() {
        // When mcp.json has no mcpServers key, should deserialize to empty map
        let json = r#"{"someOtherKey": "value"}"#;
        let file = create_test_config(json);

        let config = load_mcp_config_from(file.path()).unwrap();
        assert!(
            config.mcp_servers.is_empty(),
            "missing mcpServers key must produce empty map, not error"
        );
    }

    // ── derive_server_id_from_url (review S1: raw-URL server ids are unsafe) ──

    #[test]
    fn test_derive_server_id_from_url_basic() {
        assert_eq!(
            derive_server_id_from_url("https://api.githubcopilot.com/mcp/").as_str(),
            "api-githubcopilot-com-mcp"
        );
        assert_eq!(
            derive_server_id_from_url("https://example.com/sse").as_str(),
            "example-com-sse"
        );
    }

    #[test]
    fn test_derive_server_id_from_url_strips_credentials() {
        // Userinfo (credentials) must never end up in the derived id: it flows
        // into a directory name and generated tool.ts source.
        let id = derive_server_id_from_url("https://user:sekrit-token@api.example.com/mcp");
        assert!(!id.as_str().contains("sekrit"));
        assert!(!id.as_str().contains("user"));
        assert_eq!(id.as_str(), "api-example-com-mcp");
    }

    #[test]
    fn test_derive_server_id_from_url_rejects_path_traversal_chars() {
        // `..` segments must not survive into the id (which is later joined
        // into a filesystem path via PathBuf::join).
        let id = derive_server_id_from_url("https://api.example.com/../../etc/passwd");
        assert!(!id.as_str().contains(".."));
        assert!(mcp_execution_core::ServerSlug::new(id.as_str()).is_ok());
    }

    #[test]
    fn test_derive_server_id_from_url_join_never_escapes_base_dir() {
        // Literal reproduction of how `generate.rs` uses the id: joined onto
        // a base directory. Since the sanitized slug can only ever contain
        // `[a-z0-9-]`, `PathBuf::join` can never interpret a component of it
        // as `..` or an absolute-path override, regardless of what path
        // segments were present in the original URL.
        let base_dir = PathBuf::from("/home/user/.claude/servers");
        let malicious_urls = [
            "https://api.example.com/../../../../etc/passwd",
            "https://api.example.com/..%2f..%2fescape",
            "https://api.example.com/./././escape",
        ];

        for url in malicious_urls {
            let id = derive_server_id_from_url(url);
            let joined = base_dir.join(id.as_str());
            assert!(
                joined.starts_with(&base_dir),
                "joining derived id {:?} (from {url:?}) onto {base_dir:?} escaped it: {joined:?}",
                id.as_str()
            );
        }
    }

    #[test]
    fn test_derive_server_id_from_url_normalizes_case() {
        assert_eq!(
            derive_server_id_from_url("https://API.Example.COM/MCP").as_str(),
            "api-example-com-mcp"
        );
    }

    #[test]
    fn test_derive_server_id_from_url_truncates_to_length_limit() {
        let long_path = "a".repeat(200);
        let id = derive_server_id_from_url(&format!("https://example.com/{long_path}"));
        assert!(mcp_execution_core::ServerSlug::new(id.as_str()).is_ok());
    }

    #[test]
    fn derived_ids_get_a_suffix_when_reserved_and_are_always_slugs() {
        for (id, expected) in [
            (derive_server_id_from_url("https://aux"), "aux-server"),
            (derive_server_id_from_path_or_name("con"), "con-server"),
            (derive_server_id_from_path_or_name("COM1"), "com1-server"),
            (derive_server_id_from_path_or_name("com10"), "com10"),
        ] {
            assert_eq!(id.as_str(), expected);
            assert!(ServerSlug::new(id.as_str()).is_ok());
        }
    }

    #[test]
    fn test_derive_server_id_from_url_falls_back_when_empty() {
        // `Url::parse` accepts "..." as a (degenerate but valid) host, so
        // this genuinely exercises the "parsed OK, but sanitizes to nothing"
        // path, not the parse-failure path covered by the test below.
        let id = derive_server_id_from_url("https://...");
        assert_eq!(id.as_str(), FALLBACK_SERVER_ID_SLUG);
        assert!(mcp_execution_core::ServerSlug::new(id.as_str()).is_ok());
    }

    #[test]
    fn test_derive_server_id_from_url_falls_back_on_unparseable_url() {
        // On a `Url::parse` failure the raw input is discarded entirely
        // (never sanitized-and-reused) — every unparseable URL maps to the
        // same fixed fallback slug, regardless of its content.
        for unparseable in ["not a url at all", "", "://", "!!!"] {
            let id = derive_server_id_from_url(unparseable);
            assert_eq!(
                id.as_str(),
                FALLBACK_SERVER_ID_SLUG,
                "input {unparseable:?} should fall back to the default slug"
            );
        }
    }

    /// Regression test for the credential leak the second review round found:
    /// a URL with a mistyped port (a realistic user typo, not an attack) is a
    /// `Url::parse` failure. Before the fix, the fallback sanitized the raw
    /// string instead of discarding it, so `user`/`pass` survived into the id
    /// — which is logged via `info!("Introspecting server: {}", ..)` before
    /// `validate_server_config` ever gets a chance to reject the URL.
    #[test]
    fn test_derive_server_id_from_url_unparseable_credential_bearing_url_leaks_nothing() {
        let id = derive_server_id_from_url("https://user:pass@evil.com:99999/x");
        assert_eq!(id.as_str(), FALLBACK_SERVER_ID_SLUG);
        assert!(!id.as_str().contains("user"));
        assert!(!id.as_str().contains("pass"));
        assert!(!id.as_str().contains("evil"));
    }

    #[test]
    fn test_derive_server_id_from_url_always_passes_validate_server_id() {
        let urls = [
            "https://api.githubcopilot.com/mcp/",
            "https://example.com/sse",
            "https://user:token@host.example.com/mcp?query=1#frag",
            "https://HOST.EXAMPLE.COM/Path/With/Mixed_Case",
            "https://127.0.0.1:8443/mcp",
            "https://example.com/../../escape",
            "https://",
            "not-a-url",
        ];
        for url in urls {
            let id = derive_server_id_from_url(url);
            assert!(
                mcp_execution_core::ServerSlug::new(id.as_str()).is_ok(),
                "derived id {:?} from url {url:?} must satisfy validate_server_id",
                id.as_str()
            );
        }
    }

    #[test]
    fn test_build_server_config_http_id_passes_validate_server_id() {
        let (id, _config) = build_server_config(
            http_transport("https://user:token@api.example.com/mcp/../secret", vec![]),
            None,
            None,
        )
        .unwrap();

        assert!(mcp_execution_core::ServerSlug::new(id.as_str()).is_ok());
        assert!(!id.as_str().contains("token"));
    }

    // ── derive_server_id_from_path_or_name / issue #311 (stdio command and
    // `--name` override are also joined onto a filesystem base directory and
    // must be sanitized the same way `derive_server_id_from_url` already is) ──

    #[test]
    fn test_derive_server_id_from_path_or_name_rejects_parent_traversal() {
        let id = derive_server_id_from_path_or_name("../../../../etc/passwd");
        assert!(!id.as_str().contains(".."));
        assert!(mcp_execution_core::ServerSlug::new(id.as_str()).is_ok());
    }

    #[test]
    fn test_derive_server_id_from_path_or_name_rejects_absolute_path() {
        let id = derive_server_id_from_path_or_name("/etc/cron.d/evil");
        assert!(!id.as_str().starts_with('/'));
        assert!(mcp_execution_core::ServerSlug::new(id.as_str()).is_ok());
    }

    #[test]
    fn test_derive_server_id_from_path_or_name_join_never_escapes_base_dir() {
        // Literal reproduction of how `generate.rs` uses the id: joined onto
        // a base directory via `PathBuf::join`, which discards the base
        // entirely if the joined component is absolute. Since the sanitized
        // slug can only ever contain `[a-z0-9-]`, that can never happen.
        let base_dir = PathBuf::from("/home/user/.claude/servers");
        let malicious_inputs = [
            "../../../../etc/passwd",
            "/etc/cron.d/evil",
            "/../../escape",
            "..",
            "./../escape",
        ];

        for input in malicious_inputs {
            let id = derive_server_id_from_path_or_name(input);
            let joined = base_dir.join(id.as_str());
            assert!(
                joined.starts_with(&base_dir),
                "joining derived id {:?} (from {input:?}) onto {base_dir:?} escaped it: {joined:?}",
                id.as_str()
            );
        }
    }

    #[test]
    fn test_derive_server_id_from_path_or_name_preserves_ordinary_commands() {
        // Ordinary stdio commands (already lowercase alnum-hyphen) must be
        // unaffected by sanitization.
        assert_eq!(
            derive_server_id_from_path_or_name("github-mcp-server").as_str(),
            "github-mcp-server"
        );
        assert_eq!(
            derive_server_id_from_path_or_name("docker").as_str(),
            "docker"
        );
    }

    #[test]
    fn test_derive_server_id_from_path_or_name_strips_path_components() {
        // A legitimate absolute/relative binary path still produces a safe,
        // single-segment id rather than being rejected outright.
        let id = derive_server_id_from_path_or_name("/usr/local/bin/mcp-server");
        assert_eq!(id.as_str(), "usr-local-bin-mcp-server");
        assert!(mcp_execution_core::ServerSlug::new(id.as_str()).is_ok());
    }

    #[test]
    fn test_build_server_config_stdio_traversal_command_never_escapes_base_dir() {
        // Regression test for #311: a stdio `command` used to flow straight
        // into `ServerId::new` unsanitized, then into a directory name under
        // `~/.claude/servers/{id}/`. Covers both a relative command
        // containing `..` (skips `ServerConfigBuilder`'s absolute-path
        // existence check entirely) and a legitimate absolute path (which
        // must exist to pass that check, so `/bin/sh` is used) — both are
        // realistic stdio `command` shapes.
        let base_dir = PathBuf::from("/home/user/.claude/servers");
        for command in ["../../../../etc/passwd", "/bin/sh"] {
            let (id, _config) =
                build_server_config(stdio_transport(command, vec![], vec![], None), None, None)
                    .unwrap();

            assert!(mcp_execution_core::ServerSlug::new(id.as_str()).is_ok());
            let joined = base_dir.join(id.as_str());
            assert!(
                joined.starts_with(&base_dir),
                "joining derived id {:?} (from command {command:?}) escaped {base_dir:?}: {joined:?}",
                id.as_str()
            );
        }
    }

    /// Regression test for #276: `list_mcp_servers` and `get_mcp_server`
    /// (both downgraded to `pub(crate)`, losing their `# Examples` doctest)
    /// were previously only exercised via their `_from`/error-path siblings.
    /// This exercises the 0-arg wrappers' actual success path — resolving
    /// `~/.claude/mcp.json` via `HomeDir::from_env()` and returning a populated,
    /// looked-up entry — which no other test in this crate covered.
    #[test]
    fn test_list_and_get_mcp_server_success_via_default_path() {
        if !process_per_test("test_list_and_get_mcp_server_success_via_default_path") {
            return;
        }
        let temp = tempfile::TempDir::new().unwrap();
        let claude_dir = temp.path().join(".claude");
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::write(
            claude_dir.join("mcp.json"),
            r#"{"mcpServers": {"github": {"command": "node", "args": ["server.js"]}}}"#,
        )
        .unwrap();

        let home_env = HomeEnv::set(temp.path());

        let list_result = list_mcp_servers();
        let get_result = get_mcp_server("github");

        drop(home_env);

        let servers = list_result.expect("list_mcp_servers must resolve the default path");
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].0, "github");

        let (id, _config, entry) =
            get_result.expect("get_mcp_server must find the configured server");
        assert_eq!(id.as_str(), "github");
        assert_matches!(
            entry.transport,
            McpTransport::Stdio { ref command, .. } if command == "node");
    }

    /// Regression test for #311 review S4: `get_mcp_server` must accept a
    /// legitimate `mcp.json` key that isn't already `[a-z0-9-]` (mixed case,
    /// underscores) — it is shared by `introspect`/`server`, which have no
    /// need for the id to be a filesystem-safe slug. Only `generate`'s own
    /// sink (`resolve_server_dir_name` in `generate.rs`) enforces that
    /// constraint, since only `generate` turns the id into a directory name.
    #[test]
    fn test_get_mcp_server_accepts_non_slug_shaped_config_key() {
        if !process_per_test("test_get_mcp_server_accepts_non_slug_shaped_config_key") {
            return;
        }
        let temp = tempfile::TempDir::new().unwrap();
        let claude_dir = temp.path().join(".claude");
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::write(
            claude_dir.join("mcp.json"),
            r#"{"mcpServers": {"claude_ai_Gmail": {"command": "node", "args": ["server.js"]}}}"#,
        )
        .unwrap();

        let home_env = HomeEnv::set(temp.path());

        let get_result = get_mcp_server("claude_ai_Gmail");

        drop(home_env);

        let (id, _config, _entry) =
            get_result.expect("get_mcp_server must not reject a non-slug-shaped mcp.json key");
        assert_eq!(id.as_str(), "claude_ai_Gmail");
    }

    /// Regression test for #305/#304: an entry present in `mcp.json` but whose `url` fails
    /// `build_core_config`'s scheme validation must still be found by `get_mcp_server_entry` —
    /// distinct from `get_mcp_server`, which eagerly runs that validation and previously made
    /// this case indistinguishable from a genuinely absent entry to its callers.
    #[test]
    fn test_get_mcp_server_entry_finds_entry_that_fails_config_validation() {
        if !process_per_test("test_get_mcp_server_entry_finds_entry_that_fails_config_validation") {
            return;
        }
        let temp = tempfile::TempDir::new().unwrap();
        let claude_dir = temp.path().join(".claude");
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::write(
            claude_dir.join("mcp.json"),
            r#"{"mcpServers": {"badscheme": {"type": "http", "url": "not-a-url"}}}"#,
        )
        .unwrap();

        let home_env = HomeEnv::set(temp.path());

        let entry_result = get_mcp_server_entry("badscheme");

        drop(home_env);

        let (id, entry) = entry_result.expect(
            "get_mcp_server_entry must find the entry even though its url fails validation",
        );
        assert_eq!(id.as_str(), "badscheme");
        let config_err = build_core_config(&entry).expect_err(
            "the entry's url is expected to fail build_core_config's scheme validation",
        );
        // Regression coverage for #304: `validate_command` interpolates this error's `Display`
        // into its "invalid configuration" message. It must describe the actual validation
        // failure, not read like the unrelated "not found" message reserved for a genuinely
        // absent entry.
        let message = config_err.to_string();
        assert!(
            !message.to_lowercase().contains("not found"),
            "build_core_config's error must not read like a not-found message, got: {message}"
        );
    }
}
