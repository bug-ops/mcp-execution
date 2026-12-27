//! CLI argument definitions and parsing.
//!
//! Defines the command-line interface structure using clap:
//! - `Cli` - Main CLI entry point
//! - `Commands` - Available subcommands

use clap::builder::{PossibleValuesParser, TypedValueParser as _};
use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::actions::ServerAction;
use crate::commands::call::CallArgs;
use crate::commands::catalog::CatalogArgs;
use crate::commands::common::{ServerSource, TransportArgs};
use crate::commands::drift::DriftArgs;
use crate::commands::run::RunArgs;
use crate::commands::scripts::ScriptsAction;
use crate::commands::stats::StatsArgs;
use crate::registry::entry::key_exchange_policy;
use mcp_execution_core::cli::{LogFormat, OutputFormat};
use mcp_execution_core::{
    Error as CoreError, RedactedItems, RedactedUrl, ServerId, ServerIdError, ServerIdSlugError,
    ServerSlug, sanitize_path_for_error,
};
use mcp_execution_skill::CatalogInsertion;

/// Clap value parser for a [`ServerId`] argument.
///
/// # Errors
///
/// Returns the [`ServerIdError`] [`ServerId::new`] reports.
pub fn parse_server_id(raw: &str) -> Result<ServerId, ServerIdError> {
    ServerId::new(raw)
}

/// Clap value parser for the argument of a command that needs a server slug.
///
/// # Errors
///
/// Returns [`ServerIdSlugError`] when `raw` is not a valid server slug; clap reports it and exits
/// with the invalid-input code.
pub fn parse_server_slug(raw: &str) -> Result<ServerSlug, ServerIdSlugError> {
    ServerSlug::new(raw)
}

/// Value of `skill --catalog`: how the generated skill gives its reader the tool catalog.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum CatalogMode {
    /// The skill points at `catalog.ts`.
    #[default]
    Static,
    /// The skill also inserts the catalog when it loads, by running `catalog`.
    AtLoad,
}

impl From<CatalogMode> for CatalogInsertion {
    fn from(mode: CatalogMode) -> Self {
        match mode {
            CatalogMode::Static => Self::Static,
            CatalogMode::AtLoad => Self::AtLoad,
        }
    }
}

/// MCP Code Execution - typed TypeScript SDK generation for MCP servers.
///
/// This CLI introspects an MCP server and generates one TypeScript file per
/// tool, a type-only catalog and a runtime bridge, so a model can script
/// against the server.
#[derive(Parser)]
#[command(version, about, long_about = None)]
#[command(author = "MCP Execution Team")]
pub struct Cli {
    /// Subcommand to execute
    #[command(subcommand)]
    pub(crate) command: Commands,

    /// Enable verbose logging (debug level)
    #[arg(short, long, global = true)]
    pub(crate) verbose: bool,

    /// Output format
    #[arg(
        long = "format",
        global = true,
        default_value = "pretty",
        ignore_case = true,
        value_parser = PossibleValuesParser::new(["json", "text", "pretty"])
            .map(|s| OutputFormat::from_str(&s).expect("possible values are OutputFormat variants"))
    )]
    pub(crate) format: OutputFormat,

    /// Diagnostic log format: `text` (default) or `json`.
    ///
    /// Independent of `--format`, which controls command *result* output, not diagnostic
    /// logging. When unset, falls back to the `MCP_EXECUTION_LOG_FORMAT` environment variable;
    /// when that is also unset or invalid, defaults to `text`.
    #[arg(
        long = "log-format",
        global = true,
        ignore_case = true,
        value_parser = PossibleValuesParser::new(["text", "json"])
            .map(|s| LogFormat::from_str(&s).expect("possible values are LogFormat variants"))
    )]
    pub(crate) log_format: Option<LogFormat>,
}

// Hand-written to redact `Commands::Introspect`'s `env`/`headers`/`http`/`sse`
// and `Commands::Generate`'s `server_env`/`server_headers`/`http_url`/
// `sse_url` — these carry raw, unparsed `KEY=VALUE` secrets and URLs (which
// may embed credentials, e.g. `https://user:token@host/mcp`) straight from
// argv, before `TransportArgs`/`McpTransport` ever get a chance to redact
// them. Mirrors `commands::common::TransportArgs`'s `Debug` impl and reuses
// `mcp_execution_core::RedactedItems`/`RedactedUrl` rather than duplicating
// the redaction logic.
impl fmt::Debug for Cli {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Destructuring (rather than `&self.field`) turns a field added to
        // `Cli` without a matching arm here into a compile error instead of
        // relying solely on `clippy::missing_fields_in_debug` to catch it.
        let Self {
            command,
            verbose,
            format,
            log_format,
        } = self;
        f.debug_struct("Cli")
            .field("command", command)
            .field("verbose", verbose)
            .field("format", format)
            .field("log_format", log_format)
            .finish()
    }
}

/// Shared server-selection, transport, and timeout flags for `introspect` and `generate`.
///
/// Fields are private: the only way to obtain a value of this type is via clap parsing
/// (`#[command(flatten)]` on `Commands::Introspect`/`Commands::Generate`), which — via the
/// `server_source` argument group below — guarantees exactly one of `--from-config`, the
/// positional `server`, `--http`, or `--sse` is set before [`TryFrom<ServerFlags> for
/// ServerSource`](ServerSource) ever runs. This makes the illegal states (zero or multiple
/// selectors) unconstructible outside this module rather than merely checked at runtime.
#[derive(Args)]
#[command(group(
    ArgGroup::new("server_source")
        .required(true)
        .args(["from_config", "server", "http", "sse"])
))]
pub struct ServerFlags {
    /// Load the configured server of this name
    ///
    /// The name is looked up in Claude Code's local, project (.mcp.json) and user scope, then in
    /// ~/.claude/mcp.json; the first scope that holds it wins, and `server list` shows which. A
    /// server of a .mcp.json file starts only after `server approve`. When specified, all other
    /// server configuration options are rejected as conflicting arguments. An entry holds
    /// "command", "args" and "env", or "type": "http" with "url" and "headers";
    /// "requirePostQuantum" is read from ~/.claude/mcp.json and from registrations alike.
    #[arg(long = "from-config", conflicts_with_all = ["server", "args", "env", "cwd", "http", "sse", "headers", "require_post_quantum", "connect_timeout_secs", "discover_timeout_secs"])]
    from_config: Option<String>,

    /// Server command (binary name or path)
    ///
    /// For stdio transport: command to execute (e.g., "docker", "npx", "github-mcp-server").
    /// Not required when using --from-config, --http, or --sse
    server: Option<String>,

    /// Arguments to pass to the server command
    ///
    /// Stdio only: conflicts with `--http` and `--sse`.
    #[arg(short, long = "arg", num_args = 1, conflicts_with_all = ["http", "sse"])]
    args: Vec<String>,

    /// Environment variables in KEY=VALUE format
    ///
    /// Stdio only: conflicts with `--http` and `--sse`.
    #[arg(short, long = "env", num_args = 1, conflicts_with_all = ["http", "sse"])]
    env: Vec<String>,

    /// Working directory for the server process
    ///
    /// Stdio only: conflicts with `--http` and `--sse`.
    #[arg(long, conflicts_with_all = ["http", "sse"])]
    cwd: Option<String>,

    /// Use HTTP transport with specified URL
    #[arg(long, conflicts_with = "sse")]
    http: Option<String>,

    /// Use SSE transport with specified URL
    #[arg(long, conflicts_with = "http")]
    sse: Option<String>,

