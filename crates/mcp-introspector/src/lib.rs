//! MCP server introspection using rmcp official SDK.
//!
//! This crate provides functionality to discover MCP server capabilities, tools,
//! resources, and prompts using the official rmcp SDK. It enables automatic
//! extraction of tool schemas for code generation.
//!
//! # Architecture
//!
//! The introspector connects to MCP servers via stdio (subprocess) or
//! Streamable HTTP transport (used for both `Transport::Http` and
//! `Transport::Sse`) and uses rmcp's `ServiceExt` trait to query server
//! capabilities. Discovery results are returned to the caller, which feeds them to
//! the code generation phases.
//!
//! # Examples
//!
//! ```no_run
//! use mcp_execution_introspector::Introspector;
//! use mcp_execution_core::{ServerId, ServerConfig};
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let introspector = Introspector::new();
//!
//! // Connect to github server
//! let server_id = ServerId::new("github").unwrap();
//! let config = ServerConfig::builder()
//!     .command("github-server".to_string())
//!     .build()?;
//!
//! let info = introspector
//!     .discover_server(server_id, &config)
//!     .await?;
//!
//! println!("Server: {} v{}", info.name, info.version);
//! println!("Tools found: {}", info.tools.len());
//!
//! for tool in &info.tools {
//!     println!("  - {}: {}", tool.name, tool.description);
//! }
//! # Ok(())
//! # }
//! ```

#![warn(missing_docs, missing_debug_implementations)]
#![forbid(unsafe_code)]

mod codec;
mod http_client;
mod process_tree;
#[cfg(unix)]
mod server_stderr;
mod session;
mod sign_in_store;
mod skills;
#[cfg(test)]
mod test_log;

// Shared with `mcp-execution-server`'s request stream; not part of this crate's API.
#[doc(hidden)]
pub use codec::{DecodedFrame, RecoveringCodec};
// Shared with the binaries and the CLI's script runner; not part of this crate's API.
#[doc(hidden)]
pub use process_tree::{ProcessTree, kill_spawned_processes};
pub use session::{CallTimeout, ServerText, Session, ToolCall, ToolCallOutcome};
// Shared with the sign-in commands of the CLI; not part of this crate's API.
#[cfg(any(test, feature = "test-fixtures"))]
#[doc(hidden)]
pub use sign_in_store::MemorySecretStore;
#[doc(hidden)]
pub use sign_in_store::{
    PartIndex, RecordKey, SecretBytes, SecretStore, SecretStoreError, SignInStore,
    SignInStoreError, Slot,
};
pub use skills::{ServerSkills, SkillDiscovery, SkillInfo};

use futures_util::StreamExt;
use futures_util::stream::{self, Stream};
use http::{HeaderName, HeaderValue};
use http_client::{CheckedHttpClient, SignInGate, WithHttpCauses, build_http_client};
use mcp_execution_core::annotations::{AnnotationTitle, Hint, ToolAnnotations};
use mcp_execution_core::helper_protocol::MAX_RESPONSE_LINE_BYTES;
use mcp_execution_core::provenance::ToolDigestEntry;
use mcp_execution_core::untrusted::{MAX_UNTRUSTED_FIELD_LEN, sanitize_untrusted_text};
use mcp_execution_core::{
    Error, KeyExchangePolicy, ResourceKind, Result, ServerConfig, ServerId, ToolName, Transport,
    counted, validate_server_config,
};
use rmcp::RoleClient;
use rmcp::ServiceExt;
use rmcp::service::{RxJsonRpcMessage, TxJsonRpcMessage};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::async_rw::{JsonRpcMessageCodec, JsonRpcMessageCodecError};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde::{Deserialize, Serialize};
use session::close_client;
use std::borrow::Cow;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::task::Poll;
use std::time::Duration;
use tokio::io::AsyncRead;
use tokio_util::codec::{FramedRead, FramedWrite};
use url::{Host, Url};

/// Maximum number of tools accepted from a single MCP server's `list_all_tools` response
/// (denial-of-service protection, CWE-400).
///
/// Re-exported from `mcp-execution-core`, where it is shared with the skill scan so the two
/// bounds cannot drift.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::MAX_TOOL_COUNT;
///
/// assert_eq!(MAX_TOOL_COUNT, 1000);
/// ```
pub use mcp_execution_core::metadata::MAX_TOOL_COUNT;

/// Compiles the README examples as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

/// Maximum byte length for a single tool's `name`, as reported by the server.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::MAX_TOOL_NAME_LEN;
///
/// assert!(MAX_TOOL_NAME_LEN > 0);
/// ```
pub const MAX_TOOL_NAME_LEN: usize = 256;

/// Maximum byte length for a single tool's `description`, as reported by the server.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::MAX_TOOL_DESCRIPTION_LEN;
///
/// assert!(MAX_TOOL_DESCRIPTION_LEN > 0);
/// ```
pub const MAX_TOOL_DESCRIPTION_LEN: usize = 8 * 1024;

/// Maximum byte length kept of the server `name` reported in the MCP handshake.
///
/// Longer values are truncated at a character boundary rather than rejected: the name is
/// display-only, and a verbose server should stay usable. Bounding it here keeps `_meta.json`
/// inside the size the skill scan accepts.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::MAX_SERVER_NAME_LEN;
///
/// assert!(MAX_SERVER_NAME_LEN > 0);
/// ```
pub const MAX_SERVER_NAME_LEN: usize = 256;

/// Maximum byte length kept of the server `version` reported in the MCP handshake.
///
/// Truncated, not rejected, for the same reasons as [`MAX_SERVER_NAME_LEN`].
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::MAX_SERVER_VERSION_LEN;
///
/// assert!(MAX_SERVER_VERSION_LEN > 0);
/// ```
pub const MAX_SERVER_VERSION_LEN: usize = 64;

/// Maximum serialized JSON byte size for a single tool's `input_schema`, as reported by the
/// server.
///
/// Kept small deliberately (~10x any real MCP tool schema observed in practice) since this is
/// the dominant term in every derived downstream budget (`mcp_execution_codegen`'s
/// `MAX_GENERATED_BYTES`, `mcp_execution_files`'s `MAX_EXPORT_BYTES`, and
/// `mcp_execution_server::state`'s `MAX_TOTAL_PENDING_BYTES`, per issue #198's M1 fix) — a
/// single generous byte-size input here multiplies through every layer that derives its own
/// budget from `MAX_TOOL_COUNT * MAX_SCHEMA_SIZE_BYTES`. Previously 256KB, which propagated
/// out to a ~1GB pending-session budget and a ~541MB generate/export budget; shrinking this one
/// source constant 4x shrinks all of those proportionally without any structural change.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::MAX_SCHEMA_SIZE_BYTES;
///
/// assert!(MAX_SCHEMA_SIZE_BYTES > 0);
/// ```
pub const MAX_SCHEMA_SIZE_BYTES: usize = 64 * 1024;

/// Maximum size, in bytes, of a single newline-delimited JSON-RPC response line read from a
/// stdio MCP server's stdout during introspection (issue #225). Lines exceeding this are
/// discarded rather than buffered without bound.
///
/// `rmcp`'s default transport for a raw `(ChildStdout, ChildStdin)` pair (`AsyncRwTransport`)
/// reads lines via an unbounded `read_until`, bypassing [`JsonRpcMessageCodec`]'s `max_length`
/// entirely — see [`bounded_response_stream`], which wires stdout through the codec directly
/// instead. No shared line-size constant exists elsewhere in the workspace to reuse, so this
/// matches `mcp-execution-server`'s `MAX_REQUEST_LINE_SIZE` value for consistency — though not
/// its derivation: that constant was sized from measured real payloads on a different trust
/// boundary (inbound requests from an already-trusted local client). This one bounds an
/// untrusted MCP server's responses and is deliberately *not* sized to the crate's own
/// worst-case accepted `tools/list` response: [`MAX_TOOL_COUNT`] (1000) tools at up to
/// [`MAX_SCHEMA_SIZE_BYTES`] (64 KiB) each for input and output schema, plus
/// [`MAX_TOOL_DESCRIPTION_LEN`] (8 KiB), allows a single unpaginated response over 100 MB —
/// setting the cap that high would defeat the point of bounding memory here. A conforming
/// server is expected to paginate a tool list that large; one that instead sends it as a
/// single line over this cap fails at once with [`Error::ResourceLimitExceeded`].
/// `tokio_util`'s internal read buffer also grows by doubling and is only checked against this
/// bound after a read fills whatever capacity it already reserved, so an attacker's oversized
/// line can push peak buffer capacity to roughly 4x this value before it is rejected — still
/// strictly bounded, just not 1:1 with the cap (mirrors `mcp-execution-server`'s own documented
/// behavior for the same codec).
const MAX_RESPONSE_LINE_SIZE: usize = MAX_RESPONSE_LINE_BYTES;

/// Cap on a single SSE event of the HTTP/SSE transport.
///
/// The three HTTP limits are set in [`connect_http_client`] rather than left to `rmcp`'s
/// defaults, so an upstream change cannot silently loosen them. Each equals the current
/// default. This one stays above the stdio line cap so that no working server is refused.
const HTTP_MAX_SSE_EVENT_SIZE: usize = 16 * 1024 * 1024;

/// Cap on a complete `application/json` reply of the HTTP transport.
const HTTP_MAX_JSON_RESPONSE_SIZE: usize = 16 * 1024 * 1024;

/// Cap on the prefix read of a non-success HTTP response body; it reaches no error (#888).
const HTTP_MAX_ERROR_RESPONSE_SIZE: usize = 64 * 1024;

/// Information about an MCP server.
///
/// Contains metadata about the server including its name, version,
/// available tools, and supported capabilities.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::{ServerInfo, ServerCapabilities};
/// use mcp_execution_core::ServerId;
///
/// let mut capabilities = ServerCapabilities::default();
/// capabilities.supports_tools = true;
/// let info = ServerInfo::new(
///     ServerId::new("example").unwrap(),
///     "Example Server".to_string(),
///     "1.0.0".to_string(),
///     vec![],
///     capabilities,
/// );
///
/// assert_eq!(info.name, "Example Server");
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ServerInfo {
    /// Unique server identifier
    pub id: ServerId,
    /// Human-readable server name
    pub name: String,
    /// Server version string
    pub version: String,
    /// List of available tools
    pub tools: Vec<ToolInfo>,
    /// Server capabilities
    pub capabilities: ServerCapabilities,
}

/// Information about an MCP tool.
///
/// Contains the tool's name, description, and JSON schema for input validation.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::ToolInfo;
/// use mcp_execution_core::ToolName;
/// use serde_json::json;
///
/// let tool = ToolInfo::new(
///     ToolName::new("send_message").unwrap(),
///     "Sends a message".to_string(),
///     json!({
///         "type": "object",
///         "properties": {
///             "chat_id": {"type": "string"},
///             "text": {"type": "string"}
///         },
///         "required": ["chat_id", "text"]
///     }),
/// );
///
/// assert_eq!(tool.name.as_str(), "send_message");
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ToolInfo {
    /// Tool name
    pub name: ToolName,
    /// Human-readable description of what the tool does
    pub description: String,
    /// JSON Schema for tool input parameters
    pub input_schema: serde_json::Value,
    /// Optional JSON Schema for tool output (if provided by server)
    pub output_schema: Option<serde_json::Value>,
    /// Annotations the server advertised for the tool, if any
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<ToolAnnotations>,
}

impl ServerInfo {
    /// Creates a description from every field.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::ServerId;
    /// use mcp_execution_introspector::{ServerCapabilities, ServerInfo};
    ///
    /// let info = ServerInfo::new(
    ///     ServerId::new("example").unwrap(),
    ///     "Example Server".to_string(),
    ///     "1.0.0".to_string(),
    ///     vec![],
    ///     ServerCapabilities::default(),
    /// );
    /// assert!(info.tools.is_empty());
    /// ```
    #[must_use]
    pub const fn new(
        id: ServerId,
        name: String,
        version: String,
        tools: Vec<ToolInfo>,
        capabilities: ServerCapabilities,
    ) -> Self {
        Self {
            id,
            name,
            version,
            tools,
            capabilities,
        }
    }
}

impl ToolInfo {
    /// Creates a tool description from its name, description and input schema; the output
    /// schema and annotations start as `None` and are set afterwards.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::ToolName;
    /// use mcp_execution_introspector::ToolInfo;
    ///
    /// let tool = ToolInfo::new(
    ///     ToolName::new("echo").unwrap(),
    ///     "Echo the input".to_string(),
    ///     serde_json::json!({"type": "object"}),
    /// );
    /// assert!(tool.output_schema.is_none());
    /// ```
    #[must_use]
    pub const fn new(name: ToolName, description: String, input_schema: serde_json::Value) -> Self {
        Self {
            name,
            description,
            input_schema,
            output_schema: None,
            annotations: None,
        }
    }

