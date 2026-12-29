---
aliases:
  - mcp-execution-skill spec
  - Skill Generation spec
tags:
  - sdd
  - spec
  - skill
  - security
created: 2026-07-27
status: documented
related:
  - "[[../constitution]]"
  - "[[../core/spec]]"
  - "[[../server/spec]]"
  - "[[../cli/spec]]"
  - "[[../codegen/spec]]"
  - "[[../decisions/ADR-405-adopt-serde-saphyr]]"
  - "[[../decisions/ADR-581-code-mode-interoperability]]"
---

# Block: Skill Generation (`mcp-execution-skill`)

> [!abstract]
> Path: `crates/mcp-skill`. Generates Claude Code `SKILL.md` files from a
> server's already-generated tool set (reading the `_meta.json` sidecar, not
> the `.ts` source). Used by both `mcp-cli skill` (directly renders SKILL.md)
> and `mcp-server`'s `generate_skill`/`save_skill` tools (returns a prompt for
> Claude to compose SKILL.md, then confines/writes the result). Depends on
> `mcp-execution-core` only.

## 1. Responsibility

1. **Scan** (`parser`): read a server directory's `_meta.json` sidecar,
   cross-check it against the `.ts` files actually on disk, and produce
   `ParsedToolFile`/`ParsedParameter` structures.
2. **Contextualize** (`context`): group tools by category, pick
   representative examples, sanitize every untrusted field, and build an
   LLM-facing generation prompt wrapped in an explicit untrusted-data
   boundary.
3. **Render** (`template`): turn that context into either the LLM prompt or
   a directly-rendered `SKILL.md` (no LLM required), via embedded Handlebars
   templates.
4. **Confine** (`output_path`): validate and confine a caller-supplied
   `save_skill` output path to its base directory, symlink-aware.

## 2. Public API Surface

```rust
// crate root re-exports
pub use context::{build_skill_context, build_skill_context_in};
pub use output_path::{OutputPathError, resolve_skill_output_path, skill_directory_name};
pub use inert::to_inert_skill_text; // section 5a
pub use parser::{MAX_FILE_SIZE, MAX_FRONTMATTER_SIZE, MAX_TOOL_FILES,
    ParsedParameter, ParsedToolFile, ScanError, ScanResult, SkillMetadataError,
    extract_skill_metadata, scan_tools_directory};
pub use stale::{StaleSkill, stale_skill}; // section 8a
pub use template::{CatalogInsertion, TemplateError, ensure_no_delimiter, render_skill_md, server_entry_example};
pub use types::{ClaudeDirText, ClaudeDirTextError, GenerateSkillParams, GenerateSkillResult, MAX_SERVER_ID_LENGTH,
    MAX_SKILL_DESCRIPTION_LENGTH, MAX_SKILL_NAME_LENGTH, MAX_USE_CASE_HINT_LENGTH,
    MAX_USE_CASE_HINTS, SaveSkillParams, SaveSkillResult, ServersDirText, ServersDirTextError,
    SkillCategory, SkillDescription, SkillDescriptionError, SkillDirectoryMismatch, SkillMetadata,
    SkillName, SkillNameError, SkillTool, ToolExample};

pub use mcp_execution_core::MAX_SERVER_ID_LENGTH; // = 64, re-exported (issue #401)
// Server ids are `mcp_execution_core::ServerSlug` (`[a-z0-9-]{1,64}`, #677): `GenerateSkillParams`,
// `GenerateSkillResult` and `SaveSkillParams` carry it in `server_id`, so an invalid id fails
// deserialization. `validate_server_id` and `SkillServerIdError` were removed.

pub const MAX_SKILL_NAME_LENGTH: usize = MAX_SERVER_ID_LENGTH; // 64 chars (Agent Skills `name` limit; the
// default name is the server id, so it always fits). Counted in chars to agree with
// GenerateSkillParams::skill_name's schemars maxLength (issue #413, S2).
pub struct SkillName(String); // validated: non-blank, <= 64 chars (chars().count(), not str::len()),
// only [a-z0-9-] (SkillNameError::{Empty, TooLong, InvalidCharacters}); GenerateSkillParams::skill_name
// declares the same maxLength and pattern (#582). Holding a SkillName proves the rule was checked.
impl SkillName {
    pub fn new(name: &str) -> Result<Self, SkillNameError>;
    pub fn in_directory(self, directory: &str) -> Result<Self, SkillDirectoryMismatch>; // name must equal its directory
    pub fn as_str(&self) -> &str;
}
// Called by both mcp-cli's `skill` command and mcp-server's `generate_skill` tool before a custom
// skill_name override is applied (issue #413; the emptiness check is S3, added because
// extract_skill_metadata rejects a blank name unconditionally). `validate_skill_name`, the
// earlier free-form check (<= 200 chars, any characters), was removed without a shim (#582).

pub const MAX_USE_CASE_HINT_LENGTH: usize = mcp_execution_core::untrusted::MAX_UNTRUSTED_FIELD_LEN;
// = 500 chars, re-exported (not a new independent cap) so GenerateSkillParams::use_case_hints's
// schemars maxLength (per-entry, via #[schemars(inner(length(max = ..)))]) agrees with the
// truncation `sanitize_untrusted_text` actually applies to each hint in
// `build_generation_prompt` (issue #429).

pub const MAX_USE_CASE_HINTS: usize = 20; // entry-count bound (schemars maxItems, via
// #[schemars(length(max = ..))] on the Vec itself) — a per-entry length cap alone does not
// stop an unbounded number of entries; build_generation_prompt truncates to this many, dropping
// the excess rather than erroring (critic finding M1 on #429).

pub const MAX_TOOL_FILES: usize = MAX_TOOL_COUNT; // core::metadata::MAX_TOOL_COUNT (1000), the introspection bound: every directory generation can produce is scannable (#585)
pub const MAX_FILE_SIZE: u64 = MAX_METADATA_FILE_BYTES; // 1 MiB, _meta.json size cap, shared with mcp-codegen (core::metadata)
pub const MAX_FRONTMATTER_SIZE: usize = 8 * 1024; // 8 KiB, extracted YAML block cap
pub async fn scan_tools_directory(dir: &Path) -> Result<ScanResult, ScanError>;
pub struct ScanResult { pub tools: Vec<ParsedToolFile>, pub warnings: Vec<String> }

pub fn build_skill_context(server_id: &ServerSlug, tools: &[ParsedToolFile], use_case_hints: Option<&[String]>, custom_name: Option<&SkillName>, servers_dir: Option<&ServersDirText>) -> GenerateSkillResult;
pub fn build_skill_context_in(/* the same five */, claude_dir: Option<&ClaudeDirText>) -> GenerateSkillResult; // #786

pub struct ClaudeDirText(String); // the directory CLAUDE_CONFIG_DIR gives, as a skill can name it, section 6
impl ClaudeDirText {
    pub fn new(dir: &Path) -> Result<Self, ClaudeDirTextError>; // no filesystem access
    pub fn resolve() -> Result<Option<Self>, ClaudeDirTextError>; // from CLAUDE_CONFIG_DIR; None when it is not set
    pub fn as_str(&self) -> &str;
}
pub enum ClaudeDirTextError { NotAbsolute, NotPlainText } // #[non_exhaustive]

pub struct SkillDescription(String); // not blank, <= MAX_SKILL_DESCRIPTION_LENGTH chars, kept as given (#722)
impl SkillDescription {
    pub fn new(text: &str) -> Result<Self, SkillDescriptionError>;
    pub fn as_str(&self) -> &str;
}
pub enum SkillDescriptionError { Empty, TooLong { len: usize, limit: usize } } // #[non_exhaustive], no text

pub struct ServersDirText(String); // a custom servers directory a skill can name verbatim (#715), section 6
impl ServersDirText {
    pub fn new(dir: &Path) -> Result<Self, ServersDirTextError>; // no filesystem access
    pub fn resolve(dir: &Path) -> Result<Self, ServersDirTextError>; // std::path::absolute, then new (#828)
    pub fn as_str(&self) -> &str; // exactly the given path
}
pub enum ServersDirTextError { NotAbsolute, Unresolvable, NotPlainText } // #[non_exhaustive]

pub fn render_skill_md(context: &GenerateSkillResult, catalog: CatalogInsertion) -> Result<String, TemplateError>;
pub enum CatalogInsertion { Static, AtLoad } // #[non_exhaustive], section 6
pub fn ensure_no_delimiter(name: &str) -> Result<(), TemplateError>; // DelimiterInName when `name` holds `---`
pub fn to_inert_skill_text(text: &str) -> String;

pub fn extract_skill_metadata(content: &str) -> Result<SkillMetadata, SkillMetadataError>;

pub async fn resolve_skill_output_path(base_dir: &Path, server_id: &ServerSlug, output_path: Option<&Path>) -> Result<FileTarget, OutputPathError>;
```