    /// HTTP headers in KEY=VALUE format (for HTTP/SSE transport)
    ///
    /// HTTP/SSE only: conflicts with a server command. Conflicts with
    /// `--from-config`: to send headers for a server defined in `mcp.json`,
    /// add them to its `headers` field instead.
    #[arg(long = "header", num_args = 1, conflicts_with = "server")]
    headers: Vec<String>,

    /// Accept only a post-quantum hybrid TLS key exchange (for HTTP/SSE transport)
    ///
    /// Needs an https URL and a server that offers a hybrid group over TLS 1.3; there is no
    /// fallback. This covers the key exchange only: certificates are still verified with
    /// classical signatures. Without this flag a classical key exchange is accepted and
    /// reported with a warning.
    ///
    /// HTTP/SSE only: conflicts with a server command. Conflicts with `--from-config`: set
    /// "requirePostQuantum": true in the `mcp.json` entry instead.
    #[arg(long, conflicts_with = "server")]
    require_post_quantum: bool,

    /// Override the connection (handshake) timeout, in seconds.
    ///
    /// Same field/units as `mcp.json`'s `connectTimeoutSecs`. Must be
    /// greater than zero and at most 600 seconds (10 minutes); there is
    /// no infinite-timeout option, since an unbounded wait would let a
    /// hung server block this command forever.
    ///
    /// Conflicts with `--from-config`: to override the timeout for a
    /// server defined in `mcp.json`, either edit its `connectTimeoutSecs`
    /// field, or re-run this command without `--from-config` using the
    /// server's command/args/env directly.
    #[arg(long = "connect-timeout-secs")]
    connect_timeout_secs: Option<u64>,

    /// Override the tool discovery timeout, in seconds.
    ///
    /// Same field/units as `mcp.json`'s `discoverTimeoutSecs`. Same
    /// bounds and `--from-config` conflict as `--connect-timeout-secs`.
    #[arg(long = "discover-timeout-secs")]
    discover_timeout_secs: Option<u64>,
}

// Hand-written to redact `server`/`env`/`http`/`sse`/`headers` — these carry
// raw, unparsed `KEY=VALUE` secrets and URLs (which may embed credentials,
// e.g. `https://user:token@host/mcp`) straight from argv, before
// `TransportArgs`/`McpTransport` ever get a chance to redact them. `args` is
// deliberately left unredacted here, matching the pre-existing
// `Commands::Debug` invariant (see `test_commands_debug_does_not_redact_args`):
// it is positional, not secret-shaped, and stays visible. This is an
// intentional asymmetry with `TransportArgs::Stdio`/`McpTransport::Stdio`,
// whose own `Debug` impls *do* wrap `args` in `RedactedItems` — a caller can
// still smuggle a secret through `--arg` (e.g. `docker run -e TOKEN=...`
// style), but by the time a `ServerSource`/`ServerConfig` value (the type
// that actually flows through the app and can end up in an error's
// `anyhow::Context`) is built from these flags, that later layer's
// redaction applies. `ServerFlags::Debug` itself is not on that path today
// (nothing prints a bare `Commands`/`ServerFlags` value), so this only
// matters if a future caller adds one.

impl fmt::Debug for ServerFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            from_config,
            server,
            args,
            env,
            cwd,
            http,
            sse,
            headers,
            require_post_quantum,
            connect_timeout_secs,
            discover_timeout_secs,
        } = self;
        f.debug_struct("ServerFlags")
            .field("from_config", from_config)
            .field(
                "server",
                &server
                    .as_deref()
                    .map(|s| sanitize_path_for_error(Path::new(s))),
            )
            .field("args", args)
            .field("env", &RedactedItems(env))
            .field(
                "cwd",
                &cwd.as_deref()
                    .map(|cwd| sanitize_path_for_error(Path::new(cwd))),
            )
            .field("http", &http.as_deref().map(RedactedUrl))
            .field("sse", &sse.as_deref().map(RedactedUrl))
            .field("headers", &RedactedItems(headers))
            .field("require_post_quantum", require_post_quantum)
            .field("connect_timeout_secs", connect_timeout_secs)
            .field("discover_timeout_secs", discover_timeout_secs)
            .finish()
    }
}

/// Converts clap's parsed [`ServerFlags`] landing zone into the closed
/// [`ServerSource`] domain enum.
///
/// # Errors
///
/// Returns [`CoreError::InvalidArgument`] if none or more than one of
/// `from_config`/`server`/`http`/`sse` is set. Unreachable when `flags` came
/// from real CLI parsing — the `server_source` argument group on
/// [`ServerFlags`] already enforces exactly one — but reachable from a
/// directly-constructed `ServerFlags` value (e.g. in tests, which can build
/// one since they are a child module of this one).
impl TryFrom<ServerFlags> for ServerSource {
    type Error = CoreError;

    fn try_from(flags: ServerFlags) -> Result<Self, Self::Error> {
        let ServerFlags {
            from_config,
            server,
            args,
            env,
            cwd,
            http,
            sse,
            headers,
            require_post_quantum,
            connect_timeout_secs,
            discover_timeout_secs,
        } = flags;

        match (from_config, server, http, sse) {
            (Some(name), None, None, None) => Ok(Self::Config { name }),
            (None, Some(command), None, None) => Ok(Self::Flags {
                transport: TransportArgs::Stdio {
                    command,
                    args,
                    env,
                    cwd,
                },
                connect_timeout_secs,
                discover_timeout_secs,
            }),
            (None, None, Some(url), None) => Ok(Self::Flags {
                transport: TransportArgs::Http {
                    url,
                    headers,
                    key_exchange: key_exchange_policy(require_post_quantum),
                },
                connect_timeout_secs,
                discover_timeout_secs,
            }),
            (None, None, None, Some(url)) => Ok(Self::Flags {
                transport: TransportArgs::Sse {
                    url,
                    headers,
                    key_exchange: key_exchange_policy(require_post_quantum),
                },
                connect_timeout_secs,
                discover_timeout_secs,
            }),
            _ => Err(CoreError::InvalidArgument(
                "exactly one of --from-config, a server command, --http, or --sse must be set"
                    .to_string(),
            )),
        }
    }
}

/// Available CLI subcommands.
#[derive(Subcommand)]
pub enum Commands {
    /// Introspect an MCP server and display its capabilities.
    ///
    /// Connects to the server, lists its tools and shows what it can do. Name a configured
    /// server (`--from-config`, recommended: a Claude Code registration or an entry in
    /// ~/.claude/mcp.json), or give a command, `--http` or `--sse`.
    #[command(after_long_help = "Examples:\n  \
        mcp-execution-cli introspect --from-config github\n  \
        mcp-execution-cli introspect --from-config github --detailed\n  \
        mcp-execution-cli introspect github-mcp-server --arg=stdio\n  \
        mcp-execution-cli introspect docker --arg=run --arg=-i --arg=--rm --arg=ghcr.io/github/github-mcp-server --env=GITHUB_PERSONAL_ACCESS_TOKEN=ghp_xxx\n  \
        mcp-execution-cli introspect --http https://api.githubcopilot.com/mcp/ --header \"Authorization=Bearer ghp_xxx\"")]
    Introspect {
        /// Server selection, transport, and timeout flags (shared with `generate`)
        #[command(flatten)]
        flags: ServerFlags,

        /// Show detailed tool schemas
        #[arg(short, long)]
        detailed: bool,
    },

