---
aliases:
  - ADR-786
  - claude code server sources
tags:
  - sdd
  - decision
  - cli
  - security
created: 2026-12-25
status: accepted
related:
  - "[[../constitution]]"
  - "[[../cli/spec]]"
  - "[[../core/spec]]"
  - "[[../codegen/spec]]"
  - "[[../server/spec]]"
  - "[[ADR-569-runtime-strategy-single-mcp-client]]"
  - "[[ADR-588-multi-host-output-targets]]"
---

# ADR-786: Selecting Servers Registered in Claude Code

> [!important]
> Design record for #786. Requirement ids (FR-, NFR-) are those of the issue body.
>
> **Status: accepted.** The user approved the plan of PR 1 (D7, section 5) on 2026-12-25. PR 1 shipped as #876. PR 2
> was planned on 2026-12-27 with amendments to D3, D4, D5, D7, D10 and U8, and a sixth to D4 and H9/H10 handling after
> its review, which the sections below include.
> Section 2 lists the decisions of the user.

## 1. Observed host behaviour

The documentation (`https://code.claude.com/docs/en/mcp`, `/env-vars`, `/settings-reference`, `/managed-mcp`) leaves
several questions open. They were answered by running `claude mcp add|list|get` 2.1.358 on macOS with an isolated `HOME`
and `CLAUDE_CONFIG_DIR`, fake environment values, a recording stdio command and a local HTTP listener.

| # | Question | Result | Basis |
|---|----------|--------|-------|
| H1 | Local-scope key | `projects["<root>"].mcpServers` in `.claude.json`. `<root>` is the physical path of the git top level; in a linked worktree, of the **main checkout**; outside git, of the working directory itself. Exact match: entries keyed by a subdirectory or a parent are not used | observed |
| H2 | `.mcp.json` lookup | Every directory from the working directory up to the file system root, past the git top level. Files merge by name, the closest file wins, whole entry | observed |
| H3 | Precedence | local, project, user; no field merge | documented and observed |
| H4 | `CLAUDE_CONFIG_DIR` | Set: `$CLAUDE_CONFIG_DIR/.claude.json`. Unset or empty: `~/.claude.json`. `~` is not expanded | observed; `~` documented |
| H5 | `~/.claude/mcp.json`, `$CLAUDE_CONFIG_DIR/mcp.json` | The host never reads either. The file belongs to this project alone | observed |
| H6 | Expansion scopes | Local, project **and** user, in `command`, `args`, `env`, `url`, `headers` | observed |
| H7 | Expansion grammar | One pass of `\$\{([^}]+)\}`, split at the first `:-`. No nesting, `$VAR` is literal, a set but empty variable counts as set, an unset one without default stays literal | observed |
| H8 | Blanked credentials | Only in `url` and `headers` of a remote server, in every scope. The name reads as empty even when unset, and its default is ignored. A fixed list, not a pattern: `API_KEY`, `GITHUB_TOKEN`, `DB_PASSWORD` expand. Stdio entries expand everything | observed, list in section 4 |
| H9 | Rejection | `disabledMcpjsonServers` in user `settings.json`, in `.claude/settings.json` of the working directory, in `.claude/settings.local.json` of the working directory and of the main checkout, and in `projects["<root>"]` | observed |
| H10 | Disabling | `projects["<root>"].disabledMcpServers` stops a name in any scope, with no fallback | observed |
| H11 | Launch directory | The session's working directory; a `cwd` field is ignored. `CLAUDE_PROJECT_DIR` is set for the server | observed |
| H12 | Transports | `streamable-http` is an alias of `http`; `ws` and `sdk` exist; `url` without `type` is refused | observed, documented |
| H13 | Environment from committed settings | The `env` block of project and local settings cannot set `CLAUDE_CONFIG_DIR`, `HOME` or `XDG_*` | documented (`/settings-reference`) |

A `.git` file that points into another repository without a worktree entry there does not select that repository's local
scope in the host.

Not verified: the key format on Windows, and a repository whose `.git` directory is bare.

## 2. Decisions

### Decisions of the user

| # | Decision | Approver |
|---|----------|----------|
| U1 | `~/.claude/mcp.json` ranks below local, project and user scope (FR-002) | user |
| U2 | Only this project's own approval record grants a project entry, and it is stored outside the repository. Host approvals are not grants; a project entry that the host rejected or disabled never runs (FR-005) | user |
| U3 | A definition that differs at call time from the one at generation fails the call and asks to regenerate (FR-004) | user |
| U4 | Default `servers` and `skills` directories follow `CLAUDE_CONFIG_DIR`, without migration. `~/.claude/mcp.json` stays where it is | user |
| U5 | Managed allow and deny rules are not enforced; the limitation is documented and a separate follow-up issue is filed | user |
| U6 | "Disabled in the host" blocks project entries only. Local and user entries disabled in the host stay callable. **Deviation from the wording of FR-005**: disabling a server in the host to save context and calling it from here is a supported workflow | user |
| U7 | No `server revoke` and no approval without a terminal in this change | user |
| U8 | Two stacked pull requests: PR 1 is the call-time definition check (D7), PR 2 is sources, approval and expansion (all other decisions) | user |
| U9 | `cwd` of a host-scope entry is ignored with a warning, as the host ignores it (H11) | user |
| U10 | The `@` rule of section 5.4 is corrected before the release: an `@` after a well-formed authority no longer masks host and path, so another host or repository of a pinned source (`git+https://host/repo@ref`) fails the check | user |
| U11 | The approval prompt hides no text of `args` or `env`; a project entry that would need it cannot be approved (D5). **Deviation from SC-001 of #786**: such an entry, for example one with a literal `API_KEY=…`, is unusable from project scope until the literal becomes a variable or the server is registered in local scope (2026-12-27) | user |
| U12 | An empty, digit-only, `true` or `false` value in `args` or `env` is shown and allowed (2026-12-27) | user |
| U13 | `Bearer ${NAME}` and `Basic ${NAME}` in arguments and headers are shown in full, without a default inside. `env` values get no scheme form (2026-12-27) | user |
| U14 | PR 2 of U8 is delivered in one pull request together with other issues (2026-12-27) | user |

