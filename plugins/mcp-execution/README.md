# mcp-execution plugin

Turns an MCP server into a typed TypeScript SDK. A model then writes scripts against the tools:
loops, joins and large results stay in code, and only the answer reaches the context.

The plugin adds the MCP server `mcp-execution` and the skill `generate-tool-sdk`, which describes
the introspect, categorize and generate workflow.

## Install first

The plugin ships no executable. Install these three yourself:

1. The MCP server `mcp-execution-server` and the command line program `mcp-execution-cli`
   (needs Rust 1.100 or later):

   ```bash
   cargo install --locked mcp-execution-server mcp-execution-cli
   ```

   Pre-built binaries are on the
   [releases page](https://github.com/bug-ops/mcp-execution/releases/latest).
2. A script runtime: Node.js 24.7.0 or newer (not the end-of-life 25 line). Generated tool files
   also run under Bun and Deno, but `mcp-execution-cli run` needs Node.js.

Both programs must be on the `PATH` of the host. `mcp-execution-cli setup` checks the runtime.

## What the plugin runs

- `mcp-execution-server`, started by the host as a local stdio MCP server.
- When you ask for an SDK, the server starts the command of the MCP server to introspect, with
  your privileges. Read that command before you allow the call.
- It writes generated files to `~/.claude/servers/<id>/` and skills to
  `~/.claude/skills/<id>/SKILL.md` (under `$CLAUDE_CONFIG_DIR` when that is set).

The generated scripts are not sandboxed. Read a script before you run it.

## Example prompts

- "Generate a TypeScript SDK for the GitHub MCP server started with `docker run -i --rm ghcr.io/github/github-mcp-server`."
- "Which MCP servers have I already generated code for?"
- "Create a skill for the generated `github` server."

## Privacy

The plugin collects no data and sends nothing to its authors: there is no telemetry. It runs on
your computer. The tool names and descriptions of an introspected server are shown to the model of
your host, under that host's terms. The MCP servers you name may connect to remote services, under
their own terms.

## Support and contact

- Questions and bug reports: [GitHub issues](https://github.com/bug-ops/mcp-execution/issues)
- Security reports: [private advisory](https://github.com/bug-ops/mcp-execution/security/advisories/new)

## License

[MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), at your option.