    /// Generate Claude Code skill file from a generated server package.
    ///
    /// Scans the generated TypeScript files and creates an instruction skill (SKILL.md) for Claude
    /// Code. The `mcp-execution-server` MCP server can do the same with a model summarizing the tool
    /// descriptions, which gives a shorter skill.
    #[command(after_long_help = "Examples:\n  \
        mcp-execution-cli skill --server github\n  \
        mcp-execution-cli skill --server github --output ~/.claude/skills/github/SKILL.md\n  \
        mcp-execution-cli skill --server github --hint \"managing pull requests\" --hint \"reviewing code changes\"\n  \
        mcp-execution-cli skill --server github --overwrite\n  \
        mcp-execution-cli skill --server github --catalog at-load")]
    Skill {
        /// Server identifier (e.g., "github")
        ///
        /// Must match a directory in `servers_dir` containing generated TypeScript files.
        #[arg(short, long)]
        server: String,

        /// Base directory for generated servers
        ///
        /// Default: ~/.claude/servers. A given directory is written into the skill as an
        /// absolute path, and refused if it cannot be written there verbatim (for example one
        /// holding a single quote or a backtick); an `@` a skill host would read as a mention
        /// is refused.
        #[arg(long)]
        servers_dir: Option<PathBuf>,

        /// Custom output path for SKILL.md file
        ///
        /// Default: ~/.claude/skills/{server}/SKILL.md
        #[arg(short, long)]
        output: Option<PathBuf>,

        /// Custom skill name
        ///
        /// Default: {server}. A custom name must equal the name of the directory the skill is
        /// written to ({server}, or the parent directory of --output) and be 1-64 lowercase
        /// letters, digits or hyphens; anything else is rejected before writing.
        #[arg(long)]
        skill_name: Option<String>,

        /// Use case hints for skill generation
        ///
        /// Multiple hints can be provided to generate more relevant documentation. Each hint is
        /// rendered as a bullet in the generated SKILL.md's "Use Cases" section.
        /// Examples: "managing pull requests", "code review", "CI/CD automation"
        #[arg(long = "hint", num_args = 1)]
        hints: Vec<String>,

        /// Overwrite existing SKILL.md file
        #[arg(long)]
        overwrite: bool,

        /// How the skill gives its reader the tool catalog
        ///
        /// `at-load` adds a command the host runs when it loads the skill (`catalog`), and
        /// pre-approves exactly that command. It needs this CLI on the host's `PATH`, reads the
        /// default servers directory only and so cannot be combined with --servers-dir.
        #[arg(long, value_enum, default_value_t)]
        catalog: CatalogMode,
    },

    /// Generate a typed TypeScript package from an MCP server.
    ///
    /// Introspects the server and writes one TypeScript file per tool. Name a configured
    /// server (`--from-config`, recommended: a Claude Code registration or an entry in
    /// ~/.claude/mcp.json), or give a command, `--http` or `--sse`.
    #[command(after_long_help = "Examples:\n  \
        mcp-execution-cli generate --from-config github\n  \
        mcp-execution-cli generate docker --arg=run --arg=-i --arg=--rm --arg=ghcr.io/github/github-mcp-server --env=GITHUB_PERSONAL_ACCESS_TOKEN=ghp_xxx --name=github\n  \
        mcp-execution-cli generate docker --arg=run --arg=-i --arg=--rm --arg=-e --arg=GITHUB_PERSONAL_ACCESS_TOKEN --arg=ghcr.io/github/github-mcp-server --env=GITHUB_PERSONAL_ACCESS_TOKEN=ghp_xxx")]
    Generate {
        /// Server selection, transport, and timeout flags (shared with `introspect`)
        #[command(flatten)]
        flags: ServerFlags,

        /// Custom server name for directory (e.g., 'github' instead of 'docker')
        /// (default: uses server command name)
        #[arg(long)]
        name: Option<String>,

        /// Custom base directory for generated server packages
        /// (default: ~/.claude/servers/)
        ///
        /// The server's directory in it is replaced as a whole, so it must be missing, empty or
        /// a generated package; anything else is refused with exit 2.
        #[arg(long)]
        servers_dir: Option<PathBuf>,

        /// Result shapes recorded by a past run of the generated tools
        ///
        /// A JSON-lines file the generated runtime bridge appends to when
        /// `MCPBRIDGE_OBSERVE_SHAPES=<file>` is set. Only the last 4 MiB are read, so a long
        /// recording never fails the command. A shape becomes a type hint on the result of a
        /// tool that declares no output schema.
        #[arg(long, value_name = "FILE")]
        observed_shapes: Option<PathBuf>,

        /// Preview files that would be generated without writing to disk
        #[arg(long)]
        dry_run: bool,
    },

    /// Manage MCP server connections.
    ///
    /// List, validate and approve the MCP servers registered in Claude Code (local, project and
    /// user scope) and in ~/.claude/mcp.json.
    ///
    /// Claude Code's managed policy (managed-mcp.json, allowedMcpServers, deniedMcpServers) is
    /// not enforced: a server denied there can still be started by name or by flags.
    Server {
        /// Server management action
        #[command(subcommand)]
        action: ServerAction,
    },

    /// Validate runtime environment for MCP tool execution.
    ///
    /// Checks that a supported Node.js (24.7.0+, not 25) is installed (without one, Bun and then
    /// Deno are probed and `run` is reported to still need Node.js), names the servers configured
    /// in Claude Code (local, project .mcp.json and user scope) and in ~/.claude/mcp.json without
    /// starting them, and makes generated TypeScript files executable (Unix only).
    #[command(after_long_help = "Examples:\n  mcp-execution-cli setup")]
    Setup,

    /// Generate shell completions.
    ///
    /// Generates completion scripts for various shells that can be
    /// sourced or saved to enable tab completion for this CLI.
    Completions {
        /// Target shell for completion generation
        #[arg(value_enum)]
        shell: Shell,
    },

    /// Run a TypeScript script against generated servers with bounded output.
    ///
    /// The script imports servers as `mcp:<server-id>` and helpers from `mcp:helpers`. Only
    /// the first `--max-output` bytes of its stdout are printed; the rest is spilled to a
    /// private file.
    ///
    /// Security: the script runs with your full privileges and without a sandbox. The journal
    /// and `--dry-run` are diagnostics, not a boundary. `--restrict` is an opt-in that narrows
    /// file and process access (on Windows it needs Node.js 24; network on Node 26+ only).
    ///
    /// Stdin: under `run` the script cannot read stdin; it is reserved for the helper channel
    /// and `process.stdin` reads end-of-file immediately.
    ///
    /// Calls: tool calls from a child process or a worker thread of the script are refused, and
    /// `run` cannot be started from inside a script.
    ///
    /// Output: the default text output wraps the script's output in runner lines and is not
    /// meant for pipelines; use `--format json` for one machine-readable document.
    ///
    /// Signals: SIGINT and SIGTERM, and on Unix also SIGHUP and SIGQUIT, stop the script and any
    /// running type check and exit 130, 143, 129 or 131 (Ctrl-C and Ctrl-Break report as SIGINT
    /// on Windows). On Unix a SIGINT, SIGHUP or SIGQUIT that was already ignored when the runner
    /// started (a background job of a non-interactive shell ignores SIGINT and SIGQUIT, `nohup`
    /// ignores SIGHUP) is not acted on by the runner; SIGTERM is always handled. On a terminal,
    /// where the script is the foreground group, Ctrl-C and Ctrl-\ are disabled while the script
    /// runs when SIGINT or SIGQUIT, respectively, was ignored at startup; if the runner is killed
    /// with SIGKILL meanwhile, run `stty sane` to get them back. A hang-up still ends the script,
    /// because node resets an inherited SIGHUP ignore, and the run is reported as cancelled (exit
    /// 129). To keep a run alive after the terminal closes, use `setsid` or tmux. On Unix the
    /// processes that stay in the script's process group are stopped with it, also on the run
    /// timeout and after the script exited by itself, so a background process the script left
    /// behind does not outlive the run; a process that starts its own session or group is not
    /// stopped. On Windows the script runs in a job
    /// object that ends all its processes with it, also after a normal exit; if the job cannot
    /// be set up only the script process itself is stopped, and a process it started before the
    /// job took effect can escape. SIGKILL cannot be handled: if the runner is killed that way,
    /// including a `kill -9` of its whole process group, the script process it started can keep
    /// running.
    /// Once a signal arrived, closing the MCP sessions is bounded to
    /// about 4 seconds, and a further signal cuts it short; the run then exits with the
    /// signal's code without the call summary. A run that was not signalled always waits for
    /// the sessions to close. On a terminal the script's process group is the foreground group
    /// while it runs, so a descendant can read `/dev/tty`. A hang-up and, unless disabled as
    /// described above, Ctrl-C and Ctrl-\ reach the script and are reported as the runner's own
    /// cancellation (exit 129, 130 or 131); Ctrl-C reaches only the script, so a script that
    /// handles SIGINT is not forced to stop and keeps its own exit code or keeps running (use
    /// `kill`, or Ctrl-\ unless SIGQUIT was ignored at startup, to stop it). The terminal returns
    /// to the runner afterwards. Ctrl-Z does not suspend a run: the stopped script is resumed. A
    /// runner that is not the foreground group itself (a background job) never takes the
    /// terminal. If the runner is killed with SIGKILL the terminal stays with the orphaned script
    /// group, and the shell may report an input/output error when it reads the terminal.
    Run(RunArgs),

    /// Call one tool of one server and print its result within the output budget.
    ///
    /// The tool name and an optional JSON object of arguments follow the server flags after
    /// `--`. The result is printed in one form for every `--format`.
    #[command(after_long_help = "Examples:\n  \
        mcp-execution-cli call --from-config github -- create_issue '{\"title\":\"x\"}'\n  \
        mcp-execution-cli call --http https://api.githubcopilot.com/mcp/ -- list_issues\n  \
        mcp-execution-cli call github-mcp-server -a stdio -- list_issues '{\"state\":\"open\"}'")]
    Call(CallArgs),

    /// Inspect the saved scripts of a skill.
    Scripts {
        /// Saved-script action
        #[command(subcommand)]
        action: ScriptsAction,
    },

    /// Print deterministic size figures of a generated server.
    ///
    /// The figures are printed in one form for every `--format`.
    Stats(StatsArgs),

    /// Print a generated server's catalog for a skill that inserts it when it loads.
    ///
    /// Prints bounded, escaped text for every `--format` and exits 0 even without a catalog.
    Catalog(CatalogArgs),

    /// Compare a live server's tool list with the metadata recorded at generation.
    ///
    /// Exits 0 when nothing changed and 5 when tools differ. Writes nothing.
    Drift(DriftArgs),

    /// Serve the helper protocol on stdio (used by generated tools; not for direct use).
    #[command(hide = true)]
    Helper,
}