### Design decisions

**D1. One resolver in `mcp-execution-cli`.** The generated TypeScript resolves nothing: since ADR-569 its bridge
forwards `{server, tool, arguments}` to the Rust helper, and `SessionPool::open` calls `resolve_server_config`. So
`introspect`, `generate`, `drift`, `call`, `run`, `helper` and `server` already share that function. It is replaced by
the registry below, and no second path appears. `mcp-execution-server` takes explicit connection parameters and never
resolves a name.

**D2. Launching requires a value that only the resolver can make.** `McpServerEntry` no longer converts to a
`ServerConfig`. Only `LaunchableEntry` does; its constructor is private to the registry and runs after the precedence,
rejection and approval checks. An unapproved entry therefore has no route to a process or a request, in any command.

**D3. Selection order for a name.** Precedence is local, project, user, `~/.claude/mcp.json` (U1).
(1) Find the highest scope holding the name. (2) If a source of that scope or a higher one cannot be read, fail. A parent
directory that cannot be searched, so that nobody knows whether it holds a `.mcp.json`, counts as holding none: a warning
names it and `server list` reports the source as `unsearchable`. The fallback reaches only entries the user registered,
and any other project entry still needs its approval. A `.mcp.json` that exists but cannot be used is unreadable.
(3) Unsupported: fail with the reason. (4) Project scope and rejected or disabled in the host (H9, H10): fail.
(5) Project scope without a matching approval: fail with the approval hint. (6) Expand, then validate through
`ServerConfig::build`. No step falls back to a lower scope. `server list` maps the same outcome to a status, so listing
and selecting cannot disagree.

**D4. Approval record, bound to the directory whose code runs.** `<state root>/approvals.json` (`RuntimeDirs`, mode
0600, versioned, atomic replace under a file lock), keyed by the physical path of the directory that contains the
`.mcp.json` and the server name. The value is a SHA-256 over the raw entry with sorted keys, unknown fields included, so
any edit voids it.

- A project entry is **launched from the directory that contains its `.mcp.json`**, not from the working directory.
  This deviates from H11 when the CLI runs in a subdirectory. Without it, an approved `node ./server.js` of a parent
  directory would run the `server.js` of an unapproved clone below it. The approved directory and the launch directory
  are the same value, so they cannot differ.
- A `.mcp.json` that is a symbolic link or not a regular file is refused (`open_regular_file`) and makes the source
  unreadable. Following the link would let a clone reuse the approval of the project it points to.
- An entry of `<D>/.mcp.json` is refused when the host, started in the working directory **or in `D`**, would hold the
  name rejected or disabled (every H9 location and H10). For `D` this means its own project root: the settings files of
  `D`, of its top level and of its main checkout, and `projects["<main checkout of D>"]` in `.claude.json`. A settings
  file that cannot be used refuses only the entries it applies to; an approvals file that cannot be parsed refuses
  project entries.
- `null` for `mcpServers`, `disabledMcpServers` or `disabledMcpjsonServers` in `.claude.json` and the host settings
  counts as absent. In `.mcp.json` and `mcp.json`, and for any other wrong type, the file stays unreadable.
- The working directory is resolved to its physical path. When an ancestor cannot be searched, the path the system
  reports is used.
- Each worktree or clone needs its own approval, because relative commands run that checkout's code.
- Local and user entries start in the working directory, as in the host. The user registered them, so a relative command
  there carries the same exposure as in the host.
- A relative program such as `./server` stays as written in `ServerConfig`, with the launch directory as `cwd`. The
  introspector, the one place that starts a process, joins a relative program that contains a separator to an absolute
  `cwd`. Joining earlier cannot work, because the configuration is validated again there and a directory such as
  `proj (copy)` would be refused. The join applies to every configuration with a `cwd`; a relative `cwd` is not joined.
  `server list` looks for the program in the same directory. On Windows `cwd` is passed in its plain drive form
  (`C:\…`, not `\\?\C:\…`), which `cmd.exe` accepts, while the approval key keeps the canonical form.

**D5. `server approve <name>` is the only way to grant.** It prints the source file, the launch directory, transport,
command, URL, every argument, every `env` and `headers` entry with name **and** value, `requirePostQuantum` when it is
`true`, the connect and discover timeouts, an ignored `cwd`, the names of the top-level fields that are not used for the
entry's transport (they are part of the digest), and the referenced variables. Directly above the question it repeats
the command with the number of arguments and environment variables, or the scheme, host and port of the URL with the
number of headers, because a long definition or URL scrolls the rest away; then it asks. The text is the project's own, before expansion, and `${VAR}` is
shown as written. Every shown text is quoted, and every character that is not printable ASCII is written as an escape,
so none can hide or pass for another. An entry that validation would refuse is not asked about; while a variable is
unset this cannot be told, and the question is asked.

