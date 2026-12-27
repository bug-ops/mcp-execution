# mcp-execution-cli

[![Crates.io](https://img.shields.io/crates/v/mcp-execution-cli.svg)](https://crates.io/crates/mcp-execution-cli)
[![docs.rs](https://img.shields.io/docsrs/mcp-execution-cli)](https://docs.rs/mcp-execution-cli)
[![codecov](https://codecov.io/gh/bug-ops/mcp-execution/graph/badge.svg?token=2UEW36O9AN&flag=mcp-cli)](https://codecov.io/gh/bug-ops/mcp-execution)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/bug-ops/mcp-execution)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)

Command-line interface that turns an MCP server into a typed TypeScript SDK a model programs against, so loops, joins and large results stay in code and only the answer reaches the context.

## Installation

### Pre-built binaries

Download from [GitHub Releases](https://github.com/bug-ops/mcp-execution/releases/latest):

```bash
# macOS (Apple Silicon)
curl -L https://github.com/bug-ops/mcp-execution/releases/latest/download/mcp-execution-cli-macos-arm64.tar.gz | tar xz

# macOS (Intel)
curl -L https://github.com/bug-ops/mcp-execution/releases/latest/download/mcp-execution-cli-macos-amd64.tar.gz | tar xz

# Linux (x86_64)
curl -L https://github.com/bug-ops/mcp-execution/releases/latest/download/mcp-execution-cli-linux-amd64.tar.gz | tar xz

# Linux (ARM64)
curl -L https://github.com/bug-ops/mcp-execution/releases/latest/download/mcp-execution-cli-linux-arm64.tar.gz | tar xz

# Windows (x86_64 or ARM64)
# Download mcp-execution-cli-windows-amd64.zip or
# mcp-execution-cli-windows-arm64.zip from the releases page
```

### From crates.io

```bash
cargo install mcp-execution-cli
```

The install uses the `Cargo.lock` shipped with the release, so dependency fixes arrive with a new release.

### From source

```bash
git clone https://github.com/bug-ops/mcp-execution
cd mcp-execution
cargo install --path crates/mcp-cli
```

> [!IMPORTANT]
> Requires Rust 1.100 or later for building from source.

## Usage

### Generate the SDK

```bash
# From config file (recommended)
mcp-execution-cli generate --from-config github

# With manual configuration
mcp-execution-cli generate github-mcp-server --env GITHUB_TOKEN=ghp_xxx
```

> [!TIP]
> Use `--from-config` to start a server you already configured, by name. See [Server names](#server-names).

### Discover and Call Tools

```bash
# List available servers
ls ~/.claude/servers/

# List tools in a server
ls ~/.claude/servers/github/

# Read the compact signature of every tool
cat ~/.claude/servers/github/catalog.ts

# Read one tool in full
cat ~/.claude/servers/github/createIssue.ts

# Call one tool: the arguments are one JSON object
mcp-execution-cli call --from-config github -- create_issue '{"owner":"myorg","repo":"myrepo","title":"Bug"}'
```

Use `call` for one tool and [`run`](#run) for a script. A tool file can also be run directly with `node`, but that bypasses the call journal, dry run and output budget of `run`. It starts a hidden `mcp-execution-cli helper` process: the binary is `$MCP_EXECUTION_CLI` when set, otherwise `mcp-execution-cli` on `PATH`. A set but unusable `MCP_EXECUTION_CLI` is an error and never falls back to `PATH`.

### Shell Completions

```bash
# Bash
mcp-execution-cli completions bash > /etc/bash_completion.d/mcp-execution-cli

# Zsh
mcp-execution-cli completions zsh > ~/.zsh/completions/_mcp-execution-cli

# Fish
mcp-execution-cli completions fish > ~/.config/fish/completions/mcp-execution-cli.fish
```

## Global Options

Every command accepts these:

- `-v, --verbose`: Debug-level logging
- `--format <FORMAT>`: Output format (`json`, `text`, `pretty`; default `pretty`)
- `--log-format <FORMAT>`: Diagnostic log format on stderr (`text`, `json`); falls back to
  `MCP_EXECUTION_LOG_FORMAT` when unset

## Commands

### `generate`

Generate the TypeScript SDK (one file per tool, a catalog and a runtime bridge):

```bash
mcp-execution-cli generate <SERVER> [OPTIONS]
```

**Options**:

- `--from-config <NAME>`: Start the configured server of this name ([Server names](#server-names))
- `--arg <ARG>`: Server command argument (repeatable; server command only)
- `--env <KEY=VALUE>`: Environment variable (repeatable; server command only; a repeated name is refused)
- `--cwd <CWD>`: Working directory for the server process (server command only)
- `--http <URL>`: Use HTTP transport
- `--sse <URL>`: Use SSE transport
- `--header <KEY=VALUE>`: HTTP headers (repeatable; `--http`/`--sse` only; a repeated name is refused; over plain `http://` to a non-loopback host they are sent unencrypted, with a warning)
- `--require-post-quantum`: Accept only a post-quantum hybrid TLS key exchange ([details](#post-quantum-key-exchange))
- `--connect-timeout-secs <SECS>`: Connection timeout (1-600s; conflicts with `--from-config`)
- `--discover-timeout-secs <SECS>`: Tool discovery timeout (1-600s; conflicts with `--from-config`)
- `--name <NAME>`: Custom server name for output directory
- `--servers-dir <PATH>`: Custom output directory
- `--observed-shapes <FILE>`: Result shapes recorded with `MCPBRIDGE_OBSERVE_SHAPES=<file>`, used as
  type hints for tools without an output schema
- `--dry-run`: Preview files that would be generated without writing to disk

The server's output directory is replaced as a whole. `generate` therefore refuses, with exit 2 and
also under `--dry-run`, a non-empty directory that holds no generated package (no `_meta.json` of
one), or a file in its place.

**Examples**:

```bash
# From config
mcp-execution-cli generate --from-config github

# Preview without writing
mcp-execution-cli generate --from-config github --dry-run

# Docker container with custom name
mcp-execution-cli generate docker \
  --arg=run --arg=-i --arg=--rm \
  --arg=ghcr.io/org/server \
  --env=API_KEY=xxx \
  --name=myserver
```

#### Post-quantum key exchange

By default an HTTPS connection offers a hybrid post-quantum group (`X25519MLKEM768`) first and still accepts a classical one. The first classical key exchange of a connection is reported by one warning on stderr, which names the server; it comes after the handshake and does not hold back the request. With an `https://` proxy the handshake with the proxy is observed too and can use up that single warning. `--require-post-quantum`, or `"requirePostQuantum": true` in an `http`/`sse` entry of a configuration file, accepts only a hybrid group over TLS 1.3:

```bash
mcp-execution-cli introspect --http https://api.example.com/mcp --require-post-quantum
```

It needs an `https://` URL (exit 2 otherwise), and a server without a hybrid group fails the connection (exit 3) with no fallback. It covers the key exchange only: the server certificate is still verified with classical signatures. It is refused with a server command and with `--from-config`. In a configuration file, a key that differs from `requirePostQuantum` only in case, `_` or `-` makes the entry unusable instead of being ignored.

### `call`

Call one tool of one server and print its result within the output budget:

```bash
mcp-execution-cli call <SERVER FLAGS> -- <TOOL> [JSON]
```

Server flags are those of `generate` (`--from-config`, `--http`, `--sse`, or a command). The tool name and an optional JSON object follow `--`. The result is printed as one compact JSON line; an empty success prints nothing; a tool error exits 3; a non-object or malformed JSON argument exits 2 without echoing it.

With `--from-config`, `call` compares the configured definition with the definition recorded by the generated server of that name (`--servers-dir <PATH>` selects its directory, default `~/.claude/servers`). A `--servers-dir` that holds no `_meta.json` for the server exits 2; in the default directory a missing one means nothing is checked. A changed definition exits 2 before anything starts; run `generate` again. Generated code applies the same check, and a server generated by an earlier version is not checked. Only recognised credential values are left out of the recorded digest, which is stored with the generated files; put any other secret in a variable with a credential name, such as `DB_PASSWORD`. An `http`, `https`, `ws` or `wss` URL without userinfo or connection parameters (`;password=…`) and a container image such as `auth-mcp:1.0` are not treated as credentials, so a secret in such a URL's host name, path or query (under a name that is not a credential word) does enter the digest. An image without registry whose name ends in a credential word, such as `vault-key:1.0`, is read as a secret, so a change of its tag is not detected.

```bash
mcp-execution-cli call --from-config github -- create_issue '{"title":"x"}'
mcp-execution-cli call --http https://api.example.com/mcp -- echo
```

### `run`

Run a TypeScript script against the generated servers with bounded output:

```bash
mcp-execution-cli run <SCRIPT|-> [OPTIONS] [-- ARGS...]
```

The script imports `mcp:<server-id>` (a server's tools) and `mcp:helpers` (`paginate`, `mapBounded`).

**Options**:

- `--servers-dir <PATH>`: Base directory of generated servers (default: `~/.claude/servers`)
- `--timeout <SECS>`: Run timeout, 1-600 (default 60)
- `--max-output <BYTES>`: Stdout printed before the rest is spilled to a private file (default 16384)
- `--max-stderr <BYTES>`: Stderr printed before the rest is spilled (default 4096)
- `--typecheck`: Run `tsc --noEmit` first; a type error exits 2 before node starts. Skipped with a note, and the script runs, when `tsc` is missing or when Node type definitions or the generated SDK's dependencies are not installed (run `npm install` in the server directory to enable the check); real type errors in the script still exit 2
- `--dry-run`: Execute only the tools listed under `reads` in the policy file; skip and report every other call
- `--policy <FILE>`: Policy for `--dry-run`, JSON `{"version":1,"reads":["github/list_issues"]}` (default: `mcp-execution/policy.json` in the per-user config directory)
- `--restrict`: Narrow file reads to the script, the servers directory and the run directory; no file writes, child processes or workers. Network is narrowed on Node.js 26 and later only. On Windows the flag needs Node.js 24 (exit 2 otherwise), so network is not narrowed there
- `--save <NAME>`: Save the script as a recipe in `~/.claude/skills/<server>/scripts/` after it exits 0; `--overwrite` replaces an existing one

**Output**: the first stdout line is `[mcp-execution <token>] run started`, every runner line carries the same token, and the last is `[mcp-execution <token>] script_status exit 0` (`exit N`, `signal N`, `timed out`). A cut stream is saved to a file and a notice names it. After a failed run a call summary lists the calls made and their state, never values. `--format json` prints one envelope.

**Exit codes**: 0 success, 1 other error, 2 invalid input, 3 server or tool error, 4 timeout, 5 a check found problems, 6 the script exited non-zero or was killed.

> [!WARNING]
> `run` is not a sandbox: the script runs with your user privileges. A script cannot read its own stdin under `run`.

### `scripts`

Inspect the saved scripts of a skill:

```bash
mcp-execution-cli scripts list --server github    # signatures only, no bodies
mcp-execution-cli scripts check --server github   # exit 5 on problems, changes nothing
```

`--skills-dir <PATH>` selects another skills directory, and `scripts check --servers-dir <PATH>` another servers directory; a leading `~/` is expanded in both. `scripts check` exits 2 when the server's `_meta.json` has another schema version, and a symlinked `_meta.json` is refused. A saved script starts with an `mcp-script` header (JSON in a leading block comment); `generate` and `skill` never touch the `scripts/` directory.

### `stats`

Print deterministic size figures of a generated server:

```bash
mcp-execution-cli stats github [--servers-dir <PATH>]
```

For the server's recorded definitions, all tool files, one tool file (mean) and `catalog.ts`, it prints bytes and estimated tokens (bytes divided by 4, always labelled an estimate) and how many tools declare an output schema. Missing data prints `not available`, never zero; the output is identical on every run; a `_meta.json` older than schema version 3 exits 2 with no figures.

### `drift`

Compare a live server's tool list with the metadata recorded at generation:

```bash
mcp-execution-cli drift --from-config github
```

Takes the server flags of `generate` plus `--name` and `--servers-dir` (pass the same values you gave `generate`). Exit 0: no drift. Exit 5: the lists or the server definition differ. Writes nothing.

### `introspect`

Show a server's capabilities, tools and, when it offers the Skills extension, the names and descriptions of its skills:

```bash
mcp-execution-cli introspect <SERVER> [OPTIONS]
```

**Configuration Modes**:

1. A configured server, by name (recommended):
   ```bash
   mcp-execution-cli introspect --from-config github
   ```

2. Manual configuration:
   ```bash
   mcp-execution-cli introspect github-mcp-server --arg=stdio
   ```

**Options**:

- `--from-config <NAME>`: Start the configured server of this name ([Server names](#server-names))
- `--arg <ARG>`: Server command argument (repeatable; server command only)
- `--env <KEY=VALUE>`: Environment variable (repeatable; server command only; a repeated name is refused)
- `--cwd <CWD>`: Working directory for the server process (server command only)
- `--http <URL>`: Use HTTP transport
- `--sse <URL>`: Use SSE transport
- `--header <KEY=VALUE>`: HTTP headers (repeatable; `--http`/`--sse` only; a repeated name is refused; over plain `http://` to a non-loopback host they are sent unencrypted, with a warning)
- `--require-post-quantum`: Accept only a post-quantum hybrid TLS key exchange ([details](#post-quantum-key-exchange))
- `--connect-timeout-secs <SECS>`: Connection timeout (1-600s; conflicts with `--from-config`)
- `--discover-timeout-secs <SECS>`: Tool discovery timeout (1-600s; conflicts with `--from-config`)
- `-d, --detailed`: Show full input/output schemas

**Examples**:

```bash
# From config with detailed schemas
mcp-execution-cli introspect --from-config github --detailed

# Manual with Docker
mcp-execution-cli introspect docker \
  --arg=run --arg=-i --arg=--rm \
  --arg=ghcr.io/github/github-mcp-server \
  --env=GITHUB_TOKEN=ghp_xxx

# HTTP transport with headers
mcp-execution-cli introspect --http https://api.example.com/mcp \
  --header "Authorization=Bearer token" \
  --header "X-Custom-Header=value"

# With custom timeouts
mcp-execution-cli introspect docker \
  --arg=run --arg=-i --arg=--rm \
  --arg=ghcr.io/slow-server \
  --connect-timeout-secs 60 \
  --discover-timeout-secs 120
```

### `skill`

Generate Claude Code skill files (SKILL.md) from generated tools:

```bash
mcp-execution-cli skill --server <SERVER_ID> [OPTIONS]
```

**Options**:

- `--server, -s <ID>`: Server identifier (required)
- `--servers-dir <PATH>`: Custom servers directory. Its absolute path is written into the skill; a path that cannot be written verbatim (more than 500 characters, or holding a single quote (`'` or U+2018 to U+201B), a backtick, `---`, control characters or host placeholders) is refused with exit 2; an `@` a skill host would read as a mention is refused
- `--output, -o <PATH>`: Custom output path
- `--skill-name <NAME>`: Custom skill name
- `--hint <HINT>`: Use case hints (repeatable)
- `--overwrite`: Overwrite existing SKILL.md
- `--catalog <static|at-load>`: How the skill gives its reader the tool catalog (default `static`, a pointer to `catalog.ts`). `at-load` also asks the host to run `mcp-execution-cli catalog --server=<id>` each time it loads the skill and pre-approves exactly that command; it cannot be combined with `--servers-dir`

A server id or skill name containing `---` is refused with exit 2. Text reported by the server stays data in the generated skill: nothing in it runs, is substituted or attaches a file when a host loads it.

**Examples**:

```bash
# Generate skill for GitHub server
mcp-execution-cli skill --server github

# With custom output and hints
mcp-execution-cli skill --server github \
  --output ~/.claude/skills/github/SKILL.md \
  --hint "managing pull requests" \
  --hint "code review"

# Overwrite existing skill
mcp-execution-cli skill --server github --overwrite

# Insert the catalog each time the skill is loaded
mcp-execution-cli skill --server github --catalog at-load --overwrite
```

> [!TIP]
> For optimal results, prefer using the MCP server (`mcp-execution-server`) for skill generation.
> The MCP server can leverage LLM capabilities to summarize tool descriptions and reduce
> context size, resulting in more concise and effective skill files.

### `catalog`

Print a generated server's `catalog.ts` for a skill generated with `--catalog at-load`:

```bash
mcp-execution-cli catalog --server <SERVER_ID> [--servers-dir <PATH>]
```

The output is escaped and bounded text for every `--format`, and a long catalog is cut between entries. The command exits 0 and names the file to read when it has no catalog to show. The `mcp-execution-cli` on the host's `PATH` must have this command: with an older install an at-load skill does not load.

### `server`

Inspect and approve the configured servers:

```bash
# List all configured servers
mcp-execution-cli server list

# Show detailed information about a server
mcp-execution-cli server info github

# Validate a configured server (the argument is its name, not a command)
mcp-execution-cli server validate github

# Approve a server that the project's .mcp.json declares
mcp-execution-cli server approve github
```

Servers are listed in name order, each with the `source` that decides and the `shadows` it hides; `sources` says which files were read. An entry this tool cannot use, such as another client's `"type": "ws"` or a bare `{"disabled": true}`, is listed with `"status": "unsupported"` and a `reason`; the other entries keep working. Other statuses are `available`, `unavailable`, `approval_required`, `rejected`, `invalid` and `blocked`.

#### Server names

`--from-config <NAME>` and `server` look the name up in this order, and the first source that holds it decides:

1. your Claude Code registrations for this project only (local scope, `~/.claude.json`);
2. the project's `.mcp.json`, in the current directory or above it;
3. your Claude Code registrations for every project (user scope);
4. `~/.claude/mcp.json`.

In a registration, `${VAR}` and `${VAR:-default}` are read from the environment; an unset variable without a default is an error. With `CLAUDE_CONFIG_DIR` set (an absolute path), `.claude.json`, the user settings and the default `servers` and `skills` directories are taken from it, and a skill written by `skill` names that directory; `~/.claude/mcp.json` stays.

A server of a project's `.mcp.json` comes with the repository, so it runs only after you approve it with `server approve <NAME>` on a terminal. The prompt shows the definition; any later change needs a new approval. A server rejected or disabled in Claude Code is not run. The approval covers the definition, not the files its command loads.

`approve` refuses a definition it would have to show with a secret hidden. Write the credential as `${NAME}`, or register the server in your local scope instead. Managed policy of Claude Code (`managed-mcp.json`, `allowedMcpServers`, `deniedMcpServers`) has no effect on `mcp-execution-cli`: a server denied in Claude Code can still be started by name or by flags. Where that matters, restrict the program itself ([#871](https://github.com/bug-ops/mcp-execution/issues/871)).

### `setup`

Validate the runtime environment for generated MCP tool execution:

```bash
mcp-execution-cli setup

# Output:
# ✓ Node.js v26.13.1 detected
# ✓ 2 MCP servers configured; `mcp-execution-cli server list` shows which can be started:
#     github (user scope, ~/.claude.json)
#     docs (mcp.json, ~/.claude/mcp.json)
# ✓ Made 13 TypeScript files executable
# ✓ Helper binary found: /usr/local/bin/mcp-execution-cli
# ✓ Runtime setup complete
```

Checks that a runtime for the generated `.ts` files is installed and that the helper binary (`$MCP_EXECUTION_CLI`, else `mcp-execution-cli` on `PATH`) is found, and makes generated TypeScript files executable (Unix only).

It also names the configured servers of every source that [`server list`](#server-names) reads, with the scope and file of each. It starts none of them and prints no command, URL, environment or header. A name is not a promise that the server can be started: `server list` shows its status. Only when no source holds a server does `setup` print an example configuration. A source that cannot be read, or a directory that cannot be searched, is a warning: the other checks still run, the exit status does not change, and `setup` does not say that no server is configured. Only a `~/.claude/mcp.json` that cannot be inspected at all is an error. With `--format json` the result carries `servers` (`id`, `source`), `sources`, `warnings`, `mcp_config_path` and `mcp_config_found`.

The runtime is Node.js 24.7.0 or newer (the end-of-life 25 line is not supported). Without one, `setup` runs a one-line `.ts` file with Bun, then Deno, and reports the first that works together with a caveat: `run`, `--typecheck` and `--restrict` still need Node.js. With `--format json` the result names it in `runtime` (`name`, `version`) and carries `caveat` (`null` for Node.js). When no runtime works, the command fails.

### `completions`

Generate shell completions:

```bash
mcp-execution-cli completions <SHELL>
```

> [!NOTE]
> Supported shells: bash, zsh, fish, powershell, elvish

## Features

- **Typed SDK**: One TypeScript file per MCP tool, plus a type-only catalog
- **Script Runner**: `run` with bounded output, call journal, type check, dry run and `--restrict`
- **Saved Scripts and Measurement**: `scripts`, `stats` and `drift`
- **Type-Safe**: Full TypeScript interfaces from MCP schemas
- **Multiple Transports**: stdio, HTTP, SSE, Docker
- **Shell Completions**: bash, zsh, fish, PowerShell, Elvish

## Security

- **No Code Execution by the Generator**: `generate` writes files and never runs them; running a generated tool is your decision
- **No Sandbox for `run`**: a script runs with your privileges; the journal, `--dry-run` and `--restrict` narrow and report but are not a security boundary
- **Command Injection Prevention**: All user input validated
- **Path Validation**: Rejects malicious paths
- **Template Security**: Handlebars escapes all user input

> [!WARNING]
> Never pass untrusted input directly to `--arg` or `--env` options.

## Related Crates

This crate is part of the [mcp-execution](https://github.com/bug-ops/mcp-execution) workspace:

- [`mcp-execution-core`](../mcp-core) - Foundation types
- [`mcp-execution-introspector`](../mcp-introspector) - MCP server analysis
- [`mcp-execution-codegen`](../mcp-codegen) - TypeScript code generation
- [`mcp-execution-files`](../mcp-files) - Virtual filesystem
- [`mcp-execution-skill`](../mcp-skill) - Skill generation
- [`mcp-execution-server`](../mcp-server) - MCP server

## MSRV Policy

Minimum Supported Rust Version: **1.100**

MSRV = stable minus two, raised in a minor release. 1.100 is a [one-time exception](https://github.com/bug-ops/mcp-execution#msrv-policy).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