/// How chatty a command's default logging is.
///
/// Commands whose stderr is read by a script or an agent (`call`, `run`, the helper) default to
/// warnings only; `--verbose` or `RUST_LOG` restores the standard behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogProfile {
    /// Default `info` level.
    Standard,
    /// Default `warn` level, including for `rmcp`.
    Quiet,
}

impl Commands {
    /// Returns the default logging profile of this command.
    #[must_use]
    pub const fn log_profile(&self) -> LogProfile {
        match self {
            Self::Call(_) | Self::Run(_) | Self::Catalog(_) | Self::Helper => LogProfile::Quiet,
            _ => LogProfile::Standard,
        }
    }
}

impl fmt::Debug for Commands {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Introspect { flags, detailed } => f
                .debug_struct("Introspect")
                .field("flags", flags)
                .field("detailed", detailed)
                .finish(),
            Self::Skill {
                server,
                servers_dir,
                output,
                skill_name,
                hints,
                overwrite,
                catalog,
            } => f
                .debug_struct("Skill")
                .field("server", server)
                .field("servers_dir", servers_dir)
                .field("output", output)
                .field("skill_name", skill_name)
                .field("hints", hints)
                .field("overwrite", overwrite)
                .field("catalog", catalog)
                .finish(),
            Self::Generate {
                flags,
                name,
                servers_dir,
                observed_shapes,
                dry_run,
            } => f
                .debug_struct("Generate")
                .field("flags", flags)
                .field("name", name)
                .field("servers_dir", servers_dir)
                .field("observed_shapes", observed_shapes)
                .field("dry_run", dry_run)
                .finish(),
            Self::Server { action } => f.debug_struct("Server").field("action", action).finish(),
            Self::Setup => write!(f, "Setup"),
            Self::Completions { shell } => {
                f.debug_struct("Completions").field("shell", shell).finish()
            }
            Self::Run(args) => f.debug_tuple("Run").field(args).finish(),
            Self::Call(args) => f.debug_tuple("Call").field(args).finish(),
            Self::Scripts { action } => f.debug_struct("Scripts").field("action", action).finish(),
            Self::Stats(args) => f.debug_tuple("Stats").field(args).finish(),
            Self::Catalog(args) => f.debug_tuple("Catalog").field(args).finish(),
            Self::Drift(args) => f.debug_tuple("Drift").field(args).finish(),
            Self::Helper => write!(f, "Helper"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use std::assert_matches;

    fn assert_plain_help(command: &mut clap::Command) {
        let help = command.render_long_help().to_string();
        for markup in ["```", "[`"] {
            assert!(!help.contains(markup), "{markup}: {help}");
        }
        for line in help.lines() {
            assert!(!line.trim_start().starts_with("# "), "{line}");
        }
        if let Some((_, examples)) = help.split_once("\nExamples:\n") {
            for line in examples.lines().filter(|line| !line.trim().is_empty()) {
                assert!(line.starts_with("  mcp-execution-cli "), "{line}");
                assert_eq!(line.matches("mcp-execution-cli ").count(), 1, "{line}");
            }
        }
        for subcommand in command.get_subcommands_mut() {
            assert_plain_help(subcommand);
        }
    }

    #[test]
    fn every_long_help_is_plain_text_with_one_example_per_line() {
        let mut command = Cli::command();
        command.build();
        assert_plain_help(&mut command);
    }

    #[test]
    fn test_skill_help_states_the_skill_name_directory_rule() {
        let help = Cli::command()
            .find_subcommand_mut("skill")
            .expect("skill subcommand should exist")
            .render_long_help()
            .to_string();

        assert!(
            help.contains("must equal the name of the directory"),
            "{help}"
        );
    }

    #[test]
    fn test_cli_help_examples_use_published_binary_name() {
        let mut command = Cli::command();

        for subcommand in ["introspect", "generate", "skill"] {
            let help = command
                .find_subcommand_mut(subcommand)
                .expect("subcommand should exist")
                .render_long_help()
                .to_string();

            assert!(
                help.contains(&format!("mcp-execution-cli {subcommand}")),
                "{subcommand} help should include examples with the published binary name"
            );
            assert!(
                !help.contains(&format!("mcp-cli {subcommand}")),
                "{subcommand} help should not reference the old binary name"
            );
        }
    }

    #[test]
    fn test_cli_parsing_introspect() {
        let cli = Cli::parse_from(["mcp-cli", "introspect", "github"]);
        assert_matches!(cli.command, Commands::Introspect { .. });
    }

    #[test]
    fn test_cli_parsing_introspect_with_args() {
        let cli = Cli::parse_from([
            "mcp-cli",
            "introspect",
            "docker",
            "--arg=run",
            "--arg=-i",
            "--arg=--rm",
            "--arg=ghcr.io/github/github-mcp-server",
            "--env=GITHUB_PERSONAL_ACCESS_TOKEN=ghp_xxx",
        ]);
        if let Commands::Introspect { flags, .. } = cli.command {
            assert_eq!(flags.server, Some("docker".to_string()));
            assert_eq!(
                flags.args,
                vec!["run", "-i", "--rm", "ghcr.io/github/github-mcp-server"]
            );
            assert_eq!(flags.env, vec!["GITHUB_PERSONAL_ACCESS_TOKEN=ghp_xxx"]);
        } else {
            panic!("Expected Introspect command");
        }
    }

    #[test]
    fn test_cli_parsing_introspect_http() {
        let cli = Cli::parse_from([
            "mcp-cli",
            "introspect",
            "--http",
            "https://api.githubcopilot.com/mcp/",
            "--header",
            "Authorization=Bearer token",
        ]);
        if let Commands::Introspect { flags, .. } = cli.command {
            assert_eq!(flags.server, None);
            assert_eq!(
                flags.http,
                Some("https://api.githubcopilot.com/mcp/".to_string())
            );
            assert_eq!(flags.headers, vec!["Authorization=Bearer token"]);
        } else {
            panic!("Expected Introspect command");
        }
    }

    #[test]
    fn test_cli_parsing_introspect_timeout_overrides() {
        let cli = Cli::parse_from([
            "mcp-cli",
            "introspect",
            "docker",
            "--connect-timeout-secs",
            "5",
            "--discover-timeout-secs",
            "90",
        ]);
        if let Commands::Introspect { flags, .. } = cli.command {
            assert_eq!(flags.connect_timeout_secs, Some(5));
            assert_eq!(flags.discover_timeout_secs, Some(90));
        } else {
            panic!("Expected Introspect command");
        }
    }

    #[test]
    fn test_cli_parsing_introspect_timeout_conflicts_with_from_config() {
        let result = Cli::try_parse_from([
            "mcp-cli",
            "introspect",
            "--from-config",
            "github",
            "--connect-timeout-secs",
            "5",
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn test_cli_parsing_generate_timeout_conflicts_with_from_config() {
        let result = Cli::try_parse_from([
            "mcp-cli",
            "generate",
            "--from-config",
            "github",
            "--discover-timeout-secs",
            "90",
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn test_cli_parsing_introspect_header_conflicts_with_from_config() {
        let result = Cli::try_parse_from([
            "mcp-cli",
            "introspect",
            "--from-config",
            "github",
            "--header",
            "Authorization=Bearer x",
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn test_cli_parsing_generate_header_conflicts_with_from_config() {
        let result = Cli::try_parse_from([
            "mcp-cli",
            "generate",
            "--from-config",
            "github",
            "--header",
            "Authorization=Bearer x",
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn test_cli_parsing_generate() {
        let cli = Cli::parse_from(["mcp-cli", "generate", "server"]);
        assert_matches!(cli.command, Commands::Generate { .. });

        let cli = Cli::parse_from([
            "mcp-cli",
            "generate",
            "server",
            "--servers-dir",
            "/tmp/output",
        ]);
        if let Commands::Generate { servers_dir, .. } = cli.command {
            assert_eq!(servers_dir, Some(PathBuf::from("/tmp/output")));
        } else {
            panic!("Expected Generate command");
        }
    }

    #[test]
    fn test_cli_parsing_generate_timeout_overrides() {
        let cli = Cli::parse_from([
            "mcp-cli",
            "generate",
            "docker",
            "--connect-timeout-secs",
            "5",
            "--discover-timeout-secs",
            "90",
        ]);
        if let Commands::Generate { flags, .. } = cli.command {
            assert_eq!(flags.connect_timeout_secs, Some(5));
            assert_eq!(flags.discover_timeout_secs, Some(90));
        } else {
            panic!("Expected Generate command");
        }
    }

    #[test]
    fn test_cli_parsing_generate_observed_shapes() {
        let cli = Cli::parse_from([
            "mcp-cli",
            "generate",
            "server",
            "--observed-shapes",
            "/tmp/observed.jsonl",
        ]);
        if let Commands::Generate {
            observed_shapes, ..
        } = cli.command
        {
            assert_eq!(observed_shapes, Some(PathBuf::from("/tmp/observed.jsonl")));
        } else {
            panic!("Expected Generate command");
        }
    }

    #[test]
    fn test_cli_parsing_generate_dry_run() {
        let cli = Cli::parse_from(["mcp-cli", "generate", "server", "--dry-run"]);
        if let Commands::Generate { dry_run, .. } = cli.command {
            assert!(dry_run);
        } else {
            panic!("Expected Generate command");
        }
    }

    #[test]
    fn test_cli_parsing_generate_dry_run_default_false() {
        let cli = Cli::parse_from(["mcp-cli", "generate", "server"]);
        if let Commands::Generate { dry_run, .. } = cli.command {
            assert!(!dry_run);
        } else {
            panic!("Expected Generate command");
        }
    }

    #[test]
    fn test_cli_parsing_server_list() {
        let cli = Cli::parse_from(["mcp-cli", "server", "list"]);
        assert_matches!(cli.command, Commands::Server { .. });
    }

    #[test]
    fn test_cli_verbose_flag() {
        let cli = Cli::parse_from(["mcp-cli", "--verbose", "introspect", "github"]);
        assert!(cli.verbose);
    }

    #[test]
    fn test_cli_output_format_default() {
        let cli = Cli::parse_from(["mcp-cli", "introspect", "github"]);
        assert_eq!(cli.format, OutputFormat::Pretty);
    }

    #[test]
    fn test_cli_output_format_custom() {
        let cli = Cli::parse_from(["mcp-cli", "--format", "json", "introspect", "github"]);
        assert_eq!(cli.format, OutputFormat::Json);
    }

    #[test]
    fn test_cli_output_format_invalid_rejected_by_clap() {
        let result = Cli::try_parse_from(["mcp-cli", "--format", "xml", "introspect", "github"]);
        assert!(result.is_err());
    }

    #[test]
    fn test_cli_output_format_possible_values_parse_via_from_str() {
        // Guards the `--format` value parser's `expect()` against the
        // `PossibleValuesParser` list drifting from `OutputFormat`'s actual
        // variants: reads the possible values off the real `clap::Command`
        // rather than hardcoding a third independent copy of the list, so an
        // entry added to one side without the other fails here instead of
        // panicking inside clap's argument parsing.
        let cmd = Cli::command();
        let arg = cmd
            .get_arguments()
            .find(|a| a.get_id() == "format")
            .expect("--format argument must exist");
        let values = arg.get_possible_values();
        assert!(!values.is_empty(), "--format must declare possible values");
        for possible_value in values {
            let name = possible_value.get_name();
            assert!(
                OutputFormat::from_str(name).is_ok(),
                "{name} must parse via OutputFormat::from_str to match the --format value parser"
            );
        }
    }

    #[test]
    fn test_cli_output_format_case_insensitive() {
        let cli = Cli::parse_from(["mcp-cli", "--format", "JSON", "introspect", "github"]);
        assert_eq!(cli.format, OutputFormat::Json);

        let cli = Cli::parse_from(["mcp-cli", "--format", "PRETTY", "introspect", "github"]);
        assert_eq!(cli.format, OutputFormat::Pretty);
    }

    #[test]
    fn test_output_format_parsing_valid() {
        use mcp_execution_core::cli::OutputFormat;

        let format: OutputFormat = "json".parse().unwrap();
        assert_eq!(format, OutputFormat::Json);

        let format: OutputFormat = "text".parse().unwrap();
        assert_eq!(format, OutputFormat::Text);

        let format: OutputFormat = "pretty".parse().unwrap();
        assert_eq!(format, OutputFormat::Pretty);
    }

    #[test]
    fn test_output_format_parsing_invalid() {
        use mcp_execution_core::cli::OutputFormat;
        assert!("invalid".parse::<OutputFormat>().is_err());
    }

    #[test]
    fn test_cli_log_format_default_unset() {
        let cli = Cli::parse_from(["mcp-cli", "introspect", "github"]);
        assert_eq!(cli.log_format, None);
    }

    #[test]
    fn test_cli_log_format_json() {
        let cli = Cli::parse_from(["mcp-cli", "--log-format", "json", "introspect", "github"]);
        assert_eq!(cli.log_format, Some(LogFormat::Json));
    }

    #[test]
    fn test_cli_log_format_case_insensitive() {
        let cli = Cli::parse_from(["mcp-cli", "--log-format", "JSON", "introspect", "github"]);
        assert_eq!(cli.log_format, Some(LogFormat::Json));
    }

    #[test]
    fn test_cli_log_format_invalid_rejected_by_clap() {
        let result =
            Cli::try_parse_from(["mcp-cli", "--log-format", "xml", "introspect", "github"]);
        assert!(result.is_err());
    }

    #[test]
    fn test_cli_log_format_global_flag_accepted_after_subcommand() {
        let cli = Cli::parse_from(["mcp-cli", "introspect", "github", "--log-format", "json"]);
        assert_eq!(cli.log_format, Some(LogFormat::Json));
    }

    #[test]
    fn test_cli_log_format_possible_values_parse_via_from_str() {
        let cmd = Cli::command();
        let arg = cmd
            .get_arguments()
            .find(|a| a.get_id() == "log_format")
            .expect("--log-format argument must exist");
        let values = arg.get_possible_values();
        assert!(
            !values.is_empty(),
            "--log-format must declare possible values"
        );
        for possible_value in values {
            let name = possible_value.get_name();
            assert!(
                LogFormat::from_str(name).is_ok(),
                "{name} must parse via LogFormat::from_str to match the --log-format value parser"
            );
        }
    }

    #[test]
    fn test_cli_log_format_help_documents_env_var() {
        let mut command = Cli::command();
        let help = command.render_long_help().to_string();
        assert!(
            help.contains("MCP_EXECUTION_LOG_FORMAT"),
            "--help must document the MCP_EXECUTION_LOG_FORMAT environment variable per FR-004"
        );
    }

    #[test]
    fn test_cli_parsing_completions_bash() {
        let cli = Cli::parse_from(["mcp-cli", "completions", "bash"]);
        assert_matches!(cli.command, Commands::Completions { .. });
    }

    #[test]
    fn test_cli_parsing_completions_zsh() {
        let cli = Cli::parse_from(["mcp-cli", "completions", "zsh"]);
        if let Commands::Completions { shell } = cli.command {
            assert_eq!(shell, Shell::Zsh);
        } else {
            panic!("Expected Completions command");
        }
    }

    #[test]
    fn test_cli_parsing_skill_basic() {
        let cli = Cli::parse_from(["mcp-cli", "skill", "--server", "github"]);
        if let Commands::Skill {
            server,
            servers_dir,
            output,
            skill_name,
            hints,
            overwrite,
            catalog,
        } = cli.command
        {
            assert_eq!(catalog, CatalogMode::Static);
            assert_eq!(server, "github");
            assert!(servers_dir.is_none());
            assert!(output.is_none());
            assert!(skill_name.is_none());
            assert_eq!(hints, Vec::<String>::new());
            assert!(!overwrite);
        } else {
            panic!("Expected Skill command");
        }
    }

    #[test]
    fn test_cli_parsing_skill_all_options() {
        let cli = Cli::parse_from([
            "mcp-cli",
            "skill",
            "--server",
            "github",
            "--servers-dir",
            "/custom/servers",
            "--output",
            "/custom/skills/github.md",
            "--skill-name",
            "github-advanced",
            "--hint",
            "pull requests",
            "--hint",
            "code review",
            "--overwrite",
        ]);
        if let Commands::Skill {
            server,
            servers_dir,
            output,
            skill_name,
            hints,
            overwrite,
            ..
        } = cli.command
        {
            assert_eq!(server, "github");
            assert_eq!(servers_dir, Some(PathBuf::from("/custom/servers")));
            assert_eq!(output, Some(PathBuf::from("/custom/skills/github.md")));
            assert_eq!(skill_name, Some("github-advanced".to_string()));
            assert_eq!(
                hints,
                vec!["pull requests".to_string(), "code review".to_string()]
            );
            assert!(overwrite);
        } else {
            panic!("Expected Skill command");
        }
    }

    #[test]
    fn test_cli_parsing_skill_short_flags() {
        let cli = Cli::parse_from(["mcp-cli", "skill", "-s", "github", "-o", "/tmp/skill.md"]);
        if let Commands::Skill { server, output, .. } = cli.command {
            assert_eq!(server, "github");
            assert_eq!(output, Some(PathBuf::from("/tmp/skill.md")));
        } else {
            panic!("Expected Skill command");
        }
    }

    #[test]
    fn test_cli_parsing_skill_multiple_hints() {
        let cli = Cli::parse_from([
            "mcp-cli",
            "skill",
            "--server",
            "github",
            "--hint",
            "managing pull requests",
            "--hint",
            "code review",
            "--hint",
            "CI/CD automation",
        ]);
        if let Commands::Skill { hints, .. } = cli.command {
            assert_eq!(hints.len(), 3);
            assert_eq!(hints[0], "managing pull requests");
            assert_eq!(hints[1], "code review");
            assert_eq!(hints[2], "CI/CD automation");
        } else {
            panic!("Expected Skill command");
        }
    }

    #[test]
    fn test_cli_parsing_skill_overwrite() {
        let cli = Cli::parse_from(["mcp-cli", "skill", "--server", "test", "--overwrite"]);
        if let Commands::Skill { overwrite, .. } = cli.command {
            assert!(overwrite);
        } else {
            panic!("Expected Skill command");
        }
    }

    #[test]
    fn test_commands_debug_redacts_introspect_env_and_headers() {
        let secret_body = "sk-verySECRETtoken1234567890";
        let env = format!("GITHUB_TOKEN={secret_body}");
        let header = format!("Authorization=Bearer {secret_body}");
        let argvs: [&[&str]; 2] = [
            &["mcp-cli", "introspect", "docker", "--env", &env],
            &[
                "mcp-cli",
                "introspect",
                "--http",
                "https://h/mcp",
                "--header",
                &header,
            ],
        ];

        for argv in argvs {
            let debug_output = format!("{:?}", Cli::parse_from(argv).command);
            assert!(debug_output.contains("<redacted>"));
            assert!(!debug_output.contains(secret_body));
        }
    }

    #[test]
    fn test_commands_debug_redacts_generate_env_and_headers() {
        let secret_body = "sk-verySECRETtoken1234567890";
        let env = format!("GITHUB_TOKEN={secret_body}");
        let header = format!("Authorization=Bearer {secret_body}");
        let argvs: [&[&str]; 2] = [
            &["mcp-cli", "generate", "docker", "--env", &env],
            &[
                "mcp-cli",
                "generate",
                "--http",
                "https://h/mcp",
                "--header",
                &header,
            ],
        ];

        for argv in argvs {
            let debug_output = format!("{:?}", Cli::parse_from(argv).command);
            assert!(debug_output.contains("<redacted>"));
            assert!(!debug_output.contains(secret_body));
        }
    }

    #[test]
    fn test_run_parses_defaults_script_source_and_trailing_args() {
        let cli = Cli::parse_from(["mcp-execution-cli", "run", "-", "--", "a", "--b"]);
        let Commands::Run(args) = cli.command else {
            panic!("expected run");
        };
        assert_eq!(args.script, crate::commands::run::ScriptSource::Stdin);
        assert_eq!(args.timeout.get().as_secs(), 60);
        assert_eq!(args.max_output.get(), 16 * 1024);
        assert_eq!(args.max_stderr.get(), 4 * 1024);
        assert_eq!(args.args, ["a", "--b"]);
    }

    #[test]
    fn test_run_rejects_out_of_range_values_and_overwrite_without_save() {
        for bad in [
            ["run", "s.ts", "--timeout", "0"],
            ["run", "s.ts", "--timeout", "601"],
            ["run", "s.ts", "--max-output", "0"],
            ["run", "s.ts", "--overwrite", "--typecheck"],
        ] {
            let argv = std::iter::once("mcp-execution-cli").chain(bad);
            assert!(Cli::try_parse_from(argv).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn test_call_takes_tool_and_json_after_the_separator_for_every_selector() {
        for selector in [
            vec!["--from-config", "github"],
            vec!["--http", "https://example.com/mcp"],
            vec!["fixture-bin"],
        ] {
            let mut argv = vec!["mcp-execution-cli", "call"];
            argv.extend(selector);
            argv.extend(["--", "echo", r#"{"a":1}"#]);
            let cli = Cli::try_parse_from(argv).unwrap();
            let Commands::Call(parsed) = cli.command else {
                panic!("expected call");
            };
            assert_eq!(parsed.call, ["echo", r#"{"a":1}"#]);
        }
        assert!(Cli::try_parse_from(["mcp-execution-cli", "call", "--from-config", "g"]).is_err());
    }

    #[test]
    fn test_call_forms_from_the_help_examples_parse_with_optional_json() {
        let forms: [&[&str]; 3] = [
            &[
                "--from-config",
                "github",
                "--",
                "create_issue",
                r#"{"title":"x"}"#,
            ],
            &["--http", "https://example.com/mcp", "--", "echo"],
            &["fixture-bin", "-a", "stdio", "--", "echo", "{}"],
        ];
        for form in forms {
            let argv = ["mcp-execution-cli", "call"]
                .into_iter()
                .chain(form.iter().copied());
            let cli = Cli::try_parse_from(argv).unwrap();
            let Commands::Call(parsed) = cli.command else {
                panic!("expected call");
            };
            assert!((1..=2).contains(&parsed.call.len()), "{form:?}");
        }
    }

    #[test]
    fn test_call_without_the_separator_is_a_clap_error() {
        let err = Cli::try_parse_from([
            "mcp-execution-cli",
            "call",
            "--from-config",
            "gh",
            "create_issue",
        ])
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn test_call_help_tells_where_the_tool_name_goes() {
        let mut command = Cli::command();
        let call = command.find_subcommand_mut("call").unwrap();
        assert!(call.render_long_help().to_string().contains("after `--`"));
    }

    #[test]
    fn test_scripts_stats_drift_and_hidden_helper_parse() {
        let cli = Cli::parse_from(["mcp-execution-cli", "scripts", "check", "--server", "gh"]);
        assert_matches!(
            cli.command,
            Commands::Scripts {
                action: crate::commands::scripts::ScriptsAction::Check(_)
            }
        );
        assert!(Cli::try_parse_from(["mcp-execution-cli", "stats", "../x"]).is_err());
        assert_matches!(
            Cli::parse_from(["mcp-execution-cli", "drift", "--sse", "https://e.com/s"]).command,
            Commands::Drift(_)
        );
        assert_matches!(
            Cli::parse_from(["mcp-execution-cli", "helper"]).command,
            Commands::Helper
        );
        let mut command = Cli::command();
        assert!(
            command
                .find_subcommand_mut("helper")
                .is_some_and(|helper| helper.is_hide_set())
        );
    }

    #[test]
    fn test_commands_debug_does_not_redact_args() {
        // `args`/`server_args` are positional, not secret-shaped, and must
        // remain visible in Debug output.
        let cli = Cli::parse_from(["mcp-cli", "introspect", "docker", "--arg=stdio"]);
        let debug_output = format!("{:?}", cli.command);
        assert!(debug_output.contains("stdio"));
    }

    #[test]
    fn test_commands_debug_redacts_introspect_http_url() {
        let secret = "sk-verySECRETtoken1234567890";
        let cli = Cli::parse_from([
            "mcp-cli",
            "introspect",
            "--http",
            &format!("https://user:{secret}@host.example.com/mcp?token={secret}"),
        ]);

        let debug_output = format!("{:?}", cli.command);
        assert!(!debug_output.contains(secret));
        assert!(debug_output.contains("host.example.com/mcp"));
    }

    #[test]
    fn test_commands_debug_redacts_introspect_sse_url() {
        let secret = "sk-verySECRETtoken1234567890";
        let cli = Cli::parse_from([
            "mcp-cli",
            "introspect",
            "--sse",
            &format!("https://user:{secret}@host.example.com/mcp?token={secret}"),
        ]);

        let debug_output = format!("{:?}", cli.command);
        assert!(!debug_output.contains(secret));
        assert!(debug_output.contains("host.example.com/mcp"));
    }

    #[test]
    fn test_commands_debug_redacts_generate_http_url() {
        let secret = "sk-verySECRETtoken1234567890";
        let cli = Cli::parse_from([
            "mcp-cli",
            "generate",
            "--http",
            &format!("https://user:{secret}@host.example.com/mcp?token={secret}"),
        ]);

        let debug_output = format!("{:?}", cli.command);
        assert!(!debug_output.contains(secret));
        assert!(debug_output.contains("host.example.com/mcp"));
    }

    #[test]
    fn test_commands_debug_redacts_generate_sse_url() {
        let secret = "sk-verySECRETtoken1234567890";
        let cli = Cli::parse_from([
            "mcp-cli",
            "generate",
            "--sse",
            &format!("https://user:{secret}@host.example.com/mcp?token={secret}"),
        ]);

        let debug_output = format!("{:?}", cli.command);
        assert!(!debug_output.contains(secret));
        assert!(debug_output.contains("host.example.com/mcp"));
    }

    #[test]
    fn test_server_flags_debug_redacts_secret_shaped_fields() {
        // Migrated from the former `RawServerArgs` regression test: `server`'s
        // home-relative path must be tilde-sanitized, not just the URL/env/header
        // fields already covered above.
        let secret = "sk-live-secret";
        let home = mcp_execution_core::HomeDir::from_env()
            .expect("home directory must be resolvable in test environment");
        let home = home.as_path();
        let server_path = home.join("tools").join("mcp-server");

        let cli = Cli::parse_from([
            "mcp-cli",
            "introspect",
            &server_path.display().to_string(),
            "--env",
            &format!("GITHUB_TOKEN={secret}"),
            "--connect-timeout-secs",
            "30",
        ]);

        let debug_output = format!("{:?}", cli.command);
        assert!(!debug_output.contains(secret));
        assert!(!debug_output.contains(&home.display().to_string()));
        assert!(debug_output.contains('~'));
        assert!(debug_output.contains("connect_timeout_secs: Some(30)"));
    }

    // ── #314: `server_source` argument group makes the transport-selector
    // exclusivity a clap-level guarantee instead of a runtime check ──

    #[test]
    fn test_cli_parsing_introspect_positional_with_http_errors() {
        // Approved behavior change: previously the positional command was
        // silently discarded by `TransportArgs::from_flags` in favor of
        // `--http`. Now the `server_source` group rejects both being set.
        let result = Cli::try_parse_from([
            "mcp-cli",
            "introspect",
            "docker",
            "--http",
            "https://api.example.com",
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn test_cli_parsing_generate_positional_with_http_errors() {
        let result = Cli::try_parse_from([
            "mcp-cli",
            "generate",
            "docker",
            "--http",
            "https://api.example.com",
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn test_cli_parsing_introspect_no_selector_errors() {
        let result = Cli::try_parse_from(["mcp-cli", "introspect"]);
        assert!(result.is_err());
    }

    #[test]
    fn test_cli_parsing_generate_no_selector_errors() {
        let result = Cli::try_parse_from(["mcp-cli", "generate"]);
        assert!(result.is_err());
    }

    #[test]
    fn test_cli_parsing_introspect_http_and_sse_together_errors() {
        let result = Cli::try_parse_from([
            "mcp-cli",
            "introspect",
            "--http",
            "https://api.example.com",
            "--sse",
            "https://api.example.com/sse",
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn test_cli_parsing_generate_http_and_sse_together_errors() {
        let result = Cli::try_parse_from([
            "mcp-cli",
            "generate",
            "--http",
            "https://api.example.com",
            "--sse",
            "https://api.example.com/sse",
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn test_cli_parsing_introspect_from_config_and_http_together_errors() {
        let result = Cli::try_parse_from([
            "mcp-cli",
            "introspect",
            "--from-config",
            "github",
            "--http",
            "https://api.example.com",
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn test_cli_parsing_generate_from_config_and_http_together_errors() {
        let result = Cli::try_parse_from([
            "mcp-cli",
            "generate",
            "--from-config",
            "github",
            "--http",
            "https://api.example.com",
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn flags_of_the_other_transport_are_usage_errors() {
        let cases: [&[&str]; 8] = [
            &["--http", "http://h/mcp", "--arg", "x"],
            &["--http", "http://h/mcp", "--env", "A=1"],
            &["--http", "http://h/mcp", "--cwd", "/tmp"],
            &["--sse", "http://h/sse", "-a", "x"],
            &["--sse", "http://h/sse", "-e", "A=1"],
            &["--sse", "http://h/sse", "--cwd", "/tmp"],
            &["server-bin", "--header", "Authorization=x"],
            &["--header", "Authorization=x", "server-bin"],
        ];
        let commands: [&[&str]; 3] = [&["introspect"], &["generate"], &["drift"]];
        for command in commands {
            for flags in cases {
                let argv = [&["mcp-execution-cli"][..], command, flags].concat();
                let error = Cli::try_parse_from(&argv).expect_err("flag must be refused");
                assert_eq!(
                    error.kind(),
                    clap::error::ErrorKind::ArgumentConflict,
                    "{argv:?}"
                );
            }
        }
    }

    #[test]
    fn server_validate_help_says_the_argument_is_a_configured_name() {
        let help = Cli::try_parse_from(["mcp-execution-cli", "server", "validate", "--help"])
            .expect_err("help is reported as an error")
            .to_string();

        assert!(help.contains("<SERVER>"), "{help}");
        assert!(help.contains("mcp.json"), "{help}");
        assert!(!help.contains("server command"), "{help}");
    }

    #[test]
    fn test_server_source_try_from_server_flags_catch_all_errors() {
        // Legal only because this test module is a child of `cli`, so it can
        // see `ServerFlags`'s private fields. Unreachable via real CLI
        // parsing: the `server_source` argument group already guarantees
        // exactly one selector is set.
        let flags = ServerFlags {
            from_config: None,
            server: None,
            args: vec![],
            env: vec![],
            cwd: None,
            http: None,
            sse: None,
            headers: vec![],
            require_post_quantum: false,
            connect_timeout_secs: None,
            discover_timeout_secs: None,
        };

        let result = ServerSource::try_from(flags);
        assert!(result.is_err());
    }

    // ── S1: round-trip parse -> `TryFrom<ServerFlags>` -> assert variant and
    // payload for each of the four `Ok` arms. Without these, transposing the
    // `Http`/`Sse` arms or the `args`/`env` fields inside `Stdio` (all
    // same-typed) would compile and pass the rest of the suite — exactly
    // issue #286's bug class, previously guarded by the now-deleted
    // `test_transport_args_from_flags_{stdio,http,sse}` tests. ──

    fn introspect_flags(cli: Cli) -> ServerFlags {
        match cli.command {
            Commands::Introspect { flags, .. } => flags,
            other => panic!("expected Introspect command, got {other:?}"),
        }
    }

    #[test]
    fn test_server_source_try_from_config_arm() {
        let cli = Cli::parse_from(["mcp-cli", "introspect", "--from-config", "github"]);
        let source = ServerSource::try_from(introspect_flags(cli)).unwrap();

        assert_matches!(source, ServerSource::Config { name } if name == "github");
    }

    #[test]
    fn test_server_source_try_from_stdio_arm_does_not_transpose_args_and_env() {
        let cli = Cli::parse_from([
            "mcp-cli",
            "introspect",
            "docker",
            "--arg=run",
            "--env=TOKEN=abc",
            "--cwd=/tmp/work",
        ]);
        let source = ServerSource::try_from(introspect_flags(cli)).unwrap();

        match source {
            ServerSource::Flags {
                transport:
                    TransportArgs::Stdio {
                        command,
                        args,
                        env,
                        cwd,
                    },
                ..
            } => {
                assert_eq!(command, "docker");
                assert_eq!(args, vec!["run".to_string()]);
                assert_eq!(env, vec!["TOKEN=abc".to_string()]);
                assert_eq!(cwd, Some("/tmp/work".to_string()));
            }
            other => panic!("expected Flags{{Stdio}}, got {other:?}"),
        }
    }

    #[test]
    fn test_server_source_try_from_http_arm_does_not_swap_with_sse() {
        let cli = Cli::parse_from([
            "mcp-cli",
            "introspect",
            "--http",
            "https://api.example.com/mcp",
            "--header=Authorization=Bearer x",
        ]);
        let source = ServerSource::try_from(introspect_flags(cli)).unwrap();

        match source {
            ServerSource::Flags {
                transport: TransportArgs::Http { url, headers, .. },
                ..
            } => {
                assert_eq!(url, "https://api.example.com/mcp");
                assert_eq!(headers, vec!["Authorization=Bearer x".to_string()]);
            }
            other => panic!("expected Flags{{Http}}, got {other:?}"),
        }
    }

    #[test]
    fn test_server_source_try_from_sse_arm_does_not_swap_with_http() {
        let cli = Cli::parse_from([
            "mcp-cli",
            "introspect",
            "--sse",
            "https://api.example.com/sse",
            "--header=X-API-Key=secret",
        ]);
        let source = ServerSource::try_from(introspect_flags(cli)).unwrap();

        match source {
            ServerSource::Flags {
                transport: TransportArgs::Sse { url, headers, .. },
                ..
            } => {
                assert_eq!(url, "https://api.example.com/sse");
                assert_eq!(headers, vec!["X-API-Key=secret".to_string()]);
            }
            other => panic!("expected Flags{{Sse}}, got {other:?}"),
        }
    }
}
