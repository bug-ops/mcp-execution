//! One server definition as a configuration file holds it: its parsed form and why it may be
//! unusable.
//!
//! The same shape serves `~/.claude/mcp.json` and the Claude Code registrations; where the two
//! differ is the [`EntryDialect`].

use crate::formatters::escape_error_text;
use mcp_execution_core::{
    KeyExchangePolicy, REDACTED_PLACEHOLDER, RedactedItems, RedactedMapValues, RedactedUrl,
    ServerConfig, ServerConfigBuilder, sanitize_path_for_error,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use tracing::warn;

/// Why an entry cannot be used by this tool.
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
    /// A registration relies on a Claude Code option that this tool does not implement.
    HostOption(HostOption),
    /// The name is not a valid server id.
    InvalidName,
}

/// A Claude Code option without which an entry cannot be used, and which this tool does not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostOption {
    /// `headersHelper`, a command that prints request headers.
    HeadersHelper,
    /// `oauth`, the OAuth settings of a remote server.
    OAuth,
}

impl HostOption {
    const ALL: [Self; 2] = [Self::HeadersHelper, Self::OAuth];

    const fn key(self) -> &'static str {
        match self {
            Self::HeadersHelper => "headersHelper",
            Self::OAuth => "oauth",
        }
    }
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
            Self::HostOption(option) => write!(
                f,
                "field \"{}\" is a Claude Code option that this tool does not implement",
                option.key()
            ),
            Self::InvalidName => f.write_str("the name is not a valid server id"),
        }
    }
}

/// Which file an entry comes from, for the few rules that differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryDialect {
    /// `~/.claude/mcp.json`, read as this project has always read it.
    McpJson,
    /// A registration of Claude Code in local, project or user scope.
    Host,
}

/// Fields of a registration that change nothing for this tool.
const IGNORED_HOST_FIELDS: [&str; 3] = ["timeout", "alwaysLoad", "discoveryCache"];

/// Parses one entry without ever repeating its values: serde's own type errors quote them.
///
/// A [`EntryDialect::Host`] entry may spell `http` as `streamable-http`; its `cwd` is dropped,
/// as Claude Code ignores it.
pub fn parse_entry(value: &Value, dialect: EntryDialect) -> ConfigEntry {
    let Some(fields) = value.as_object() else {
        return Err(UnsupportedEntry::NotAnObject);
    };
    match dialect {
        EntryDialect::McpJson => parse_fields(value, fields),
        EntryDialect::Host => {
            if let Some(option) = HostOption::ALL
                .into_iter()
                .find(|option| fields.contains_key(option.key()))
            {
                return Err(UnsupportedEntry::HostOption(option));
            }
            let mut fields = fields.clone();
            fields.retain(|key, _| key != "cwd" && !IGNORED_HOST_FIELDS.contains(&key.as_str()));
            if let Some(tag) = fields.get_mut("type")
                && tag == "streamable-http"
            {
                *tag = Value::from("http");
            }
            parse_fields(&Value::Object(fields.clone()), &fields)
        }
    }
}

/// The keys of `entry` that nothing reads for an entry of `transport`, sorted.
pub fn ignored_fields<'a>(entry: &'a Value, transport: &McpTransport) -> Vec<&'a str> {
    let Some(fields) = entry.as_object() else {
        return Vec::new();
    };
    let unused: &[&str] = match transport {
        McpTransport::Stdio { .. } => &["headers", "requirePostQuantum"],
        McpTransport::Http { .. } | McpTransport::Sse { .. } => &["args", "env"],
    };
    let mut ignored: Vec<&str> = fields
        .keys()
        .map(String::as_str)
        .filter(|key| !KNOWN_FIELDS.contains(key) || unused.contains(key))
        .collect();
    ignored.sort_unstable();
    ignored
}

/// The keys of [`RawMcpServerEntry`].
const KNOWN_FIELDS: [&str; 10] = [
    "type",
    "command",
    "args",
    "env",
    "cwd",
    "url",
    "headers",
    "requirePostQuantum",
    "connectTimeoutSecs",
    "discoverTimeoutSecs",
];

