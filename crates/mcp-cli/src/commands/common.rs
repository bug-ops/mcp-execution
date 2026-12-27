//! Common utilities shared across CLI commands.
//!
//! Provides shared functionality for building server configurations from CLI arguments and
//! for the server a command was given, by name or by flags. Names are resolved by the
//! [`registry`](crate::registry).

use crate::registry::entry::{McpTransport, builder_for_transport};
use crate::registry::{LaunchableEntry, ServerRegistry, WrittenDefinition};
use anyhow::{Context, Result};
use mcp_execution_core::helper_protocol::RUN_MARKER_ENV;
use mcp_execution_core::metadata::{
    METADATA_FILE_NAME, MetadataReadError, ServerMetadata, read_server_metadata,
    read_server_metadata_async,
};
use mcp_execution_core::provenance::DefinitionFingerprint;
use mcp_execution_core::{
    Error as CoreError, HomeDir, KeyExchangePolicy, RedactedItems, RedactedUrl, ServerConfig,
    ServerId, ServerIdSlugError, ServerSlug, sanitize_path_for_error,
};
pub use mcp_execution_core::{ServersDir, SkillsDir};
use mcp_execution_skill::MAX_SERVER_ID_LENGTH;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracing::debug;
use url::Url;

/// Whether `error` is a refusal for a missing sign-in or scope. Its own message names that
/// cause, so a command reports it as it is, not as a generic connection failure (FR-001 of issue
/// #787).
#[must_use]
pub const fn is_sign_in_refusal(error: &CoreError) -> bool {
    matches!(
        error,
        CoreError::SignInRequired { .. } | CoreError::InsufficientScope { .. }
    )
}

/// `error` of a connection to a server, with `context` above it unless it
/// [`is_sign_in_refusal`].
pub fn connection_error(error: CoreError, context: impl FnOnce() -> String) -> anyhow::Error {
    if is_sign_in_refusal(&error) {
        error.into()
    } else {
        anyhow::Error::new(error).context(context())
    }
}

/// Fallback slug used when a URL sanitizes down to nothing (e.g. no host).
const FALLBACK_SERVER_ID_SLUG: &str = "http-server";