Key types (`types.rs`): `GenerateSkillParams`/`GenerateSkillResult` (the
MCP-tool-shaped request/response — `GenerateSkillResult` doubles as the
Handlebars render context for both templates), `SkillCategory`/`SkillTool`/
`ToolExample`, `SaveSkillParams`/`SaveSkillResult`/`SkillMetadata`. `SaveSkillResult` has no `success` field: a
returned result means the file was written, and a failure is an MCP error (#823).
`GenerateSkillResult::use_case_hints: Vec<String>` (`#[serde(default)]`) holds the
sanitized/capped `use_case_hints` that `render_skill_md` renders as SKILL.md's "Use
Cases" section — see §4 and §6 (issue #473).

`GenerateSkillResult::server_description` is `Option<SkillDescription>` (breaking, #722). `SkillDescription` and
`ServersDirText` serialize as strings, and deserializing runs `new`, so an invalid string fails the whole value. A
`SkillDescription` bounds the text only; whether it is inert is decided by the render check (§6).

The crate README is compiled as doctests (a `#[cfg(doctest)]` item in `lib.rs`, #723): every code fence is Rust that
compiles (`no_run` when it touches disk) or carries an explicit info string. The README and crate-level examples
resolve the default directories through `mcp-execution-core` instead of passing a literal `~` path.

## 3. `scan_tools_directory` — Sidecar-Backed Scanning

Replaces a historical regex-based `.ts`-file scanner (issue #141: it could
never recover parameter descriptions). Now:

1. Canonicalizes `dir`: an `io::ErrorKind::NotFound` maps to
   `ScanError::DirectoryNotFound`; any other I/O error (e.g. a symlink loop,
   a permission failure) now propagates as `ScanError::Io` with the real
   underlying cause, instead of being collapsed into `DirectoryNotFound` as
   before (issue #302's fix).
2. Reads the sidecar through the shared `mcp_core::metadata::read_server_metadata_async` on the canonical directory
   ([[../core/spec#Reader (`read_server_metadata`, #618)]]); `scan_error` maps each `MetadataReadError`:
   `NotFound` to `ScanError::MissingMetadata`; `Link` and `NotRegularFile` to
   `ScanError::MetadataEscapesDirectory` (#483, widened by #618: it now means "the sidecar is not a regular file", so a
   symlink, FIFO or directory is refused, and a symlinked `_meta.json` is refused even when its target lies inside the
   directory); `TooLarge` to `ScanError::FileTooLarge` (the cap is `MAX_FILE_SIZE`, which is
   `mcp_core::metadata::MAX_METADATA_FILE_BYTES`, the same constant `mcp-codegen` warns against when it writes a larger
   sidecar; generation itself succeeded); `Unreadable` to `ScanError::Io`; `Malformed` to `ScanError::MetadataParse`;
   `SchemaMismatch` to `ScanError::UnsupportedSchema`. The reader compares `schema_version` **before** the typed parse
   (issue #468): a genuine `schema_version: 1` sidecar has no `provenance` key, so a direct typed parse would fail first
   with a generic "missing field `provenance`" and `UnsupportedSchema` could never fire. The scan no longer carries its own
   `SchemaVersionProbe` or size check. On Unix the reader opens with `O_NOFOLLOW | O_NONBLOCK` and checks the opened file,
   so a FIFO swapped in during the scan does not block it. The scan also checks tool count ≤ `MAX_TOOL_FILES`.
3. `verify_tool_files_on_disk`: every sidecar entry's `{typescript_name}.ts`
   must exist on disk, or the whole scan fails with
   `ScanError::StaleMetadata` (naming the tool, the missing file, and
   telling the caller to re-run `generate`) — first missing entry in
   sidecar order, not an exhaustive scan. A `.ts` file present on disk but
   **not** referenced by the sidecar is non-fatal: logged via
   `tracing::warn!`, excluded from the result, and surfaced as a
   human-readable string in `ScanResult::warnings` (issue #161's fix — the
   drift must be visible to a structured caller, not just server-side
   tracing). `index.ts` (the aggregator) and `catalog.ts` (`CATALOG_FILE_NAME`, the type-only
   signature catalog of #566) are never treated as an "extra" file.
4. Each surviving sidecar entry is converted to a `ParsedToolFile` via the
   private `parsed_tool_file_from_metadata(meta, server_id)` function, which
   takes the scanned `server_id` directly. This replaced a public
   `impl From<ToolMetadata> for ParsedToolFile` that could only ever set
   `server_id: String::new()` as a placeholder, relying on this function to
   patch it in afterward — a representable-but-wrong intermediate state.
   Removing the `From` impl is a breaking change for any external caller
   that used it directly; `ParsedToolFile`'s own fields stay public, so it
   remains constructible directly (e.g. by test fixtures) (issue #342).
5. Tools returned sorted by name.

## 4. `build_skill_context` — Sanitization & Grouping

`group_by_category` treats every field on `ParsedToolFile` as **untrusted**
(it originates from the introspected MCP server, stored raw in `_meta.json`
by `mcp_execution_codegen::create_tool_metadata`) and routes each through one
private `skill_field(raw)`, which is
`to_inert_skill_text(&sanitize_untrusted_text(raw, MAX_UNTRUSTED_FIELD_LEN))` (section 5a),
**before** it can reach either the SKILL.md body (rendered with
triple-stash `{{{...}}}`, so HTML-escaping doesn't help) or the LLM-facing
prompt: `name`, `description`, `category` (before `humanize_category` derives
`display_name`, which is made inert again because humanizing changes the spacing),
`keywords`, parameter display names, `typescript_name`, `ToolExample::tool_name` and
`description`, use-case hints and the body copy of `skill_name`. Tools
without a category are grouped under `"uncategorized"`, sorted last.
The frontmatter `description` (`infer_server_description`) is built from the processed
categories in sorted order, so it is deterministic.

**Description bound (#716, the length clause of FR-043.7).** The inferred description is at most
`MAX_SKILL_DESCRIPTION_LENGTH` (1024) characters for every input. When all categories fit, the text is
`MCP server for <a>, <b> operations (N tools)`. Otherwise as many whole categories as fit are listed and the rest are
counted: `MCP server for <a>, <b> and K more categories of operations (N tools)`; with none listed,
`MCP server for K categories of operations (N tools)`. With no categories it is `MCP server with N tools`. A category
is never cut, since a cut could split an inert escape. A caller that assigns `server_description` itself can only
assign a `SkillDescription`, so the bound holds there too (#722).

**Counted nouns (#726).** A count of one takes the singular (`1 tool`, `1 category`, `1 more category`) in the inferred
description, the default description, the rendered body (intro line, tool total, category headings and the remaining
categories line) and the category headings of the generation prompt. The helper is the workspace-internal
`mcp_execution_core::counted`, shared since #731 with the `index.ts` header, the `stats` first line and the discovery
logs.

**Servers directory (#715).** The fifth parameter, `servers_dir: Option<&ServersDirText>`, names a custom servers
directory in the prompt and in the render (section 6). `None` leaves both byte-identical to the default text.

**Claude configuration directory (#786).** `build_skill_context_in` takes `claude_dir: Option<&ClaudeDirText>`, the
directory `CLAUDE_CONFIG_DIR` gives. The crate does not read the environment; callers pass it. `build_skill_context`
is the same call with `None`, which means `~/.claude`.

`select_example_tools` prioritizes tools whose name starts with `create`,
`list`, `get`, `search`, `update` (in that order), one per not-yet-seen
category, then fills remaining slots.

**Raw parameter keys (#584).** `_meta.json` `parameters[].name` holds the raw schema key, so the
skill never shows a renamed parameter. `display_identifier` (used for parameter keys and for
`typescript_name`) renders verbatim an ASCII identifier
(`^[A-Za-z_$][A-Za-z0-9_$]*$`) that `skill_field` leaves unchanged; anything else is shown as a
double-quoted JSON string literal of its `skill_field` text, with every backtick written as the
six-character escape `\u0060`, so the result contains no backtick and cannot close a Markdown code
span early. `build_tool_example` includes a required key in `params_json`/`cli_command` only when
it is such a plain identifier; any other key is **omitted**, never rewritten (the example is a shell
command with the arguments in single quotes). `cli_command` names the requested `ServerSlug`, not
the `server_id` recorded in `_meta.json`.

**Example values.** The example command carries compact JSON built with `serde_json`, one value per
required identifier-named parameter, derived from the parameter's stored type text
(`example_value`): a union uses its first member other than `null`/`undefined`; a string-literal
type is its own value when `skill_field` leaves it unchanged and it contains no quote, backslash or
empty string; `T[]`/`Array<T>` is a one-element array; an object type is `{}`; `string`, `number`,
`boolean` map to `"example"`, `42`, `true`; anything not understood falls back to the placeholder
`"..."`. The derivation is bounded: a type text over 1024 bytes (`MAX_EXAMPLE_TYPE_BYTES`, the cap
the sidecar stores) or nested deeper than 8 (`MAX_EXAMPLE_DEPTH`) yields the placeholder.

`skill_name` itself — unlike `ParsedToolFile`'s fields, which all flow
through `group_by_category` — is resolved as the very first step inside
`build_skill_context`, from its own `custom_name: Option<&SkillName>` parameter:
the caller's override when `Some`, else the default
`server_id` (the skill's directory name, #582). Either way, the resolved name is immediately
flattened with `sanitize_untrusted_text` (idempotent against
`build_generation_prompt`'s own identical call below) so
`GenerateSkillResult::skill_name` holds exactly the same
control-character-flattened, length-truncated text as the prompt's
`**Skill Name**` line — the two can never visibly disagree on control
characters, invisible Unicode, or length truncation (issue #435, S1).
Every derived field the function builds afterward — including
`generation_prompt` — is built from this already-resolved, already-flattened
name, so a custom name can never be reflected in `GenerateSkillResult::
skill_name` while `generation_prompt` still embeds the stale default
(issue #436; previously `build_skill_context` always computed the default
internally and callers patched `result.skill_name` onto the already-built
result afterward, which is exactly the bug #436 fixed — `generation_prompt`
had already been built by that point). Both callers (`mcp-cli`'s
`--skill-name` flag, `generate_skill`'s `skill_name` MCP tool argument) call
`SkillName::new` *before* calling `build_skill_context`, which takes the validated `Option<&SkillName>` (issue #413);
`sanitize_untrusted_text` inside `build_skill_context` is a distinct,
additional defense layered on top of that validation, not a substitute for
it. The prompt's `**Skill Name**` line gets one further layer beyond the
flattening applied to `GenerateSkillResult::skill_name` — see §5 below
(issue #410, #411).

`use_case_hints` is sanitized and capped exactly once, by a private
`sanitize_use_case_hints(hints: Option<&[String]>) -> (Vec<String>, Vec<String>)` helper called
from `build_skill_context` itself (not from `build_generation_prompt`, where this used to
happen) — the result feeds both `generation_prompt` (via `build_generation_prompt`,
now taking an already-sanitized `&[String]`) and the new
`GenerateSkillResult::use_case_hints` field (§2, §6). Before issue #473, a hint only
ever reached the LLM-facing prompt: `mcp-cli`'s `skill` command calls `render_skill_md`
directly and never reads `generation_prompt`, so `--hint` had no observable effect on
CLI-rendered SKILL.md at all. Routing both outputs through one sanitize pass — rather
than sanitizing twice — means the prompt and the deterministically-rendered section can
never disagree on what "sanitized" produced.

The helper's second return value is a `Vec<String>` of warnings, seeded onto
`GenerateSkillResult::warnings` (§2). A hint dropped past `MAX_USE_CASE_HINTS` or truncated past
`MAX_USE_CASE_HINT_LENGTH` used to be silent — the same "flag silently discarded" complaint issue
#473 itself was filed about, just for the entry-count/length bounds instead of the whole flag —
so both now produce a human-readable warning on that channel (critic finding S1 on the initial
#473 fix). A blank hint (empty, whitespace-only, or — since `sanitize_untrusted_text` maps every
control character to a space — composed entirely of control characters) is trimmed and dropped
without a warning: it has an obviously-correct resolution (there is nothing meaningful to
render), unlike truncation or cap-dropping, which lose caller-intended content (critic finding
m3). Dropping blank entries is what makes "`use_case_hints` empty ⇒ no `## Use Cases` section"
(§6) a total invariant rather than one only true for a `None`/`[]` input.

`Some(&[])` (a caller explicitly supplying zero hints, as opposed to omitting the parameter) is
handled the same as `None` end to end: `sanitize_use_case_hints` returns an empty `Vec` for both,
so `generation_prompt` gets no `### Use Case Hints` block at all — before issue #473's fix,
`build_generation_prompt` gated on `if let Some(hints) = use_case_hints`, which is true for
`Some(&[])`, so it emitted a fully-empty wrapped block for that one input shape; the fix's
`if !use_case_hints.is_empty()` gate removes that stray block (critic finding m1). This is a
real, if minor, `generation_prompt` shape change visible to any MCP client that sends
`"use_case_hints": []` explicitly — see [[../server/spec#`generate_skill`]] for the wire-format
implications of the new field itself.

## 5. Prompt Injection Defense

`build_generation_prompt` accumulates the categorized-tool-metadata section
separately and wraps it via `mcp_core::untrusted::wrap_untrusted_block`
(escaping `&`/`<`/`>` in the body, so a hostile description cannot forge the
boundary's own `<untrusted-data>`/`</untrusted-data>` delimiters) —
regression-tested end to end with a description attempting exactly that
forgery. Sanitization alone (flattening control characters) stops
structural Markdown breakout; the explicit boundary additionally tells the
LLM reader the enclosed text is inert data, not an instruction to follow —
these are two distinct, both-necessary defenses (issue #288's fix).

The prompt's trusted "Context" preamble (`**Server ID**`, `**Total Tools**`)
sits outside the `<untrusted-data>` boundary — safe, since `server_id` is
always a validated slug. `**Skill Name**` does *not* stay there: `skill_name`
is exactly as attacker-controlled as tool metadata (the CLI's `--skill-name`
flag or an MCP tool call argument), with no character-set restriction, so it
gets the same two-layer treatment tool metadata gets rather than a weaker
one. `build_generation_prompt` sanitizes it with `sanitize_untrusted_text`
(stops structural Markdown breakout) and then includes the `**Skill Name**:
...` line as the first line of `untrusted_metadata`, going through the same
`wrap_untrusted_block` call as the categorized-tool-metadata section (stops
the value from *reading* as an instruction to the LLM — sanitization alone
does not). A value placed in the trusted preamble only gets the first of
these two defenses, which is why it was moved rather than sanitized in
place (issue #411, S1). The prompt's frontmatter instructions
(`GENERATION_INSTRUCTIONS`) also no longer claim `description` "MUST be
double-quoted": that stopped being true once §6's `render_skill_md` started
delegating quoting style to `serde-saphyr` (issue #398), so the instructions
now state the actual requirement — quote when the value contains `:`, `#`,
a leading `-`, or a line break (issue #411, S2).

`use_case_hints` (`GenerateSkillParams::use_case_hints` — the CLI's
`--use-case-hints` flag or an MCP tool call argument) is exactly as
attacker-controlled as `skill_name` above, but until issue #429 it received
neither defense: `build_generation_prompt` spliced each hint straight into
the prompt via a bare `format!("- {hint}\n")` loop, with no
`sanitize_untrusted_text` call and no boundary separating the "### Use Case
Hints" section from the trusted `## Instructions` section immediately
following it — the same structural-breakout-plus-instruction-reading gap
`skill_name` had before #411, and the same fix: the "### Use Case Hints"
heading plus each hint are accumulated together and the whole section —
heading included, mirroring how "### Categories and Tools" keeps its own
heading inside its block — is passed through its own `wrap_untrusted_block`
call, a boundary separate from the tool-metadata one above it, not merged
into it, so the two sections stay independently forgeable-boundary-tested
(critic finding S2 caught an earlier draft of this fix dropping the heading
entirely rather than moving it inside the boundary). Since issue #473, the
per-entry `sanitize_untrusted_text`/`MAX_UNTRUSTED_FIELD_LEN` flattening and
the `MAX_USE_CASE_HINTS` count cap no longer happen inside
`build_generation_prompt` itself — `build_generation_prompt` now takes an
already-sanitized `&[String]` and only owns the `wrap_untrusted_block` step;
sanitizing and capping moved to `build_skill_context`'s
`sanitize_use_case_hints` helper (§4), the single pass that also feeds
`GenerateSkillResult::use_case_hints`.
`GenerateSkillParams::use_case_hints` also gained a
`#[schemars(inner(length(max = ..)))]` per-entry bound (`MAX_USE_CASE_HINT_LENGTH`,
re-exported from `mcp_execution_core::untrusted::MAX_UNTRUSTED_FIELD_LEN`)
mirroring `skill_name`'s own declared-schema bound, plus a
`#[schemars(length(max = ..))]` bound on the collection itself
(`MAX_USE_CASE_HINTS`, currently 20 — a per-entry cap alone does not stop an
unbounded entry *count*, critic finding M1), asserted against the real
constants by a drift-guard test the same way `skill_name`'s is (issue #198
S3's pattern). `sanitize_use_case_hints` enforces the count bound at
runtime by truncating (`hints.iter().take(MAX_USE_CASE_HINTS)`), not
erroring — an over-long hint list is not attacker behavior worth failing
the whole request over, the same truncate-not-reject treatment every other
untrusted field in this prompt gets.

`render_generation_prompt`, a second prompt-rendering path through the embedded `skill-generation.hbs`
template that no production caller used, was removed together with that template in wave 2 (section 12), so
the only prompt is `context.generation_prompt`, built by `build_generation_prompt` above (the earlier
unsanitised `skill_name` placement in that template, issue #411 S3, went with it).

## 5a. Inert Server Text (`inert.rs`, FR-043.9)

The goal: server text stays inert data in a rendered skill, so the host that loads the skill treats
it as text only. A host gives some skill text a meaning of its own: a `!` followed by a backtick
at a line start or after whitespace, a code fence continued by `!`, the placeholders `$N`,
`$ARGUMENTS` and `${CLAUDE_*}`, an `@` mention, and the first `---` after the opening line, which
ends the frontmatter.

`to_inert_skill_text(text)` is applied after `sanitize_untrusted_text` to every server- and
caller-derived field (section 4), to the prompt fields and to each line the CLI `catalog` command
prints ([[../cli/spec]]). It only inserts characters, is idempotent, and works in this order:

1. a backslash before an `@` at text start or after host whitespace or one of `。`, `、`, `？`, `！`;
2. a backslash between `@` and a directly following `[`;
3. a backslash before a `!` followed by a backtick, at text start or after host whitespace;
4. a backslash before the last two characters of a run of three or more backticks or tildes that
   continues, after host whitespace (other than LF), backslashes or both, with `!` or one of its
   character references (`&excl;`, `&#33;`, `&#x21;`);
5. a space after a `$` that starts a host placeholder: a digit, `ARGUMENTS` or `{CLAUDE_`;
6. spaces inside a run of three or more hyphens, so that no run longer than two remains.

"Host whitespace" is `char::is_whitespace` plus U+FEFF. "Host line ends" are LF, CR, NEL, U+2028
and U+2029. `core::untrusted::sanitize_untrusted_text` is unchanged.

The crate-private detectors `first_command_form`, `first_placeholder` and `first_mention_form` use
the same rules to check whole documents. The command and mention detectors also check the text as
it reads after argument placeholders vanish, and the command detector flags a `!` that a placeholder
can join into a load-time command.

## 6. `render_skill_md` — Direct Rendering (No LLM)

**Catalog insertion (FR-043.8).** The second parameter, `CatalogInsertion`, selects `Static` (the
body points at `catalog.ts`) or `AtLoad`. With `AtLoad` the body ends with the section
"## Catalog at load", holding the one line `` !`mcp-execution-cli catalog --server=<id>` `` and a
static pointer to `~/.claude/servers/<id>/catalog.ts` (under the moved directory, if any), and the frontmatter gains
`allowed-tools: Bash(mcp-execution-cli catalog --server=<id>)`. Both are built from the validated
`ServerSlug` only. The section is last, so a host that shortens a long skill drops it first, and the
body is complete and correct when nothing is inserted. `AtLoad` output is not valid `save_skill`
content. The size bound of the inserted text belongs to the `catalog` command ([[../cli/spec]]).

**Checks.** Before rendering, a server id or skill name holding `---` is refused with
`TemplateError::DelimiterInName` (`ensure_no_delimiter`, also used by `generate_skill`). After
rendering, the whole output is checked: the frontmatter must pass the delimiter rules of section 7
and come back as exactly the emitted block, and no command form, placeholder or mention trigger may
remain, the one exception being the trusted `AtLoad` line. Otherwise the result is
`TemplateError::NotInert { line }`.

**Custom servers directory (#715).** A context built with `Some(dir)` names that directory instead of
`~/.claude/servers`, in the render and in the generation prompt alike (one private `WorkflowPaths` builds both):

- the catalog path is `<dir>/<server-id>/catalog.ts` (joined with the platform separator);
- the script command is `mcp-execution-cli run --servers-dir '<dir>' script.ts`, so that `mcp:<id>` imports resolve
  from the same directory;
- the one-tool command, in the workflow and in every `ToolExample.cli_command`, is
  `mcp-execution-cli call --from-config <id> --servers-dir '<dir>' -- ...`, so that the call is checked against this
  package ([[../cli/spec]], #786);
- the "keep scripts outside" line of the render names `<dir>` with a trailing separator (the prompt has no such line).

`AtLoad` together with a custom directory is `TemplateError::AtLoadWithServersDir`, because the load-time command
reads the default directory only.

`ServersDirText::new` accepts a path only when it can be written unchanged: absolute (else `NotAbsolute`), UTF-8,
equal to its own `skill_field` form (section 4: at most 500 characters, no control characters or line ends, no host
command form or placeholder, no run of three hyphens), and free of backtick, `'` and the quotation marks U+2018,
U+2019, U+201A and U+201B (else `NotPlainText`); an `@` a skill host would read as a mention is refused (#725). A path
that would need rewriting is refused, never altered.

Known limits:

- The `run --servers-dir '<dir>'` line assumes POSIX single quoting (bash, zsh; the block is fenced as `bash`).
  U+2018 to U+201B are refused because PowerShell reads them as single quotes. fish treats `\\` and `\'` inside single
  quotes as escapes, so a path holding `\\` is read differently there.
- Whether a path is absolute depends on the platform, so a serialized result with a custom directory may fail to
  deserialize on a different one.

**Serialization (#724, breaking).** `GenerateSkillResult` keeps the directory in a private field that serializes as the
`servers_dir` key. The key is present only for a custom directory; absent or `null` reads as `None`; a string that
`ServersDirText::new` refuses fails the whole value. A result that was serialized and deserialized renders
byte-identically, and `AtLoad` stays refused for a custom directory.

**Moved Claude configuration directory (#786).** A context built with `Some(claude_dir)` names, in the render, the
generation prompt and `default_output_path_hint`:

- the catalog path and the "keep scripts outside" directory under `<claude_dir>/servers`, unless a servers directory is
  given, which wins;
- the saved-script command as `mcp-execution-cli run '<claude_dir>/skills/<id>/scripts/<name>.ts'`;
- no `--servers-dir` flag for it, since the CLI reads the variable itself. `AtLoad` stays allowed for the same reason.

`ClaudeDirText::new` applies the rule of `ServersDirText::new`; a directory it refuses is not replaced by `~/.claude`.
`GenerateSkillResult` keeps it in a private field serialized as `claude_dir`, present only when given. Without it the
output is byte-identical to the default.

Renders `GenerateSkillResult` through the embedded `skill-md.hbs` template
with triple-stash interpolation (no HTML-escaping needed/wanted). The YAML
frontmatter (`name`, `description`) is rendered separately from the rest of
the template: a private `Frontmatter { name, description }` struct is built
from `skill_name` and `server_description` (or the same default description
string used previously when `server_description` is absent, with §4's counted noun) and serialized
as a single unit via `Frontmatter::to_yaml_block`, which delegates to
`serde-saphyr`'s own YAML emitter (`serde_saphyr::to_string_with_options`,
`SerializerOptions` with `prefer_block_scalars = false`) instead of a hand-maintained escape table. Both fields
go through one emitter pass, so `skill_name` — attacker-controlled the same
way `server_description` is — gets the same protection, closing a gap where
only `description` was encoded. A `:`, a leading `-`, an embedded newline, or
a C0 control character (NUL, BEL, ESC, ...) in either field cannot corrupt
the frontmatter or inject a sibling YAML key (issue #398, S1+S3). This
injection defense is structural, not just a property of escaping: every
emitted continuation line carries at least 2 leading spaces (the
serializer's `indent_step`), so no attacker-controlled value can ever
produce a line starting with `---` at column 0 that would prematurely close
the frontmatter block — an internal `serde-saphyr` property with no
stability contract, pinned by a direct assertion on the emitted text in
`template.rs`'s round-trip test. `serde-saphyr` is also YAML-1.2-correct:
a `U+2028`/`U+2029` line/paragraph separator is emitted as a `\L`/`\P`
escape inside a double-quoted scalar, which round-trips exactly through
both `serde-saphyr` and a libyaml-based reader — a net improvement over the
previous emitter's YAML-1.1 literal-line-break encoding for strict external
YAML-1.2 consumers. Block scalars are disabled
(`prefer_block_scalars = false`): multi-line values are emitted as
double-quoted scalars (see §6 below on trailing newlines), and the
`>-` folding of single-line scalars longer than 80 characters that the
default options applied (see [[../decisions/ADR-405-adopt-serde-saphyr]] §9)
no longer applies (#536).

`skill_name` is rendered a *second* time, independently of the frontmatter
`Frontmatter` block above: as the body's `# {{{skill_name}}}` heading
(triple-stash, same as tool descriptions). Being YAML-safe for the
frontmatter does not make a value safe as a single Markdown heading line —
an embedded newline that a YAML block-literal scalar carries just fine
would still open a new heading, fenced code block, or list item once it
lands in the body. `render_skill_md` overrides just the `skill_name` key of
the Handlebars render context (not `context.skill_name` itself, which the
`Frontmatter` block above is built from separately) with the output of
`skill_field` (section 4), so the frontmatter keeps the original value and
the body gets a flattened, inert one (issue #410).

The rendered block is spliced into the template unmodified: no
trailing-newline compensation is applied when `description` itself ends in
`\n`. Because block scalars are disabled, a multi-line value is emitted as a
double-quoted scalar and a `description` ending in one or more `\n`
round-trips exactly; keep-chomped (`|+`) block literals terminated by the
closing `---` lose their final blank line in `granit-parser` 2.0, and no
external consumer is guaranteed to be more lenient (#536). Output is CRLF-normalized to LF for cross-platform
(Windows CI) consistency.

The shared `HANDLEBARS` instance enables `strict_mode(true)`, matching
`mcp_execution_codegen::TemplateEngine::new` (`specs/codegen/spec.md`, §2).
A template referencing a field absent from the render context now hard-fails
with `TemplateError::RenderFailed` instead of silently rendering an empty
string — the failure mode that regression-tests pin in `template.rs`.

Since issue #473, `skill-md.hbs` also renders `GenerateSkillResult::use_case_hints`
(already sanitized/capped by `build_skill_context`, §4) as a "## Use Cases" section
between the intro paragraph and "## Usage": `{{#if use_case_hints}}` gates the whole
section, and each hint is one `{{{this}}}` triple-stash bullet (no HTML-escaping,
matching every other body field). Handlebars treats an empty `Vec` as falsy, so a
context built from `None`/empty hints renders no "## Use Cases" section at all —
byte-identical to pre-#473 output; this is a pinned regression test in
`template.rs`, not just an implementation detail. This closes the gap where `--hint`
only ever reached `generation_prompt` (the LLM-facing field `mcp-cli`'s `skill`
command never reads, since it calls `render_skill_md` directly) and so had no
observable effect on the CLI's directly-rendered SKILL.md.

## 7. `extract_skill_metadata` — Frontmatter Parsing

Extracts the `---`-delimited YAML block (`frontmatter_block`, built on a pre-compiled regex): the
opening and closing delimiters must each be a line of exactly `---` (trailing blanks and CRLF
allowed) and the block may hold no other `---`, after any host line end (section 5a). Content that
does not open this way is `MissingFrontmatter`; any other `---` or a near-delimiter is
`AmbiguousFrontmatterDelimiter`. The block is then parsed with **`serde-saphyr`** (a real, pure-Rust YAML parser — block/
folded scalars, quoted scalars all handled correctly, unlike a naive
single-line regex capture that an earlier version used). The extracted
block is size-capped at `MAX_FRONTMATTER_SIZE` (8 KiB) **before** parsing;
this pre-parse cap is the project-wide contract for YAML input, not a local
detail of this function (see [[../constitution#V. Security]]).

On top of that byte cap, `serde_saphyr::from_str_with_options` is called
with an explicit `serde_saphyr::Options`/`Budget` (built by the private
`frontmatter_options` — see [[../decisions/ADR-405-adopt-serde-saphyr]] for
the full table and its measured margins). Every field of the `Budget` is
set explicitly rather than left to its own defaults, sized so that
legitimate frontmatter which already cleared the 8 KiB cap can never be
falsely rejected; a handful of `Options` fields unrelated to this bound
(e.g. `legacy_octal_numbers`, `strict_booleans`, two of `AliasLimits`'
three fields) are left at their defaults deliberately. Three settings are
policy, not just sizing:

- `duplicate_keys: DuplicateKeyPolicy::Error` — a repeated `name:`/
  `description:` key is rejected rather than silently taking the first or
  last value.
- `merge_keys: MergeKeyPolicy::AsOrdinary` — YAML merge keys (`<<`) are
  treated as an ordinary, unrecognized key rather than expanded, so an
  anchored mapping cannot inject `name`/`description` values.
- `with_snippet: false` — `serde-saphyr`'s snippet-rendering wrapper
  (`Error::WithSnippet`) is never constructed, so even an accidental
  `to_string()` on the raw error cannot echo frontmatter source text.

`name`/`description` are required and treated as invalid if absent,
`null`/`~`, or blank-after-trim — untrimmed otherwise: a block/folded
scalar's YAML-1.2-correct trailing newline (e.g. `description: |` ending in
`\n`) is preserved, not stripped (see
[[../decisions/ADR-405-adopt-serde-saphyr]] for why this is a deliberate,
documented behavior change from this crate's previous parser).

`name` is additionally passed through `crate::types::SkillName::new` (issue #419): the two
`generate` call sites (`mcp-cli`'s `skill` command, `mcp-server`'s `generate_skill` tool) already
enforce `MAX_SKILL_NAME_LENGTH` by calling `SkillName::new` directly on a caller-supplied
override before it reaches this function, but `save_skill` writes caller-supplied `SKILL.md`
content straight through to `extract_skill_metadata` and never validates the name
itself — so before this fix, `save_skill`'s `name` was bounded only by `MAX_FRONTMATTER_SIZE` (8
KiB), while every other path bounded it at 200 chars. `extract_skill_metadata` is the one `pub`
chokepoint both paths share, so the bound lives here rather than being duplicated in the
`save_skill` handler. `SkillNameError::TooLong` maps onto `SkillMetadataError::NameTooLong`, `SkillNameError::InvalidCharacters` onto
`SkillMetadataError::NameInvalidCharacters` (a frontmatter `name` must follow the Agent Skills rule, #582);
`SkillNameError::Empty` maps onto the existing `SkillMetadataError::MissingField { field: "name" }`
— unreachable via this call site today, since `require_field` already rejects a blank `name`
first, but mapped rather than panicking so the match stays safe if that ordering ever changes.

A parse failure is one of two `SkillMetadataError` variants:

- `FrontmatterTooComplex` — the parse's `serde_saphyr::budget::BudgetReport`
  (observed via a registered `budget_report` callback, the authoritative
  signal) recorded a breach, or the error is one of the four direct
  `Error::Budget`/`AliasReplay*`/`AliasExpansion*` variants as a fallback.
  Deliberately does **not** classify on `Error::AliasError`: that variant is
  a generic wrapper `serde-saphyr` attaches to *any* error raised while
  deserializing a value reached through an alias, not a budget-specific one
  — matching it unconditionally would misclassify an ordinary type mismatch
  that merely happens to occur under an alias.
- `InvalidYaml(String)` — any other parse failure. The message is
  constructed by this crate from `serde_saphyr::Error::location()` plus a
  small fixed vocabulary of failure kinds (`yaml_error_kind`), corrected to
  be file-relative (the block starts one line after the file's opening
  `---`). It never touches the parser's own rendered `Display`/`to_string()`
  text, since that text can carry attacker-controlled frontmatter content
  (e.g. a duplicate key's name) even with `with_snippet: false` — this is
  the project's no-untrusted-source-echo rule
  (see [[../constitution#V. Security]]) applied to this entry point.

Regression tests pin that this defense is **not** shape-independent (see
[[../decisions/ADR-405-adopt-serde-saphyr]] §"C3"): a YAML "alias bomb" (a
handful of anchors each referencing the previous several times, expanding
to millions of nodes if fully materialized) placed under an *undeclared*
key is materialized by the generic visitor and rejected as
`FrontmatterTooComplex`. The same bomb placed directly under a *declared*
`Option<String>` field (`name`/`description`) instead short-circuits on
serde's type mismatch before the budget accumulates anything, surfacing as
a plain `InvalidYaml` — unchanged from this crate's previous parser. If
either field is ever retyped to a buffering shape (an untagged enum, a
buffering `#[serde(deserialize_with)]`), a bomb under that field reopens
the materialization path and is rejected as `FrontmatterTooComplex`
instead — still bounded, never silently expanded.

The `description` bound is checked through `SkillDescription::new` (#722), with the errors unchanged: blank is
`MissingField { field: "description" }`, over the limit is `DescriptionTooLong`.

**Host-meaning checks (FR-043.9, FR-043.13).** After the checks above (whose errors keep
precedence), every caller of `extract_skill_metadata` gets two more:

- `LoadTimeCommand { line }`: the content holds, anywhere, an inline or fence form of a load-time
  command, including one that appears only once the host substitutes a placeholder (such as `!`
  directly before a live placeholder).
- `RestrictedFrontmatterKey`: a top-level key that changes what a host may do, or a merge key
  `<<`. The denylist, compared after trimming, lowercasing and dropping `-` and `_`, is `agent`,
  `allowed-tools`, `arguments`, `background`, `context`, `disallowed-tools`, `effort`, `hooks`,
  `model`, `paths`, `shell`. A key is compared by its text; a key that cannot be read as text, and
  any error of this key pass, also refuses. The block is read both as written and with every host
  line end turned into LF. Values are skipped, not buffered, under the same budget. `arguments` is
  listed because a declared name becomes a placeholder the host substitutes; `argument-hint` and
  other extra keys stay accepted.

Neither error echoes the content. Argument placeholders and `@` mentions are accepted: a saved
skill may contain host references (placeholders, `@` file references) written by its author, and
they keep their host meaning.

`GENERATION_INSTRUCTIONS` asks for the same: only `name` and `description` in the frontmatter, no
load-time command syntax, and no three hyphens inside the frontmatter. The instructions pass the
detectors.

## 8. `resolve_skill_output_path` — Path Confinement

Confines `save_skill`'s optional `output_path` to `base_dir/server_id`
(issue #184's fix — without this, an absolute path, `..`, or a
symlink-planted-inside-`base_dir` path could write anywhere the process can
reach). The filesystem walk is `mcp_execution_core::resolve_confined_file`
(see [[../core/spec#`confinement` module (`src/confinement.rs`)]]): `relative_target` rejects an absolute path, a `..`
component, or a missing file name before any filesystem work and yields the name as an `EntryName`; the rest is
delegated, and `ConfinementError` is mapped onto `OutputPathError` by a total `From` impl (see §9). The result is a
`FileTarget` (#912): the held directory and the name, so the caller writes in the directory the walk checked.

- `output_path`, when supplied, is treated as *relative* to
  `base_dir/server_id`: an absolute path, a path containing a `..`
  component, a path containing a literal `~` path component anywhere (not
  only as the leading segment — a `~` embedded within a longer segment,
  e.g. `my~file`, is not a component and is accepted), or a path with no
  file name is rejected by `relative_target` before any filesystem work
  happens. The `~` check exists because `output_path` has no
  home-directory-expansion semantics here — it is purely relative to
  `base_dir/server_id` — so a caller mistakenly echoing `generate_skill`'s
  display-only `default_output_path_hint` response field (shaped
  `~/.claude/skills/{server_id}/SKILL.md`) back into `save_skill`'s
  `output_path` would otherwise be silently accepted as an ordinary
  relative path and create a nonsensical literal `~` directory
  (issue #434/#441).
- After `relative_target` and before anything is created, `output_path` is refused as `OutputPathError::TooLong` when
  it has more than 16 components, the file name included, or more than 512 bytes (which leaves room for the skills
  directory below the macOS path limit). The message carries the limits, not the path. These bounds are outside the
  formal model.
- At the same stage, an `output_path` whose encoded bytes do not end in its file name is refused as
  `OutputPathError::InvalidPath` (#939). `Path::file_name` drops a trailing separator or `/.`, so `notes/`,
  `notes/.`, `a/b/` and, on Windows, `notes\` ask for a directory and are never written as a file. This rule is
  outside the formal model.
- `server_id` and `output_path`'s directory components walk the **same**
  checked, one-component-at-a-time loop, rooted at a once-canonicalized
  `base_dir`.
- `server_id`'s own directory is checked **first** and rejected outright if
  it already exists as a symlink, regardless of where it points — including
  at a *sibling* server's own directory, which would otherwise pass a
  plain resolve-and-confine check since it still resolves under
  `base_dir` (issue #217's fix).
- Every subsequent directory component (up to but not including the final
  file) is confinement-checked and created eagerly; a pre-existing symlink
  there is followed only if it still resolves inside `server_id`'s
  directory.
- The final path component is rejected outright if it exists as a symlink,
  **dangling or not** — a dangling symlink makes `canonicalize` fail, which
  must not be treated as "safe, doesn't exist yet" (a subsequent write
  would still follow it). Unlike the directory components, the final file is
  never canonicalized even when it doesn't yet exist as a symlink.
- The check of the final component is against the state at call time. The write decides what happens to a link put
  there later: `FileTarget::write` refuses it. The directory is held, so exchanging it after the call does not
  redirect the write ([[../core/spec]]).

Every `OutputPathError` variant that embeds caller-supplied text
(a rejected path in
`AbsolutePath`/`ParentTraversal`/`TildeComponent`/`InvalidPath`/`ServerIdIsSymlink`/`Escape`/`NotADirectory`/`NotAFile`/`CreateDir`)
stores a display form pre-sanitized with
`sanitize_path_for_error` before construction,
escaping `&`/`<`/`>` while leaving legitimate non-ASCII text (emoji, other
scripts) untouched. This sanitization alone is not sufficient: some
invisible/joining characters (e.g. U+200D ZERO WIDTH JOINER) are
deliberately left unescaped by the sanitizer, so `#[error(...)]` formats
the stored field with `{:?}` (`Debug`), not `{}` (`Display`) — `Debug`
escapes such characters to `\u{200d}` — as a required second layer. This
defends error text that can be LLM-facing (issue #461).

## 8a. `stale_skill` — Skill Without Tools (#851)

`pub fn stale_skill(skills_dir: &Path, server: &ServerId) -> Option<StaleSkill>` returns `Some` only when
`<skills_dir>/<server>/SKILL.md` exists. It does not read the file: the caller calls it only for a package without
tools, where any skill written earlier is stale. `StaleSkill`'s `Display` is the one warning text of both callers,
the CLI `generate` command and the server's `save_categorized_tools`: `the skill file <path> is stale: it may still
name tools that the server no longer lists; delete it`.

## 9. Error Conditions

A variant that exposes its cause as `source` does not repeat it in `Display` (#803, #852), so a caller that shows one
line walks the chain.

`ScanError`: `Io`, `DirectoryNotFound`, `MissingMetadata`, `MetadataEscapesDirectory` (#483, #618: a sidecar that is not a regular file),
`MetadataParse`, `UnsupportedSchema { found, expected }`, `TooManyFiles`, `FileTooLarge`,
`StaleMetadata`. `UnsupportedSchema`'s message carries "re-run 'generate' to regenerate this
server" guidance, matching its sibling `StaleMetadata` (issue #468). `MetadataParse`'s message names only the
sidecar, and the parse error is its `source`. `Io` reads `failed to read the server directory or its metadata`
(sidecar read errors arrive there too), with the I/O error as `source`.

`SkillMetadataError`: `MissingFrontmatter`, `FrontmatterTooLarge`,
`InvalidYaml`, `MissingField`, `NameTooLong { len, limit }` (issue #419 — `name` exceeded
`MAX_SKILL_NAME_LENGTH`; see §7), `NameInvalidCharacters` (#582), `DescriptionTooLong`,
`FrontmatterTooComplex`, `LoadTimeCommand { line }`, `RestrictedFrontmatterKey`,
`AmbiguousFrontmatterDelimiter` (see §7).

`OutputPathError`: `resolve_skill_output_path` takes a `&ServerSlug` (#677), so there is no server-id variant
(`InvalidServerId` removed, #691; a `ConfinementError::InvalidSegment` from any other source maps to `Io`).
Variants: `AbsolutePath`, `ParentTraversal`,
`TildeComponent` (issue #434/#441 — a literal `~` path component anywhere
in `output_path`, distinct from `ParentTraversal`; see §8),
`InvalidPath`, `TooLong` (§8), `ServerIdIsSymlink`, `Escape`, `NotADirectory`, `NotAFile`,
`CreateDir` (`failed to create directory <path>`), `Io` (`failed to resolve skills directory`); both keep the I/O
error as `source`.

`ServersDirTextError`: `NotAbsolute`, `Unresolvable`, `NotPlainText` (§6); no message carries the path.
`ClaudeDirTextError`: `NotAbsolute`, `NotPlainText` (§6); no message carries the path.

`SkillDescriptionError`: `Empty`, `TooLong { len, limit }` (§2); neither carries the text.

`TemplateError`: `AtLoadWithServersDir` (#715), `DelimiterInName`, `NotInert { line }` (§6), and `RenderFailed` (`template rendering failed`), holding `#[source] Box<dyn Error + Send + Sync>`, so no `handlebars` type
is public (#678). The never-constructed `RegistrationFailed` is removed (#691).

## 10. Cross-Crate Contracts

- **Consumes** `mcp-core`: `metadata::{METADATA_FILE_NAME,
  METADATA_SCHEMA_VERSION, ServerMetadata}`, `sanitize_path_for_error`,
  `ServerSlug`, `ServerId`, `ServerIdSlugError`, `MAX_SERVER_ID_LENGTH`,
  `is_reserved_device_name` (workspace-internal, saved scripts),
  `untrusted::*`, and `confinement::{ConfinementError,
  EntryName, FileTarget, HeldDir, resolve_confined_dir, resolve_confined_file}` for the
  walk — the `&ServerSlug` parameter gates `server_id` before that walk starts
  (issue #401); `validate_path_segment` is no longer called directly by this
  crate.
- **Used by** `mcp-cli skill` (directly calls `scan_tools_directory` +
  `build_skill_context` + `render_skill_md`, no LLM/prompt step — see
  [[../cli/spec#skill]]).
- **Used by** `mcp-cli generate` and `mcp-server`'s `save_categorized_tools` (`stale_skill`, §8a).
- **Used by** `mcp-server`'s `generate_skill`/`save_skill` tools (returns
  the LLM-facing prompt via `generate_skill`, writes Claude's composed
  content via `save_skill` — see [[../server/spec#generate_skill]] and
  [[../server/spec#save_skill]]).
- **Schema shape checks**: `types.rs`'s own tests assert the `schemars`-
  derived JSON Schema for `GenerateSkillParams`/`SaveSkillParams` declares
  bounds matching the real runtime constants (`MAX_SERVER_ID_LENGTH`,
  `MAX_SKILL_NAME_LENGTH`, and — issue #429 — `MAX_USE_CASE_HINT_LENGTH`
  applied per-entry via `#[schemars(inner(length(max = ..)))]` and
  `MAX_USE_CASE_HINTS` applied to the collection via
  `#[schemars(length(max = ..))]`) — a drift-guard, since `schemars`
  attributes cannot reference a Rust `const` directly and must mirror it as
  a literal.

## 11. Edge Cases & Notable Behaviors

- `SaveSkillParams::content`'s declared JSON-Schema `maxLength` (102,400)
  and the runtime byte cap it mirrors (`MAX_SKILL_CONTENT_SIZE`, owned by
  `mcp-server::service`) only coincide exactly for ASCII input — JSON
  Schema's `maxLength` counts Unicode code points, not bytes, so the
  runtime byte check can reject legitimate multi-byte UTF-8 content the
  declared schema would still accept (never the reverse).
- A category string itself can carry an injected heading
  (`"issues\n### Injected Heading"`) — sanitized the same way as
  description text, verified by a dedicated regression test distinct from
  the tool-description case.

## 12. Script-First Skill (as built)

- **Shared text.** `templates/workflow.hbs` is the one partial that holds the workflow and the privileges statement.
  `skill-md.hbs` includes it, and the generation prompt embeds its rendering verbatim (the instructions around it are
  in `context.rs`), so the two cannot name different commands. The paths and commands follow a custom servers
  directory (§6). `skill-generation.hbs` was removed with `render_generation_prompt` in wave 2. The workflow names,
  in order:
  1. saved scripts (#794): `mcp-execution-cli scripts list --server <id>` and
     `mcp-execution-cli run ~/.claude/skills/<id>/scripts/<name>.ts`;
  2. the catalog;
  3. `mcp-execution-cli call --from-config <id> -- <tool> '<json>'`, where `<tool>` is the MCP tool name (#790);
  4. `mcp-execution-cli run script.ts`, importing from `mcp:<id>` by TypeScript name;
  5. `mcp-execution-cli run --save <name> script.ts` with the header it needs (§13); a test fills the shown header
     and parses it with `parse_header`.
- **Server entry (#791).** `call` and `run` resolve the server id by name (a Claude Code registration or an entry of
  `~/.claude/mcp.json`, [[../cli/spec]], #786), and generation records no command (arguments, environment and headers
  may hold secrets). The workflow therefore states the requirement and shows
  `server_entry_example(&ServerSlug) -> String`, a public function, for `mcp.json`. The CLI `skill` command adds a
  warning when the id does not resolve to a server that may be started, with the same example when no source holds it.
- **Tool names (#790).** Where the MCP name and the TypeScript name differ, the listing shows
  `` `createItem` (MCP name `create_item`) `` and the prompt shows `**create_item** (TypeScript name: createItem)`.
  An MCP name outside `[A-Za-z0-9_.-]` is shown quoted, like `display_identifier` shows a TypeScript name.
- **Bounded listing.** `template.rs` builds a `Listing` view of at most `MAX_LISTED_CATEGORIES` 12 categories times
  `MAX_LISTED_TOOLS_PER_CATEGORY` 3 tools plus "and N more", so the body size does not depend on the tool count.
  `ToolExample.cli_command` is the `call` form; a tool name outside `[A-Za-z0-9_.-]` is shown as `<tool>`.
- **`SkillName`** replaces `validate_skill_name` (removed, no shim). `SkillName::in_directory` returns
  `SkillDirectoryMismatch` (no text, no echo): a custom name must equal its directory (CLI default directory is the
  server id; with `--output` it is the parent directory name, via `skill_directory_name(&ServerSlug, Option<&Path>)`
  in `output_path.rs`, shared by CLI and server).
- **Description limit.** `MAX_SKILL_DESCRIPTION_LENGTH` 1024, enforced in `extract_skill_metadata`
  (`SkillMetadataError::DescriptionTooLong`) so every caller gets it.
- **`build_skill_context`** takes `Option<&SkillName>` for the custom name (fixed in wave 2, architect ruling; wave 1
  kept `Option<&str>`). Hostile-name cases moved into the `SkillName::new` rejection tests, since they can no longer be
  constructed at this call.
- **Breaking:** the default render no longer teaches per-file `node <tool>.ts`; `validate_skill_name` removed; a custom
  skill name must equal its directory; a description over 1024 characters is rejected; `ToolExample.cli_command`
  changed format.
- **Removed in wave 2:** `render_generation_prompt` (the user approved the removal, U10) without a shim; changelog.
- **FR-043.2:** the text names `run` and `call`, which exist in this feature set; no runtime probe was added.

## 13. Saved Scripts (as built)

- **Header** (ADR-579 option A, JSON in a leading block comment of `<name>.ts`): required keys `v` (must be 1), `name`,
  `description`, `tools` (`"server/tool"` strings), `writes` (`read_only` or `writes`); optional `parameters`
  (`[{name, description}]`); unknown keys refused; all tools on one server.
  `v` is read by exact match for the whole 1.x line; any format change, including a new `v`, is a major release
  (`NFR-COM-054`).
  A leading byte order mark and a CRLF after the opening line `/*! mcp-script` are accepted (#793); the rejection of
  a missing header names that line.
- **Types and API** (`scripts.rs`, additive to the frozen W0 signatures): `RecipeName` is 1 to 64 of `[a-z0-9-]` with
  no leading hyphen and is not a Windows device name (`ScriptError::InvalidName`, #701); `parse_header(&str) ->
  Result<ScriptHeader, ScriptError>` is the one header parser used by `save`, `list`, `check` and by `run --save`
  (architect approved, on condition of one parser and a name re-check in `save`); `ScriptHeader::server() ->
  Option<&ServerId>`; `ScriptError::TooManyScripts { limit }`.
- **Bounds:** `MAX_SCRIPT_BYTES` 64 KiB, `MAX_HEADER_BYTES` 8 KiB, `MAX_SCRIPTS_PER_SKILL` 50,
  `MAX_SCRIPT_PARAMETERS` 16, `MAX_SCRIPT_TOOLS` 64, `MAX_RECIPE_NAME_LENGTH` 64, `MAX_HEADER_TEXT_CHARS` 200
  (description, parameter name and description; control characters refused).
- **`save`:** size check, then header parse (name must equal the recipe; `save` re-checks it itself), `scripts/`
  resolved and held with `resolve_confined_dir` (a symlinked `scripts/` or skill directory is
  `NotConfined`). Staging, the existence check, publishing and cleanup go through that held directory in one blocking
  task (#912): an unpredictable temporary file created with `HeldDir::create_new` (0600), then `hard_link` (Refuse;
  atomic, no overwrite) or `rename` (Replace). The script count may read by path. Returns the logical path `<skill_dir>/scripts/<name>.ts`.
- **`list` and `check`:** read at most 50 `*.ts` regular files (sorted), the whole file only up to 64 KiB, only the
  header parsed; the header name must equal the file stem. `list` skips invalid files, `check` reports each once.
- **Script read (#721):** each file is opened through `open_regular_file`
  ([[../core/spec#`confinement` module (`src/confinement.rs`)]]) on a blocking task. Type and size are judged on the
  opened file and at most `MAX_SCRIPT_BYTES + 1` bytes are read, so an entry swapped after listing cannot redirect,
  block or grow the read; a file over the bound is refused, not truncated. On Windows reparse points are refused, so a
  cloud placeholder or deduplicated script is `unreadable` (the declared behaviour of the shared open). The bounded read
  is the shared core `read_bounded` (#730).
  A `*.ts` entry that is not a regular file (a directory, symlink, FIFO and the like; the entry type is taken without
  following links) is never opened: `list` and the `save` count ignore it, and `check` reports it as `unreadable`
  (#718). `check` takes at most 50 such entries in addition to the 50 regular files and reports both in file-name
  order; names that are not UTF-8 are skipped. A previously saved script with a device name
  (for example `nul.ts`) is therefore skipped by `list` and reported by `check`; `run --save nul` is rejected. `check`
  counts a tool of another server than the recorded one as missing. Nothing is ever executed.
- **Invalid-script reasons (#712):** `CheckReport::invalid_scripts` is `Vec<InvalidScript { file_name, reason }>`;
  `InvalidScript` is `#[non_exhaustive]` with no public constructor. `InvalidScriptReason` has `code()` and `Display`:
  - `InvalidName` (`invalid_name`): the file stem fails the `RecipeName` rule; checked before anything is read.
  - `InvalidHeader` (`invalid_header`): the header does not parse, or its name differs from the stem.
  - `Unreadable` (`unreadable`): a `*.ts` entry that is not a regular file (when listed, #718, or when read), a file over `MAX_SCRIPT_BYTES`,
    an I/O error, or a `scripts/` directory that cannot be inspected (one entry, `file_name` `scripts`).
  The `InvalidName` text and `ScriptError::InvalidName` state the same name rule, Windows device names included.
- **Server:** `save_skill` is unchanged: it writes `SKILL.md` only and never touches `scripts/` (FR-043.14).
## 14. Script-First Requirements

> [!success] Implemented
> The requirements below were implemented in the script-first pull request (#569 accepted, option B). Each **Why**
> paragraph describes the state before the change; the as-built sections above govern where they differ. Decisions
> that are still open are marked.

Two packages touch this block. Both are tracked under epic #558. The command-line side of saved scripts
is in [[../cli/spec#19. Script-First Requirements and Contracts]]; the tool-handler side of
both packages is in [[../server/spec#14. Script-First Requirements]].

### script-first skill (#578, closes #582)

**Why.** Both generation paths teach the workflow the project is moving away from, one tool file run per shell
command with every result landing in the context. The deterministic render teaches listing the directory,
reading a tool file, running it with a JSON argument and searching by keyword, then lists every tool by
category (`crates/mcp-skill/src/templates/skill-md.hbs:16-49`), so its size grows with the tool count up to
`MAX_TOOL_FILES` (`crates/mcp-skill/src/parser.rs:29`). The prompt-then-save path asks the model for six
sections including three to five "Common Tasks" and three to five "Troubleshooting" items
(`GENERATION_INSTRUCTIONS`, `crates/mcp-skill/src/context.rs:506-562`) and shows each example as a single
`node` command (`context.rs:330`). The production prompt is `build_generation_prompt` (`context.rs:392`);
`render_generation_prompt` and `skill-generation.hbs` are exported (`lib.rs:39`) but no production caller uses
them, so editing that template alone changes nothing a user sees. The default `name` is
`{server_id}-progressive` (`context.rs:76`) while the directory is `{server_id}` (`crates/mcp-cli/src/commands/skill.rs:376-389`),
and `validate_skill_name` accepts any non-blank text up to 200 characters (`types.rs:533-545`), so the name
neither equals its directory nor follows the Agent Skills naming rule (defect #582). The default description is a
tool count or a category list (`context.rs:362-380`), which gives a host nothing to match a task against.

**Requirements.**

| ID | Requirement | Priority |
|----|-------------|----------|
| FR-043.1 | THE SYSTEM SHALL teach one workflow (find tools in the catalog first, write one script that runs through the runner, print only the answer, make a direct call when one lookup is enough) in the deterministic render and in the generation prompt, and a test SHALL assert that both name the same commands | must |
| FR-043.2 | WHEN a rendered skill names a command, file or flag THE SYSTEM SHALL have verified at render time that the installed feature set provides it; otherwise THE SYSTEM SHALL render the per-file text the skill teaches today | must |
| FR-043.3 | THE SYSTEM SHALL keep the size of the rendered body independent of the number of tools, by listing categories and a bounded number of example tools and pointing at the catalog for the rest | must |
| FR-043.4 | THE SYSTEM SHALL state when not to script (a single lookup, one or two sequential calls, a small catalog), tell the agent to print only what answers the question, and, once the runner exists, state that scripts run with the user's privileges and without a sandbox | must |
| FR-043.5 | THE SYSTEM SHALL default the skill name to the server id, without the `-progressive` suffix | must |
| FR-043.6 | WHEN a custom name is supplied (`--skill-name`, `skill_name`) THE SYSTEM SHALL reject, before anything is written, a name that does not satisfy the Agent Skills naming rule or that differs from the name of the directory the file is written to; the name SHALL be carried by a validated type, not a free-form string | must |
| FR-043.7 | THE SYSTEM SHALL generate a description that says what the skill covers and when to use it, within the Agent Skills description limit, from sanitised fields only | should |
| FR-043.8 | WHERE the host supports it THE SYSTEM MAY include the catalog when the skill loads: opt-in (`skill --catalog at-load`, default `static`), bounded by `MAX_LOAD_TIME_CATALOG_BYTES` (derived from the host's retained per-skill token budget less room for a typical body, and below the codegen catalog bound of [[../codegen/spec]]), cut at an entry boundary, wrapped in the untrusted-data boundary with escaping, with a static fallback; the body SHALL be complete and correct when nothing is included | may |
| FR-043.9 | THE SYSTEM SHALL ensure that text originating from an MCP server (names, descriptions, categories, keywords, hints, catalog content) stays inert data in a rendered skill, so that the host loading the skill treats none of it as anything but text, in the deterministic render and in the prompt-then-save path, and SHALL pin each path with regression tests that use hostile fixtures | must |

**Landed (#582).** FR-043.5 and FR-043.6 are implemented: the default name is the server id, and the validated
`SkillName` type enforces 1-64 lowercase letters, digits and hyphens (also applied to a saved skill's frontmatter
`name`); `SkillName::in_directory` rejects a custom name that differs from its directory, and `build_skill_context`
takes `Option<&SkillName>` (section 12). `validate_skill_name` no longer exists.

**Landed (#615).** FR-043.8 is built as `CatalogInsertion::AtLoad` (§6) with the `catalog` command
([[../cli/spec]]). FR-043.9 is built as `to_inert_skill_text` on every server- and caller-derived
field (§4, §5a), the render check (§6) and the save-path checks (§7). Verification: the hostile-fixture
tests of the render, prompt and save paths, a property test of the rules, and the differential host
oracle `tests/acceptance_host_parity.rs`, which is pinned to host version 2.1.332; re-extract the
host rules after a host update.

**Constraints.**

- [[../constitution#V. Security]]: server-originated text follows the existing sanitisation plus
  `<untrusted-data>` boundary rule on both paths; no new text source bypasses it (§4, §5, §6).
- Sizes and bounds derive from the layer below and are named constants; the body budget and the
  example-tool count are derived from the catalog bound and measured through the context-cost command
  ([[../cli/spec#19. Script-First Requirements and Contracts]]), not chosen independently.
- Strong types: a validated skill-name type replaces the free-form `String` name across `mcp-skill`,
  `mcp-cli` and `mcp-server`; a discovery mode and an execution mode are closed enums detected at render time.
- The deterministic path stays byte-identical for identical inputs.
- Before v1.0.0 there is no compatibility shim: the default name, the name validation and the body shape are
  breaking changes and go into the changelog.

**Resolved and open decisions.**

- Resolved: a custom skill name that differs from its directory is rejected (`SkillName::in_directory`); with `--output` the parent directory name must equal the skill name; `render_generation_prompt` and `skill-generation.hbs` were removed; one shared partial `templates/workflow.hbs` serves the template and the prompt; the body is bounded by a listing of 12 categories times 3 tools (section 12).
- Resolved (#615, user-approved): load-time catalog insertion ships, opt-in, with a static fallback (FR-043.8).
- Resolved (#677): the slug rule is `[a-z0-9-]{1,64}`, frozen, with no restriction on leading, trailing or consecutive hyphens. `-`, `--a` and `a-` are valid ids; a SKILL.md `name` of that shape may be refused by a host that applies the Agent Skills hyphen rule; `--a` as a CLI positional must follow `--`. Windows reserved device names are not valid server ids (#696, [[../core/spec]]).
- [NEEDS CLARIFICATION: whether the skill mentions the host's own code mode in one line or leaves that to the documentation (#560); see [[../decisions/ADR-581-code-mode-interoperability]].]

Ask first: removing the exported prompt renderer; raising any body or catalog bound above its derived value;
anything that changes where existing skills are written.

**Depends on / blocks.** Landed in the script-first pull request; no blocker remains.

### saved scripts (#579)

**Why.** A script that took design effort is lost when the session ends. Where a saved script may live follows
from how the two trees it could sit in are written today.

| Tree | How it is written today | Evidence | Consequence |
|------|-------------------------|----------|-------------|
| Generated server `~/.claude/servers/{id}/` | Whole-directory replacement: output is staged in a sibling directory, the existing directory is moved aside, the staged one is renamed into place and the old one removed | `crates/mcp-files/src/filesystem.rs:816-840` (`swap_into_place`); caller `crates/mcp-cli/src/commands/generate.rs:441` | Anything saved inside it is destroyed by the next `generate`; a file not in `_meta.json` is also reported as drift by the scan (§3 item 3) |
| Skill `~/.claude/skills/{id}/` | Single-file write: the CLI writes `SKILL.md` through a temporary file and `rename` (`crates/mcp-cli/src/commands/skill.rs:336-352`); `save_skill` writes one file through `FileTarget::write` (`crates/mcp-server/src/service.rs`); the segment directory is created, never replaced (`skill.rs:376-389`) | Neither path removes or replaces the directory | Sibling files survive today by omission, not by contract |

The skill directory is therefore the home for saved scripts, and survival must become a stated, tested guarantee.
A saved script is model-written code that runs again later with the user's privileges and may embed text that
came from an MCP server.

**Requirements.**

| ID | Requirement | Priority |
|----|-------------|----------|
| FR-044.1 | WHEN a script is saved THE SYSTEM SHALL write it only under a scripts directory inside the skill directory, never under the generated server directory | must |
| FR-044.2 | WHEN the server directory is regenerated, or the skill is regenerated by the CLI or by `save_skill`, THE SYSTEM SHALL leave every saved script byte-identical, and one regression test per path SHALL pin this | must |
| FR-044.3 | IF a later change publishes the skill directory as a whole THEN THE SYSTEM SHALL preserve the scripts directory across that publish | must |
| FR-044.4 | WHEN a script is saved THE SYSTEM SHALL require a header that validates against the recipe format and reject the save, writing nothing, otherwise | must |
| FR-044.5 | THE SYSTEM SHALL store the script text exactly as it was run, without rewriting it | must |
| FR-044.6 | THE SYSTEM SHALL NOT execute a saved script as part of saving, listing, checking, skill generation or skill loading | must |
| FR-044.7 | WHEN scripts are listed THE SYSTEM SHALL print each one's signature (name, one-line description, declared inputs, referenced tools) and no script body | must |
| FR-044.8 | WHEN a header is parsed THE SYSTEM SHALL cap the exact slice handed to the parser before parsing, the project-wide rule for YAML input (§7) | must |
| FR-044.9 | THE SYSTEM SHALL derive each file name from a validated recipe-name type and confine every read and write to the scripts directory with the symlink-aware walk the project already uses (§8), writing through the directory handle that walk holds | must |
| FR-044.10 | WHEN a script of the same name exists THE SYSTEM SHALL refuse the save unless overwrite is requested explicitly | must |
| FR-044.11 | THE SYSTEM SHALL bound the number of saved scripts per skill, the size of one file, the header size and the size of one listing, each a named constant derived from the layer below | must |
| FR-044.12 | WHEN a script is written THE SYSTEM SHALL write atomically (temporary file in the same directory, then rename or hard link) with no-follow operations in the held scripts directory | must |
| FR-044.13 | WHEN header text appears in a listing or report THE SYSTEM SHALL sanitise it as untrusted text and bound its length | must |

**Constraints.**

- [[../constitution#V. Security]]: path confinement through the `confinement` walk and the handles it returns
  (§8; [[../core/spec#`confinement` module (`src/confinement.rs`)]]); a symlinked scripts directory, script
  file or skill directory is rejected, not followed; headers are untrusted; no script body or parser source
  excerpt is echoed in an error or through `Debug`, since a script may contain pasted credentials.
- Strong types: a validated recipe name, a validated header and a tool reference holding a server id and a tool
  name; no raw strings for these concepts. `thiserror` in this crate.
- The size bound must not depend on `MAX_SKILL_CONTENT_SIZE`, which is `pub(crate)` in a higher crate
  (`crates/mcp-server/src/service.rs:51`); where the shared bound lives is open.
- Saved scripts that reference a tool a regenerated server no longer has are reported, never modified or deleted.

**Resolved and open decisions.**

- Resolved: the header format is [[../decisions/ADR-579-saved-script-format]] option A; the bounds are the constants of section 13; only `*.ts` regular files are read, invalid ones are skipped by `list` and reported by `check`, as is (by `check` only, #718) a `*.ts` entry that is not a regular file; a script whose tools are on more than one server is refused (all tools on one server).
- [NEEDS CLARIFICATION: first save for a skill whose directory does not exist: refuse, or create a directory with no `SKILL.md`.]
- [NEEDS CLARIFICATION: credential-looking literals in a script: warn, refuse, or document only.]

Ask first: the header format and location (decision record); a parser dependency for the header (check current
versions, follow the YAML tooling rules); the numeric bounds; scripts that reference more than one server.

**Depends on / blocks.** Landed in the script-first pull request; no blocker remains.

## 15. 1.0 Public API Contract

> [!info] As built; the semver promise binds from the 1.0.0 tag
> Policy in [[../NFR-mcp-execution-2026-07-27#12. 1.0 Contract Requirements]] (`NFR-COM-030` to `NFR-COM-046`);
> decisions in [[../decisions/ADR-670-1-0-api-wire-release-contract]]. The listing describes the code after the
> API freeze (#673, #674 to #680) and the surface cut of #687 (`NFR-COM-031`: whatever is public at the tag is
> frozen).

| ID | Requirement | Priority |
|----|-------------|----------|
| FR-047.5 | THE SYSTEM SHALL expose from `mcp-execution-skill` only the surface listed in this section, mark `#[non_exhaustive]` every enum and growable struct not listed as closed, and keep every foreign type of its public signatures on the list below | must |

### Public surface

| Item | Kind | Notes |
|------|------|-------|
| `build_skill_context`, `render_skill_md`, `extract_skill_metadata`, `scan_tools_directory` | skill pipeline | `build_skill_context` takes `Option<&SkillName>` and `Option<&ServersDirText>` (breaking, #715); `render_skill_md` takes a `CatalogInsertion` (breaking, #615) |
| `CatalogInsertion`, `to_inert_skill_text`, `ensure_no_delimiter` | inert-text and render options | §5a, §6 |
| `ServersDirText`, `ServersDirTextError` | validated servers directory | §6 (#715); serde and `JsonSchema` as a string (#724) |
| `build_skill_context_in`, `ClaudeDirText`, `ClaudeDirTextError` | moved Claude configuration directory | §6 (#786); serde and `JsonSchema` as a string |
| `SkillDescription`, `SkillDescriptionError` | validated description | §2 (#722); serde and `JsonSchema` as a string |
| `SkillName`, `SkillNameError`, `SkillDirectoryMismatch` | validated names | Server ids are `mcp_execution_core::ServerSlug` in `GenerateSkillParams`, `GenerateSkillResult`, `SaveSkillParams`, `build_skill_context`, `resolve_skill_output_path` and `skill_directory_name`; `ParsedToolFile::server_id` is a `ServerId` (its producer is `ServerMetadata::server_id`) |
| `GenerateSkillParams`, `GenerateSkillResult`, `SaveSkillParams`, `SaveSkillResult`, `SkillCategory`, `SkillMetadata`, `SkillTool`, `ToolExample` | tool parameter and result types | Also the schema of the `mcp-execution-server` tools (`NFR-COM-066`) |
| `resolve_skill_output_path`, `skill_directory_name`, `OutputPathError` | confinement | |
| `ParsedParameter`, `ParsedToolFile`, `ScanError`, `ScanResult`, `SkillMetadataError`, `TemplateError` | parser and template types | |
| `stale_skill`, `StaleSkill` | stale-skill check | §8a (#851) |
| `server_entry_example` | example `mcp.json` entry | §12 (#791) |
| module `scripts` | saved scripts | `RecipeName`, `ToolRef`, `WriteIntent`, `Overwrite`, `ScriptParameter`, `ScriptHeader`, `ScriptError`, `ScriptListing`, `MissingTool`, `CheckReport`, `InvalidScript`, `InvalidScriptReason`, `parse_header`, bounds; the header is a persisted format (`NFR-COM-050`), versioned by `v` = 1, exact match for 1.x (`NFR-COM-054`) |
| bounds | constants | `MAX_SKILL_NAME_LENGTH`, `MAX_SKILL_DESCRIPTION_LENGTH`, `MAX_USE_CASE_HINT_LENGTH`, `MAX_USE_CASE_HINTS`, `MAX_FILE_SIZE`, `MAX_FRONTMATTER_SIZE`, `MAX_TOOL_FILES`, `MAX_SERVER_ID_LENGTH` |

### Foreign types (`NFR-COM-044`)

`schemars::JsonSchema` and `serde` implementations on the parameter and result types, `SkillDescription`,
`ServersDirText` and `ClaudeDirText`. No `handlebars` type is public
(`TemplateError` boxes its source, #678).

### `#[non_exhaustive]` and closed sets (`NFR-COM-042`, `NFR-COM-043`)

`#[non_exhaustive]`: the errors `ClaudeDirTextError`, `OutputPathError`, `ScriptError`, `ServersDirTextError`, `SkillDescriptionError`,
`SkillNameError`, `TemplateError`, `ScanError`, `SkillMetadataError`; the parameter types `GenerateSkillParams` and `SaveSkillParams` (built by deserialization);
the results and records `GenerateSkillResult`, `SaveSkillResult`, `SkillCategory`, `SkillTool`, `ToolExample`,
`SkillMetadata`, `ScanResult`, `ParsedToolFile`, `ParsedParameter`; the script types `ToolRef`, `ScriptParameter`,
`ScriptHeader`, `ScriptListing`, `MissingTool`, `CheckReport`, `InvalidScript`; the enums
`CatalogInsertion` and `InvalidScriptReason`.

Closed sets (adding a variant is a major change): `WriteIntent`, `Overwrite`.

## 16. See Also

- [[../core/spec]] — shared path-confinement and untrusted-text primitives
- [[../server/spec]] — MCP-tool-level `generate_skill`/`save_skill` wrappers
- [[../cli/spec#skill]] — CLI-level direct SKILL.md rendering
- [[#14. Script-First Requirements]] — requirements of the script-first skill (#578) and saved scripts (#579); as built in sections 12 and 13
- [[../cli/spec]] — the script runner the skill teaches
- [[../decisions/ADR-581-code-mode-interoperability]] — relationship to the host's code mode (proposed)
- [[../NFR-mcp-execution-2026-07-27#12. 1.0 Contract Requirements]] — 1.0 API, wire-format, CLI and release contract