fn parse_fields(value: &Value, fields: &serde_json::Map<String, Value>) -> ConfigEntry {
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

/// One server entry of a configuration file.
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
                "server entry has unrecognized field(s), ignoring: {}",
                escape_error_text(&keys.join(", "))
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

/// Applies transport-specific settings onto a fresh [`ServerConfig`] builder.
///
/// The single place where [`ServerConfig::builder()`] is invoked; both the entry path of the
/// registry and the CLI-flag path funnel through this.
pub fn builder_for_transport(transport: McpTransport) -> ServerConfigBuilder {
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

/// One entry: usable, or the reason this tool cannot use it.
///
/// A configuration file is shared with other MCP clients, so an unsupported entry must not
/// make the other entries unusable.
pub type ConfigEntry = std::result::Result<McpServerEntry, UnsupportedEntry>;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn host(value: &Value) -> ConfigEntry {
        parse_entry(value, EntryDialect::Host)
    }

    fn mcp_json(entry: &str) -> ConfigEntry {
        parse_entry(&serde_json::from_str(entry).unwrap(), EntryDialect::McpJson)
    }

    /// Parses an entry that must be unsupported and returns the printed reason.
    fn unsupported_reason(entry: &str) -> String {
        mcp_json(entry).unwrap_err().to_string()
    }

    #[test]
    fn a_minimal_entry_is_a_stdio_server_without_arguments() {
        let McpTransport::Stdio {
            command, args, env, ..
        } = mcp_json(r#"{"command": "python"}"#).unwrap().transport
        else {
            panic!("not stdio");
        };

        assert_eq!(command, "python");
        assert_eq!(args, Vec::<String>::new());
        assert_eq!(env.len(), 0);
    }

    #[test]
    fn the_transport_is_told_by_the_type_or_the_url() {
        assert!(matches!(
            mcp_json(r#"{"url": "https://h/mcp"}"#).unwrap().transport,
            McpTransport::Http { .. }
        ));
        assert!(matches!(
            mcp_json(r#"{"type": "sse", "url": "https://h/sse"}"#)
                .unwrap()
                .transport,
            McpTransport::Sse { .. }
        ));
    }

    #[test]
    fn an_entry_that_does_not_fit_one_transport_names_the_field() {
        assert!(unsupported_reason(r#"{"type": "http"}"#).contains("url"));
        assert!(
            unsupported_reason(r#"{"type": "http", "url": "https://h", "command": "node"}"#)
                .contains("command")
        );
        assert!(unsupported_reason(r#"{"command": "node", "url": "https://h"}"#).contains("url"));
        for entry in [r"{}", r#"{"disabled": true}"#] {
            let reason = unsupported_reason(entry);
            assert!(reason.contains("command"), "{reason}");
            assert!(reason.contains("url"), "{reason}");
        }
        assert_eq!(
            unsupported_reason(r#"{"command": "node", "args": "x"}"#),
            "field \"args\" has a value of the wrong type"
        );
        assert!(unsupported_reason(r#"{"type": "ws", "url": "ws://x"}"#).contains("\"ws\""));
        assert!(unsupported_reason(r#""nonsense""#).contains("not a JSON object"));
    }

    #[test]
    fn unsupported_reason_never_repeats_an_entry_value() {
        let secret = "sk-verySECRETtoken";
        for entry in [
            format!(r#"{{"command": "node", "env": "TOKEN={secret}"}}"#),
            format!(r#"{{"command": "node", "args": "{secret}"}}"#),
            format!(r#"{{"type": "Bearer {secret}"}}"#),
            format!(r#""{secret}""#),
        ] {
            let reason = unsupported_reason(&entry);
            assert!(!reason.contains(secret), "{reason}");
        }
    }

    #[test]
    fn a_field_of_another_client_does_not_refuse_the_entry() {
        mcp_json(r#"{"command": "node", "disabled": false, "description": "x"}"#).unwrap();
    }

    #[test]
    fn a_required_hybrid_exchange_is_a_stdio_entry_error_only_when_true() {
        let strict = r#"{"command": "node", "requirePostQuantum": true}"#;
        assert!(unsupported_reason(strict).contains("requirePostQuantum"));

        mcp_json(r#"{"command": "node", "requirePostQuantum": false}"#).unwrap();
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
    fn debug_output_of_an_entry_redacts_its_secrets() {
        let secret = "sk-verySECRETtoken1234567890";
        let entry = json!({"type": "http", "url": "https://h/mcp",
            "headers": {"Authorization": format!("Bearer {secret}")}});
        let raw = json!({"command": "node", "args": ["--api-key", secret],
            "env": {"GITHUB_TOKEN": secret}, "someUnknownSecret": secret});

        let parsed = format!("{:?}", host(&entry).unwrap());
        let raw = format!("{:?}", RawMcpServerEntry::deserialize(&raw).unwrap());

        assert!(parsed.contains("Authorization"), "{parsed}");
        assert!(!parsed.contains(secret), "{parsed}");
        for shown in ["GITHUB_TOKEN", "someUnknownSecret", "node"] {
            assert!(raw.contains(shown), "{raw}");
        }
        assert!(!raw.contains(secret), "{raw}");
    }

    #[test]
    fn streamable_http_is_an_alias_in_registrations_only() {
        let value = json!({"type": "streamable-http", "url": "https://h/mcp"});

        assert!(matches!(
            host(&value).unwrap().transport,
            McpTransport::Http { .. }
        ));
        assert!(matches!(
            parse_entry(&value, EntryDialect::McpJson),
            Err(UnsupportedEntry::Transport(Some(tag))) if tag == "streamable-http"
        ));
    }

    #[test]
    fn options_this_tool_does_not_run_make_a_registration_unusable() {
        for key in ["headersHelper", "oauth"] {
            let value = json!({"type": "http", "url": "https://h/mcp", key: "x"});

            let reason = host(&value).unwrap_err().to_string();

            assert!(reason.contains(key), "{reason}");
            parse_entry(&value, EntryDialect::McpJson).unwrap();
        }
    }

    #[test]
    fn the_working_directory_of_a_registration_is_ignored() {
        let value = json!({"command": "node", "cwd": "/x", "timeout": 5});

        let McpTransport::Stdio { cwd, .. } = host(&value).unwrap().transport else {
            panic!("not stdio");
        };

        assert_eq!(cwd, None);
    }

    #[test]
    fn ignored_fields_are_the_keys_the_transport_does_not_read() {
        let value = serde_json::json!({
            "command": "c", "zeta": 1, "alpha": 2, "headers": {}, "args": [], "env": {}
        });
        let stdio = McpTransport::Stdio {
            command: "c".to_string(),
            args: Vec::new(),
            env: HashMap::new(),
            cwd: None,
        };
        let http = McpTransport::Http {
            url: "https://h".to_string(),
            headers: HashMap::new(),
            key_exchange: KeyExchangePolicy::PreferHybrid,
        };

        assert_eq!(ignored_fields(&value, &stdio), ["alpha", "headers", "zeta"]);
        assert_eq!(
            ignored_fields(&value, &http),
            ["alpha", "args", "env", "zeta"]
        );
    }
}