    /// Maps this tool to the borrowed view the generation digest is computed over.
    ///
    /// The only tool-to-digest mapping in the workspace: `generate` records the digest through
    /// it and `drift` recomputes it, so the two can never disagree about which fields count.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::ToolName;
    /// use mcp_execution_introspector::ToolInfo;
    /// use serde_json::json;
    ///
    /// let tool = ToolInfo::new(
    ///     ToolName::new("send_message").unwrap(),
    ///     "Sends a message".to_string(),
    ///     json!({"type": "object"}),
    /// );
    ///
    /// assert_eq!(tool.digest_entry().name, "send_message");
    /// ```
    #[must_use]
    pub fn digest_entry(&self) -> ToolDigestEntry<'_> {
        {
            let mut value =
                ToolDigestEntry::new(self.name.as_str(), &self.description, &self.input_schema);
            value.output_schema = self.output_schema.as_ref();
            value.annotations = self.annotations.as_ref();
            value
        }
    }
}

/// Who may cache a server's tool listing, as the server stated it.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::CacheScope;
///
/// assert_ne!(CacheScope::Public, CacheScope::Private);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CacheScope {
    /// Any client may cache and share the listing.
    Public,
    /// Only the requesting user's client may cache the listing.
    Private,
}

/// Freshness hints a server attached to its `tools/list` pages.
///
/// Across pages the most conservative value wins: the smallest `ttl`, and `Private` over
/// `Public`. A field is `None` when no page stated it. Hints are reported to the user and
/// never used to skip a request.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::ListingHints;
///
/// let hints = ListingHints::default();
/// assert!(hints.ttl.is_none() && hints.cache_scope.is_none());
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ListingHints {
    /// How long the server says the listing stays fresh.
    pub ttl: Option<Duration>,
    /// Who the server says may cache the listing.
    pub cache_scope: Option<CacheScope>,
}

impl ListingHints {
    /// Folds one page's hints into the running most-conservative value.
    fn absorb(&mut self, ttl_ms: Option<u64>, scope: Option<rmcp::model::CacheScope>) {
        if let Some(ms) = ttl_ms {
            let ttl = Duration::from_millis(ms);
            self.ttl = Some(self.ttl.map_or(ttl, |current| current.min(ttl)));
        }
        if let Some(scope) = scope {
            // `rmcp`'s scope enum is non-exhaustive: an unknown variant counts as private.
            let page_scope = match scope {
                rmcp::model::CacheScope::Public => CacheScope::Public,
                _ => CacheScope::Private,
            };
            self.cache_scope = Some(match (self.cache_scope, page_scope) {
                (Some(CacheScope::Private), _) | (_, CacheScope::Private) => CacheScope::Private,
                _ => CacheScope::Public,
            });
        }
    }
}

/// The result of [`Introspector::discover`]: the server description plus its listing hints.
///
/// # Examples
///
/// ```no_run
/// use mcp_execution_core::{ServerConfig, ServerId};
/// use mcp_execution_introspector::Introspector;
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let config = ServerConfig::builder().command("server".to_string()).build()?;
/// let discovery = Introspector::new()
///     .discover(ServerId::new("demo")?, &config)
///     .await?;
/// println!("{} tools, ttl {:?}", discovery.info.tools.len(), discovery.hints.ttl);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Discovery {
    /// The discovered server description.
    pub info: ServerInfo,
    /// Freshness hints the server attached to its listing.
    pub hints: ListingHints,
}

impl Discovery {
    /// Creates a discovery result from the server description and its listing hints.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_core::ServerId;
    /// use mcp_execution_introspector::{Discovery, ListingHints, ServerCapabilities, ServerInfo};
    ///
    /// let info = ServerInfo::new(
    ///     ServerId::new("example").unwrap(),
    ///     "Example".to_string(),
    ///     "1.0.0".to_string(),
    ///     vec![],
    ///     ServerCapabilities::default(),
    /// );
    /// let discovery = Discovery::new(info, ListingHints::default());
    /// assert!(discovery.hints.ttl.is_none());
    /// ```
    #[must_use]
    pub const fn new(info: ServerInfo, hints: ListingHints) -> Self {
        Self { info, hints }
    }
}

/// Server capabilities.
///
/// Indicates which MCP features the server supports.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::ServerCapabilities;
///
/// let mut caps = ServerCapabilities::default();
/// caps.supports_tools = true;
/// caps.supports_resources = true;
///
/// assert!(caps.supports_tools);
/// assert!(!caps.supports_prompts);
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ServerCapabilities {
    /// Server supports tool execution
    pub supports_tools: bool,
    /// Server supports resource access
    pub supports_resources: bool,
    /// Server supports prompts
    pub supports_prompts: bool,
}

/// MCP server introspector.
///
/// Discovers the tools of MCP servers using the official rmcp SDK.
///
/// The introspector is stateless: each [`discover_server`](Self::discover_server) call connects,
/// lists the tools and returns the result without retaining it.
///
/// # Thread Safety
///
/// This type is `Send` and `Sync`, allowing it to be used across thread
/// boundaries safely.
///
/// # Examples
///
/// ```no_run
/// use mcp_execution_introspector::Introspector;
/// use mcp_execution_core::{ServerId, ServerConfig};
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let introspector = Introspector::new();
///
/// let server_id = ServerId::new("server1").unwrap();
/// let config = ServerConfig::builder()
///     .command("server1-cmd".to_string())
///     .build()?;
/// let info = introspector.discover_server(server_id, &config).await?;
/// println!("Server has {} tools", info.tools.len());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Default)]
pub struct Introspector;

impl Introspector {
    /// Creates a new introspector.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_introspector::Introspector;
    ///
    /// let _introspector = Introspector::new();
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Connects to an MCP server and discovers its tools.
    ///
    /// The transport comes from `config`: a stdio server is spawned for this call and killed
    /// before it returns, an HTTP or SSE server is reached over Streamable HTTP. The tool list
    /// is read page by page and rejected once it exceeds [`MAX_TOOL_COUNT`]. Nothing is
    /// cached: every call connects again.
    ///
    /// `config` is validated when it is built or deserialized
    /// ([`ServerConfigBuilder::build`](mcp_execution_core::ServerConfigBuilder::build)); this
    /// method re-validates it with [`validate_server_config`] before spawning or connecting.
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - `config` fails [`validate_server_config`]
    /// - the server process cannot be spawned, or the connection or a request fails
    /// - a stdio server's reply does not decode ([`Error::ConnectionFailed`]) or a line it
    ///   writes to stdout exceeds the line cap ([`Error::ResourceLimitExceeded`])
    /// - the connect or discover timeout elapses ([`Error::Timeout`])
    /// - an HTTP server refuses with a `Bearer` challenge and the user sends no credential, in
    ///   an `Authorization` header or in the URL ([`Error::SignInRequired`], or
    ///   [`Error::InsufficientScope`] for a 403 that says `insufficient_scope`)
    /// - the tool count, or a tool's name, description or schema, exceeds its bound
    ///
    /// # Security
    ///
    /// Everything read from the server is size-bounded before it is kept.
    ///
    /// On stdio, a response line is capped at 4 MiB (issue #225). Free-form text on stdout is
    /// skipped. An oversized line, or a response that does not decode (nested past
    /// `serde_json`'s recursion limit, for example), fails discovery at once instead of
    /// leaving the request to time out (issue #834).
    ///
    /// Over HTTP and SSE, an `application/json` reply is capped at 16 MiB, an SSE event at
    /// 16 MiB, and the prefix read of an error body at 64 KiB; that body reaches no error. A
    /// reply over a cap fails the request.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use mcp_execution_introspector::Introspector;
    /// use mcp_execution_core::{ServerId, ServerConfig};
    ///
    /// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let introspector = Introspector::new();
    /// let server_id = ServerId::new("github").unwrap();
    /// let config = ServerConfig::builder()
    ///     .command("github-server".to_string())
    ///     .build()?;
    ///
    /// let info = introspector
    ///     .discover_server(server_id, &config)
    ///     .await?;
    ///
    /// println!("Found {} tools", info.tools.len());
    /// # Ok(())
    /// # }
    /// ```
    pub async fn discover_server(
        &self,
        server_id: ServerId,
        config: &ServerConfig,
    ) -> Result<ServerInfo> {
        self.discover(server_id, config)
            .await
            .map(|discovery| discovery.info)
    }

    /// Like [`discover_server`](Self::discover_server), but also returns the freshness hints
    /// the server attached to its tool listing.
    ///
    /// Conditions, errors and security notes are those of `discover_server`. The hints are the
    /// most conservative across pages and informational only: they never skip a request.
    ///
    /// # Errors
    ///
    /// Same as [`discover_server`](Self::discover_server).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use mcp_execution_core::{ServerConfig, ServerId};
    /// use mcp_execution_introspector::Introspector;
    ///
    /// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let config = ServerConfig::builder().command("server".to_string()).build()?;
    /// let discovery = Introspector::new()
    ///     .discover(ServerId::new("demo")?, &config)
    ///     .await?;
    /// println!("ttl: {:?}", discovery.hints.ttl);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn discover(&self, server_id: ServerId, config: &ServerConfig) -> Result<Discovery> {
        self.discover_on_one_connection(server_id, config, SkillsQuery::Skip)
            .await
            .map(|found| found.discovery)
    }

    /// Like [`discover`](Self::discover), but also asks a server that declares the Skills
    /// extension for its skills, over the same connection.
    ///
    /// Only names and descriptions are read, never skill content. A listing that fails, is
    /// malformed or exceeds the discover timeout is reported as
    /// [`ServerSkills::Unavailable`] and the tools are still returned. At most 100 skills are
    /// kept.
    ///
    /// # Errors
    ///
    /// Same as [`discover_server`](Self::discover_server); the skills listing adds none.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use mcp_execution_core::{ServerConfig, ServerId};
    /// use mcp_execution_introspector::Introspector;
    ///
    /// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let config = ServerConfig::builder().command("server".to_string()).build()?;
    /// let found = Introspector::new()
    ///     .discover_with_skills(ServerId::new("demo")?, &config)
    ///     .await?;
    /// println!("{:?}", found.skills);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn discover_with_skills(
        &self,
        server_id: ServerId,
        config: &ServerConfig,
    ) -> Result<SkillDiscovery> {
        self.discover_on_one_connection(server_id, config, SkillsQuery::List)
            .await
    }

    #[tracing::instrument(name = "discover", skip_all, fields(server_id = %server_id))]
    async fn discover_on_one_connection(
        &self,
        server_id: ServerId,
        config: &ServerConfig,
        skills: SkillsQuery,
    ) -> Result<SkillDiscovery> {
        tracing::info!("Discovering MCP server: {}", server_id);

        // Defense in depth: since #313, `ServerConfig` can only be obtained already validated
        // (`ServerConfigBuilder::build` or its `Deserialize` impl both run
        // `validate_server_config` internally, and its fields are private). Re-validating here
        // anyway keeps this method self-defending against a future construction path that
        // forgets to, rather than relying solely on that invariant holding elsewhere.
        validate_server_config(config)?;

        let discovery = match config.transport() {
            Transport::Stdio { command, .. } => {
                discover_via_stdio_process(&server_id, command, config, skills).await?
            }
            Transport::Http { .. } | Transport::Sse { .. } => {
                // Boxed: inline it makes every caller's future large.
                Box::pin(discover_via_http(&server_id, config, skills)).await?
            }
            _ => return Err(Error::InvalidArgument("unsupported transport".to_string())),
        };

        let info = build_server_info(&server_id, discovery.peer_meta, discovery.tools)?;

        tracing::info!(
            "Successfully discovered {}",
            counted(info.tools.len(), "tool", "tools")
        );

        Ok(SkillDiscovery {
            discovery: Discovery {
                info,
                hints: discovery.hints,
            },
            skills: discovery.skills,
        })
    }
}

/// Whether a discovery also asks the server for its skills.
#[derive(Debug, Clone, Copy)]
enum SkillsQuery {
    Skip,
    List,
}

/// Server name, version, and feature-support flags extracted from an MCP
/// handshake result.
///
/// Replaces a positional `(String, String, bool, bool)` tuple that was
/// previously threaded through [`extract_peer_meta`] and its callers, where a
/// transposition of the two same-typed trailing `bool` fields would type-check
/// silently and produce wrong [`ServerCapabilities`] values (issue #207).
#[derive(Debug)]
struct PeerMeta {
    /// Human-readable server name from the handshake (or a fallback).
    server_name: String,
    /// Server version string from the handshake (or `"unknown"`).
    server_version: String,
    /// Whether the server advertised resource support.
    has_resources: bool,
    /// Whether the server advertised prompt support.
    has_prompts: bool,
}

/// Tools and handshake metadata discovered from a single introspection
/// round-trip.
///
/// Replaces a positional `(Vec<Tool>, String, String, bool, bool)` tuple
/// previously returned by [`discover_via_stdio_process`], [`discover_via_stdio`],
/// and [`discover_via_http`] (issue #207).
#[derive(Debug)]
struct DiscoveryResult {
    /// Tools reported by the server.
    tools: Vec<rmcp::model::Tool>,
    /// Handshake-derived server metadata and capability flags.
    peer_meta: PeerMeta,
    /// Listing freshness hints, most conservative across pages.
    hints: ListingHints,
    /// What the server said about its skills; `NotOffered` when it was not asked.
    skills: ServerSkills,
}

