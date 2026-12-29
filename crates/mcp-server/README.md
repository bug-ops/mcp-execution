# mcp-execution-server

[![Crates.io](https://img.shields.io/crates/v/mcp-execution-server.svg)](https://crates.io/crates/mcp-execution-server)
[![docs.rs](https://img.shields.io/docsrs/mcp-execution-server)](https://docs.rs/mcp-execution-server)
[![codecov](https://codecov.io/gh/bug-ops/mcp-execution/graph/badge.svg?token=2UEW36O9AN&flag=mcp-server)](https://codecov.io/gh/bug-ops/mcp-execution)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/bug-ops/mcp-execution)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)

MCP server that generates a typed TypeScript SDK from MCP servers, leaning on the calling model's natural language understanding for tool categorization.

mcp-name: io.github.bug-ops/mcp-execution

## Installation

The server generates the SDK; calling the generated tools needs the command line program and a
script runtime too. Install all three:

1. The server and the command line program:

   ```bash
   cargo install --locked mcp-execution-server mcp-execution-cli
   ```

2. A script runtime: Node.js 24.7.0 or newer (not the end-of-life 25 line). Generated tool files
   also run under Bun and Deno, but `mcp-execution-cli run` needs Node.js. Check the setup with
   `mcp-execution-cli setup`.

`--locked` installs the dependency versions shipped with the release, so dependency fixes arrive
with a new release.

> [!IMPORTANT]
> `cargo install` needs Rust 1.100 or later.

Pre-built binaries are attached to each
[GitHub release](https://github.com/bug-ops/mcp-execution/releases/latest) as
`mcp-execution-server-<platform>.tar.gz` (`.zip` on Windows), for `linux`, `macos` and `windows`
on `amd64` and `arm64`. Releases up to 0.13.0 name the server binary and its archives
`mcp-execution`.

Or build from the workspace root:

```bash
cargo build --release -p mcp-execution-server

# Binary: target/release/mcp-execution-server
```

## Usage

### Running the Server

```bash
# Direct execution
mcp-execution-server

# Or via cargo
cargo run -p mcp-execution-server
```

> [!NOTE]
> The `mcp-execution-server` binary parses its command-line arguments: `--help`/`--version` are
> supported, and unknown arguments now exit with code 2 instead of being silently ignored.
> `--log-format {text,json}` selects the diagnostic log format written to stderr (default
> `text`); it falls back to the `MCP_EXECUTION_LOG_FORMAT` environment variable when the flag
> isn't passed. No existing `mcp.json` entry needs to change — this server takes no arguments
> by default.

### Claude Code Configuration

Add to `~/.claude/mcp.json`:

```json
{
  "mcpServers": {
    "mcp-execution": {
      "command": "mcp-execution-server"
    }
  }
}
```

> [!TIP]
> The server exposes 5 MCP tools for the complete workflow from introspection to skill generation.

### Programmatic Usage

```rust,no_run
use mcp_execution_server::GeneratorService;
use rmcp::ServiceExt;
use rmcp::transport::stdio;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let service = GeneratorService::new().serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}
```

## MCP Tools

Every tool carries a title and read-only and destructive annotations.

### `introspect_server`

*Introspect MCP server.* Connect to an MCP server and discover its tools. It starts the command it
is given.

```json
{
  "server_id": "github",
  "command": "npx",
  "args": ["-y", "@modelcontextprotocol/server-github"],
  "env": { "GITHUB_TOKEN": "..." },
  "cwd": "/srv/app"
}
```

`cwd` is optional. For a server registered in the host's configuration (local, project or user
scope) or in `~/.claude/mcp.json`, pass its command, arguments, `cwd` and every environment entry unchanged; only a credential value (under a name such as token, key or password, and not an `http(s)` or `ws(s)` URL without userinfo or connection parameters) may differ. The generated server records this definition, and a later call by name is refused when it differs from the registered entry.

### `save_categorized_tools`

*Generate TypeScript SDK.* Generate TypeScript files using the model's categorization.

```json
{
  "session_id": "uuid-from-introspect",
  "categorized_tools": [
    {
      "name": "create_issue",
      "category": "issues",
      "keywords": "create,issue,new,bug",
      "short_description": "Create a new issue"
    }
  ]
}
```

Blank categorization fields are rejected, and a non-empty directory that is not a generated package is not replaced. When the server lists no tools, `warnings` names a `SKILL.md` left from an earlier package.

### `list_generated_servers`

*List generated SDKs.* List all servers with generated SDK files. `generated_at` is an RFC 3339 timestamp; a fraction of a
second drops its trailing zeros, as in `expires_at` of `introspect_server`.

### `generate_skill`

*Prepare skill context.* Analyze generated files and return context for SKILL.md generation. A server id containing `---` is refused, because no skill for it could be saved. With a custom `servers_dir`, the result carries it back as the `servers_dir` key.

### `save_skill`

*Save skill file.* Save generated SKILL.md content to the filesystem. Content a host would act on when it loads the skill is refused: a load-time command (also one that forms once placeholders are substituted), any `---` inside the frontmatter, and frontmatter keys that change what the host may do or substitute (such as `hooks`, `allowed-tools` or `arguments`). Keep the frontmatter to `name` and `description`. A custom `output_path` stays inside the server's skill directory, names a file and has at most 16 components and 512 bytes.

> [!NOTE]
> Sessions expire automatically after 30 minutes with lazy cleanup.

## Served Skill

The server offers one skill, `generate-tool-sdk`, which describes how to use its tools. A client
with the Skills extension lists and reads it through `skills/list` and `skills/get`; any client can
read it as the resource `skill://generate-tool-sdk/SKILL.md`.

## Workflow

```text
introspect_server → Claude categorizes → save_categorized_tools → TypeScript files
                                                                        ↓
                                        SKILL.md ← save_skill ← generate_skill
```

## Features

- **5 MCP Tools**: Complete workflow from introspection to skill generation
- **No LLM API Required**: Claude handles categorization in conversation
- **Typed SDK Generation**: One TypeScript file per tool, a type-only catalog and a runtime bridge
- **Type-Safe**: Full TypeScript types from MCP JSON schemas
- **Session Management**: Automatic 30-minute session expiry

## Related Crates

This crate is part of the [mcp-execution](https://github.com/bug-ops/mcp-execution) workspace:

- [`mcp-execution-core`](../mcp-core) - Foundation types and traits
- [`mcp-execution-introspector`](../mcp-introspector) - MCP server analysis
- [`mcp-execution-codegen`](../mcp-codegen) - TypeScript code generation
- [`mcp-execution-files`](../mcp-files) - Virtual filesystem
- [`mcp-execution-skill`](../mcp-skill) - SKILL.md generation
- [`mcp-execution-cli`](../mcp-cli) - Command-line interface

## MSRV Policy

Minimum Supported Rust Version: **1.100**

MSRV = stable minus two, raised in a minor release. 1.100 is a [one-time exception](https://github.com/bug-ops/mcp-execution#msrv-policy).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