What the masking rules of section 5 classify as a credential decides what may be approved; a *masked part* is a range
they would replace by a marker, with surrounding white space removed. A **reference** is exactly `${NAME}` with `NAME` =
`[A-Za-z_][A-Za-z0-9_]*`, so neither `${NAME:-text}` nor `${A}${B}`. A **scheme reference** is `Bearer` or `Basic`, one
space, then a reference. A **plain value** is empty, only ASCII digits, `true` or `false`.

- Arguments and `env` values: every masked part has to be a reference or a plain value, in arguments also a scheme
  reference (U12, U13). Then the whole text is shown as written. Otherwise the entry is refused (U11). The refusal names
  the places (`argument 3`, `env.NAME`), never the text, and the two ways out: a `${NAME}` reference, or registration in
  the host's local scope, which outranks the project and changes no committed file. All `env` names are treated alike:
  a list of names that carry code would be incomplete.
- Text outside masked parts is always shown, defaults included, and `command` is always shown. The prompt of a stdio
  entry therefore hides nothing.
- `url` and header values: a header value whose masked parts are references, scheme references or plain values is shown
  in full. Any other masked part is shown as `<hidden>`, with count and place, because it chooses no local program and
  the visible host tells where the request goes.
- A URL has to show the host it reaches, although what is requested is its expansion. It is refused at approval when the
  text that step 1 of section 5.4 masks contains `/`, `?`, `#`, `\` or `$`, or when it holds a `${…}` and neither writes
  `scheme://authority` nor starts with one `${…}` that ends the URL or is followed by `/`, `\`, `?` or `#`
  (`${BASE}/mcp`). A URL refused by this rule is listed, and named by `validate`, as `<redacted>` as a whole, in every
  scope.
- Values change after approval, so every launch of a project entry, and therefore `approve` with the environment it runs
  in, also refuses a URL whose values move the host: the expanded authority is empty or holds `/`, `\`, `?`, `#`, white
  space, a control character or an `@` that is not written; the expanded scheme is no scheme; or the leading reference
  gives no URL with a host. A value can still complete a host name or give the port, where the shown text visibly leaves
  it open.

It also refuses when stdin or stderr is not a terminal, and inside `run`. There is no `--yes`: the usual caller is an
agent, which could otherwise approve on the user's behalf. Approval covers the definition, not the files that a command
such as `node ./server.js` loads; the prompt says so. If the prompt ever needs other classifying rules, it gets its own
list, because section 5 is a stored format.
**Accepted residual risk:** a process with the user's privileges can allocate a pseudo-terminal or write
`approvals.json` itself. The terminal check stops an accidental approval, not a hostile local process.

**D6. Expansion.** As H7 and H8 for the three host scopes, with one deviation the issue asks for: an unset variable
without default fails that server and names the variable. A blanked credential is logged by name. Entries of
`~/.claude/mcp.json` are not expanded, as today. Existing validation messages can print a command path. When a variable
was substituted, a validation failure is therefore reported without the underlying text: it names the server, the field
and the variables, never a value. The server receives the values and can repeat one in an error, so the CLI writes each
substituted value of at least 6 characters back as `${NAME}` wherever it prints such text: log lines, error reports, the
server message of `call` and the failure replies of the helper. Successful tool results pass unchanged.

**D7. A generated package records the definition it was made from (PR 1).** `ConfigFingerprint` hashes the *number* of
arguments and no value, so `npx pkg-a` and `npx pkg-b` are equal. A second digest, `DefinitionFingerprint`, covers the
definition as written, before expansion: command, honoured `cwd`, argument texts, environment names and values, header
names, URL and query. Credentials contribute only a marker (section 5), so rotating one is not a change.

- *Input.* Both digests are computed from a `Transport`, not from a `ServerConfig`: `ServerConfig::build` refuses `$`
  in a command or argument and a URL such as `${BASE}/mcp`, so a definition as written often is no `ServerConfig`. Digest
  bytes are unchanged.

- *Storage.* `_meta.json` gains the optional `provenance.definition`. The schema stays at version 3 (`NFR-COM-053`), so
  no existing package becomes unreadable, and a missing field identifies a package that recorded nothing. Changing the
  meaning of `config_fingerprint` instead would have made old and new values indistinguishable.
- *Generated code.* The bridge embeds the package id and the digest, and sends it as the optional request field
  `definition` when the called server is the package's own. The helper compares before connecting and before reusing an
  open session. A refused request changes nothing for other requests to the same server. The protocol version stays 1.