/// The program to start for `command`: a relative one that names a directory is looked up
/// from an absolute `cwd` on every platform, as Unix does by itself and Windows does not.
///
/// The join happens here and not before [`ServerConfig`] is built, because validation refuses
/// metacharacters that a directory name such as `proj (copy)` may contain. A bare name stays a
/// `PATH` lookup, and a relative `cwd` leaves the program as it is.
fn program_path<'a>(command: &'a str, cwd: Option<&Path>) -> Cow<'a, Path> {
    match cwd {
        Some(cwd) if cwd.is_absolute() && command.contains(std::path::is_separator) => {
            Cow::Owned(cwd.join(command))
        }
        _ => Cow::Borrowed(Path::new(command)),
    }
}

/// Spawns the MCP server subprocess of a stdio transport, with piped stdin/stdout so it can
/// be driven over stdio. The program is resolved by [`program_path`].
///
/// The returned [`ProcessTree`] stops the server and everything it started when dropped. That
/// covers the case where the future owning it is dropped half way, e.g. a caller racing
/// discovery against a cancellation signal via `tokio::select!`. Unlike rmcp's
/// `TokioChildProcess` cleanup (a `tokio::spawn`-ed background task that a short-lived runtime
/// can starve, per issue #132), the kill is sent synchronously inside `Drop`.
///
/// # Errors
///
/// Returns [`Error::ConnectionFailed`] if the process cannot be spawned
/// (e.g. the command does not exist or is not executable).
pub(crate) fn spawn_introspection_child(
    server_id: &ServerId,
    command: &str,
    config: &ServerConfig,
) -> Result<ProcessTree> {
    // `command` comes from the caller's `Transport::Stdio { command, .. }` destructure, so a
    // missing command is unrepresentable here — no `config.command().unwrap_or_default()`
    // fallback (and its empty-string sentinel) needed.
    let cwd = config.cwd().map(PathBuf::as_path);
    let mut command = tokio::process::Command::new(&*program_path(command, cwd));
    command.args(config.args());
    command.envs(config.env());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    command.stdin(Stdio::piped());
    command.stdout(Stdio::piped());
    #[cfg(unix)]
    server_stderr::forward_on_tostop_terminal(&mut command);

    // `command` is dropped on return, which closes this process's end of a forwarding pipe.
    ProcessTree::spawn(&mut command).map_err(|e| Error::ConnectionFailed {
        server: server_id.clone(),
        source: Box::new(e),
    })
}

/// Takes the piped stdout/stdin of a freshly spawned child.
///
/// # Errors
///
/// Returns [`Error::ConnectionFailed`] if either pipe was not captured.
pub(crate) fn take_child_stdio(
    server_id: &ServerId,
    child: &mut ProcessTree,
) -> Result<(tokio::process::ChildStdout, tokio::process::ChildStdin)> {
    let stdout = child.take_stdout().ok_or_else(|| Error::ConnectionFailed {
        server: server_id.clone(),
        source: Box::new(std::io::Error::other("child stdout was not captured")),
    })?;
    let stdin = child.take_stdin().ok_or_else(|| Error::ConnectionFailed {
        server: server_id.clone(),
        source: Box::new(std::io::Error::other("child stdin was not captured")),
    })?;
    Ok((stdout, stdin))
}

/// Spawns the stdio introspection child, drives discovery over it, and tears
/// it down afterward.
///
/// # Errors
///
/// Returns [`Error::ConnectionFailed`] if the process cannot be spawned or its
/// stdio pipes are unavailable, or propagates errors from [`discover_via_stdio`].
async fn discover_via_stdio_process(
    server_id: &ServerId,
    command: &str,
    config: &ServerConfig,
    skills: SkillsQuery,
) -> Result<DiscoveryResult> {
    let mut child = spawn_introspection_child(server_id, command, config)?;
    let stdio = take_child_stdio(server_id, &mut child)?;

    let discovery = discover_via_stdio(server_id, config, stdio, skills).await;

    // The server is spawned solely for this discovery round-trip, so its tree is stopped and
    // the leader reaped here, regardless of outcome.
    if let Err(kill_err) = child.kill_and_wait().await {
        tracing::warn!(
            "failed to terminate introspection child process for {server_id}: {kill_err}"
        );
    }

    discovery
}

/// Outcome of a single [`list_tools_bounded`] page fetch that isn't a plain success.
enum ListToolsBoundedError {
    /// The underlying rmcp request failed (connection, protocol, or server-side error).
    Service(rmcp::ServiceError),
    /// The accumulated tool count across pages fetched so far exceeded [`MAX_TOOL_COUNT`].
    /// Carries the accumulated count purely for the error message.
    TooMany(usize),
}

impl From<rmcp::ServiceError> for ListToolsBoundedError {
    fn from(e: rmcp::ServiceError) -> Self {
        Self::Service(e)
    }
}

/// Fetches a server's tool list page by page via `list_tools`, bailing out as soon as the
/// accumulated count exceeds [`MAX_TOOL_COUNT`] instead of buffering every page first the way
/// `Peer::list_all_tools` does (issue #198 S4): a malicious or misbehaving server can return an
/// arbitrarily large tool list across arbitrarily many pages, so checking the bound only after
/// the whole (potentially huge) response has already been collected does not actually bound
/// peak memory during discovery — only what gets kept afterward. This bails after the page
/// that first pushes the running total over the limit, so at most one page's worth of tools
/// beyond [`MAX_TOOL_COUNT`] is ever held at once.
async fn list_tools_bounded(
    client: &rmcp::service::RunningService<rmcp::RoleClient, ()>,
) -> std::result::Result<(Vec<rmcp::model::Tool>, ListingHints), ListToolsBoundedError> {
    let mut tools = Vec::new();
    let mut hints = ListingHints::default();
    let mut cursor = None;
    loop {
        let page = client
            .list_tools(Some(
                rmcp::model::PaginatedRequestParams::default().with_cursor(cursor),
            ))
            .await?;
        hints.absorb(page.ttl_ms, page.cache_scope);
        tools.extend(page.tools);

        if tools.len() > MAX_TOOL_COUNT {
            return Err(ListToolsBoundedError::TooMany(tools.len()));
        }

        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    Ok((tools, hints))
}

/// Converts a [`ListToolsBoundedError`] (from a `tokio::time::timeout`-wrapped
/// [`list_tools_bounded`] call) into this crate's [`Error`], given the `server_id` the
/// discovery attempt was for.
fn map_list_tools_bounded_error(server_id: &ServerId, error: ListToolsBoundedError) -> Error {
    match error {
        ListToolsBoundedError::Service(e) => Error::ConnectionFailed {
            server: server_id.clone(),
            source: Box::new(WithHttpCauses::from(e)),
        },
        ListToolsBoundedError::TooMany(actual) => Error::ResourceLimitExceeded {
            resource: ResourceKind::ToolCount {
                server_id: server_id.clone(),
            },
            actual,
            limit: MAX_TOOL_COUNT,
        },
    }
}

/// Why a response line was dropped, leaving its request without an answer.
#[derive(Debug)]
pub(crate) enum LostReply {
    /// The line was longer than [`MAX_RESPONSE_LINE_BYTES`].
    Oversized,
    /// A response that does not decode; holds the sanitized parser message.
    Undecodable(String),
}

impl LostReply {
    /// The error a request waiting for the dropped line fails with.
    pub(crate) fn to_error(&self, server_id: &ServerId) -> Error {
        match self {
            Self::Oversized => Error::ResourceLimitExceeded {
                resource: ResourceKind::ResponseLine {
                    server_id: server_id.clone(),
                },
                actual: MAX_RESPONSE_LINE_BYTES + 1,
                limit: MAX_RESPONSE_LINE_BYTES,
            },
            Self::Undecodable(reason) => Error::ConnectionFailed {
                server: server_id.clone(),
                source: Box::new(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("the server's response could not be decoded: {reason}"),
                )),
            },
        }
    }
}

/// Which dropped lines end a stdio response stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchScope {
    /// Only oversized ones: a session outlives one bad reply among concurrent calls.
    Oversized,
    /// Also responses that do not decode: discovery has a single request in flight.
    AnyLostReply,
}

/// Ends a stdio response stream when a dropped line leaves a request without an answer, and
/// keeps the reason so the failed request can report it instead of timing out.
#[derive(Debug, Clone)]
pub(crate) struct ReplyWatch {
    lost: Arc<OnceLock<LostReply>>,
    scope: WatchScope,
}

impl ReplyWatch {
    pub(crate) fn oversized_only() -> Self {
        Self::new(WatchScope::Oversized)
    }

    pub(crate) fn any_lost_reply() -> Self {
        Self::new(WatchScope::AnyLostReply)
    }

    fn new(scope: WatchScope) -> Self {
        Self {
            lost: Arc::default(),
            scope,
        }
    }

    pub(crate) fn lost(&self) -> Option<&LostReply> {
        self.lost.get()
    }

    /// Records the dropped line and returns whether it ends the stream.
    fn observe(&self, error: &JsonRpcMessageCodecError, lost_reply: bool) -> bool {
        let lost = if matches!(error, JsonRpcMessageCodecError::MaxLineLengthExceeded) {
            LostReply::Oversized
        } else if lost_reply && self.scope == WatchScope::AnyLostReply {
            LostReply::Undecodable(sanitize_untrusted_text(
                &error.to_string(),
                MAX_UNTRUSTED_FIELD_LEN,
            ))
        } else {
            return false;
        };
        // Only the first dropped line is reported.
        let _ = self.lost.set(lost);
        true
    }
}

/// Wraps a size-bounded [`FramedRead`] over an MCP server's stdout so one oversized,
/// malformed, or skipped response line is dropped without ending the session (via
/// [`RecoveringCodec`]), while a genuine I/O error still ends it (issue #225).
///
/// Unlike the server's request stream there is no admission gate: the handler driving a
/// client session is `()`, whose tasks are trivial method-not-found replies.
///
/// A line that does not parse is recoverable because real servers log free-form text to
/// stdout alongside the protocol stream.
#[cfg(test)]
fn bounded_response_stream<R>(
    reader: R,
    max_length: usize,
) -> impl Stream<Item = RxJsonRpcMessage<RoleClient>> + Send + Unpin + 'static
where
    R: AsyncRead + Send + Unpin + 'static,
{
    bounded_response_stream_with(reader, max_length, None)
}

/// Like [`bounded_response_stream`], but ends the stream on a dropped line that `watch`
/// accepts: the request it answered would otherwise wait out its whole timeout.
fn bounded_response_stream_with<R>(
    reader: R,
    max_length: usize,
    watch: Option<ReplyWatch>,
) -> impl Stream<Item = RxJsonRpcMessage<RoleClient>> + Send + Unpin + 'static
where
    R: AsyncRead + Send + Unpin + 'static,
{
    let mut codec = RecoveringCodec::<RoleClient>::new(max_length);
    if watch
        .as_ref()
        .is_some_and(|watch| watch.scope == WatchScope::AnyLostReply)
    {
        codec = codec.inspecting_replies();
    }
    let mut framed = FramedRead::new(reader, codec);
    stream::poll_fn(move |cx| {
        loop {
            return match framed.poll_next_unpin(cx) {
                Poll::Ready(Some(Ok(DecodedFrame::Message(message)))) => {
                    Poll::Ready(Some(*message))
                }
                Poll::Ready(Some(Ok(DecodedFrame::Malformed { error, lost_reply }))) => {
                    if watch
                        .as_ref()
                        .is_some_and(|watch| watch.observe(&error, lost_reply))
                    {
                        tracing::error!(
                            error = %sanitize_untrusted_text(&error.to_string(), MAX_UNTRUSTED_FIELD_LEN),
                            "dropped a response line from MCP server; ending the session"
                        );
                        return Poll::Ready(None);
                    }
                    tracing::warn!(
                        error = %sanitize_untrusted_text(&error.to_string(), MAX_UNTRUSTED_FIELD_LEN),
                        "dropping oversized or malformed response line from MCP server"
                    );
                    continue;
                }
                Poll::Ready(Some(Ok(DecodedFrame::Skipped))) => continue,
                Poll::Ready(Some(Err(error))) => {
                    tracing::error!(%error, "introspection stdout read failed; ending discovery session");
                    Poll::Ready(None)
                }
                Poll::Ready(None) => Poll::Ready(None),
                Poll::Pending => Poll::Pending,
            };
        }
    })
}