/// Path of `~/.claude/mcp.json`, the configuration file of this project.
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
    /// Load the configured server of this name.
    Config {
        /// Server name as `server list` shows it.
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

/// A server selected by name or by flags, with the digests of its definition.
///
/// The digests are computed when the value is made and nothing can be changed afterwards, so
/// they always describe what [`config`](Self::config) starts.
#[derive(Debug, Clone)]
pub struct ResolvedServer {
    id: ServerId,
    config: ServerConfig,
    written: WrittenDefinition,
    definition: DefinitionFingerprint,
    expanded: DefinitionFingerprint,
    origin: String,
    accepts_unrecorded: bool,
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
    /// Pairs `config`, which nothing expanded, with the digest of its definition.
    #[must_use]
    pub fn new(id: ServerId, config: ServerConfig) -> Self {
        let written = WrittenDefinition::of_config(&config);
        let definition = DefinitionFingerprint::compute(&written);
        Self {
            id,
            config,
            written,
            definition: definition.clone(),
            expanded: definition,
            origin: "~/.claude/mcp.json".to_string(),
            accepts_unrecorded: true,
        }
    }

    /// Takes a server the registry made launchable; `origin` names its source in messages.
    #[must_use]
    pub fn from_entry(entry: LaunchableEntry, origin: impl FnOnce(&Path) -> String) -> Self {
        let launch = entry.into_launch();
        Self {
            id: launch.id,
            config: launch.config,
            definition: DefinitionFingerprint::compute(&launch.written),
            written: launch.written,
            expanded: launch.expanded,
            origin: origin(&launch.source.file),
            accepts_unrecorded: launch.accepts_unrecorded,
        }
    }

    /// The definition as written, the only one a generated package may record.
    #[must_use]
    pub const fn written(&self) -> &WrittenDefinition {
        &self.written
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
    /// The definition as written and as expanded are both accepted. `None` is accepted when the
    /// name resolves to `mcp.json`, the only named source a package without a record can come
    /// from, or to a registration that defines it the same way.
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
        let matches = recorded.map_or(self.accepts_unrecorded, |recorded| {
            *recorded == self.definition || *recorded == self.expanded
        });
        if matches {
            return Ok(());
        }
        // A server id holds none of the characters `shell_word` refuses.
        let name = shell_command_word(self.id.as_str());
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
            "server '{}' in {} is not defined as it was when its package was generated; check \
             the definition, then run: mcp-execution-cli generate --from-config {name}{directory}",
            self.id, self.origin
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

/// `text` as one word of a command for the shell of this host, or `<name>` when no quoting of it
/// suits that shell.
pub fn shell_command_word(text: &str) -> Cow<'_, str> {
    shell_word(text, ShellSyntax::HOST).unwrap_or(Cow::Borrowed("<name>"))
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
/// already-validated [`ServerSource`], either by name through the registry
/// (`ServerSource::Config`) or building directly from CLI transport flags
/// (`ServerSource::Flags`).
///
/// The single place `generate` and `introspect` share for this "config file
/// vs. CLI flags" branch, since both commands accept the identical flag
/// surface.
///
/// # Errors
///
/// Returns an error if `source` is `Config` and the name is not found or the server must not be
/// started (see [`ServerRegistry::launch`]), or if `source` is `Flags` and the resulting
/// [`ServerConfig`] fails security validation.
pub fn resolve_server_config(source: ServerSource) -> Result<ResolvedServer> {
    match source {
        ServerSource::Config { name } => {
            debug!("Resolving configured server: {name}");
            let registry = ServerRegistry::load()?;
            let entry = registry.launch(&name)?;
            Ok(ResolvedServer::from_entry(entry, |file| {
                registry.display_path(file)
            }))
        }
        ServerSource::Flags {
            transport,
            connect_timeout_secs,
            discover_timeout_secs,
        } => {
            let (id, config) =
                build_server_config(transport, connect_timeout_secs, discover_timeout_secs)?;
            Ok(ResolvedServer::new(id, config))
        }
    }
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
#[cfg(unix)]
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

    /// Directory overrides; removed so state, config and host paths follow the redirected home.
    const OVERRIDE_VARS: [&str; 3] = ["XDG_STATE_HOME", "XDG_CONFIG_HOME", "CLAUDE_CONFIG_DIR"];

    /// Points the home directory (`HOME`, and `USERPROFILE` on Windows) at a directory and clears
    /// the directory overrides until dropped, then restores every variable, even on panic.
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
                .chain(OVERRIDE_VARS)
                .map(|name| (name, std::env::var_os(name)))
                .collect();
            // SAFETY: the assert above guarantees this process runs one test only, and the test
            // owns its thread and any tasks it spawns, so nothing reads or writes these
            // variables concurrently.
            unsafe {
                for name in HOME_VARS {
                    std::env::set_var(name, home);
                }
                for name in OVERRIDE_VARS {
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
    use super::*;
    use crate::registry::entry::key_exchange_policy;
    use mcp_execution_core::Transport;
    use std::assert_matches;

    #[test]
    fn a_connection_context_is_not_put_above_a_refusal() {
        let server = ServerId::new("s").unwrap();
        let refusal = CoreError::InsufficientScope {
            server: server.clone(),
            scope: None,
        };
        let failure = CoreError::ConnectionFailed {
            server,
            source: "down".into(),
        };
        let context = || "failed to connect".to_string();

        let reported = connection_error(refusal, context).to_string();
        assert!(reported.starts_with("insufficient scope"), "{reported}");
        let reported = connection_error(failure, context).to_string();
        assert_eq!(reported, "failed to connect");
    }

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
}