- *`call --from-config`.* It reads the `_meta.json` of the package of that name and applies the same comparison, because
  the generated skill sends agents to this command. `call` gains `--servers-dir`, as `drift` has, and a skill made for
  another servers directory carries it in the command. In the default directory no package means nothing to compare; a
  given `--servers-dir` without it is invalid input (#874), and so is one given with a name that cannot name a package
  directory. A sidecar that exists but cannot be read fails the call; one of another schema version counts as having recorded nothing.
- *`drift`* uses the same comparison when `definition` is recorded, else `config_fingerprint` as today.
- *Accepted values.* The digest of the definition as written or as expanded: a package made from flags or by the MCP
  server records literal values. The launch directory of D4 is in neither.
- *What is recorded.* Always the digests of the definition as written, for `config_fingerprint` too once PR 2 expands
  variables. An expanded value or a launch directory enters no generated file, not even hashed.
- *Mismatch.* `call_failed` in generated code and exit 2 in `call`, before anything starts, with the current source and
  `mcp-execution-cli generate --from-config <name>`. `call` adds the `--servers-dir` it was given. The helper does not
  know the package's directory, so its text says to add that option for a package outside the default directory.
- *Nothing recorded.* Accepted when the name resolves to `~/.claude/mcp.json`, the only named source such a package can
  have used, or when the winning host entry has the same digest as the `mcp.json` entry of that name. In the second case
  the definition did not change, only its place, and hand-copied setups keep working.

**D8. Host options.** `headersHelper` and `oauth` make a host-scope entry unusable, with the reason. `timeout`,
`alwaysLoad` and `discoveryCache` are ignored. `cwd` is ignored with a warning (U9) and is not part of the digest; in
`~/.claude/mcp.json` it keeps its meaning. `url` without `type` stays accepted, as for `mcp.json`.

**D9. Project root without running git.** Walk up to a `.git`, inspected without following links. A directory is the top
level. A regular file is followed to its `gitdir` and `commondir`, and the main checkout is used only when all of these
hold on canonical paths: the common directory is named `.git`; the `gitdir` is a direct child of
`<commondir>/worktrees/`; `<gitdir>/gitdir` points back to this `.git` file. In every other case, a symbolic link
included, the directory holding `.git` is the root. The second condition is the one that matters: a back pointer alone
proves nothing, because an unpacked archive can contain both ends, but it cannot create an entry inside another
repository's `.git/worktrees`. On Windows a pointer to a network path is refused before it is opened.

**D10. `CLAUDE_CONFIG_DIR`.** `ClaudeDir` in core is the one place that reads it. A relative value is an error.
`.claude.json`, user `settings.json`, and the default `servers` and `skills` directories follow it (U4). Output already
generated under `~/.claude` is neither moved nor searched; regenerate it or pass the directory explicitly. A generated
`SKILL.md`, the generation prompt and the output path hint name the moved directory, with paths inside commands
single-quoted; without the variable they are unchanged. The skill crate does not read the environment: its callers pass
the directory. A directory that a skill cannot name verbatim is refused with nothing written, without a fallback to
`~/.claude`.

**D11. The process environment is trusted; the approval store is still checked.** `HOME`, `CLAUDE_CONFIG_DIR` and
`XDG_STATE_HOME` choose files that need no approval or hold approvals. Whoever sets them for this process can also set
`PATH` and run any code, so refusing them adds no boundary. The host does not let committed settings set them (H13);
`direnv` and devcontainers ask for the user's consent and can run commands anyway. FR-005 still wants the record outside
the repository, so a store that resolves inside the project root counts as absent and `server approve` refuses, unless
the project root contains the home directory (a home directory kept in git).

**D12. Managed policy is not enforced (U5).** `managed-mcp.json`, `allowedMcpServers` and `deniedMcpServers` govern what
the host loads. This CLI already starts any command given by flags, so partial enforcement would suggest a control that
does not exist, and the matching rules change between host versions. The follow-up issue has to answer both objections.

## 3. Structure

PR 1 adds `crates/mcp-core/src/masking.rs` (section 5) and `DefinitionFingerprint` in `provenance.rs`. PR 2 adds the
module `crates/mcp-cli/src/registry/`; the entry types and parser move there from `commands/common.rs`.

| File | Responsibility |
|------|----------------|
| `mod.rs` | `ServerRegistry`, precedence, selection, `LaunchableEntry` |
| `entry.rs` | moved `McpServerEntry`, `McpTransport`, parsing, `UnsupportedEntry` |
| `source.rs` | `SourceScope`, `SourceRef`, bounded read of each file |
| `project.rs` | `ProjectRoot` (D9) |
| `host_state.rs` | rejected and disabled names (H9, H10) |
| `expand.rs` | expansion and the blanked list |
| `approval.rs` | `ApprovalStore`, `DefinitionDigest` |

`DefinitionDigest` is exact and stays in the approval store; `DefinitionFingerprint` is masked and goes into generated
files. They are separate types so that the exact one cannot reach a package.

Reads are bounded: 64 MiB for `.claude.json`, 1 MiB for every other file. User-owned files may be symbolic links
(`open_followed_file`), `.mcp.json` may not (D4). The typed reader of `.claude.json` keeps only `mcpServers`,
`disabledMcpServers` and `disabledMcpjsonServers`; everything else is skipped while parsing. Project-controlled text
passes `escape_error_text` or `escape_display` before display and logging, unknown field names included (today they are
logged raw).

## 4. Blanked names

Case-insensitive for the three proxies, exact otherwise. On Windows every blanked name, `ANTHROPIC_BASE_URL`
included, matches without ASCII case, because the environment lookup ignores case. The list is a snapshot of 2.1.358
kept in one constant.

- Proxies: `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`.
- Anthropic: `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_CUSTOM_HEADERS`, `ANTHROPIC_FOUNDRY_API_KEY`,
  `ANTHROPIC_FOUNDRY_AUTH_TOKEN`, `ANTHROPIC_IDENTITY_TOKEN`, `ANTHROPIC_IDENTITY_TOKEN_FILE`,
  `CLAUDE_CODE_OAUTH_TOKEN`, `CLAUDE_CODE_OAUTH_REFRESH_TOKEN`, `CLAUDE_CODE_CLIENT_CERT`, `CLAUDE_CODE_CLIENT_KEY`,
  `CLAUDE_CODE_MESSAGING_TOKEN`, `CLAUDE_CODE_SESSION_IDENTITY_TOKEN`, `CLAUDE_CODE_HOST_CREDS_FILE`,
  `CLAUDE_SESSION_INGRESS_TOKEN_FILE`, `CLAUDE_TRUSTED_DEVICE_TOKEN`, `CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR`,
  `CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR`, `CLAUDE_CODE_WEBSOCKET_AUTH_FILE_DESCRIPTOR`.
- Clouds: `AWS_BEARER_TOKEN_BEDROCK`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, `AWS_WEB_IDENTITY_TOKEN_FILE`,
  `AWS_CONTAINER_AUTHORIZATION_TOKEN`, `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE`,
  `AWS_CONTAINER_CREDENTIALS_FULL_URI`, `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI`, `AZURE_CLIENT_SECRET`,
  `AZURE_CLIENT_CERTIFICATE_PATH`, `AZURE_CLIENT_CERTIFICATE_PASSWORD`, `AZURE_PASSWORD`,
  `AZURE_FEDERATED_TOKEN_FILE`, `IDENTITY_HEADER`, `MSI_SECRET`, `GOOGLE_APPLICATION_CREDENTIALS`,
  `GOOGLE_OAUTH_ACCESS_TOKEN`, `CLOUDSDK_AUTH_ACCESS_TOKEN`.
- Registries and CI: `NPM_TOKEN`, `NODE_AUTH_TOKEN`, `PYPI_TOKEN`, `PYPI_API_TOKEN`, `PIP_INDEX_URL`, `TWINE_USERNAME`,
  `TWINE_PASSWORD`, `UV_PUBLISH_TOKEN`, `UV_PUBLISH_PASSWORD`, `CARGO_REGISTRY_TOKEN`, `CARGO_REGISTRIES_*_TOKEN`,
  `GEM_HOST_API_KEY`, `POETRY_PYPI_TOKEN_*`, `POETRY_HTTP_BASIC_*_PASSWORD`, `CONAN_LOGIN_USERNAME*`,
  `CONAN_PASSWORD*`, `ACTIONS_ID_TOKEN_REQUEST_TOKEN`, `ACTIONS_ID_TOKEN_REQUEST_URL`, `ACTIONS_RUNTIME_TOKEN`,
  `DEFAULT_WORKFLOW_TOKEN`, `SONAR_TOKEN`, `VAULT_TOKEN`, `SSH_SIGNING_KEY`, `GIT_CONFIG_PARAMETERS`,
  `MCP_CLIENT_SECRET`, `MCP_XAA_IDP_CLIENT_SECRET`, `OTEL_*`.
- `ANTHROPIC_BASE_URL`, only when its value carries userinfo.

## 5. Masking rules

One classifier in core serves the digest (D7) and the approval prompt (D5).

> [!warning]
> The rules, their order, the word list and the digest input are a stored format. They belong to the domain tag
> `mcp-execution:definition-fingerprint:v1`. Any change to them alters the digest of existing packages, whose calls then
> fail until `generate` runs again. It is therefore a breaking change with a new tag and a `### Breaking` entry. Golden
> vectors pin the digests.

### 5.1 Credential names

A name is split into words at every character outside `A-Z a-z 0-9` and between an ASCII lower-case letter and a
following ASCII upper-case letter. Nothing is decoded. Words are compared without ASCII case. It is a credential name
when

- a word is one of `TOKEN`, `TOKENS`, `KEY`, `KEYS`, `SECRET`, `SECRETS`, `PASS`, `PASSWORD`, `PASSWD`, `PASSPHRASE`,
  `PWD`, `PAT`, `JWT`, `AUTH`, `AUTHORIZATION`, `BEARER`, `CREDENTIAL`, `CREDENTIALS`, `CREDS`, `COOKIE`, `SESSION`,
  `DSN`, `SIG`, `SIGNATURE`; or
- a word ends in `TOKEN`, `SECRET`, `PASSWORD`, `APIKEY` or `ACCESSKEY`.

Whole words are compared, so `--keyspace` and `--bypass` do not match.

An **endpoint URL** is a whole value that is `http`, `https`, `ws` or `wss` (without ASCII case), then `://` and a
non-empty host (in brackets, or without `:`), then optionally `:` and up to five digits, and then a path, query or
fragment. It holds no white space, `;`, `,` or `|`, holds no `=` before its first `?` or `#`, and has nothing masked by
step 1 of section 5.4. Under a credential name such a value is an endpoint, not a credential: it is not masked as a
whole, and the URL steps still apply to it (#872). Every other URL under a credential name is masked as a whole:

- other schemes, because some put the credential where a web URL has its host (`discord://<id>/<token>`,
  `slack://T1/B2/<token>`, `tgram://<bot token>/chat`, `token://<secret>`);
- an authority that is not a host and a port, because it is often `user:password` with the `@` missing or encoded;
- the separators, because a connection string carries its password as a parameter after them
  (`sqlserver://h;password=…`).

### 5.2 Fields

`#` stands for the marker. It is a tagged element of the digest input, so no kept text can equal it.

| Field | Rule |
|-------|------|
| `command`, `cwd`, names of `env` entries and headers | kept |
| `env` value | the whole value is masked under a credential name unless it is an endpoint URL, else the text rules |
| Header value | not part of the digest. The prompt masks it under a credential name unless it is an endpoint URL, else shows it under the text rules |
| `url` | the URL steps on the whole value, as one URL |
| Argument | the whole argument is masked when the previous argument is a **credential flag** and this one neither starts with `-` nor is an endpoint URL, else the text rules |

A credential flag is an argument that is `-` followed by one or more of `A-Z a-z 0-9 _ . -` and nothing else, is a
credential name, and does not start with `--no-`, `--skip-`, `--disable-` or `--without-` (without ASCII case).

### 5.3 Text rules

The first rule that applies decides. White space is the Unicode property `White_Space` (`char::is_whitespace`).

| # | Applies when | Result | Examples |
|---|--------------|--------|----------|
| T1 | the text starts with one or more of `A-Z a-z 0-9 _ . -`, then `=` | the left side and `=` are kept. All after `=` is masked when the left side is a credential name and the rest is not an endpoint URL, else T1 to T5 start again on it | `--api-key=#`, `--env=TOKEN=#`, `--url=https://h/p?token=#`, `--auth-url=https://h` unchanged |
| T2 | it starts with one or more of `A-Z a-z 0-9 _ -`, then `:` and a white-space character. Not under a credential name when the rest, white space trimmed, is an endpoint URL | the name and `:` are kept, all after `:` is masked, the white space included | `Authorization:#`; `KEY: https://u:p@h` → `KEY:#`; `Auth-Url: https://h` unchanged |
| T3 | it starts with such a name that is a credential name, then `:` not followed by `//`, and the text is neither an **image reference** nor, after the `:`, an endpoint URL | as T2 | `X-Pat:#`; `host:8080` goes on to T5; `session-manager:v1`, `auth-mcp:1.0` unchanged |
| T4 | it contains `://` | the URL steps on every maximal run of non-white-space characters that contains `://`; the rest is kept | `https://#@h/p?token=#&region=eu` |
| T5 | otherwise | kept | `pkg-a` |

In T1 to T3 only a web URL is an endpoint URL (section 5.1): `--auth-url=https://h` is unchanged, `DB_AUTH=postgres://h`
becomes `DB_AUTH=#`, and `X-Auth:tgram://t/c` becomes `X-Auth:#`.

**Image reference** (#872). The name before the first `:` starts with `a-z` or `0-9`, has no upper-case letter, and does
not name its value as the credential: its last word is not a credential word, nor is the word before a last word `id`.
So `auth-mcp`, `session-manager` and `auth-registry` can name images, while `x-api-key`, `password`, `auth-token` and
`session-id` always mask, whatever follows. What follows the `:` is one of:

- a registry port and a repository path: one to five digits, `/`, then one or more of `a-z 0-9 _ . - /` up to the
  first `:` or `@`; what follows from there is at most 120 bytes;
- a tag, optionally followed by `@sha256:…`. The tag is at most 48 bytes, starts with `A-Z a-z 0-9` or `_`, and holds
  only `A-Z a-z 0-9 _ . -` (`edge`, `7`, `1.0rc1`, `2024-11-01`, `sha-<commit>`).

### 5.4 URL steps

*R* is the part of the URL after its first `://`. A `url` field without `://` is *R* as a whole, and step 1 is skipped.
**Every step searches the original text, never what an earlier step left.** The masked ranges are then united.

1. Userinfo, applied at **every** `://` of the URL, also one inside a path, a query or other text.

   **Extent *X*.** *X* starts after the `://`. The scheme is the longest run of `A-Z a-z 0-9 + . -` directly before the
   `://`. When the characters before the scheme are *n* ≥ 0 backslashes (as many as there are) and then one of `"`, `'`,
   `` ` ``, the URL is **quoted**: *X* ends before the first same quote character that is preceded by exactly *n*
   backslashes, those backslashes excluded. Without such a closing quote, or when not quoted, *X* reaches to the end of
   the text the steps run on.

   **Authority.** It is *X* up to the first of these, or all of *X*:
   - `/`, `?` or `#`;
   - `,`, `;`, `|` or `&` when followed by one or more of `A-Z a-z 0-9 _ . -` and `=`, or by a scheme (an ASCII letter,
     then any of `A-Z a-z 0-9 + . -`) and `://`: the next member of a list;
   - only when the URL is not quoted: `"`, together with all backslashes directly before it.

   **Host part.** It is what follows the last `@` of the authority, or all of it without an `@`. It is *well formed* when
   it is a host, optionally followed by `:` and one to five ASCII digits. A host is either `[`, any characters except `]`,
   `]`, or any characters except `:`, and may be empty.
   - Well formed: the text from the start of *X* up to the last `@` of the authority is masked. Without an `@` in the
     authority nothing is masked, and a later `@` belongs to the path, query or fragment.
   - Not well formed: a password with a raw `/`, `?` or `#` has ended the authority early (`u:p/w@h`). The text from the
     start of *X* up to the last `@` of *X* is masked, or nothing when *X* has no `@`.

   The `@` itself is always kept.
2. The fragment starts at the first `#` of *R*. If a `?` comes before it, or there is no `#`, the query is the text from
   the first `?` to the fragment or the end. It is split into segments at every `&` and every further `?`. A segment with
   `=` is split at the first one, and its value is masked when its name is a credential name and the value is not an
   endpoint URL. A non-empty segment without
   `=` is masked. An empty segment is kept.
3. If there is a fragment, everything after its `#` is masked.

| URL | Result |
|-----|--------|
| `https://u:p@h` | `https://#@h` |
| `https://h/p?sig=x&region=eu&bare` | `https://h/p?sig=#&region=eu&#` |
| `git+https://github.com/good/repo@v1` | unchanged |
| `https://h:8080/@scope/pkg`, `https://[::1]:8080/@scope/pkg` | unchanged |
| `https://u:p@h/repo@v1` | `https://#@h/repo@v1` |
| `https://h/p?email=a@b&token=x&r=eu` | `https://h/p?email=a@b&token=#&r=eu` |
| `https://u:p/w@h` | `https://#@h` |
| `https://me@corp.example:p/w@h` | `https://#@h` |
| `https://u:p?x=1@h/p?token=s` | `https://#@h/p?token=#` |
| `https://h/?to=https://u:p@h2&token=s` | `https://h/?to=https://#@h2&token=#` |
| `https://h/p#f?token=x` | `https://h/p##` (kept `#`, then the marker) |

The same steps on URLs inside other text (rule T4):

| Text | Result |
|------|--------|
| `{"url":"https://api:8443","from":"b@c"}` | unchanged |
| `{\"url\":\"https://api:8443\",\"from\":\"b@c\"}` | unchanged |
| `{'url':'https://api:8443','from':'b@c'}` | unchanged |
| `{"msg":"see https://h:80","from":"b@c"}` | unchanged (not quoted directly, ends at `"`) |
| `{"url":"https://u:p@h","from":"b@c"}` | `{"url":"https://#@h","from":"b@c"}` |
| `{"url":"https://u:p\"w@h","from":"b@c"}` | `{"url":"https://#@h","from":"b@c"}` |
| `{"url":"https://u:p/w@h","from":"b@c"}` | `{"url":"https://#@h","from":"b@c"}` |
| `url=https://h,from=b@c`, `url=https://h;from=b@c` | unchanged |
| `https://a:443,https://u:p@b` | `https://a:443,https://#@b` |
| `https://us,er:pw@h`, `https://to'ken@h`, `https://u:p"w@h` | `https://#@h` |

### 5.5 Digest input

The digest is the lower-case hexadecimal SHA-256 of the bytes below, in the framing of `Preimage` in `provenance.rs`:

- `str(x)`, `bytes(x)`: the byte length as a big-endian 64-bit integer, then the bytes (UTF-8 for `str`);
- `u64(n)`: 8 bytes, big-endian; `byte(b)`: one byte. Neither has a length prefix.

**Masked text**, `text(x)`. The rules give a set of masked ranges of the original string. A range can be empty: `TOKEN=`,
`?token=`, a final `#` and `https://@h` each have one. Ranges that overlap or touch are merged into one. The string then
becomes a list of pieces in order: each range is one marker piece, each non-empty stretch between ranges is one kept
piece, and empty stretches give none. A fully masked value is exactly one marker, also when it is empty. An empty value
that is not masked has no pieces. Encoding:

- `u64(number of pieces)`, then for each piece
- kept: `byte(0x00)`, `str(piece)`; marker: `byte(0x01)` and nothing else.

**Stdio**, in this order:

1. `str("mcp-execution:definition-fingerprint:v1")`
2. `str("stdio")`
3. `str(command)`
4. `cwd`: `byte(0x00)` when absent, else `byte(0x01)`, `bytes(path)` with `OsStr::as_encoded_bytes`, as written
5. `u64(number of arguments)`, then `text(argument)` for each, in order
6. `u64(number of env entries)`, then `str(name)`, `text(value)` for each, sorted by the UTF-8 bytes of the name. The
   name keeps its case.

**Http and SSE**, in this order:

1. `str("mcp-execution:definition-fingerprint:v1")`
2. `str("http")` or `str("sse")`
3. `text(url)`. The URL is not normalised: no case folding, no default port, no decoding.
4. `u64(number of headers)`, then `str(name)` for each. Names are ASCII-lower-cased first, then sorted by bytes. Header
   values do not enter, not even as a marker.

Timeouts and the key-exchange policy do not enter in either form.

Reference values, computed with a separate script and not with the Rust code:

| Definition | Bytes | SHA-256 |
|------------|-------|---------|
| stdio, `npx`, no `cwd`, arguments `-y`, `pkg-a`, `--token`, `t0`, env `LOG_LEVEL=debug`, `API_KEY=k` | 225 | `497e8f6a540edc120695c8fae4a8aed18a70b7cf76f0d15653acb0536ff302e6` |
| stdio, `node`, `cwd` `/srv/app`, argument `--url=https://u:p@h/p?token=x`, env `EMPTY` with an empty value | 179 | `184044b44ed0454c187c968d3824572b2c6b20c4313bbaa8034063dfc917c5bc` |
| http, `https://example.com/mcp?email=a@b&token=x&region=eu`, headers `X-Pat`, `Authorization` | 178 | `ae106daad17022fdee95ec172c3eca479a07671cd137654033b1738424f9885f` |
| stdio, `uvx`, no `cwd`, arguments `--from`, `git+https://github.com/good/repo@v1`, `srv`, no env | 183 | `2f76777f56f80490ffea83eba5bad8ce1a0502fcaf16e1dc1017098dda113343` |
| stdio, `npx`, no `cwd`, argument `srv`, env `CONFIG` = `{"url":"https://api.good.example","from":"bot@corp.com"}` | 195 | `1e641a2d13b4f101c7c53ae6c3034db7654c84992829b891ccf6f25b32bf86f1` |
| stdio, `docker`, no `cwd`, arguments `auth-mcp:1.0`, `--auth-url`, `https://h.example/t?token=x`, env `AUTH_URL=https://h.example` | 241 | `8adf62cfa97690b364991c4e686fa4d862b594d651fb011bf4bab173eadea37a` |

`ServerConfig::build` refuses `&` in an argument, so vectors with `&` need a `url` field or an `env` value.

### 5.6 Residual cases and alternatives

Residual cases, accepted:

- A credential that no rule recognises enters the SHA-256: a bare positional token, `-p value`, JSON inside an argument,
  a token in a URL path (`https://host/s/<token>/mcp`). It is never stored as text, but a weak one could be guessed by a
  reader of the package, and rotating it requires regeneration. Writing it as `${VAR}` in a host scope avoids both.
- Definitions that differ only in masked text or in a header value count as equal. This includes the argument after a
  boolean flag with a credential word (`--use-auth pkg-a` and `pkg-b`), and the host and path of a URL that has a later
  `@` in the same extent and whose authority is not well formed (`https://h:${PORT}/repo@v1`, `db://h1:1,h2:2/x?u=a@b`).
  It also includes unquoted text around a URL that is itself legal userinfo or that uses other delimiters, because an `@`
  follows without a recognised end of the host: `https://h,b@c`, `(https://h),b@c`, `<https://h>,<b@c>`. As a single URL,
  the first one really names the host `c`. The approval digest is exact and is not affected.
- An endpoint URL under a credential name enters the SHA-256, as any other URL does, and the approval prompt shows it,
  with a secret in its path, its host name or port, or a query parameter whose name is outside the word list (`?code=`),
  and one behind percent-encoded separators (`%3Bpassword%3D…`). A password of one to five digits with no `@`
  (`https://admin:12345`) reads as a host and a port.
- A URL under a credential name that is not an endpoint URL is masked as a whole, so a change of its host is not
  detected: every other scheme (`AUTH_DB=postgres://host/db`), a URL holding `;`, `,` or `|`, or `=` before its query,
  and a web URL whose port is not digits, as `https://h:${PORT}/t` compared as written.
- A change between two masked values of a container image without registry or namespace is not detected when its name
  ends in a credential word (`vault-key:1.0`, `vault-key:2.0`) or its tag is longer than 48 bytes.
- A lower-case `name:value` secret whose name has a credential word but does not end in one (`auth-header:…`,
  `token-value:…`) and whose value has the shape of a tag is read as an image reference: it enters the SHA-256, and the
  prompt shows it.
- Under a credential name a URL with userinfo is masked as a whole, so a change of its host is not detected either
  (`AUTH_URL=https://u:pw@good` and `https://u:pw@evil`).
- `name: value` without a credential word is masked by T2, a URL included, so `X-Base-Url: https://…` given as a header
  argument does not report a changed endpoint, while `X-Auth-Url: https://…` does.
- Userinfo with a raw `/`, `?` or `#` is kept, and so hashed, when what precedes that character looks like a host:
  `https://to/ken@h` or `https://u:123/w@h`. The same holds for a raw `"` in an unquoted URL (`https://to"ken@h`) and for
  a `,`, `;`, `|` or `&` followed by `name=` (`https://us,er=1:pw@h`). The first kind cannot be told from
  `https://host/repo@v1`. Clients also read it as a host with a path, so it does not work as a credential until the
  character is percent-encoded.

A keyed digest over all values was rejected: every credential rotation would fail every call, and a package would only
verify on the machine that holds the key.

## 6. Consequences

- **Calls can now fail after an edit.** Editing a definition in place, not only resolving it elsewhere, makes its
  generated package and `call --from-config` fail until `generate` runs again.
- **Hand-copied definitions.** A user who copied a server from the host into `~/.claude/mcp.json` now gets the host entry
  (U1). If both definitions are equal, existing packages keep working (D7). Otherwise they are refused until regenerated
  with `mcp-execution-cli generate --from-config <name>`. `CHANGELOG.md` states this step.
- **Packages made through the MCP server.** The digest covers what the agent passed to `introspect_server`. It matches
  only when command, arguments, every environment name **and** every environment value that section 5 does not mask equal
  the registered entry; `LOG_LEVEL=info` for a registered `LOG_LEVEL=debug`, or an empty value, does not match. A value
  that section 5 masks may differ. `cwd` has to be passed as registered (#870). On a mismatch every call fails, and the message names the CLI `generate`, which records the registered
  definition; the categories chosen through the MCP server are then lost. The parameter descriptions say what to pass.
- **One package per name.** Packages are stored by name for the whole user. Two projects that each define `db` replace
  each other's package, and the other project's calls fail. The remedy is a separate `--servers-dir` per project.
- **Older helper.** The helper of an earlier release ignores the unknown field, so a new package that finds an old
  `mcp-execution-cli` through `MCP_EXECUTION_CLI` or `PATH` is not checked. A protocol version bump would close this but
  would refuse every existing package, so it is documented instead.
- A broken `.claude.json` or a broken or linked `.mcp.json` on the path blocks lower-precedence names until it is fixed
  (FR-009).
- Under `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB=1` the host strips credentials and `CLAUDE_CONFIG_DIR` from the environment of
  commands it runs. The CLI then reads `~/.claude.json`, and an entry that needs a stripped variable fails by name.
- The host sets `CLAUDE_PROJECT_DIR` for the servers it starts; this CLI does not.
- A project entry with a literal credential in `args` or `env` cannot be approved (U11). Some common definitions are
  refused too, such as a git URL with a literal fragment as an argument, or `Bearer ${T}` as an `env` value.
- The blanked list can lag behind the host. A missing name would reach a remote server only from a definition that the
  user registered or approved, and approval shows the referenced names.