/// Awaits `connect`, bounded by `config.connect_timeout()`.
///
/// Shared by discovery and [`Introspector::connect`] so both report the same errors.
///
/// # Errors
///
/// Returns [`Error::Timeout`] when the handshake exceeds the connect timeout and
/// [`Error::ConnectionFailed`] when `connect` fails.
pub(crate) async fn connect_bounded<F, T>(
    server_id: &ServerId,
    config: &ServerConfig,
    connect: F,
) -> Result<rmcp::service::RunningService<RoleClient, ()>>
where
    F: Future<Output = std::result::Result<rmcp::service::RunningService<RoleClient, ()>, T>>,
    T: std::error::Error + Send + Sync + 'static,
{
    tokio::time::timeout(config.connect_timeout(), connect)
        .await
        .map_err(|_elapsed| Error::Timeout {
            operation: format!("connect to {server_id}"),
            duration_secs: config.connect_timeout().as_secs(),
        })?
        .map_err(|e| Error::ConnectionFailed {
            server: server_id.clone(),
            source: Box::new(e),
        })
}

/// Lists the tools of a connected client and extracts its handshake metadata, bounded by
/// `config.discover_timeout()` (issue #294).
///
/// # Errors
///
/// Returns [`Error::Timeout`] if the listing exceeds its timeout,
/// [`Error::ConnectionFailed`] if the tool-listing request fails, or
/// [`Error::ResourceLimitExceeded`] if the accumulated tool count exceeds [`MAX_TOOL_COUNT`]
/// (see [`list_tools_bounded`]).
async fn list_discovery(
    server_id: &ServerId,
    config: &ServerConfig,
    client: &rmcp::service::RunningService<RoleClient, ()>,
    skills: SkillsQuery,
) -> Result<DiscoveryResult> {
    // List tools page by page, bounded by the discover timeout overall and bailing out early
    // if the accumulated count exceeds MAX_TOOL_COUNT (see `list_tools_bounded`'s docs).
    let (tool_list, hints) =
        tokio::time::timeout(config.discover_timeout(), list_tools_bounded(client))
            .await
            .map_err(|_elapsed| Error::Timeout {
                operation: format!("list_all_tools for {server_id}"),
                duration_secs: config.discover_timeout().as_secs(),
            })?
            .map_err(|e| map_list_tools_bounded_error(server_id, e))?;

    // Extract name, version, and capabilities from the MCP handshake result.
    let peer_meta = extract_peer_meta(config, client.peer_info().as_deref());

    let skills = match skills {
        SkillsQuery::Skip => ServerSkills::NotOffered,
        SkillsQuery::List => skills::list_server_skills(server_id, config, client).await,
    };

    Ok(DiscoveryResult {
        tools: tool_list,
        peer_meta,
        hints,
        skills,
    })
}

/// Connects to an already-spawned MCP server over `transport` and lists its
/// tools, with each step bounded by `config`'s configured timeouts.
///
/// Returns the discovered tools alongside the handshake-derived server name,
/// version, and capability flags (resources / prompts support).
///
/// # Errors
///
/// Returns [`Error::Timeout`] if the connect or discovery step exceeds its
/// configured timeout, [`Error::ConnectionFailed`] if the underlying rmcp
/// connection or request fails, or [`Error::ResourceLimitExceeded`] if the
/// accumulated tool count exceeds [`MAX_TOOL_COUNT`].
async fn discover_via_stdio(
    server_id: &ServerId,
    config: &ServerConfig,
    transport: (tokio::process::ChildStdout, tokio::process::ChildStdin),
    skills: SkillsQuery,
) -> Result<DiscoveryResult> {
    let watch = ReplyWatch::any_lost_reply();
    let discovery = async {
        let halves = stdio_halves(transport, watch.clone());
        let client = connect_bounded(server_id, config, ().serve(halves)).await?;
        list_discovery(server_id, config, &client, skills).await
    }
    .await;
    // The transport failure a dropped line causes says nothing; the dropped line does.
    let lost = watch.lost().map(|lost| lost.to_error(server_id));
    match (discovery, lost) {
        (Ok(mut found), Some(lost)) => {
            if let ServerSkills::Unavailable { reason } = &mut found.skills {
                *reason = skills::failure_reason(&lost);
            }
            Ok(found)
        }
        (Ok(found), None) => Ok(found),
        (Err(error), lost) => Err(lost.unwrap_or(error)),
    }
}

/// Builds the bounded sink/stream pair over a child's stdio.
///
/// The default `(ChildStdout, ChildStdin)` transport (`AsyncRwTransport`) reads lines via an
/// unbounded `read_until`, bypassing `JsonRpcMessageCodec`'s `max_length` entirely (issue
/// #225); routing stdout through [`bounded_response_stream`] closes that.
pub(crate) fn stdio_halves(
    (stdout, stdin): (tokio::process::ChildStdout, tokio::process::ChildStdin),
    watch: ReplyWatch,
) -> (
    FramedWrite<tokio::process::ChildStdin, JsonRpcMessageCodec<TxJsonRpcMessage<RoleClient>>>,
    impl Stream<Item = RxJsonRpcMessage<RoleClient>> + Send + Unpin + 'static,
) {
    (
        FramedWrite::new(
            stdin,
            JsonRpcMessageCodec::<TxJsonRpcMessage<RoleClient>>::new(),
        ),
        bounded_response_stream_with(stdout, MAX_RESPONSE_LINE_SIZE, Some(watch)),
    )
}

/// Connects to an MCP server over Streamable HTTP and lists its tools, with
/// each step bounded by `config`'s configured timeouts.
///
/// Used for both [`Transport::Http`] and [`Transport::Sse`]: `rmcp` has a single client
/// transport for network MCP servers ("Streamable HTTP"), which superseded the standalone
/// SSE transport in the 2025-03-26 MCP spec revision. There is no legacy SSE-only client to
/// fall back to. Response sizes are bounded as described in
/// [`Introspector::discover_server`]'s `# Security` docs.
///
/// # Errors
///
/// Returns [`Error::Timeout`] if the connect or discovery step exceeds its
/// configured timeout, [`Error::ConnectionFailed`] if a header cannot be
/// constructed, or the underlying rmcp connection or request fails (this
/// includes a reserved-header collision, e.g. a caller-supplied `Accept`
/// header, which rmcp rejects as `StreamableHttpError::ReservedHeaderConflict`),
/// or [`Error::ResourceLimitExceeded`] if the accumulated tool count exceeds
/// [`MAX_TOOL_COUNT`].
async fn discover_via_http(
    server_id: &ServerId,
    config: &ServerConfig,
    skills: SkillsQuery,
) -> Result<DiscoveryResult> {
    let mut client = connect_http_client(server_id, config).await?;
    let listed = list_discovery(server_id, config, &client, skills).await;
    close_client(server_id, &mut client).await;
    listed.map_err(|error| SignInGate::new(server_id, config).explain_request(error))
}

/// Connects an rmcp client over Streamable HTTP, bounded by the connect timeout.
///
/// Used by discovery and by [`Introspector::connect`]; see [`discover_via_http`] for the
/// transport notes.
///
/// # Errors
///
/// Returns [`Error::Timeout`] on a connect timeout, [`Error::SignInRequired`] or
/// [`Error::InsufficientScope`] when the server refuses with a `Bearer` challenge and the user
/// sends no credential, and [`Error::ConnectionFailed`] if a header cannot be constructed or the
/// connection fails.
pub(crate) async fn connect_http_client(
    server_id: &ServerId,
    config: &ServerConfig,
) -> Result<rmcp::service::RunningService<RoleClient, ()>> {
    #[expect(
        clippy::expect_used,
        reason = "ServerConfigBuilder::build guarantees url for Http/Sse"
    )]
    let url = config
        .url()
        .expect("url validated as present by ServerConfigBuilder::build");

    let mut custom_headers = HashMap::new();
    for (name, value) in config.headers() {
        let header_name =
            HeaderName::try_from(name.as_str()).map_err(|e| Error::ConnectionFailed {
                server: server_id.clone(),
                source: Box::new(e),
            })?;
        let header_value =
            HeaderValue::try_from(value.as_str()).map_err(|e| Error::ConnectionFailed {
                server: server_id.clone(),
                source: Box::new(e),
            })?;
        custom_headers.insert(header_name, header_value);
    }

    if let Some(names) = cleartext_header_names(url, config.headers()) {
        tracing::warn!(
            server = %server_id,
            headers = %names.join(", "),
            "sending request headers unencrypted over http:// to a host that is not loopback; \
             use https:// if they carry credentials"
        );
    }

    let policy = match config.transport() {
        Transport::Http { key_exchange, .. } | Transport::Sse { key_exchange, .. } => *key_exchange,
        _ => KeyExchangePolicy::default(),
    };
    let client =
        build_http_client(server_id, policy, None).map_err(|source| Error::ConnectionFailed {
            server: server_id.clone(),
            source,
        })?;
    let gate = SignInGate::new(server_id, config);
    let client = CheckedHttpClient::new(client).resending(&gate, config);
    let refusals = client.refusals();
    // Outlives the transport: `rmcp` deletes no session after a handshake that fails (#926).
    let noted = client.clone();
    let transport = StreamableHttpClientTransport::with_client(
        client,
        StreamableHttpClientTransportConfig::with_uri(url)
            .custom_headers(custom_headers)
            .max_sse_event_size(HTTP_MAX_SSE_EVENT_SIZE)
            .max_json_response_size(HTTP_MAX_JSON_RESPONSE_SIZE)
            .max_error_response_size(HTTP_MAX_ERROR_RESPONSE_SIZE),
    );

    // The caller closes the client, which lets the worker delete the session; a dropped client
    // is only cancelled, and the session then expires on the server (#907).
    let handshake = async { ().serve(transport).await.map_err(WithHttpCauses::from) };
    match connect_bounded(server_id, config, handshake).await {
        Ok(connected) => Ok(connected),
        Err(error) => {
            noted.delete_abandoned_session().await;
            Err(gate.explain_handshake(error, &refusals))
        }
    }
}

/// Whether the caller sets an `Authorization` header.
fn has_authorization_header(headers: &HashMap<String, String>) -> bool {
    headers
        .keys()
        .any(|name| name.eq_ignore_ascii_case("authorization"))
}

/// Whether `url` carries userinfo, which the HTTP client sends as `Authorization`.
fn has_userinfo(url: &Url) -> bool {
    !url.username().is_empty() || url.password().is_some()
}

/// Returns the names of the request headers that would cross the network in clear text:
/// `url` is `http://` and its host is not loopback (issue #810). Userinfo in `url` counts as an
/// `Authorization` header, which is what the client sends it as.
///
/// Parsed with the same crate the HTTP client uses, so both agree on the host. Only the names
/// are returned: a header value must never reach a log.
fn cleartext_header_names<'a>(
    url: &str,
    headers: &'a HashMap<String, String>,
) -> Option<Vec<&'a str>> {
    let url = Url::parse(url).ok()?;
    if url.scheme() != "http" {
        return None;
    }
    let loopback = match url.host()? {
        Host::Domain(name) => name == "localhost",
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.to_canonical().is_loopback(),
    };
    if loopback {
        return None;
    }
    let mut names: Vec<&str> = headers.keys().map(String::as_str).collect();
    if has_userinfo(&url) && !has_authorization_header(headers) {
        names.push("Authorization");
    }
    names.sort_unstable();
    (!names.is_empty()).then_some(names)
}

/// Assembles a [`ServerInfo`] from the raw tool list and handshake metadata
/// returned by [`discover_server`](Introspector::discover_server)'s stdio or
/// HTTP/SSE discovery path.
///
/// # Errors
///
/// Returns [`Error::ResourceLimitExceeded`] if `tool_list` exceeds [`MAX_TOOL_COUNT`], or if
/// any individual tool's name, description, or input schema exceeds its own configured bound
/// (see [`build_tool_info`]) — defense against a malicious or misbehaving MCP server
/// returning an unbounded response (CWE-400).
fn build_server_info(
    server_id: &ServerId,
    peer_meta: PeerMeta,
    tool_list: Vec<rmcp::model::Tool>,
) -> Result<ServerInfo> {
    tracing::debug!(
        "Server {} responded with {}",
        server_id,
        counted(tool_list.len(), "tool", "tools")
    );

    if tool_list.len() > MAX_TOOL_COUNT {
        return Err(Error::ResourceLimitExceeded {
            resource: ResourceKind::ToolCount {
                server_id: server_id.clone(),
            },
            actual: tool_list.len(),
            limit: MAX_TOOL_COUNT,
        });
    }

    let tools = tool_list
        .into_iter()
        .map(build_tool_info)
        .collect::<Result<Vec<_>>>()?;

    let capabilities = ServerCapabilities {
        supports_tools: !tools.is_empty(),
        supports_resources: peer_meta.has_resources,
        supports_prompts: peer_meta.has_prompts,
    };

    Ok(ServerInfo {
        id: server_id.clone(),
        name: peer_meta.server_name,
        version: peer_meta.server_version,
        tools,
        capabilities,
    })
}

