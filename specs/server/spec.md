---
aliases:
  - mcp-execution-server spec
  - MCP Server Exposure spec
tags:
  - sdd
  - spec
  - server
  - security
created: 2026-07-27
status: documented
related:
  - "[[../constitution]]"
  - "[[../introspector/spec]]"
  - "[[../codegen/spec]]"
  - "[[../files/spec]]"
  - "[[../skill/spec]]"
---

# Block: MCP Server Exposure (`mcp-execution-server`)

> [!abstract]
> Path: `crates/mcp-server`. Binary + library that exposes TypeScript SDK
> generation and skill generation **as an MCP server itself** — i.e. Claude
> Code can drive this project's own functionality over MCP, using the calling
> Claude session's own natural-language understanding for tool
> categorization instead of a second, separately-billed LLM call. Depends on
> `mcp-execution-core`, `mcp-execution-introspector`, `mcp-execution-codegen`,
> `mcp-execution-files`, `mcp-execution-skill`.
>
> Besides SDK generation it exposes skill generation
> (`generate_skill`, `save_skill`) and a listing tool — see [[#1. Responsibility]].

## 1. Responsibility

Expose five MCP tools via `rmcp`'s `#[tool_router]`/`#[tool_handler]`
machinery, backed by an in-process session store
(`StateManager`) that bridges a two-call protocol
(`introspect_server` → `save_categorized_tools`) so Claude can inspect tool
metadata, categorize it via its own language understanding, and hand the
categorization back for code generation — without this project needing its
own LLM API key.

## 2. Public API Surface (Types)

```rust
// crate root re-exports
pub use clock::{Clock, SystemClock};
pub use output_dir::{OutputDirError, relative_subpath, resolve_output_dir};
pub use service::GeneratorService;
pub use state::StateManager;
pub use types::{CategorizedTool, GeneratedServerInfo, IntrospectServerParams,
    IntrospectServerResult, IntrospectedToolSummary, ListGeneratedServersParams,
    ListGeneratedServersResult, PendingGeneration, SaveCategorizedToolsParams,
    SaveCategorizedToolsResult};
// re-exported from mcp_execution_skill for the generate_skill/save_skill tools:
pub use mcp_execution_skill::{GenerateSkillParams, GenerateSkillResult,
    SaveSkillParams, SaveSkillResult, SkillCategory, SkillDescription, SkillDescriptionError,
    SkillMetadata, SkillTool, ToolExample};

pub trait Clock: Send + Sync + Debug { fn now(&self) -> jiff::Timestamp; }
pub struct SystemClock; // production
#[cfg(test)] pub struct TestClock; // injectable fake, Arc<Mutex<Timestamp>>

pub struct GeneratorService {
    state: Arc<StateManager>,
    exports: Arc<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>>,
    clock: Arc<dyn Clock>,
    skills_base_dir: Option<PathBuf>,  // test-only override; production = core `SkillsDir::resolve(None)` (~/.claude/skills)
    servers_base_dir: Option<PathBuf>, // test-only override; production = core `ServersDir::resolve(None)` (~/.claude/servers)
    tool_router: ToolRouter<Self>,
}
impl GeneratorService { pub fn new() -> Self; } // Default too

pub struct StateManager { /* pending: Arc<RwLock<PendingTable>>, clock */ }
impl StateManager {
    pub fn new() -> Self; // real clock
    pub async fn store(&self, generation: PendingGeneration) -> Result<Uuid, StateError>;
    pub async fn take(&self, session_id: Uuid) -> Option<PendingGeneration>;
    pub async fn get(&self, session_id: Uuid) -> Option<PendingGeneration>;
    pub async fn take_if<T, E>(
        &self,
        session_id: Uuid,
        validate: impl FnOnce(&PendingGeneration) -> Result<T, E>,
    ) -> Option<Result<(PendingGeneration, usize, T), E>>; // usize = the entry's known size_bytes
    pub async fn pending_count(&self) -> usize;
    pub async fn cleanup_expired(&self) -> usize;
    // pub(crate) async fn restore(&self, session_id: Uuid, generation: PendingGeneration,
    //     size_bytes: usize) -> Result<(), StateError>; -- crate-internal, see below
}
pub const MAX_PENDING_SESSIONS: usize = 1000;
pub const MAX_TOTAL_PENDING_BYTES: usize; // = 4 * per-session-estimate (see below)

pub struct PendingGeneration {
    pub server_id: ServerId, pub server_info: ServerInfo, pub config: ServerConfig,
    pub created_at: Timestamp, pub expires_at: Timestamp, // jiff::Timestamp
}
impl PendingGeneration {
    pub const DEFAULT_TIMEOUT_MINUTES: i64 = 30;
    pub fn new(server_id, server_info, config, clock: &dyn Clock) -> Self;
    pub fn is_expired(&self, clock: &dyn Clock) -> bool; // strict `>`, not `>=`
}
```

## 3. MCP Tools Exposed

The server crate installs one executable, `mcp-execution-server`, named after the crate (#880): registry metadata
identifies a `cargo` package by name only, so a client starts the binary by that name. It replaces the earlier
`mcp-execution` (breaking for `mcp.json` entries and release archive contents). The state directory, the
`[mcp-execution <token>]` notice prefix, digest domains and SDK header text are unchanged.

| Tool | Purpose | Cancellation-aware? |
|---|---|---|
| [[#introspect_server]] | Connect to a target server, discover tools, return a session id | Yes (races discovery) |
| [[#save_categorized_tools]] | Generate + export TypeScript from a prior session's categorization | Checkpoints only (C1-C3), never races the export |
| [[#list_generated_servers]] | Enumerate previously-generated servers under `~/.claude/servers` | Yes (races the scan) |
| [[#generate_skill]] | Scan a generated server's tools, return an LLM-facing SKILL.md generation prompt | Yes (races the scan) |
| [[#save_skill]] | Write model-composed SKILL.md content, confined to `~/.claude/skills/{server_id}/` | Checkpoints only (S1-S2), never races the write |

Since issue #404, every `#[tool]` handler observes client-issued
cancellation in some form — either by racing its longest-running await
point against the token via `tokio::select!` (`introspect_server`,
`list_generated_servers`, `generate_skill`), or by polling
`ct.is_cancelled()` at safe, side-effect-free checkpoints before an
irreversible section it deliberately never races
(`save_categorized_tools`, `save_skill` — an earlier attempt to race their
lock-wait/write was reverted because it reopened a data-loss race or could
make a cancelled response lie about whether a write had landed).

### Tool titles and annotations (#882)

Every tool has a `title` and behaviour annotations, so a host can tell a listing from a call that runs a command or
replaces files. `tests/acceptance_server_surface.rs` pins them over `tools/list`.

| Tool | title | readOnlyHint | destructiveHint | openWorldHint | Reason |
|---|---|---|---|---|---|
| `introspect_server` | Introspect MCP server | false | true | true | starts a caller-supplied command |
| `save_categorized_tools` | Generate TypeScript SDK | false | true | false | replaces the server's generated directory |
| `list_generated_servers` | List generated SDKs | true | false | false | lists only |
| `generate_skill` | Prepare skill context | true | false | false | reads generated files, writes nothing |
| `save_skill` | Save skill file | false | true | false | can overwrite a skill file |

`serverInfo` carries the crate name, its version, the title `MCP Execution` and the repository URL as `websiteUrl`.
No tool description and no server instruction names a vendor's assistant: the server is meant for any MCP host.

`get_info()` (`ServerHandler`) pins `protocol_version` to `2025-06-18` as
the fallback used for negotiation against clients requesting an
unrecognized version, declares tools, resources and the Skills extension, and provides an
`instructions` string describing the introspect→categorize→save workflow and the prerequisite below.
`supported_protocol_versions()` and `discover()` are not overridden, so
rmcp's defaults apply: the server advertises every protocol version the
SDK knows (`ProtocolVersion::KNOWN_VERSIONS`), not just `2025-06-18`
(characterized by tests in `crates/mcp-server/tests/integration_tests.rs`,
issue #381). rmcp never echoes a no-initialize version (`2026-07-28`) via
`initialize`: negotiation falls back to an initialize-capable version
(ADR-529).

### Prerequisite of the generated tools (#881)

Every generated tool calls `mcp-execution-cli` and needs a script runtime, which installing the server alone does not
give. The server instructions and the `prerequisites` field of the `save_categorized_tools` result carry one fixed text
that names both and the command `cargo install --locked mcp-execution-server mcp-execution-cli`.

### Served skill (#784)

One skill, `generate-tool-sdk`, at `skill://generate-tool-sdk/SKILL.md`, describes how to use the five tools. Its text
is compiled in from `crates/mcp-server/skills/generate-tool-sdk/SKILL.md`; its frontmatter holds only `name` and
`description`. `skills/list`, `skills/get`, `resources/list` and `resources/read` agree on URI, bytes and digest
(`sha256:`, from rmcp's `skill-digest` feature). `skills/get` and `resources/read` answer any other URI with
`invalid_params` (-32602). The server declares no directory reads.

### `introspect_server`

`IntrospectServerParams { server_id, command, args, env, cwd: Option<PathBuf>, connect_timeout_secs: Option<u64>, discover_timeout_secs: Option<u64> }`
→ `IntrospectServerResult { server_id, server_name, tools_found, tools: Vec<IntrospectedToolSummary>, session_id: Uuid, expires_at: jiff::Timestamp }`.

- `expires_at` is required, with schema `{type: string, format: date-time}`, and is serialized as RFC 3339 UTC with
  `Z`, trailing zeros of the fraction dropped (`.5Z`, not `.500Z`; wire difference of #734). It is exactly
  `DEFAULT_TIMEOUT_MINUTES` (30) after `created_at`. A `Clock::now()` within 30 minutes of `Timestamp::MAX` is
  undefined (the addition panics).

- **Always builds a stdio `ServerConfig`** (`build_stdio_server_config`) —
  `IntrospectServerParams` has **no** field capable of selecting HTTP/SSE
  transport (`url`/`http`/`sse`/`headers`), and a dedicated test
  (`introspect_server_params_shape_is_pinned`) uses an exhaustive struct
  destructure with no `..` rest pattern so **adding such a field is a
  compile error** unless the destructure is updated too — a structural
  guard against reintroducing SSRF risk, since `ServerConfig`'s own docs
  note this crate is exactly the kind of server-context embedder expected
  to add SSRF allowlisting before ever setting Http/Sse transport.
- The `command`, `args`, `env` and `cwd` descriptions ask for the registered command, arguments, working directory and
  every environment entry unchanged; only a credential value may differ, that is one under a credential name that is not
  an endpoint URL, an `http`, `https`, `ws` or `wss` URL of a host without userinfo or connection parameters (#786, #872). The package records a definition fingerprint, and a later call by name is refused
  when the configured entry of that name differs ([[../cli/spec]]).
- `cwd` (#870) is optional and passed to `ServerConfigBuilder::cwd` as written, so it enters the fingerprint as the
  registered entry has it. It gets the validation the CLI's `--cwd` and an `mcp.json` `cwd` get, from
  `ServerConfigBuilder::build`; a directory that does not exist fails the connection.
- `server_id` is a `mcp_execution_core::ServerSlug` in the parameter type (#677), so an invalid id never reaches
  a handler: argument deserialization fails and the call returns a **tool result with `isError: true`** naming
  `server_id` and the rule, not a JSON-RPC error (no `-32602`), and without echoing markup from the rejected value.
  The same holds for `generate_skill` and `save_skill` (`tests/acceptance_server_slug.rs`). Semantic validation
  inside a handler (output directory, session, confinement, content) still returns `invalid_params`. The tracing
  span's `server_id` field is recorded only for a valid id.
- There is no `output_dir` parameter (removed, breaking, #799): a package is always written to
  `~/.claude/servers/{server_id}/`, the only place `list_generated_servers`, `generate_skill`, the CLI's `run`/`stats`
  and `mcp:{server_id}` imports look. A client that still sends `output_dir` has it ignored.
- Introspection itself races `Introspector::discover_server` against the
  request's `CancellationToken` via `tokio::select! { biased; ... }` (see
  [[#Per-resource locking]]).
- Result is stored as a `PendingGeneration` in `StateManager`; response is
  wrapped via `mcp_execution_core::untrusted::wrap_untrusted_block`
  (`wrap_introspect_result`) since the tool summaries it contains are
  server-reported, attacker-controlled text now shown to Claude.
- Errors from building the `ServerConfig` or from discovery are classified via
  `caller_or_internal_error`: a `ValidationError` **or** `SecurityViolation`
  (shell metacharacters, a forbidden env var, etc.) reports as `invalid_params`
  — the caller's fault — while anything else reports as `internal_error`.
  `SecurityViolation` previously fell through to `internal_error`, misreporting
  hostile caller input as a server-side fault; it is now handled identically to
  `ValidationError`.
- An internal error names the whole cause chain, since `ConnectionFailed` says why only there (#804). The target
  server can choose that text (for example the message of its `initialize` error), so URLs are redacted, it passes
  through `sanitize_untrusted_text`, and everything after the fixed prefix is wrapped with `wrap_untrusted_block`.

### `save_categorized_tools`

`SaveCategorizedToolsParams { session_id: Uuid, categorized_tools: Vec<CategorizedTool> }`
→ `SaveCategorizedToolsResult { files_generated, output_dir, categories: HashMap<String,usize>, warnings: Vec<String>, prerequisites: String }`,
returned only when the whole package was written; a failure is an MCP error (#823). `prerequisites` is the fixed text of
[[#Prerequisite of the generated tools (#881)]].

`warnings` is always present. It holds one entry only when the server lists no tools and
`~/.claude/skills/{server_id}/SKILL.md` exists: the stale-skill warning of `mcp_execution_skill::stale_skill`
([[../skill/spec]] §8a, #851), as `generate` prints it. The check runs after the export, so a skills directory that
cannot be resolved is logged at `warn` and does not fail the call.

1. `state.take_if(session_id, validate)` — validates in place and consumes the session
   only if `validate` succeeds, without ever deep-cloning it (issue #378; see
   [[#State Management (StateManager)]]). `validate` is `validate_categorized_tools`
   (step 2 below), a synchronous closure that runs while `take_if` holds the state
   table's write lock — deliberately restricted to fast, in-memory checks with no I/O.
   Returns `None` if the session doesn't exist, has expired, or is currently checked
   out by another in-flight `save_categorized_tools` call for the same `session_id`
   (`invalid_params` — wording covers all three, since a concurrent caller can't tell
   which applies); `Some(Err(e))` if `validate` rejected the entry, leaving the
   session in place at its original expiry for the caller to retry with the same
   `session_id` (issue #371); `Some(Ok((pending, size_bytes, (categorization,
   categories))))` if `validate` accepted it — the session is removed from
   `StateManager` at this point and this call is its sole owner from here on.
   `size_bytes` is the entry's already-known size (computed once, at `store` time),
   threaded through so a later `restore` (step 4) never has to re-serialize the
   session to re-derive it (issue #378 S2 follow-up).
2. `validate_categorized_tools` builds a display-name→raw-name lookup
   (`display_to_raw`) before validating any entry, since a caller can only ever echo
   back the *display* form of a tool name `introspect_server` showed it, never the
   raw one. For each introspected tool, its display key is computed
   (`display_tool_name`, which since issue #446 delegates to
   `mcp-execution-core`'s `untrusted::sanitize_untrusted_inline` — sanitization
   followed by `&`/`<`/`>` → `&amp;`/`&lt;`/`&gt;` entity-escaping, byte-identical
   to what it did before delegating — see [[../core/spec#`untrusted` module
   (`src/untrusted.rs`)]]), mirroring `wrap_untrusted_block`'s own escaping. Since
   issue #433, `ToolName::new`'s Unicode-identifier allowlist rejects every
   character this transform would otherwise change, so for any valid `ToolName`
   under `sanitize_untrusted_text`'s truncation point, `display_tool_name` is the
   identity function — raw and display keys coincide. If two **distinct** raw
   tool names still collide on the same display key (reachable today only via
   truncation past `MAX_UNTRUSTED_FIELD_LEN`), that key is dropped from the
   `display_to_raw` lookup entirely and recorded separately in
   `ambiguous_display_keys` — genuinely ambiguous, so a caller using it gets an
   error distinguishable from a plain not-found (issue #456) rather than
   silently having one raw tool's categorization misattributed to another's.
   Each `categorized_tools` entry's `name` is resolved through this lookup to a
   raw tool name once; both the duplicate check and the codegen categorization
   map are keyed by that **resolved raw name**, not the submitted string. This
   fixes a categorization-lookup desync (issue #307): an earlier version built
   the categorization map keyed by the submitted display string while codegen
   looked up tools by their raw name, silently dropping category/keywords/
   description for any tool name containing a control character, line
   terminator, or `&`/`<`/`>`. Every error that echoes `cat_tool.name` back —
   not-found, ambiguous, duplicate, and the field-length checks below — first
   passes it through `sanitize_untrusted_inline` (issue #460). Only the
   not-found/ambiguous branch is actually reachable with attacker-controlled
   content: at that point `cat_tool.name` has not yet passed the
   `MAX_CATEGORIZED_TOOL_NAME_LEN` check (which runs later, only for entries that
   already resolved to a raw tool) and `CategorizedTool::name`'s
   `#[schemars(length(max = 128))]` is schema metadata `serde` never enforces —
   so before this fix, an unmatched name could carry markup or a boundary
   delimiter into the returned text, unbounded except by
   `sanitize_untrusted_inline`'s own `MAX_UNTRUSTED_FIELD_LEN` truncation. The
   other three sites are sanitized too, but only for one consistent code path:
   reaching them requires `cat_tool.name` to already equal a `ToolName`-validated
   display key, which cannot carry the characters entity-escaping would change.
   Consequently, a submitted `name` that exceeds `MAX_CATEGORIZED_TOOL_NAME_LEN` but
   does not match any introspected tool will be reported as not-found, not too-long —
   intentional, since resolution is checked before length (issue #462).
   Rejects: more entries than
   `min(introspected count, MAX_TOOL_FILES)` (reusing
   `mcp_execution_skill::MAX_TOOL_FILES` so this stage can never generate more
   tool files than `generate_skill` will later accept — bounded by the true
   introspected tool count, not by the lookup's size, since an ambiguous key is
   excluded from the map; the entry-cap error agrees its nouns and verb with a count of one,
   as in `at most 1 is allowed`, #741); a name that doesn't resolve to any raw tool (unknown,
   or an ambiguous display key — two distinguishable error messages); a name
   that resolves to a raw tool a previous entry in the same call already
   claimed; any field (`name`/`category`/`keywords`/`short_description`) over
   its own byte cap (`MAX_CATEGORIZED_TOOL_NAME_LEN`=128, `MAX_CATEGORY_LEN`=100,
   `MAX_KEYWORDS_LEN`=500, `MAX_SHORT_DESCRIPTION_LEN`=320), or blank once sanitized
   (`sanitize_untrusted_text`, then `trim`; `<field> for tool '<name>' is blank`, #800) — each checked via a
   single private `check_categorized_field` helper called once per
   field, given the already-sanitized display name rather than the raw one).
3. `generate_and_export` runs the rest of the pipeline against the now-owned
   `pending`, **borrowed** (not consumed) so the caller can hand it back on failure:
   resolves and confines the output directory `{server_id}/` fresh, right here — not from any value cached
   on the session — via `output_dir::resolve_output_dir`, which returns a `DirTarget` (#912) (see [[#Output directory
   resolution]]); `PackageGenerator::generate_with_categories` →
   `FilesBuilder::from_generated_code(code, "/")` → `vfs.file_count()` captured;
   exports with `FileSystem::export_to_target` inside `spawn_blocking`, holding a **per-`output_dir`** lock
   (keyed by `target.path()`) for the
   duration (see [[#Per-resource locking]]). The export uses `ReplacePolicy::GeneratedPackageOnly`
   ([[../files/spec]], #789): an existing `{server_id}/` that is neither empty nor a generated package is left
   untouched and the call fails with `invalid_params`, saying to move or remove it; every other export failure is
   `internal_error`. Both redact the home directory in the paths they name.
4. **Any `Err` returned from step 3 - `output_dir` resolution, codegen, VFS build,
   the `spawn_blocking` join, or export - calls `state.restore(session_id, pending,
   size_bytes)` before returning that same error** (issue #379); a result-
   serialization failure after a successful step 3 is treated as unreachable
   (`SaveCategorizedToolsResult`'s fields cannot fail to serialize) and simply
   propagates via `?`, matching this project's convention against handling
   scenarios that can't happen. `restore` re-inserts the session under its original
   `session_id`, `expires_at` (not a fresh TTL), and `size_bytes`, so a transient
   failure anywhere in step 3 - a symlink planted after `take_if` ran, a momentary
   disk-full or permission error during export - is retriable with the same
   `session_id`, the same guarantee step 1 already gives a pre-consume validation
   failure. This covers every ordinary error return, not literally everything that
   could lose the session: a panic inside `generate_and_export`, or the request
   future being dropped mid-await (process shutdown, transport teardown), still
   loses it with no restore, same as any pre-#379 code path. `restore` itself
   enforces the same `MAX_PENDING_SESSIONS`/`MAX_TOTAL_PENDING_BYTES` bounds
   `store` does (issue #379 S1 — see [[#State Management (StateManager)]]); if the
   table is already back at capacity by the time this call's checkout window ends,
   `restore` returns `Err` and the session is genuinely lost. That failure is
   always logged server-side via `GeneratorService::restore_after_pipeline_failure`,
   and — since issue #387 gap 3 — also folded into the `McpError` returned to the
   client instead of being silently swallowed: the pipeline error's own message is
   preserved, with `restore`'s actual `StateError` (`AtCapacity` or
   `MemoryBudgetExceeded`, reported by its own `Display` text rather than a single
   hardcoded cause) appended along with guidance to run `introspect_server` again
   instead of retrying with the same `session_id`. `data` additionally carries a
   machine-checkable `session_restore_failure_reason` field (`"at_capacity"` or
   `"memory_budget_exceeded"`) via `session_lost_after_restore_failure`, so a
   programmatic client doesn't have to substring-match prose to tell this compound
   failure apart from an ordinary retriable pipeline error. Only once step 3 fully
   succeeds, or `restore` runs (successfully or not), is the session's fate
   settled.
5. Observes cancellation at three checkpoints only (`ct.is_cancelled()`),
   never by racing an operation in flight (issue #404): C1 on entry,
   before the session is taken; C2 after codegen/VFS-build, before the
   per-`output_dir` export lock is requested; C3 after that lock is held,
   before the export's `spawn_blocking` task is created. Any checkpoint
   firing returns an internal-error response and leaves the session
   retriable under the same `session_id` (C1: never taken; C2/C3: taken
   then `restore`d). Nothing already started is interrupted — once
   `spawn_blocking` has the export, it runs to completion regardless. The
   export-lock *wait* and the export itself are deliberately never raced
   against cancellation: an earlier version raced the lock wait and
   reopened a data-loss race (leaked or wrongly-evicted lock-table
   entries) for little benefit, since the export itself was never
   interruptible anyway.

### `list_generated_servers`

`ListGeneratedServersParams { base_dir: Option<String> }` → `ListGeneratedServersResult { servers: Vec<GeneratedServerInfo>, total_servers }`.

`base_dir`, if given, is confined to `servers_base_dir` via
`resolve_list_base_dir` (issue #236's fix — previously an absolute or
escaping `base_dir` silently fell back to the default instead of being
rejected). Confinement is delegated to the read-only
`mcp_execution_core::resolve_confined_existing` (issue #486): lexical first
(catches even a non-existent target and a Windows root-without-prefix path
like `\pwn\evil`), then, if the joined path exists, re-checked via
canonicalization against the canonicalized root (catches a symlink planted
inside it). Nothing is created. Only a missing file or directory (a dangling symlink included) lists as empty: a
base directory, or an entry with a server-id name, that exists but cannot be read, or a non-directory in the path,
is an `internal_error` naming the redacted path, never an empty list or a `tool_count` of 0 (#819). An entry whose
name is not a server id is skipped without being inspected. Since issue #404, the scan is raced against client-issued
cancellation via the same `tokio::select! { biased; ... }` pattern as
`introspect_server`/`generate_skill` (`biased` so cancellation
deterministically wins over an in-progress poll). The scan itself
(`spawn_blocking`, nested `read_dir`) counts
`.ts` files per subdirectory, excluding `index.ts` (the package's
always-present re-export entry point, matched case-insensitively against
`INDEX_FILE_NAME` for consistency with `disambiguate_output_filename`'s own
handling of `index` — issue #477), `catalog.ts` (`CATALOG_FILE_NAME`, the
type-only signature catalog of #566, matched the same way; it is not a tool,
FR-032.10). `_`-prefixed
`.ts` files are counted: the generator prefixes a digit-leading tool name with
`_` (`_1st_tool.ts`), and the runtime files live under `_runtime/`, a directory,
so they never reach this filter (issue #598).

`GeneratedServerInfo::generated_at` is `Option<jiff::Timestamp>`, with schema
`{type: [string, null], format: date-time}`, not required, in the same wire form as `expires_at`. It is
`provenance.generated_at` of the directory's `_meta.json`, read with `read_server_metadata`, and `None` when that file
is absent or unreadable. The directory's mtime is not used: `npm install` changes it (#826).

Only directories whose name passes `ServerSlug::new` are listed (`My_Dir`, `.cache` or a reserved device name are
skipped silently): generation only creates slug-named directories, and `GeneratedServerInfo::id` is a `ServerSlug`
(#687). The JSON shape is unchanged.

### Default directories (#634)

The production defaults come from the core `ServersDir`/`SkillsDir` resolvers (core spec, `home` module), through
`servers_base_dir()` / `skills_base_dir()`, which return `Result<PathBuf, McpError>`. With `CLAUDE_CONFIG_DIR` set,
both follow it (#786, core spec); a relative value is an MCP internal error that names the variable and never its
value. The paths written as `~/.claude/...` below are those defaults without the variable. When the home directory is unknown or
relative the tool fails with an MCP internal error `cannot resolve the default directory: <HomeDirError text>` and writes
nothing; there is no `./.claude` fallback. Client-facing error text never contains a raw home path (#653): paths go through
`sanitize_path_for_error` (`~/.claude/servers/<id>`), including "Server directory not found" and "No tools are recorded"; the
`HomeDirError` reason is a fixed text. An unresolvable home (`Unknown`, its own text) and a relative one (`NotAbsolute`, "the
home directory is not an absolute path") are MCP internal errors (-32603) `cannot resolve the default directory: <reason>`;
a `~name` `servers_dir` is invalid input, MCP `invalid_params` (-32602), with the fixed text "invalid servers_dir: a '~name' path (another user's home) is not supported".

### `generate_skill`

A `server_id` holding `---` is refused first, before any filesystem access, as `invalid_params`
(`mcp_execution_skill::ensure_no_delimiter`): `save_skill` could not accept a skill for it. A custom
`skill_name` must equal the id, so this covers it.

Thin MCP-tool wrapper around `mcp_execution_skill::scan_tools_directory` +
`build_skill_context`, observing cancellation via the same
`tokio::select! { biased; ... }` pattern as `introspect_server` (the scan
walks every tool file, so a large directory can take a while). `params.servers_dir` is resolved through the core
`ServersDir::resolve`, so a leading `~` is expanded (approved deviation from the issue, user decision 2026-11-25; the tool
only reads, and an absolute path was already accepted unconfined). A server directory that cannot be inspected (for
example behind an unreadable parent) is an `internal_error` naming the redacted path and the cause, not "not found"
(#841). A missing
server directory or scan failure (`MissingMetadata`/`UnsupportedSchema`/
`StaleMetadata`) is reported as `invalid_params` (caller's fault: "run
`generate` first"), not `internal_error`. Every other scan failure is an `internal_error` whose message walks the
`source()` chain, since `ScanError`'s `Display` leaves the cause out (#852); `save_skill` does the same for an
output path that cannot be resolved or created.

When `servers_dir` is given, the returned `generation_prompt` names it (the catalog path and
`run --servers-dir '<dir>' script.ts`, [[../skill/spec]] §6, #715) by its absolute path (`std::path::absolute` of the
resolved directory: not canonicalized, symlinks unresolved). A directory that cannot be made absolute (such as an
empty `servers_dir`) or cannot be written there verbatim (`ServersDirText`) is `invalid_params` with a text that does
not carry the path (an `@` a skill host would read as a mention is refused, #725); this check follows the
server-directory check and precedes the scan. The prompt carries this absolute path, home directory included, to the
client: it is an instruction the reader must be able to run, not error text (#653). Without `servers_dir` the prompt is
unchanged.

The response omits `GenerateSkillResult::categories` (breaking, #835): `generation_prompt` already lists every tool by
category, and the whole response enters the calling model's context. Detail the prompt does not state (such as
`optional_params`) is in the signature catalog it points at. `example_tools` (at most 5) stays.

When `servers_dir` is given, the response also carries that absolute path in a `servers_dir` key (breaking, #724,
[[../skill/spec]] §6); without it the key is absent. The result is returned as text content, with no published output
schema. `server_description` is still a JSON string (its Rust type is `SkillDescription`, #722), and a count of one
takes the singular in the description and the prompt's category headings (#726).

Non-fatal drift warnings from the
scan (`ScanResult::warnings`) are *extended* onto the structured
`GenerateSkillResult::warnings` field, not just logged — `extend`, not
overwrite, since `build_skill_context` may already have seeded that field with
its own `use_case_hints` sanitization warnings (see below; both sources are
additive, see `GenerateSkillResult::warnings`'s doc comment in
[[../skill/spec]] §2).

`GenerateSkillResult` (issue #473) gained a `use_case_hints: Vec<String>` field — the sanitized,
capped `use_case_hints` `build_skill_context` also feeds into `generation_prompt` (see
[[../skill/spec]] §4-§5). Since this struct is serialized verbatim as `generate_skill`'s
response, this is a real JSON wire-format and declared-`JsonSchema`-output change for the tool,
not just a Rust-source one (additive/`#[serde(default)]`, so existing clients are unaffected) —
mirroring the wire-format-change precedent `default_output_path_hint`'s rename set (issue #436).
A client sending `"use_case_hints": []` also sees a small `generation_prompt` shape change: the
previously emitted, fully-empty `### Use Case Hints` wrapped block no longer appears (issue #473
moved the gate from `if let Some(hints)` to `if !use_case_hints.is_empty()`).

With `CLAUDE_CONFIG_DIR` set, the context is built with `build_skill_context_in`, so the prompt, `claude_dir` and
`default_output_path_hint` name that directory instead of `~/.claude` (#786, [[../skill/spec]]), with a custom
`servers_dir` too. A relative value, or one that cannot be written verbatim into a skill, is an internal error before
anything is scanned; it does not carry the value and there is no fallback to `~/.claude`.

### `save_skill`

Thin MCP-tool wrapper around `mcp_execution_skill::resolve_skill_output_path`
+ `extract_skill_metadata`. Validates `server_id`, content size
(`MAX_SKILL_CONTENT_SIZE` = 100 KiB), and that content starts with `---`
before the more expensive frontmatter parse. Through `extract_skill_metadata`
([[../skill/spec]] §7) it also refuses, as `invalid_params` without echoing the
content, a load-time command (`LoadTimeCommand`), a frontmatter delimiter that is
not an exact `---` line or any other `---` in the block
(`AmbiguousFrontmatterDelimiter`), and a top-level frontmatter key that changes
what a host may do, a merge key or a key that cannot be compared as text
(`RestrictedFrontmatterKey`). An `output_path` of more than 16 components or 512 bytes is `invalid_params`
(`OutputPathError::TooLong`, [[../skill/spec]] §8), refused before anything is created. So is one spelled as a
directory, ending in a separator or `/.` (`OutputPathError::InvalidPath`, #939). Argument placeholders and `@` mentions are
accepted: a saved skill may contain host references written by its author, and
they keep their host meaning. Rejects overwriting an existing
file unless `overwrite: true`. Observes cancellation at two checkpoints
only (`ct.is_cancelled()`, issue #404): S1 before `server_id`/content
validation and `resolve_skill_output_path`; S2 immediately before the
`FileTarget::write` call. It deliberately never races the write itself:
`FileTarget::write` on the blocking-pool cannot actually be interrupted
once queued — racing it against `ct.cancelled()` would make the response
lie (telling a cancelled client the write never happened while it still
lands on disk moments later), which is worse than not attempting
cancellation there. The content-size bound (100 KiB) is not what actually caps the
synchronous parse cost — `extract_skill_metadata`'s own
`MAX_FRONTMATTER_SIZE` (8 KiB) on the extracted block is what keeps that
bounded regardless of overall content size, since YAML parsing isn't
linear-time on pathological input.

The write itself goes through `FileTarget::write` (#496, #912): `resolve_skill_output_path` returns the held directory
and the name, the existence check for `overwrite` is `HeldDir::entry` (which does not follow a link), and the file is
opened in that directory without following a link at its name. Only a regular file is written (#934, #931): a link
or anything else at the name is refused without blocking, its content unchanged. A failed write reads
`Failed to write file: <cause>` (#943). A refusal that carries a `RegularFileError` ([[../core/spec]]) is
`invalid_params`: a FIFO, socket or device at the name, with `overwrite` or put there after the check, and on Windows a
link put there after the check. Without `overwrite`, an entry already there is `invalid_params` (file already exists).
Every other failed write is `internal_error`, which on Unix includes a link or a directory put there after the check.
Exchanging
`~/.claude/skills/{server_id}/` for a link after the check does not redirect the write. A hard link at the name is
written through; see [[../core/spec#`confinement` module (`src/confinement.rs`)]] for the full guarantee and its
residuals. The reported path is taken before the write consumes the target.

## 4. State Management (`StateManager`)

Sessions expire after `PendingGeneration::DEFAULT_TIMEOUT_MINUTES` = 30
minutes and are swept **lazily** — only as a side effect of `store`/`take`
(no background timer). Two independent resource-exhaustion bounds, both
required:

- `MAX_PENDING_SESSIONS` = 1000 — structural backstop against unbounded
  `HashMap` growth (and its iteration cost), independent of session size.
- `MAX_TOTAL_PENDING_BYTES` = 4 × a derived per-session estimate
  (`MAX_TOOL_COUNT × (MAX_TOOL_NAME_LEN + MAX_TOOL_DESCRIPTION_LEN + 2 ×
  MAX_SCHEMA_SIZE_BYTES)`, from `mcp-introspector`'s constants) — the count
  cap alone doesn't bound memory, since a single session's real footprint
  can vary by orders of magnitude with tool count; 1000 sessions at a
  worst-case few-hundred-MB each could otherwise reach hundreds of GB.
  Session size is estimated via `serde_json::to_vec(&server_info).len()`
  (a serialization failure is treated as `usize::MAX`, i.e. always
  exceeding any bound, rather than silently under-counting).

`StateManager::store`/`take`/`get`/`take_if`/`restore`/`pending_count`/
`cleanup_expired` all consult the **injected** `Clock`, not `jiff::Timestamp::now()`
directly — verified by a dedicated test that jumps a shared `TestClock` far
past the TTL and asserts every one of those methods observes the same jump.

`take_if` (issue #378) validates a session in place and removes it from the
table only if the caller-supplied closure returns `Ok` — run synchronously
while the write lock is held, so it never pays `get`'s full deep-clone cost
(up to `MAX_SINGLE_SESSION_BYTES`) on a failed attempt, the common case for a
caller retrying a rejected `categorized_tools` payload. On success it hands
back the removed session, its already-known `size_bytes`, and the closure's
output; on failure the session is left untouched at its original expiry,
identically to what a `get`-then-validate-then-`take` sequence would leave
behind, but without ever cloning to get there.

`restore` (`pub(crate)`, issue #379) re-inserts a previously-removed session
(via `take` or a successful `take_if`) under its original `session_id` and
`size_bytes`, preserving its original `expires_at` rather than granting a
fresh TTL. Used by `save_categorized_tools` to undo a `take_if` consumption
when the pipeline step that was supposed to follow it (`output_dir`
resolution, codegen, VFS build, export) fails for a retriable reason — see
step 4 in [[#save_categorized_tools]]. `size_bytes` must be the value
`take_if` (or `store`) already computed for this exact session, so `restore`
never re-serializes it to re-derive a size its caller already had (issue #378
S2). Enforces the identical `MAX_PENDING_SESSIONS`/`MAX_TOTAL_PENDING_BYTES`
bounds `store` does, returning `Err` and dropping `generation` rather than
inserting it if either would be exceeded (issue #379 S1): a session removed
by `take_if` is briefly unaccounted for while its caller's pipeline runs
(the data is still resident in the handler's memory, just not reflected in
`total_bytes`), so without this check a client could refill the freed budget
with concurrent `store`s during that window and have `restore` land on top
of it, parking the table above its configured caps for the rest of the
original session's TTL. `pub(crate)` rather than `pub` because no caller
outside this crate can supply a valid `size_bytes` for an arbitrary
`generation` — `estimate_size_bytes` (private) is the only way to produce
one — and an external caller could otherwise pass an arbitrary `session_id`,
bypassing `store`'s minted-`Uuid` invariant entirely. If `session_id` already
names an entry (only possible via a colliding UUID from a concurrent
`store`), it is silently overwritten rather than rejected, since restoring
the caller's own already-consumed session takes priority over that
astronomically unlikely edge case.

## 5. Per-Resource Locking

One lock table, `exports: HashMap<PathBuf, Arc<Mutex<()>>>`: an export for one
`output_dir` never blocks a different one; holding the per-target lock
across `FileSystem::export_to_target` serializes all `save_categorized_tools`
calls of one process targeting the **same** `output_dir` (issues #169, #913).

`output_dir` follows the caller-supplied `server_id`, so without eviction the map
grows unboundedly. A call gives its handle back to `evict_export_lock`, which
drops it under the map lock and removes the entry only when no other call holds
one. Removing an entry that a waiting call still holds would give a later call a
fresh lock and let it export beside that one.

The lock is per process. Two processes exporting one target (two servers, or a server and CLI `generate`) are not
serialized: the export retries its publish step a bounded number of times instead (#933,
[[../files/spec]]). Within that bound every call succeeds and the target is the complete package of the last publish.
See [[../files/spec#Non-goals / accepted gaps]] for what remains.

Introspection takes no lock (#611): `Introspector` is a unit struct and `discover_server` takes `&self`, so
`discover_with_cancellation` builds a local `Introspector::new()` per call. Concurrent `introspect_server` calls for the
same server id are therefore not serialized; the cancellation `select!` is unchanged.

Every lock helper (`export_lock_for`/`evict_export_lock`) and every tool handler
(`introspect_server`/`save_categorized_tools`/`list_generated_servers`/`generate_skill`/`save_skill`)
carries a `#[tracing::instrument(skip_all, fields(...))]` span (issue #211,
`list_generated_servers` added by issue #404) — `server_id = ...` for
`introspect_server`/`save_categorized_tools`/`generate_skill`/`save_skill`,
`base_dir = ...` for `list_generated_servers`, `output_dir = ...` for the
lock helpers — this changes the shape of stderr output (nested spans,
structured fields) but not log message text.

## 6. Output Directory Resolution (`output_dir.rs`)

Uses `mcp_execution_core::resolve_confined_segment` (#395, #912; see
[[../core/spec#`confinement` module (`src/confinement.rs`)]]).

- `resolve_output_dir(base_dir, server_id)` returns a `DirTarget` for `base_dir/server_id`. It validates `server_id`
  with `ServerSlug::new`, creates `base_dir` when missing, holds it, and rejects a server entry that is a symlink or
  not a directory. It does not create the server's directory: the export publishes it, so a failed first export leaves
  no empty directory. No subdirectory can be chosen (#799). `ConfinementError` maps onto `OutputDirError` via a total
  `From` impl (see §9).
- The `output_dir` that `save_categorized_tools` reports is `DirTarget::path()`: the server id under the configured base
  path as spelled, not canonicalized.
- It is called **only from `save_categorized_tools`**, as the first step of the post-consume pipeline (step 3 in
  [[#save_categorized_tools]]), not at `introspect_server` time: a cached result would leave a symlink planted during
  the session's lifetime unchecked, and an `introspect_server` call alone creates no directory. A failure there
  restores the session (#379).
- `relative_subpath` (I/O-free) rejects an absolute or `..`-containing `base_dir` of `list_generated_servers`.

Every `OutputDirError` variant that echoes a rejected path/segment/`server_id`
back in its message does so through `mcp_execution_core::untrusted::sanitize_untrusted_inline`
at construction time, not the raw caller-supplied text (issue #461) —
closing a path where a hostile `server_id` or `base_dir` segment
containing `&`/`<`/`>`/control/bidi characters could otherwise reach this
project's (partly LLM-facing) error text unescaped. `resolve_output_dir`
applies this at the `InvalidServerId` construction site; the
`From<ConfinementError>` impl (see above) does the same for the path
re-derived from a rejected `ConfinementError::InvalidSegment`.

`resolve_list_base_dir` (`service.rs`) validates with `relative_subpath` and
delegates the read-only confinement walk to
`mcp_execution_core::resolve_confined_existing` (issue #486; see
[[../core/spec#`confinement` module (`src/confinement.rs`)]]), mapping
`ConfinementError` through the same `From` impl as `resolve_output_dir`.
Two call sites inside the crate match `OutputDirError` exhaustively, so a new variant forces a decision at both;
for downstream crates the enum is `#[non_exhaustive]` (#824).

## 7. Prompt Injection Defense

Any server-reported tool metadata surfaced back to the calling Claude
session — `introspect_server`'s tool summaries — is wrapped via
`mcp_execution_core::untrusted::wrap_untrusted_block` before being returned
as `CallToolResult` text (issue #292's fix), the same primitive
`mcp-skill` uses for its LLM-facing generation prompt.

## 8. Transport & Framing (`main.rs`, binary only)

The binary wires stdio through a **size-bounded** codec
(`JsonRpcMessageCodec::new_with_max_length`) instead of `rmcp`'s default
`stdio()`, since that default reads lines via an unbounded
`BufReader::read_until`. `MAX_REQUEST_LINE_SIZE` = 4 MiB (headroom over the
largest legitimate payload, both well under 1 MiB); actual peak buffer
capacity can reach ~4x that under attack due to `tokio_util`'s
doubling-growth buffer.

Additionally gates **request** admission (not notifications/responses,
which always flow) behind a `Semaphore` of `MAX_CONCURRENT_REQUESTS` = 8,
since `rmcp` 3.16 spawns an unbounded `tokio::spawn` per inbound request
with no concurrency knob of its own. A bounded decode-ahead queue (also
capped at 8) lets the stream keep decoding notifications/responses behind
an as-yet-unadmitted request rather than stalling the whole connection
behind it (FIFO admission order preserved). `RecoveringCodec<RoleServer>`,
the decoder shared with the client side ([[../introspector/spec]] section 4,
#814), folds a
malformed/oversized/skipped line into a logged-and-continued outcome rather
than a terminal stream error, closing a `tokio_util` "stranded buffered
request" stall (issue #273) that could otherwise leave a valid,
already-buffered request undelivered forever if it shared a chunk with a
preceding bad line.

The acquired permit for an admitted request is attached to that request's
`Extensions` (`attach_permit`) and released only when `rmcp`'s
`RequestContext` for it is dropped — on handler completion or panic, not on
cancellation alone, since `rmcp`'s own cancel path never aborts the handler
task (issue #227). `RecoveringCodec`'s blank-line handling was later fixed
(issue #284) to peek the next buffered line and silently fold a
blank/whitespace-only line to `DecodedFrame::Skipped` rather than
`Malformed`, avoiding a `tracing::warn!` per blank line — the same
log-volume-amplification class already fixed for the introspector's
symmetric decoder (#275/#282); a genuinely malformed non-blank line still
warns.

That warn's `reason` field is formatted through `SanitizedCodecError`, a
`Display` wrapper around the `JsonRpcMessageCodecError` that routes it
through `mcp_execution_core::untrusted::sanitize_untrusted_text` (control
characters replaced with a space, capped at `MAX_UNTRUSTED_FIELD_LEN`)
rather than formatting the error directly (issue #415). This is
defense-in-depth, not a fix for a path reachable with the locked `rmcp`
3.16: `serde_json`'s `unknown variant` error interpolates the offending
value verbatim via `Display`, not `Debug`, but `RxJsonRpcMessage`'s
request/notification payload types are themselves `#[serde(untagged)]`, so
a mismatched inner variant's real error — including any attacker-controlled
text it would carry — is discarded before it can reach
`JsonRpcMessageCodecError::Serde`. The wrapper exists anyway because that
error-swallowing is an `rmcp` implementation detail this project does not
control and `JsonRpcMessageCodecError` is `#[non_exhaustive]`. Implemented
as a `Display` wrapper (not a pre-rendered `String` at the
`DecodedFrame::Malformed` call site) so formatting — and therefore
sanitization — only happens if the `WARN` event is actually recorded,
preserving `DecodedFrame::Malformed`'s pre-existing formatting-laziness
guarantee. `--log-format json` needs no equivalent guard: `serde_json`
already escapes whatever string ends up in the field when it serializes
the event.

## 9. Logging & CLI Surface (`main.rs`, binary only)

Issue #399: the `mcp-execution-server` binary parses argv via a minimal
`#[derive(Parser)]` struct (`ServerArgs`), where before it ignored argv
entirely. It honors `--help`/`--version` (both written to stdout, harmless
since the process exits immediately after) and rejects unknown arguments with
exit code 2, rather than silently ignoring them. The binary name, clap's
`CARGO_PKG_NAME`-derived default and the crate name are the same (#880).

`ServerArgs` carries one flag, `--log-format {text,json}` — typed as
`Option<mcp_execution_core::cli::LogFormat>` via the same
`PossibleValuesParser`/`ignore_case = true` pattern `mcp-cli`'s `--format`
uses (`--help` lists both possible values; case-insensitivity comes from
clap, not manual lowercasing). `None` means "flag not passed, consult
`MCP_EXECUTION_LOG_FORMAT`". `main` resolves it with
`LogFormat::from_flag_and_env`, shared with `mcp-cli` (#815, [[../core/spec]]),
and passes the returned `rejected_env_value` to `warn_on_rejected_log_format`.

Logging setup mirrors `mcp-cli`'s `runner::init_logging` `.boxed()`
pattern: the writer-configured `fmt::layer().with_writer(std::io::stderr).with_target(true)`
is built once, then branched only on `.json()` vs. no-op, `.boxed()`-ing
both arms to a common `Box<dyn Layer<_> + Send + Sync>` so no copy-paste
divergence between two full `registry()...init()` calls can drop the
writer configuration from one arm. ANSI codes are written only when stderr
is a terminal and `NO_COLOR` is unset or empty (#843). Unlike `mcp-cli`, this binary's fmt
layer is **not** wrapped in a `RedactingWriter` — see `main.rs`'s own
comment on why (no path here ever constructs an http/sse client config, so
there is no `reqwest`/`rmcp` transport error whose `Display` could embed a
secret-bearing URL for one to reach). `MCP_EXECUTION_LOG_FORMAT` is a
second, narrower untrusted-text-into-log path this binary does have, but
`warn_on_rejected_log_format` never echoes the rejected raw environment
value into its `WARN` line — only a fixed diagnostic string naming the
environment variable is logged — so it does not need a redacting writer
either. A third such path is §8's `DecodedFrame::Malformed` warn, guarded
by `SanitizedCodecError` rather than by omitting the value outright, since
that value (a codec error's `Display`) carries diagnostic content worth
keeping, unlike the rejected-env-var case above.

Issue #421: `rmcp` 3.16's own transport layer logs raw, unsanitized peer input at `debug` level
(`rmcp::transport::async_rw`'s parse-failure line embeds the offending line verbatim) — this fires
inside this binary's own decode path *before* §8's `SanitizedCodecError` mitigation ever sees it,
so a broad `RUST_LOG=debug` streams untrusted peer text into the log unfiltered. `main.rs`'s `log_filter(env) -> Result<(EnvFilter, Targets)>` returns the base filter
(`EnvFilter::try_from_default_env()`, default `info,mcp_execution_server=debug`) and the cap built from
`mcp_execution_core::cli::RmcpLogCap::Info` (the one statement of the cap policy, also used by `mcp-cli`,
[[../core/spec]], #608, #678). The subscriber applies base, then cap, then the format layer. The cap applies whether
or not `RUST_LOG` is set.

**AND filter (#702).** An event is emitted only if the base filter enables it **and** the cap does. The cap is a
`Targets` filter parsed from `cap_filter_directives(&base.to_string())`: `rmcp` at `info` and its HTTP client
transport at `error`, with its `reqwest` module `rmcp::transport::common::reqwest::streamable_http_client` off and `rmcp::service` at `error` (#909,
[[../core/spec]]), plus the base filter's
`rmcp::` target directives (without span or field parts) as exemptions. `cap_filter_directives` returns a `trace`
default; `rmcp_log_cap_targets!` (#815) replaces it with the base filter's max level hint and clamps every cap directive
to that hint, so the combined hint follows the base filter at every level (`error` gives ERROR, `warn` gives WARN) (#713).
Consequences:

| `RUST_LOG` | `rmcp` events emitted |
|---|---|
| `error` | errors only |
| `debug` | up to `info` |
| `rmcp=debug` | up to `info` |
| `rmcp=error` | errors only |
| `rmcp::transport=debug` | `rmcp::transport` up to `debug`, nothing else under `rmcp` |
| `rmcp::service=info` | `rmcp::service` up to `info`, which includes the whole handshake of the peer |

The last row is the escape hatch: a directive naming an `rmcp::` submodule is a deliberate request and is not capped.
Directives with a span or field part are not exempt.

The levels of the table hold outside the targets capped above: `rmcp::service` emits only errors unless a directive names
it (#909). The cap is level-based, not a content filter: an event it lets through is not sanitized.

**A failed `tools/call` is logged by the server itself (#927).** `call_tool` is written by hand in the
`#[tool_handler]` impl with the body the macro would generate. A failed call, whether it is an `Err` or a result with
`isError: true` (such as arguments that do not deserialize), emits exactly one `warn` event `tool call failed` with `tool` and
either `code` (an `Err`) or `reason = "error result"` (`isError: true`). The text of the error or of the reply is never logged: it can hold
what the caller or the upstream server sent. The tool name goes through `sanitize_untrusted_text` with
`MAX_UNTRUSTED_FIELD_LEN`, so the line is bounded and holds no control characters. This includes a call of an unknown
tool. A successful call emits nothing. `rmcp`'s own `WARN rmcp::service: response error` stays dropped by the cap; the
client receives the error.

`log_filter` is a pure function (not env-mutating), so it is unit-tested directly with a scoped
subscriber rather than by setting `RUST_LOG` in-process (parallel test threads share one process).

## 10. Error Conditions

**Inherited SIGCHLD ignore (#689).** On Unix the server binary registers a SIGCHLD handler at the start of `main` and
holds it for the life of the process, replacing an inherited `SIG_IGN`, so that terminating an introspected server
works. A failed registration is logged at `warn` and the server continues. The regression test is meaningful on
Linux, where the async runtime does not install its own SIGCHLD handler.

**Termination signals (#802, #853, #855).** On Unix the server subscribes to SIGINT, SIGTERM, SIGHUP and SIGQUIT
before it serves and waits for them on a thread with a runtime of its own, so a log write to a standard error nobody
reads cannot hold back the signal, even with a single worker. A SIGHUP or SIGQUIT that was ignored at startup
(`nohup`) is not subscribed and stays ignored; the disposition is read with a `sigaction` query before any handler of
ours exists. SIGINT is handled even when it was inherited as ignored. On a signal the server stops serving and shuts
the runtime down with a 500 ms bound (the blocked read of stdin never returns), which drops every request in flight
and with it the process tree of the server it is introspecting. It then kills the process group of every server still
running (`kill_spawned_processes`, so a request that was not dropped, for example one blocked in a log write, leaves
nothing behind) and exits 130, 143, 129 or 131. No response is sent for the dropped requests. A failed registration
fails the start. Nothing is logged on this path. A descendant that started its own session or process group is not
killed on Unix. Windows keeps the default console-event behaviour.

`StateError`: `AtCapacity { limit }`, `MemoryBudgetExceeded { limit }`.

`OutputDirError`: `InvalidServerId { server_id, source: ServerIdSlugError }` (issue #401 —
`source` carries the precise slug-format violation, so the message can't independently drift
from the actual rule `mcp_execution_core::ServerSlug::new` enforces), `AbsolutePath`,
`ParentTraversal`, `ServerDirIsSymlink`, `Escape`, `NotADirectory`, `CreateDir`, `Io` — every
variant's embedded path/`server_id` is a sanitized display form
(`sanitize_untrusted_inline`), not the raw caller-supplied text (issue #461; see §6).

Every tool method maps its internal errors to `rmcp::ErrorData` via either
`McpError::invalid_params` (caller's fault — bad input, missing session,
confinement violation) or `McpError::internal_error` (this project's/the
environment's fault — I/O failure, task join error, serialization failure).

## 11. Cross-Crate Contracts

- **Consumes**: `mcp-introspector::Introspector`/`ServerInfo`,
  `mcp-codegen::PackageGenerator`, `mcp-files::FilesBuilder`/
  `FileSystem`, `mcp-skill::{scan_tools_directory, build_skill_context_in, ClaudeDirText,
  resolve_skill_output_path, extract_skill_metadata,
  stale_skill, MAX_TOOL_FILES}` (`extract_skill_metadata` also reads the frontmatter of the served skill, §3), `mcp-core::{ServerConfig, ServerId,
  sanitize_path_for_error, ServerSlug, ServerIdSlugError,
  untrusted::*, confinement::{ConfinementError,
  resolve_confined_segment, resolve_confined_existing}}` (the `confinement::*`
  items: `resolve_confined_segment` by `output_dir::resolve_output_dir`;
  `resolve_confined_existing` since #486 by `resolve_list_base_dir`, which also
  reuses `output_dir.rs`'s `relative_subpath` — see §6).
  The three tool handlers that take a `server_id` (`introspect_server`, `generate_skill`, `save_skill`) receive a
  `ServerSlug` from deserialization (#677), converted to `ServerId` where a `ServerConfig` or pending generation
  needs one; `output_dir::resolve_output_dir` (workspace-internal, takes `&str`) builds a `ServerSlug` before
  delegating the filesystem walk to `resolve_confined_segment`.
- **Schema drift guards**: `service.rs`'s own tests assert the `schemars`-
  derived schema for `CategorizedTool`/`SaveCategorizedToolsParams`/
  `IntrospectServerParams` matches the real runtime constants
  (`MAX_CATEGORIZED_TOOL_NAME_LEN` etc., `mcp_execution_skill::MAX_TOOL_FILES`,
  `mcp_execution_core::MAX_ARG_COUNT`/`MAX_ARG_LEN`) byte-for-byte.

## 12. Edge Cases & Notable Behaviors

- `test_introspect_server_concurrent_calls_do_not_cross_contaminate_server_id`
  guards a subtle interaction between rmcp's async-fn span-instrumentation
  heuristic and `#[tool]`'s macro-generated boxing — if that heuristic ever
  stops matching, the `server_id` tracing field silently stops being
  recorded, and this test is the only thing that would catch it.
- `PendingGeneration::is_expired` uses **strict** `>`, so a session checked
  at exactly its `expires_at` instant is *not* yet expired.
- `resolve_list_base_dir`'s confinement check runs even when the joined
  path doesn't exist yet (lexical `starts_with`), matching every other
  confinement check in this crate rather than being the one path that
  skips it.

## 13. Skill Name Rules (as built)

- `generate_skill` requires the custom skill name to equal the server id.
- `save_skill` checks the name against the directory name of the resolved output path. The check runs after path
  resolution, so path errors keep precedence; like the overwrite refusal, it may leave an empty confined directory.
  The description is bounded at `MAX_SKILL_DESCRIPTION_LENGTH` (1024) through `extract_skill_metadata`. Neither error
  echoes the offending text.
- The `--skill-name` help text (`cli.rs`, pinned by `test_skill_help_states_the_skill_name_directory_rule`) and the
  `GenerateSkillParams::skill_name` documentation (`mcp-skill/src/types.rs`) state the equality rule.

## 14. Script-First Requirements

> [!success] Implemented
> The requirements below were implemented in the script-first pull request (#569 accepted, option B). Each **Why**
> paragraph describes the state before the change; the as-built sections above govern where they differ. Decisions
> that are still open are marked.

### script-first skill through `generate_skill` and `save_skill` (#578)

The workflow, naming rule, staging rule and body-size rule are specified once, in
[[../skill/spec#14. Script-First Requirements]]. This subsection holds only
what belongs to the tool handlers.

**Why.** `generate_skill` returns `context.generation_prompt`, the string `build_generation_prompt` produces,
and Claude composes the file from it (workflow documented at `crates/mcp-server/src/service.rs:902-907`, handler at `:917`). `save_skill` then checks only the
content size (`service.rs:1097`), a leading `---` (`:1109`) and that the frontmatter parses
(`extract_skill_metadata`, `:1117`), whose `name` bound is 200 characters; it resolves the confined path
and writes with `FileTarget::write`. Nothing compares the frontmatter `name` with the
directory the file lands in or bounds `description`, and the same `validate_skill_name` bound is the only check
on the `skill_name` argument of `generate_skill` (`:998`). On this path the content is model-composed, so the
rules of the skill block have to hold for what `save_skill` writes.

**Requirements.**

| ID | Requirement | Priority |
|----|-------------|----------|
| FR-043.10 | THE SYSTEM SHALL return from `generate_skill` a prompt that teaches the same workflow, and names the same commands, as the deterministic render of the skill block, with a default name equal to the server id | must |
| FR-043.11 | WHEN `generate_skill` receives `skill_name` THE SYSTEM SHALL apply the name rule of the skill block before building the prompt, and the declared schema bound SHALL agree with the runtime rule | must |
| FR-043.12 | WHEN `save_skill` receives content THE SYSTEM SHALL validate the frontmatter `name` against the same rule and against the directory the file is written to, and the `description` against the Agent Skills description limit, before anything is written, and report a violation as `invalid_params` without echoing the content | must |
| FR-043.13 | WHEN `save_skill` receives content THE SYSTEM SHALL hold it to the security requirement FR-043.9 of the skill block (text that originates from an MCP server, including text Claude copied into the file, stays inert data in the saved skill), and reject content that does not meet it without echoing it | must |
| FR-043.14 | WHEN `save_skill` writes or overwrites `SKILL.md` THE SYSTEM SHALL leave any saved scripts under the skill directory byte-identical (FR-044.2), and a regression test SHALL pin this | must |

**Constraints.**

- [[../constitution#V. Security]]: errors derived from submitted content follow the no-source-echo rule; the
  write stays on `FileTarget::write`, and the S1/S2 cancellation checkpoints stay as they are, the write is
  never raced (§3, `save_skill`).
- The 100 KiB content bound and the 8 KiB frontmatter bound stay; the new checks run after the cheap checks and
  before the write.
- The schema drift guards in `types.rs` are updated together with the runtime rule
  ([[../skill/spec#10. Cross-Crate Contracts]]).
- Wire-format changes for the changelog: the default `skill_name` in the `generate_skill` response, the shape of
  `generation_prompt`, and the extra rejections of `save_skill`.

**Resolved and open decisions.**

- Resolved: `save_skill` checks the name against the directory name of the resolved output path, after path resolution, and bounds the description through `extract_skill_metadata` (section 13). Load-time catalog insertion (FR-043.8) landed later (#615) in the CLI only: it is not offered by `generate_skill`, and its output is not valid `save_skill` content. FR-043.13 is met by the checks of section 3, `save_skill` (#615).

Ask first: any exception to FR-043.13; any change to the declared tool schemas beyond bounds
that mirror the runtime rule.

**Depends on / blocks.** Landed in the script-first pull request; no blocker remains.

**Deferred.** Search and execute tools for clients that have no shell (a gateway over the generated servers) are
not part of this package: they are deferred to #589 under epic #559, depend on the runtime block
([[../cli/spec]]), and nothing in this section reserves a tool name or a schema for them.

## 15. 1.0 Public API Contract

> [!info] As built; the semver promise binds from the 1.0.0 tag
> Policy in [[../NFR-mcp-execution-2026-07-27#12. 1.0 Contract Requirements]] (`NFR-COM-030` to `NFR-COM-046`);
> decisions in [[../decisions/ADR-670-1-0-api-wire-release-contract]]. The listing describes the code after the
> API freeze (#673, #674 to #680) and the surface cut of #687 (`NFR-COM-031`: whatever is public at the tag is
> frozen).

| ID | Requirement | Priority |
|----|-------------|----------|
| FR-047.6 | THE SYSTEM SHALL expose from `mcp-execution-server` only the surface listed in this section, mark `#[non_exhaustive]` every enum and growable struct not listed as closed, and keep every foreign type of its public signatures on the list below | must |

### Public surface (OD-5 (a), #675)

`GeneratorService` (module `service`) and the parameter and result types of the five tools (module `types`, re-exported
at the root: `IntrospectServerParams`, `IntrospectServerResult`, `IntrospectedToolSummary`,
`SaveCategorizedToolsParams`, `SaveCategorizedToolsResult`, `CategorizedTool`,
`ListGeneratedServersParams`, `ListGeneratedServersResult`, `GeneratedServerInfo`), plus the re-exported
`GenerateSkill*`, `SaveSkill*`, `SkillCategory`, `SkillDescription`, `SkillDescriptionError`, `SkillMetadata`,
`SkillTool`, `ToolExample`. `PendingGeneration` is
public in `types` and re-exported. Parameter and result `server_id` fields and `GeneratedServerInfo::id` are
`ServerSlug` (#677, #687). The binary contract (tool names, parameter and
result schemas) is `NFR-COM-066`, [[#13. Skill Name Rules (as built)]] and the tool sections; the output schemas of
those `server_id` fields carry the slug bounds.

### Workspace-internal (`NFR-COM-032`)

`#[doc(hidden)]`: modules `clock` and `state` with the root re-exports `Clock`, `SystemClock`, `StateManager`, and the
root re-exports `resolve_output_dir`, `relative_subpath`, `OutputDirError` (module `output_dir` is private).

### Foreign types (`NFR-COM-044`)

`impl rmcp::ServerHandler for GeneratorService` (OD-4 (c) accepts it for this crate only); `jiff::Timestamp` (`jiff`
1.x) in public result types and `PendingGeneration` (and in the hidden `Clock` trait), whose schema is declared by
field attributes since `jiff` implements no `JsonSchema`; `schemars::JsonSchema` and `serde` implementations on the
parameter and result types.

### `#[non_exhaustive]` and closed sets (`NFR-COM-042`, `NFR-COM-043`)

`#[non_exhaustive]`: every parameter and result struct of the five tools, `CategorizedTool`,
`IntrospectedToolSummary`, `GeneratedServerInfo` and `PendingGeneration`. Requests are built by deserialization.
The error enums `OutputDirError` and `StateError` are `#[non_exhaustive]` too (#824); matches inside the crate stay
exhaustive.

Breaking changes before the tag: `IntrospectServerParams::output_dir`, `PendingGeneration::output_dir_override` and
the `output_dir` arguments of `PendingGeneration::new` and `resolve_output_dir` are removed (#799), and the
`generate_skill` response no longer carries `categories` (#835). `ToolGenerationError`, the `errors` and `success`
fields of `SaveCategorizedToolsResult`, and `SaveSkillResult::success` with its `new` argument are removed (#823).
`SaveCategorizedToolsResult` gained `prerequisites` (#881).

## 16. See Also

- [[../introspector/spec]] — wrapped by `introspect_server`
- [[../codegen/spec]] / [[../files/spec]] — wrapped by `save_categorized_tools`
- [[../skill/spec]] — wrapped by `generate_skill`/`save_skill`
- [[../cli/spec]] — the CLI-driven alternative path to the same underlying crates
- [[#14. Script-First Requirements]] — script-first skill through the tool handlers (#578); as built in section 13
- [[../cli/spec]] — the script runtime, which a future gateway (#589) would depend on
- [[../NFR-mcp-execution-2026-07-27#12. 1.0 Contract Requirements]] — 1.0 API, wire-format, CLI and release contract