/// Converts a single raw [`rmcp::model::Tool`] into a [`ToolInfo`], bounding its `name`,
/// `description`, and serialized `input_schema`/`output_schema` size (denial-of-service
/// protection, CWE-400) against a malicious or misbehaving MCP server.
///
/// `(*tool.input_schema).clone()` below, and both `serde_json::to_vec` calls, walk the
/// schema's full tree recursively with no depth limit of their own (`Value`'s `Clone` impl and
/// its `Serialize` implementation are both unconditionally recursive) — the same class of
/// unguarded recursion `mcp-execution-codegen`'s `MAX_SCHEMA_RECURSION_DEPTH` defends against
/// (issue #303). That cap is not duplicated here because it doesn't need to be: by the time a
/// `Tool` reaches this function, `tool.input_schema`/`tool.output_schema` were already produced
/// by deserializing this server's `tools/list` response (via this crate's own JSON-RPC decoder
/// for the stdio transport, or `rmcp`'s HTTP transport for the HTTP/SSE case), and `serde_json`
/// enforces its own default recursion limit (128) while deserializing — nothing in this
/// workspace's dependency tree raises or disables it (no `disable_recursion_limit`/
/// `unbounded_depth`). A schema nested deep enough to threaten a recursive `clone`/serialize
/// here would already have failed to deserialize into a `Tool` in the first place, surfacing as
/// a recoverable parse error rather than reaching this function. See the docs of
/// `mcp-execution-codegen`'s internal `MAX_SCHEMA_RECURSION_DEPTH` for the
/// measured reachable-depth ceiling this reasoning is based on.
///
/// # Errors
///
/// Returns [`Error::ResourceLimitExceeded`] if the tool's name exceeds [`MAX_TOOL_NAME_LEN`],
/// its description exceeds [`MAX_TOOL_DESCRIPTION_LEN`], or its serialized input or output
/// schema exceeds [`MAX_SCHEMA_SIZE_BYTES`]. Returns [`Error::ValidationError`] if the tool's
/// name fails [`ToolName::new`]'s invariant (e.g. it is empty or contains a path separator) —
/// like every other check in this function, this hard-fails the caller's whole
/// [`build_server_info`] call (via `?`-propagation through
/// `.collect::<Result<Vec<_>>>()`) rather than skipping just the one malformed tool with a
/// warning: this is deliberate, matching how an oversized name/description/schema is already
/// handled, since a tool this project can't safely name (it's used to derive an output file
/// name downstream) shouldn't produce a partial, silently-incomplete result from an untrusted
/// server (#287).
fn build_tool_info(tool: rmcp::model::Tool) -> Result<ToolInfo> {
    let name = tool.name.to_string();

    if name.len() > MAX_TOOL_NAME_LEN {
        return Err(Error::ResourceLimitExceeded {
            resource: ResourceKind::ToolNameLength,
            actual: name.len(),
            limit: MAX_TOOL_NAME_LEN,
        });
    }

    // Logged only after the length check above, and through the shared untrusted-metadata
    // sanitizer (control characters replaced with a space) rather than the raw MCP-supplied
    // name: this project's `fmt::layer()` subscriber (`mcp-execution-server`'s `main.rs`)
    // renders trace fields verbatim, so an unsanitized name would let a malicious server plant
    // an ANSI escape sequence (or similar) directly on the operator's terminal under
    // `RUST_LOG=trace`.
    tracing::trace!(
        tool.name = %mcp_execution_core::untrusted::sanitize_untrusted_text(
            &name,
            mcp_execution_core::untrusted::MAX_UNTRUSTED_FIELD_LEN,
        ),
        "Found tool"
    );

    let annotations = capture_annotations(tool.title.as_deref(), tool.annotations);

    let description = tool.description.unwrap_or_default().to_string();
    if description.len() > MAX_TOOL_DESCRIPTION_LEN {
        return Err(Error::ResourceLimitExceeded {
            resource: ResourceKind::DescriptionLength { tool_name: name },
            actual: description.len(),
            limit: MAX_TOOL_DESCRIPTION_LEN,
        });
    }

    let input_schema = serde_json::Value::Object((*tool.input_schema).clone());
    // A `Value` built from a JSON schema can only fail to re-serialize in pathological cases
    // (e.g. a non-finite float somewhere in the tree); treat that as exceeding the bound
    // rather than let it panic or silently pass an unmeasured schema through.
    let schema_size = serde_json::to_vec(&input_schema).map_or(usize::MAX, |bytes| bytes.len());
    if schema_size > MAX_SCHEMA_SIZE_BYTES {
        return Err(Error::ResourceLimitExceeded {
            resource: ResourceKind::InputSchemaSize { tool_name: name },
            actual: schema_size,
            limit: MAX_SCHEMA_SIZE_BYTES,
        });
    }

    let output_schema = tool
        .output_schema
        .map(|schema| serde_json::Value::Object((*schema).clone()));
    if let Some(ref schema) = output_schema {
        // Same pathological-serialization treatment as input_schema above.
        let schema_size = serde_json::to_vec(schema).map_or(usize::MAX, |bytes| bytes.len());
        if schema_size > MAX_SCHEMA_SIZE_BYTES {
            return Err(Error::ResourceLimitExceeded {
                resource: ResourceKind::OutputSchemaSize { tool_name: name },
                actual: schema_size,
                limit: MAX_SCHEMA_SIZE_BYTES,
            });
        }
    }

    let name = ToolName::new(name).map_err(|err| Error::ValidationError {
        field: "tool name".to_string(),
        reason: err.to_string(),
    })?;

    Ok(ToolInfo {
        name,
        description,
        input_schema,
        output_schema,
        annotations,
    })
}

/// Captures the annotations and display title a server advertised for one tool.
///
/// The title is `Tool.title`, falling back to `annotations.title`; it is sanitized, and one that
/// sanitizes to nothing counts as absent. Returns `None` when the server stated no hint and sent
/// no usable title, so omitting `annotations` and sending an empty object capture identically.
/// Hints are kept exactly as advertised, including contradictory combinations: they are
/// untrusted and advisory, never normalized here.
fn capture_annotations(
    title: Option<&str>,
    wire: Option<rmcp::model::ToolAnnotations>,
) -> Option<ToolAnnotations> {
    let wire = wire.unwrap_or_default();
    let captured = {
        let mut value = ToolAnnotations::not_stated();
        value.read_only = Hint::from(wire.read_only_hint);
        value.destructive = Hint::from(wire.destructive_hint);
        value.idempotent = Hint::from(wire.idempotent_hint);
        value.open_world = Hint::from(wire.open_world_hint);

        value.title = title
            .and_then(AnnotationTitle::new)
            .or_else(|| wire.title.as_deref().and_then(AnnotationTitle::new));
        value
    };
    let states_nothing = captured.title.is_none()
        && [
            captured.read_only,
            captured.destructive,
            captured.idempotent,
            captured.open_world,
        ]
        .iter()
        .all(|hint| *hint == Hint::NotStated);
    (!states_nothing).then_some(captured)
}

/// Extracts server name, version, resource support, and prompt support from
/// the MCP handshake result (`peer_info`) into a [`PeerMeta`].
///
/// Falls back to `PeerMeta { server_name: fallback_server_name(config), server_version:
/// "unknown", has_resources: false, has_prompts: false }` when the server did not send
/// peer information (i.e. `peer_info` is `None`).
fn extract_peer_meta(
    config: &ServerConfig,
    peer_info: Option<&rmcp::model::ServerPeerInfo>,
) -> PeerMeta {
    let meta = peer_info.map_or_else(
        || PeerMeta {
            server_name: fallback_server_name(config),
            server_version: "unknown".to_string(),
            has_resources: false,
            has_prompts: false,
        },
        |info| PeerMeta {
            // `ServerPeerInfo::server_info` is optional (unlike `InitializeResult`'s), since
            // a server is not required to send its implementation identity on handshake.
            server_name: info
                .server_info
                .as_ref()
                .map_or_else(|| fallback_server_name(config), |si| si.name.clone()),
            server_version: info
                .server_info
                .as_ref()
                .map_or_else(|| "unknown".to_string(), |si| si.version.clone()),
            has_resources: info.capabilities.resources.is_some(),
            has_prompts: info.capabilities.prompts.is_some(),
        },
    );
    PeerMeta {
        server_name: truncate_to_bytes(meta.server_name, MAX_SERVER_NAME_LEN),
        server_version: truncate_to_bytes(meta.server_version, MAX_SERVER_VERSION_LEN),
        ..meta
    }
}

/// Cuts `s` to at most `max_bytes` bytes, never splitting a character.
fn truncate_to_bytes(mut s: String, max_bytes: usize) -> String {
    if s.len() > max_bytes {
        s.truncate(s.floor_char_boundary(max_bytes));
    }
    s
}

/// Picks a display name for a server that sent no `peer_info` on handshake.
///
/// Prefers `config.command()` (stdio transport); falls back to `config.url()`
/// since Http/Sse transports never have a `command`.
fn fallback_server_name(config: &ServerConfig) -> String {
    config
        .command()
        .or_else(|| config.url())
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    #[test]
    fn program_path_joins_only_a_relative_path_to_an_absolute_cwd() {
        let cwd = std::env::temp_dir().join("proj (copy)");
        let absolute = cwd.join("bin").join("server").display().to_string();

        for command in ["./server", "bin/server"] {
            assert_eq!(program_path(command, Some(&cwd)), cwd.join(command));
        }
        for (command, cwd) in [
            ("server", Some(cwd.as_path())),
            (absolute.as_str(), Some(cwd.as_path())),
            ("./server", Some(Path::new("relative"))),
            ("./server", None),
        ] {
            assert_eq!(program_path(command, cwd).as_os_str(), command, "{cwd:?}");
        }
    }

    #[test]
    fn capture_annotations_treats_an_empty_object_like_absent_annotations() {
        assert_eq!(capture_annotations(None, None), None);
        assert_eq!(
            capture_annotations(None, Some(rmcp::model::ToolAnnotations::new())),
            None
        );
    }

    #[test]
    fn cleartext_headers_are_reported_by_name_for_non_loopback_http_hosts_only() {
        let headers = HashMap::from([
            ("X-Api-Key".to_string(), "dummy-value".to_string()),
            (
                "Authorization".to_string(),
                "Bearer dummy-value".to_string(),
            ),
        ]);

        for url in [
            "http://example.com/mcp",
            "HTTP://10.0.0.5:8080/mcp",
            "http://[2001:db8::1]/mcp",
            "http://localhost@example.com/mcp",
            "http://localhost.example.com/mcp",
        ] {
            assert_eq!(
                cleartext_header_names(url, &headers),
                Some(vec!["Authorization", "X-Api-Key"]),
                "{url}"
            );
        }
        for url in [
            "https://example.com/mcp",
            "http://localhost:3000/mcp",
            "http://127.0.0.1/mcp",
            "http://127.8.9.1/mcp",
            "http://[::1]:3000/mcp",
            "http://[::ffff:127.0.0.1]/mcp",
        ] {
            assert_eq!(cleartext_header_names(url, &headers), None, "{url}");
        }
        assert_eq!(
            cleartext_header_names("http://example.com/mcp", &HashMap::new()),
            None
        );
    }

    #[test]
    fn url_userinfo_is_reported_as_a_cleartext_authorization_header() {
        for url in [
            "http://user:pass@example.com/mcp",
            "http://user@example.com/mcp",
            "http://:pass@example.com/mcp",
        ] {
            assert_eq!(
                cleartext_header_names(url, &HashMap::new()),
                Some(vec!["Authorization"]),
                "{url}"
            );
        }
        for url in [
            "https://user:pass@example.com/mcp",
            "http://user:pass@127.0.0.1/mcp",
        ] {
            assert_eq!(cleartext_header_names(url, &HashMap::new()), None, "{url}");
        }
        let headers = HashMap::from([("authorization".to_string(), "dummy-value".to_string())]);
        assert_eq!(
            cleartext_header_names("http://user@example.com/mcp", &headers),
            Some(vec!["authorization"])
        );
    }

    #[tokio::test]
    async fn connect_warns_about_cleartext_credentials_without_printing_them() {
        let (log, _guard) = CapturedLog::capture();
        // Port 9 has no listener: the warning precedes the connection attempt.
        let config = ServerConfig::builder()
            .http_transport("http://dummy-user:dummy-pass@0.0.0.0:9/mcp".to_string())
            .header("X-Api-Key".to_string(), "dummy-value".to_string())
            .connect_timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let result = connect_http_client(&ServerId::new("cleartext").unwrap(), &config).await;

        assert!(result.is_err());
        let logs = log.text();
        assert!(logs.contains("headers=Authorization, X-Api-Key"), "{logs}");
        for secret in ["dummy-user", "dummy-pass", "dummy-value"] {
            assert!(!logs.contains(secret), "{logs}");
        }
    }

    #[test]
    fn capture_annotations_keeps_a_title_only_tool() {
        let captured = capture_annotations(Some("Only title"), None).expect("title is captured");
        assert_eq!(
            captured.title.as_ref().map(AnnotationTitle::as_str),
            Some("Only title")
        );
        assert_eq!(captured.read_only, Hint::NotStated);
    }

    use super::*;
    use crate::test_log::CapturedLog;

    // ── listing hints and digest mapping ─────────────────────────────────────

    #[test]
    fn listing_hints_stay_absent_when_no_page_states_them() {
        let mut hints = ListingHints::default();
        hints.absorb(None, None);
        hints.absorb(None, None);
        assert_eq!(hints, ListingHints::default());
    }

    #[test]
    fn listing_hints_keep_the_smallest_ttl_across_pages() {
        let mut hints = ListingHints::default();
        hints.absorb(Some(5_000), None);
        hints.absorb(None, None);
        hints.absorb(Some(1_000), None);
        hints.absorb(Some(9_000), None);
        assert_eq!(hints.ttl, Some(Duration::from_secs(1)));
    }

    #[test]
    fn listing_hints_let_private_win_over_public_in_any_order() {
        for pages in [
            [
                rmcp::model::CacheScope::Public,
                rmcp::model::CacheScope::Private,
            ],
            [
                rmcp::model::CacheScope::Private,
                rmcp::model::CacheScope::Public,
            ],
        ] {
            let mut hints = ListingHints::default();
            for scope in pages {
                hints.absorb(None, Some(scope));
            }
            assert_eq!(hints.cache_scope, Some(CacheScope::Private));
        }

        let mut public_only = ListingHints::default();
        public_only.absorb(None, Some(rmcp::model::CacheScope::Public));
        assert_eq!(public_only.cache_scope, Some(CacheScope::Public));
    }

    #[test]
    fn digest_entry_borrows_every_digested_field() {
        let tool = ToolInfo {
            name: ToolName::new("t").unwrap(),
            description: "d".to_string(),
            input_schema: serde_json::json!({"type": "object"}),
            output_schema: Some(serde_json::json!({"type": "string"})),
            annotations: None,
        };
        let entry = tool.digest_entry();
        assert_eq!(entry.name, "t");
        assert_eq!(entry.description, "d");
        assert!(std::ptr::eq(
            entry.input_schema,
            &raw const tool.input_schema
        ));
        assert_eq!(entry.output_schema, tool.output_schema.as_ref());
        assert!(entry.annotations.is_none());
    }

    // ── bounded_response_stream (issue #225) ─────────────────────────────────

    mod bounded_response_stream_tests {
        use super::*;
        use std::io;
        use std::pin::Pin;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::Context;
        use tokio::io::ReadBuf;

        const TEST_MAX: usize = 64;

        fn oversized_line() -> Vec<u8> {
            let mut line = vec![b'x'; TEST_MAX * 3];
            line.push(b'\n');
            line
        }

        fn valid_notification_line() -> Vec<u8> {
            br#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#
                .iter()
                .copied()
                .chain(std::iter::once(b'\n'))
                .collect()
        }

        fn malformed_json_line() -> Vec<u8> {
            b"{not valid json\n".to_vec()
        }

        /// `AsyncRead` that yields a fixed script of chunks in order, then a clean EOF.
        struct Script {
            chunks: Vec<Vec<u8>>,
            idx: usize,
        }

        impl AsyncRead for Script {
            fn poll_read(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                if self.idx < self.chunks.len() {
                    let chunk = self.chunks[self.idx].clone();
                    self.idx += 1;
                    debug_assert!(
                        chunk.len() <= buf.remaining(),
                        "test fixture chunk exceeds the reader's spare buffer capacity"
                    );
                    buf.put_slice(&chunk);
                    return Poll::Ready(Ok(()));
                }
                Poll::Ready(Ok(())) // 0 bytes read signals EOF
            }
        }

        /// Minimal `tracing::Subscriber` that counts WARN-level events on the calling
        /// thread, so a test can assert exactly how many warnings `bounded_response_stream`
        /// logged without pulling in a tracing-capture crate for one assertion. Install via
        /// `tracing::subscriber::set_default`, which is thread-local; `#[tokio::test]` uses
        /// a current-thread runtime by default, so the whole test body — including every
        /// `.await` — runs on the thread the guard was set on.
        struct WarnCounter(Arc<AtomicUsize>);

        impl tracing::Subscriber for WarnCounter {
            fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
                *metadata.level() == tracing::Level::WARN
            }

            fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
                tracing::span::Id::from_u64(1)
            }

            fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

            fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {
            }

            fn event(&self, event: &tracing::Event<'_>) {
                if *event.metadata().level() == tracing::Level::WARN {
                    self.0.fetch_add(1, Ordering::SeqCst);
                }
            }

            fn enter(&self, _span: &tracing::span::Id) {}

            fn exit(&self, _span: &tracing::span::Id) {}
        }

        /// Number of times `ErrAfter` returns a real error before giving up and signaling
        /// EOF. Bounds the fixture itself so that if a regression ever makes
        /// `bounded_response_stream` treat an I/O error as recoverable again, the resulting
        /// test fails its assertion instead of spinning forever with no `Poll::Pending`.
        const MAX_ERR_AFTER_POLLS: usize = 8;

        /// `AsyncRead` that yields a fixed script, then a persistent I/O error up to
        /// `MAX_ERR_AFTER_POLLS` times, then a clean EOF; counts how many errors it returned.
        struct ErrAfter {
            chunks: Vec<Vec<u8>>,
            idx: usize,
            error_polls: Arc<AtomicUsize>,
        }

        impl AsyncRead for ErrAfter {
            fn poll_read(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                if self.idx < self.chunks.len() {
                    let chunk = self.chunks[self.idx].clone();
                    self.idx += 1;
                    debug_assert!(
                        chunk.len() <= buf.remaining(),
                        "test fixture chunk exceeds the reader's spare buffer capacity"
                    );
                    buf.put_slice(&chunk);
                    return Poll::Ready(Ok(()));
                }
                if self.error_polls.fetch_add(1, Ordering::SeqCst) >= MAX_ERR_AFTER_POLLS {
                    return Poll::Ready(Ok(())); // give up: signal EOF so a regression fails loudly
                }
                Poll::Ready(Err(io::Error::other("persistent read failure")))
            }
        }

        #[tokio::test]
        async fn recovers_from_oversized_lines_and_keeps_reading() {
            let script = Script {
                chunks: vec![
                    oversized_line(),
                    oversized_line(),
                    valid_notification_line(),
                ],
                idx: 0,
            };
            let mut stream = bounded_response_stream(script, TEST_MAX);

            assert!(
                stream.next().await.is_some(),
                "the trailing valid line must still decode after two oversized lines"
            );
            assert!(
                stream.next().await.is_none(),
                "stream ends cleanly at EOF after the valid message"
            );
        }

        #[tokio::test]
        async fn recovers_from_malformed_json_and_keeps_reading() {
            // Diverges from mcp-server's request-side helper's threat model: a noisy
            // third-party MCP server logging free-form text to stdout must not abort
            // discovery, since `AsyncRwTransport` (the path this replaces) tolerated it.
            let script = Script {
                chunks: vec![malformed_json_line(), valid_notification_line()],
                idx: 0,
            };
            let mut stream = bounded_response_stream(script, TEST_MAX);

            assert!(
                stream.next().await.is_some(),
                "the trailing valid line must still decode after a malformed line"
            );
            assert!(stream.next().await.is_none());
        }

        #[tokio::test]
        async fn skips_blank_lines_silently_and_keeps_reading() {
            // Bare newlines, a whitespace-only line, and a CRLF blank line must all be
            // dropped without ever reaching `JsonRpcMessageCodec` (issue #275) — unlike
            // a malformed line, they must not surface as a decoded `Err` item at all.
            let script = Script {
                chunks: vec![
                    b"\n".to_vec(),
                    b"   \n".to_vec(),
                    b"\r\n".to_vec(),
                    valid_notification_line(),
                ],
                idx: 0,
            };
            let mut stream = bounded_response_stream(script, TEST_MAX);

            assert!(
                stream.next().await.is_some(),
                "the valid line must decode with no item emitted for the blank lines before it"
            );
            assert!(stream.next().await.is_none());
        }

        #[tokio::test]
        async fn splits_whitespace_only_line_across_reads_without_panicking() {
            // Regression for a desync bug in an earlier version of this fix: calling
            // `buf.advance()` from outside `JsonRpcMessageCodec` while a whitespace-only
            // line was still incomplete left the codec's private scan cursor pointing
            // past the (now shorter) buffer, panicking on the next decode. The blank-line
            // fast path must only ever peek, never mutate `buf` itself.
            let script = Script {
                chunks: vec![
                    b"          ".to_vec(), // 10 spaces, no newline yet
                    b"\n".to_vec(),
                    valid_notification_line(),
                ],
                idx: 0,
            };
            let mut stream = bounded_response_stream(script, TEST_MAX);

            assert!(
                stream.next().await.is_some(),
                "the valid line must still decode after a blank line split across two reads"
            );
            assert!(stream.next().await.is_none());
        }

        #[tokio::test]
        async fn recovers_two_valid_responses_after_oversized_whitespace_run() {
            // Regression: an earlier version of this fix let its own blank-line skip
            // consume the newline that ends an oversized, all-whitespace run while the
            // inner codec was still mid-discard for that same run, desynchronizing the
            // codec's `is_discarding` state from `buf` and silently dropping the next
            // valid response. The run's terminating newline must be in a *separate* read
            // from the run itself — putting them in one chunk (as an earlier version of
            // this test did) never leaves the codec mid-discard before the blank-line
            // logic runs, so it can't catch the desync at all (tester handoff
            // 2026-07-26T22-28-30). A single trailing response isn't enough either: with
            // only one, the old bug degenerates into the split-blank-line panic that
            // `splits_whitespace_only_line_across_reads_without_panicking` already
            // covers, rather than demonstrating the silent-loss variant this test targets
            // — two responses are what let the buggy code stay panic-free while still
            // dropping the second one.
            let warn_count = Arc::new(AtomicUsize::new(0));
            let _tracing_guard =
                tracing::subscriber::set_default(WarnCounter(Arc::clone(&warn_count)));

            let oversized_whitespace_run = vec![b' '; TEST_MAX * 3]; // no trailing newline
            let mut rest = vec![b'\n'];
            rest.extend(valid_notification_line());
            rest.extend(valid_notification_line());
            let script = Script {
                chunks: vec![oversized_whitespace_run, rest],
                idx: 0,
            };
            let mut stream = bounded_response_stream(script, TEST_MAX);

            assert!(
                stream.next().await.is_some(),
                "the first response after the oversized whitespace run must decode"
            );
            assert!(
                stream.next().await.is_some(),
                "the second response after the oversized whitespace run must not be \
                 silently dropped"
            );
            assert!(stream.next().await.is_none());
            assert_eq!(
                warn_count.load(Ordering::SeqCst),
                1,
                "exactly one warning for the oversized run itself — no blank-line noise, \
                 and no swallowed diagnostic either"
            );
        }

        #[tokio::test]
        async fn warns_for_malformed_line_immediately_after_oversized_discard() {
            // Regression for critic finding M3 (handoff 2026-07-26T22-33-10): right after
            // the codec finishes discarding an oversized line, the bytes now at the front
            // of `buf` are the *next* line, but a stale `is_blank` computed before
            // `decode_step` ran could be mis-attributed to that next line's own parse
            // error, swallowing its warning even though no message was lost. Both the
            // oversized-run warning and the malformed-line warning must be reported.
            let oversized_whitespace_run = vec![b' '; TEST_MAX * 3]; // no trailing newline
            let mut rest = b"\nnot json at all\n".to_vec();
            rest.extend(valid_notification_line());
            let script = Script {
                chunks: vec![oversized_whitespace_run, rest],
                idx: 0,
            };

            let warn_count = Arc::new(AtomicUsize::new(0));
            let _tracing_guard =
                tracing::subscriber::set_default(WarnCounter(Arc::clone(&warn_count)));
            let mut stream = bounded_response_stream(script, TEST_MAX);

            assert!(
                stream.next().await.is_some(),
                "the valid response after the malformed line must still decode"
            );
            assert!(stream.next().await.is_none());
            assert_eq!(
                warn_count.load(Ordering::SeqCst),
                2,
                "one warning for the oversized run and one for the malformed line that \
                 follows it — neither is blank, so neither may be suppressed"
            );
        }

        #[tokio::test]
        async fn ends_cleanly_on_unterminated_oversized_line_then_eof() {
            let script = Script {
                chunks: vec![vec![b'y'; TEST_MAX * 3]], // no trailing newline
                idx: 0,
            };
            let mut stream = bounded_response_stream(script, TEST_MAX);
            assert!(stream.next().await.is_none());
        }

        #[tokio::test]
        async fn ends_session_on_persistent_io_error_without_spinning() {
            let error_polls = Arc::new(AtomicUsize::new(0));
            let reader = ErrAfter {
                chunks: vec![valid_notification_line()],
                idx: 0,
                error_polls: error_polls.clone(),
            };
            let mut stream = bounded_response_stream::<ErrAfter>(reader, TEST_MAX);

            assert!(
                stream.next().await.is_some(),
                "the valid line decodes before the reader starts failing"
            );
            assert!(
                stream.next().await.is_none(),
                "a persistent I/O error must end the session rather than recover"
            );
            assert_eq!(
                error_polls.load(Ordering::SeqCst),
                1,
                "the I/O error must be surfaced on the first failing poll, not retried in a hot loop"
            );
        }

        #[tokio::test]
        async fn accepts_line_at_exact_cap_and_rejects_one_byte_over() {
            // The codec's length check runs on raw byte count before any JSON parsing, so
            // the rejected case doesn't need to be valid JSON — only the accepted case does.
            let mut content = valid_notification_line();
            assert_eq!(content.pop(), Some(b'\n'), "fixture must end in a newline");
            let boundary_max = content.len();

            let mut at_cap = content.clone();
            at_cap.push(b'\n');
            let mut stream = bounded_response_stream(
                Script {
                    chunks: vec![at_cap],
                    idx: 0,
                },
                boundary_max,
            );
            assert!(
                stream.next().await.is_some(),
                "a line whose content is exactly max_length bytes must be accepted"
            );
            assert!(stream.next().await.is_none());

            let mut one_over = content;
            one_over.push(b' ');
            one_over.push(b'\n');
            let mut stream = bounded_response_stream(
                Script {
                    chunks: vec![one_over],
                    idx: 0,
                },
                boundary_max,
            );
            assert!(
                stream.next().await.is_none(),
                "a line one byte over max_length must be dropped, not accepted"
            );
        }

        // ── C1 regression: a message already buffered behind a bad line must not
        // strand until another underlying read arrives (see `RecoveringCodec`'s
        // doc comment). `Script` above delivers each scripted chunk on its own
        // `poll_read`, which never exercises this: it always gives `FramedRead` a
        // fresh underlying read to recover on, masking the bug. `Idle` below instead
        // delivers everything in one `poll_read` and then returns `Poll::Pending`
        // forever — modeling a peer that flushed once and is now waiting on us, the
        // scenario that actually stalled before this fix.

        /// `AsyncRead` that delivers a fixed script of chunks, then returns
        /// `Poll::Pending` forever — never EOF — modeling a peer that flushed once and
        /// is now idle awaiting our next request.
        struct Idle {
            chunks: Vec<Vec<u8>>,
            idx: usize,
        }

        impl AsyncRead for Idle {
            fn poll_read(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                if self.idx < self.chunks.len() {
                    let chunk = self.chunks[self.idx].clone();
                    self.idx += 1;
                    debug_assert!(
                        chunk.len() <= buf.remaining(),
                        "test fixture chunk exceeds the reader's spare buffer capacity"
                    );
                    buf.put_slice(&chunk);
                    return Poll::Ready(Ok(()));
                }
                Poll::Pending
            }
        }

        /// Polls `stream.next()` with a bounded timeout so a regression that strands a
        /// buffered message (issue #225 C1) fails the test with a clear panic instead
        /// of hanging.
        async fn next_or_timeout<S>(stream: &mut S) -> Option<S::Item>
        where
            S: Stream + Unpin,
        {
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .expect("stream.next() must resolve within 2s instead of stalling")
        }

        #[tokio::test]
        async fn recovers_within_a_single_read_malformed_then_valid() {
            let mut chunk = malformed_json_line();
            chunk.extend(valid_notification_line());
            let mut stream = bounded_response_stream(
                Idle {
                    chunks: vec![chunk],
                    idx: 0,
                },
                TEST_MAX,
            );

            assert!(
                next_or_timeout(&mut stream).await.is_some(),
                "a valid message buffered right behind a malformed line in the same \
                 read must still be delivered, not stall until the peer sends more"
            );
        }

        #[tokio::test]
        async fn recovers_within_a_single_read_oversized_then_valid() {
            let mut chunk = oversized_line();
            chunk.extend(valid_notification_line());
            let mut stream = bounded_response_stream(
                Idle {
                    chunks: vec![chunk],
                    idx: 0,
                },
                TEST_MAX,
            );

            assert!(
                next_or_timeout(&mut stream).await.is_some(),
                "a valid message buffered right behind an oversized line in the same \
                 read must still be delivered, not stall until the peer sends more"
            );
        }
    }

    #[test]
    fn test_server_info_debug() {
        let info = ServerInfo {
            id: ServerId::new("test").unwrap(),
            name: "Test Server".to_string(),
            version: "1.0.0".to_string(),
            tools: vec![],
            capabilities: ServerCapabilities {
                supports_tools: true,
                supports_resources: false,
                supports_prompts: false,
            },
        };
        let debug_str = format!("{info:?}");
        assert!(debug_str.contains("Test Server"));
        assert!(debug_str.contains("1.0.0"));
    }

    #[test]
    fn test_tool_info_creation() {
        let tool = ToolInfo {
            name: ToolName::new("test_tool").unwrap(),
            description: "A test tool".to_string(),
            input_schema: serde_json::json!({"type": "object"}),
            output_schema: None,
            annotations: None,
        };

        assert_eq!(tool.name.as_str(), "test_tool");
        assert_eq!(tool.description, "A test tool");
        assert!(tool.output_schema.is_none());
    }

    #[test]
    fn test_server_capabilities() {
        let caps = ServerCapabilities {
            supports_tools: true,
            supports_resources: true,
            supports_prompts: false,
        };

        assert!(caps.supports_tools);
        assert!(caps.supports_resources);
        assert!(!caps.supports_prompts);
    }

    #[test]
    fn test_serialization() {
        let tool = ToolInfo {
            name: ToolName::new("test_tool").unwrap(),
            description: "Test".to_string(),
            input_schema: serde_json::json!({"type": "object"}),
            output_schema: Some(serde_json::json!({"type": "string"})),
            annotations: None,
        };

        // Serialize to JSON
        let json = serde_json::to_string(&tool).unwrap();
        assert!(json.contains("test_tool"));
        assert!(json.contains("Test"));

        // Deserialize back
        let tool2: ToolInfo = serde_json::from_str(&json).unwrap();
        assert_eq!(tool2.name.as_str(), "test_tool");
        assert_eq!(tool2.description, "Test");
    }

    // ── extract_peer_meta unit tests ─────────────────────────────────────────

    fn make_peer_info(
        name: &str,
        version: &str,
        has_resources: bool,
        has_prompts: bool,
    ) -> rmcp::model::ServerPeerInfo {
        // rmcp structs are #[non_exhaustive]; construct via JSON deserialization.
        let mut capabilities = serde_json::json!({});
        if has_resources {
            capabilities["resources"] = serde_json::json!({});
        }
        if has_prompts {
            capabilities["prompts"] = serde_json::json!({});
        }

        let raw = serde_json::json!({
            "protocolVersion": "2024-11-05",
            "serverInfo": { "name": name, "version": version },
            "capabilities": capabilities
        });
        serde_json::from_value(raw).expect("valid ServerPeerInfo JSON")
    }

    fn test_config(command: &str) -> ServerConfig {
        ServerConfig::builder()
            .command(command.to_string())
            .build()
            .unwrap()
    }

    /// #84 — name must come from the handshake, not `config.command`
    #[test]
    fn test_extract_peer_meta_name_from_handshake() {
        let config = test_config("my-server-binary");
        let peer = make_peer_info("Handshake Name", "0.0.0", false, false);

        let meta = extract_peer_meta(&config, Some(&peer));

        assert_eq!(meta.server_name, "Handshake Name");
        assert_ne!(meta.server_name, "my-server-binary");
    }

    /// #79 — version must come from the handshake, not the hardcoded "unknown"
    #[test]
    fn test_extract_peer_meta_version_from_handshake() {
        let config = test_config("cmd");
        let peer = make_peer_info("Server", "3.1.4", false, false);

        let meta = extract_peer_meta(&config, Some(&peer));

        assert_eq!(meta.server_version, "3.1.4");
        assert_ne!(meta.server_version, "unknown");
    }

    /// #599 — an oversized handshake name and version are capped, not copied verbatim
    #[test]
    fn test_extract_peer_meta_caps_name_and_version() {
        let config = test_config("cmd");
        let peer = make_peer_info(
            &"n".repeat(MAX_SERVER_NAME_LEN * 100),
            &"v".repeat(MAX_SERVER_VERSION_LEN * 100),
            false,
            false,
        );

        let meta = extract_peer_meta(&config, Some(&peer));

        assert_eq!(meta.server_name.len(), MAX_SERVER_NAME_LEN);
        assert_eq!(meta.server_version.len(), MAX_SERVER_VERSION_LEN);
    }

    /// #599 — values at the cap are kept whole; a cut never splits a multi-byte character
    #[test]
    fn test_extract_peer_meta_cap_keeps_boundary_values_and_char_boundaries() {
        let config = test_config("cmd");
        let at_cap = "a".repeat(MAX_SERVER_NAME_LEN);
        let multi_byte = "я".repeat(MAX_SERVER_NAME_LEN);
        let peer = make_peer_info(&at_cap, "1.0.0", false, false);
        assert_eq!(extract_peer_meta(&config, Some(&peer)).server_name, at_cap);

        let peer = make_peer_info(&multi_byte, "1.0.0", false, false);
        let name = extract_peer_meta(&config, Some(&peer)).server_name;

        assert!(name.len() <= MAX_SERVER_NAME_LEN);
        assert_eq!(name, "я".repeat(MAX_SERVER_NAME_LEN / 2));
    }

    /// #80 — `supports_resources` reflects `capabilities.resources` being `Some`
    #[test]
    fn test_extract_peer_meta_supports_resources_true() {
        let config = test_config("cmd");
        let peer = make_peer_info("S", "1.0", true, false);

        let meta = extract_peer_meta(&config, Some(&peer));

        assert!(meta.has_resources);
    }

    /// #80 — `supports_resources` is false when `capabilities.resources` is `None`
    #[test]
    fn test_extract_peer_meta_supports_resources_false() {
        let config = test_config("cmd");
        let peer = make_peer_info("S", "1.0", false, false);

        let meta = extract_peer_meta(&config, Some(&peer));

        assert!(!meta.has_resources);
    }

    /// Bonus — `supports_prompts` reflects `capabilities.prompts` being `Some`
    #[test]
    fn test_extract_peer_meta_supports_prompts_true() {
        let config = test_config("cmd");
        let peer = make_peer_info("S", "1.0", false, true);

        let meta = extract_peer_meta(&config, Some(&peer));

        assert!(meta.has_prompts);
    }

    /// Bonus — `supports_prompts` is false when `capabilities.prompts` is `None`
    #[test]
    fn test_extract_peer_meta_supports_prompts_false() {
        let config = test_config("cmd");
        let peer = make_peer_info("S", "1.0", false, false);

        let meta = extract_peer_meta(&config, Some(&peer));

        assert!(!meta.has_prompts);
    }

    /// Fallback: `peer_info` is `None` — name falls back to `config.command`
    #[test]
    fn test_extract_peer_meta_fallback_name_is_command() {
        let config = test_config("fallback-binary");

        let meta = extract_peer_meta(&config, None);

        assert_eq!(meta.server_name, "fallback-binary");
    }

    /// Incidental fix: for Http/Sse configs `command` is always empty, so the
    /// fallback name must come from `url`, not silently be `""`.
    #[test]
    fn test_extract_peer_meta_fallback_name_is_url_for_http_transport() {
        let config = ServerConfig::builder()
            .http_transport("https://api.example.com/mcp".to_string())
            .build()
            .unwrap();

        let meta = extract_peer_meta(&config, None);

        assert_eq!(meta.server_name, "https://api.example.com/mcp");
    }

    /// Fallback: `peer_info` is `None` — version falls back to `"unknown"`
    #[test]
    fn test_extract_peer_meta_fallback_version_is_unknown() {
        let config = test_config("cmd");

        let meta = extract_peer_meta(&config, None);

        assert_eq!(meta.server_version, "unknown");
    }

    /// Fallback: `peer_info` is `None` — capabilities are all false
    #[test]
    fn test_extract_peer_meta_fallback_capabilities_false() {
        let config = test_config("cmd");

        let meta = extract_peer_meta(&config, None);

        assert!(!meta.has_resources);
        assert!(!meta.has_prompts);
    }

    // ── Resource-exhaustion bounds (issue #198) ──────────────────────────────

    /// Builds a raw tool whose serialized `input_schema` grows linearly with `padding_len`:
    /// the `padding` property's string value always contributes exactly `padding_len` bytes,
    /// so tests can hit `MAX_SCHEMA_SIZE_BYTES` at an exact boundary by first measuring the
    /// fixed overhead at `padding_len == 0`.
    fn make_raw_tool(name: &str, description: &str, padding_len: usize) -> rmcp::model::Tool {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "padding": "a".repeat(padding_len),
            },
        });
        let serde_json::Value::Object(schema_obj) = schema else {
            unreachable!()
        };

        serde_json::from_value(serde_json::json!({
            "name": name,
            "description": description,
            "inputSchema": schema_obj,
        }))
        .expect("valid rmcp::model::Tool JSON")
    }

    /// Serialized byte size of the `input_schema` produced by [`make_raw_tool`] for a given
    /// `padding_len`, used to compute exact-boundary test inputs.
    fn schema_size_for_padding(padding_len: usize) -> usize {
        let tool = make_raw_tool("tool", "d", padding_len);
        serde_json::to_vec(&serde_json::Value::Object((*tool.input_schema).clone()))
            .expect("schema serializes")
            .len()
    }

    /// Like [`make_raw_tool`], but carries the padded schema as `outputSchema` (with a fixed,
    /// minimal `inputSchema`) so output-schema bound tests can be built independently of the
    /// input-schema ones.
    fn make_raw_tool_with_output_schema(
        name: &str,
        description: &str,
        padding_len: usize,
    ) -> rmcp::model::Tool {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "padding": "a".repeat(padding_len),
            },
        });
        let serde_json::Value::Object(schema_obj) = schema else {
            unreachable!()
        };

        serde_json::from_value(serde_json::json!({
            "name": name,
            "description": description,
            "inputSchema": {"type": "object"},
            "outputSchema": schema_obj,
        }))
        .expect("valid rmcp::model::Tool JSON")
    }

    /// Serialized byte size of the `output_schema` produced by
    /// [`make_raw_tool_with_output_schema`] for a given `padding_len`, used to compute
    /// exact-boundary test inputs.
    fn output_schema_size_for_padding(padding_len: usize) -> usize {
        let tool = make_raw_tool_with_output_schema("tool", "d", padding_len);
        let schema = tool.output_schema.expect("output schema set");
        serde_json::to_vec(&serde_json::Value::Object((*schema).clone()))
            .expect("schema serializes")
            .len()
    }

    /// `build_server_info`'s own `tool_list.len() > MAX_TOOL_COUNT` check is no longer what
    /// protects `discover_server` in practice — `list_tools_bounded` (see the integration test
    /// `tests/tool_count_bound_test.rs`) now bails out mid-pagination before ever handing
    /// `build_server_info` an over-limit `Vec`, so this branch is unreachable on the real
    /// `discover_via_stdio`/`discover_via_http` paths. It remains real, reachable code via this
    /// direct call, though (`build_server_info` is `pub(crate)`-callable independent of the
    /// pagination helper), so this test still exercises a genuine defense-in-depth check —
    /// just not the primary one (issue #198 N2).
    #[test]
    fn test_build_server_info_rejects_too_many_tools_via_direct_call() {
        let tool_list: Vec<rmcp::model::Tool> = (0..=MAX_TOOL_COUNT)
            .map(|i| make_raw_tool(&format!("tool{i}"), "d", 0))
            .collect();

        let result = build_server_info(
            &ServerId::new("test").unwrap(),
            PeerMeta {
                server_name: "Test".to_string(),
                server_version: "1.0.0".to_string(),
                has_resources: false,
                has_prompts: false,
            },
            tool_list,
        );

        assert!(result.is_err());
        assert!(result.unwrap_err().is_resource_limit_exceeded());
    }

    #[test]
    fn test_build_server_info_accepts_max_tool_count() {
        let tool_list: Vec<rmcp::model::Tool> = (0..MAX_TOOL_COUNT)
            .map(|i| make_raw_tool(&format!("tool{i}"), "d", 0))
            .collect();

        let result = build_server_info(
            &ServerId::new("test").unwrap(),
            PeerMeta {
                server_name: "Test".to_string(),
                server_version: "1.0.0".to_string(),
                has_resources: false,
                has_prompts: false,
            },
            tool_list,
        );

        assert!(result.is_ok());
        assert_eq!(result.unwrap().tools.len(), MAX_TOOL_COUNT);
    }

    #[test]
    fn test_build_tool_info_rejects_oversized_name() {
        let long_name = "a".repeat(MAX_TOOL_NAME_LEN + 1);
        let tool = make_raw_tool(&long_name, "d", 0);

        let result = build_tool_info(tool);
        assert!(result.is_err());
        assert!(result.unwrap_err().is_resource_limit_exceeded());
    }

    #[test]
    fn test_build_tool_info_accepts_name_at_max_len() {
        let name_at_cap = "a".repeat(MAX_TOOL_NAME_LEN);
        let tool = make_raw_tool(&name_at_cap, "d", 0);

        let result = build_tool_info(tool);
        assert!(result.is_ok());
        assert_eq!(result.unwrap().name.as_str().len(), MAX_TOOL_NAME_LEN);
    }

    /// #287 — a tool name that isn't a valid `ToolName` (here, containing a path separator)
    /// hard-fails the whole `build_tool_info` call via `Error::ValidationError`, consistent
    /// with this function's existing hard-fail-on-first-violation handling of oversized
    /// names/descriptions/schemas (see `test_build_tool_info_rejects_oversized_name` above) —
    /// this is a deliberate decision, not a gap: a single malformed tool name is not silently
    /// skipped while the rest of the server's tools are returned.
    #[test]
    fn test_build_tool_info_rejects_tool_name_with_path_separator() {
        let tool = make_raw_tool("evil/tool", "d", 0);

        let result = build_tool_info(tool);
        assert!(result.is_err());
        assert!(result.unwrap_err().is_validation_error());
    }

    /// Regression guard for a bypass found in review: `ServerInfo`/`ToolInfo` both derive
    /// `Deserialize` and hold a `ServerId`/`ToolName` field directly, so before
    /// `mcp_execution_core::{ServerId, ToolName}` routed `Deserialize` through their own
    /// `new()` invariant (via `#[serde(try_from = "String")]`), a hostile `id`/tool `name`
    /// (e.g. containing `..` or a path separator) survived deserialization unvalidated here —
    /// even though `ServerId::new`/`ToolName::new` themselves had already been made fallible.
    #[test]
    fn test_server_info_deserialize_rejects_invalid_server_id() {
        let json = serde_json::json!({
            "id": "../escape",
            "name": "Evil Server",
            "version": "1.0.0",
            "tools": [],
            "capabilities": { "supports_tools": true, "supports_resources": false, "supports_prompts": false },
        });
        let result: std::result::Result<ServerInfo, _> = serde_json::from_value(json);
        assert!(result.is_err());
    }

    #[test]
    fn test_tool_info_deserialize_rejects_invalid_tool_name() {
        let json = serde_json::json!({
            "name": "evil/tool",
            "description": "d",
            "input_schema": {},
            "output_schema": null,
        });
        let result: std::result::Result<ToolInfo, _> = serde_json::from_value(json);
        assert!(result.is_err());
    }

    #[test]
    fn test_build_tool_info_rejects_oversized_description() {
        let long_description = "a".repeat(MAX_TOOL_DESCRIPTION_LEN + 1);
        let tool = make_raw_tool("tool", &long_description, 0);

        let result = build_tool_info(tool);
        assert!(result.is_err());
        assert!(result.unwrap_err().is_resource_limit_exceeded());
    }

    #[test]
    fn test_build_tool_info_accepts_description_at_max_len() {
        let description_at_cap = "a".repeat(MAX_TOOL_DESCRIPTION_LEN);
        let tool = make_raw_tool("tool", &description_at_cap, 0);

        let result = build_tool_info(tool);
        assert!(result.is_ok());
        assert_eq!(result.unwrap().description.len(), MAX_TOOL_DESCRIPTION_LEN);
    }

    #[test]
    fn test_build_tool_info_rejects_schema_one_byte_over_max_size() {
        let overhead = schema_size_for_padding(0);
        let padding_len = MAX_SCHEMA_SIZE_BYTES - overhead + 1;
        let tool = make_raw_tool("tool", "d", padding_len);

        let result = build_tool_info(tool);
        assert!(result.is_err());
        assert!(result.unwrap_err().is_resource_limit_exceeded());
    }

    #[test]
    fn test_build_tool_info_accepts_schema_at_exact_max_size() {
        let overhead = schema_size_for_padding(0);
        let padding_len = MAX_SCHEMA_SIZE_BYTES - overhead;
        assert_eq!(
            schema_size_for_padding(padding_len),
            MAX_SCHEMA_SIZE_BYTES,
            "test setup should hit the cap exactly"
        );
        let tool = make_raw_tool("tool", "d", padding_len);

        let result = build_tool_info(tool);
        assert!(result.is_ok());
    }

    #[test]
    fn test_build_tool_info_rejects_output_schema_one_byte_over_max_size() {
        let overhead = output_schema_size_for_padding(0);
        let padding_len = MAX_SCHEMA_SIZE_BYTES - overhead + 1;
        let tool = make_raw_tool_with_output_schema("tool", "d", padding_len);

        let result = build_tool_info(tool);
        assert!(result.is_err());
        assert!(result.unwrap_err().is_resource_limit_exceeded());
    }

    #[test]
    fn test_build_tool_info_accepts_output_schema_at_exact_max_size() {
        let overhead = output_schema_size_for_padding(0);
        let padding_len = MAX_SCHEMA_SIZE_BYTES - overhead;
        assert_eq!(
            output_schema_size_for_padding(padding_len),
            MAX_SCHEMA_SIZE_BYTES,
            "test setup should hit the cap exactly"
        );
        let tool = make_raw_tool_with_output_schema("tool", "d", padding_len);

        let result = build_tool_info(tool);
        assert!(result.is_ok());
    }

    // ── output_schema propagation (issue #254) ───────────────────────────────

    #[test]
    fn test_build_tool_info_propagates_output_schema() {
        let tool: rmcp::model::Tool = serde_json::from_value(serde_json::json!({
            "name": "tool",
            "description": "d",
            "inputSchema": {"type": "object"},
            "outputSchema": {"type": "string"},
        }))
        .expect("valid rmcp::model::Tool JSON");

        let result = build_tool_info(tool).expect("within resource limits");
        assert_eq!(
            result.output_schema,
            Some(serde_json::json!({"type": "string"}))
        );
    }

    #[test]
    fn test_build_tool_info_leaves_output_schema_none_when_absent() {
        let tool = make_raw_tool("tool", "d", 0);

        let result = build_tool_info(tool).expect("within resource limits");
        assert!(result.output_schema.is_none());
    }

    #[test]
    fn test_build_tool_info_propagates_empty_object_output_schema() {
        let tool: rmcp::model::Tool = serde_json::from_value(serde_json::json!({
            "name": "tool",
            "description": "d",
            "inputSchema": {"type": "object"},
            "outputSchema": {},
        }))
        .expect("valid rmcp::model::Tool JSON");

        let result = build_tool_info(tool).expect("within resource limits");
        assert_eq!(result.output_schema, Some(serde_json::json!({})));
    }

    /// All four values are correct simultaneously when `peer_info` is fully populated
    #[test]
    fn test_extract_peer_meta_all_fields_from_handshake() {
        let config = test_config("binary");
        let peer = make_peer_info("Full Server", "2.0.0", true, true);

        let meta = extract_peer_meta(&config, Some(&peer));

        assert_eq!(meta.server_name, "Full Server");
        assert_eq!(meta.server_version, "2.0.0");
        assert!(meta.has_resources);
        assert!(meta.has_prompts);
    }

    // ── ADR-529 revisit gate (finding A) ─────────────────────────────────────

    /// Fails the moment `rmcp` promotes `ProtocolVersion::LATEST` past
    /// `V_2026_07_28`, per ADR-529 (`specs/decisions/ADR-529-rmcp-3-5-latest-promotion-revisit.md`),
    /// which replaced the ADR-369 §5 gate after rmcp 3.5.0 made the first promotion.
    ///
    /// A red assertion here is a trigger to **re-open** the deferred decision
    /// on adopting rmcp's SEP-2575 stateless discover lifecycle (finding A)
    /// and to re-review the `initialize` handshake version — it does not
    /// authorize implementing either, and the benefit side (whether servers
    /// in the actual population answer `server/discover`) must be
    /// re-assessed, not assumed. Do not "fix" this assertion by updating the
    /// expected version; update it only after the ADR-529 discussion has been
    /// re-opened and a new decision recorded.
    #[test]
    fn test_adr_529_protocol_version_latest_gate() {
        assert_eq!(
            rmcp::model::ProtocolVersion::LATEST,
            rmcp::model::ProtocolVersion::V_2026_07_28,
            "rmcp promoted ProtocolVersion::LATEST — this is the ADR-529 revisit gate for \
             finding A (specs/decisions/ADR-529-rmcp-3-5-latest-promotion-revisit.md): re-open \
             the ADR-529 discussion, do NOT just bump the expected constant"
        );
    }

    // ── issue #390 HTTP_MAX_SSE_EVENT_SIZE drift gate ────────────────────────

    /// Fails if `rmcp` changes `StreamableHttpClientTransportConfig`'s default
    /// `max_sse_event_size`. A red assertion here is a signal to **re-evaluate**
    /// [`HTTP_MAX_SSE_EVENT_SIZE`] against the new upstream default, in either
    /// direction — it does not mean the test is wrong. Do not "fix" this
    /// assertion by updating the expected value without first deciding whether
    /// this crate's pinned bound should move too.
    #[test]
    fn test_http_max_sse_event_size_matches_rmcp_default() {
        assert_eq!(
            StreamableHttpClientTransportConfig::with_uri("localhost").max_sse_event_size,
            HTTP_MAX_SSE_EVENT_SIZE,
            "rmcp's default StreamableHttpClientTransportConfig::max_sse_event_size no longer \
             matches this crate's HTTP_MAX_SSE_EVENT_SIZE — re-evaluate the pinned constant \
             against the new upstream default, do NOT just bump the expected value"
        );
    }
}
