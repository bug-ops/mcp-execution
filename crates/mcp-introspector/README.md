# mcp-execution-introspector

[![Crates.io](https://img.shields.io/crates/v/mcp-execution-introspector.svg)](https://crates.io/crates/mcp-execution-introspector)
[![docs.rs](https://img.shields.io/docsrs/mcp-execution-introspector)](https://docs.rs/mcp-execution-introspector)
[![codecov](https://codecov.io/gh/bug-ops/mcp-execution/graph/badge.svg?token=2UEW36O9AN&flag=mcp-introspector)](https://codecov.io/gh/bug-ops/mcp-execution)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/bug-ops/mcp-execution)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)

MCP server introspection using the official [rmcp](https://docs.rs/rmcp) SDK.

## Installation

```bash
cargo add mcp-execution-introspector
```

> [!IMPORTANT]
> Requires Rust 1.100 or later.

## Usage

### Basic Introspection

```rust,no_run
use mcp_execution_introspector::Introspector;
use mcp_execution_core::{ServerId, ServerConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let introspector = Introspector::new();

    let server_id = ServerId::new("github").unwrap();
    let config = ServerConfig::builder()
        .command("npx".to_string())
        .arg("-y".to_string())
        .arg("@modelcontextprotocol/server-github".to_string())
        .env("GITHUB_TOKEN".to_string(), "ghp_xxx".to_string())
        .build()?;

    let info = introspector.discover_server(server_id, &config).await?;

    println!("Server: {} v{}", info.name, info.version);
    println!("Tools found: {}", info.tools.len());

    for tool in &info.tools {
        println!("  - {}: {}", tool.name, tool.description);
    }

    Ok(())
}
```

### Accessing Tool Schemas

```rust,no_run
use mcp_execution_introspector::ServerInfo;

fn print_schemas(info: &ServerInfo) -> Result<(), serde_json::Error> {
    for tool in &info.tools {
        println!("Tool: {}", tool.name);
        println!("Schema: {}", serde_json::to_string_pretty(&tool.input_schema)?);
    }
    Ok(())
}
```

> [!TIP]
> Tool schemas are JSON Schema objects that can be used for TypeScript type generation.

### Transport Support

```rust
use mcp_execution_core::ServerConfig;

// npx-based servers (stdio)
let config = ServerConfig::builder()
    .command("npx".to_string())
    .arg("-y".to_string())
    .arg("@modelcontextprotocol/server-github".to_string())
    .build()?;

// Docker-based servers (stdio)
let config = ServerConfig::builder()
    .command("docker".to_string())
    .arg("run".to_string())
    .arg("-i".to_string())
    .arg("--rm".to_string())
    .arg("ghcr.io/github/github-mcp-server".to_string())
    .build()?;

// HTTP/SSE servers
let config = ServerConfig::builder()
    .http_transport("https://api.example.com/mcp".to_string())
    .header("Authorization".to_string(), "Bearer token".to_string())
    .build()?;
# Ok::<(), mcp_execution_core::Error>(())
```

> [!NOTE]
> Supports **stdio**, **HTTP**, and **SSE** transports. `discover_server` dispatches on
> `ServerConfig`'s `Transport` variant; the HTTP/SSE path pins `max_sse_event_size` (16 MiB) to
> bound the streamable-HTTP response, matching `rmcp`'s own default explicitly rather than
> relying on it implicitly.

### Calling a Tool

`Introspector::connect` opens a `Session` with the same validation, transports and bounds as
discovery:

```rust,no_run
use mcp_execution_core::helper_protocol::ResultSource;
use mcp_execution_core::{ServerConfig, ServerId, ToolName};
use mcp_execution_introspector::{CallTimeout, Introspector, ToolCall};
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = ServerConfig::builder()
        .command("github-mcp-server".to_string())
        .build()?;
    let session = Introspector::new()
        .connect(ServerId::new("github")?, &config)
        .await?;

    let tool = ToolName::new("list_issues")?;
    let call = ToolCall::new(&tool, serde_json::Map::new(), ResultSource::Content);
    let timeout = CallTimeout::new(Duration::from_secs(60))?;
    let outcome = session.call_tool(call, timeout).await?;
    println!("{outcome:?}");

    session.close().await;
    Ok(())
}
```

## Features

- **Official SDK**: Uses [rmcp](https://docs.rs/rmcp) 3.12 for MCP communication (handshake requests protocol 2026-07-28)
- **Tool Discovery**: Extract all tools from any MCP server
- **Schema Extraction**: Get JSON schemas for tool parameters
- **Capability Detection**: Discover tools, resources, prompts support
- **Tool Calls**: A `Session` calls tools and classifies each reply
- **Security**: Command validation prevents injection attacks

## Types Reference

| Type | Description |
|------|-------------|
| `Introspector` | Stateless introspection service (`discover_server`) |
| `ServerInfo` | Discovered server metadata and tools |
| `ToolInfo` | Tool name, description, and JSON schema |
| `ServerCapabilities` | Flags for tools, resources, prompts support |
| `Session` | Live connection to one server (`Introspector::connect`) |
| `ToolCall`, `CallTimeout` | One invocation and its timeout (1-600 seconds) |
| `ToolCallOutcome` | Value, empty result, tool error or RPC error |

## How It Works

1. **Validate Config** — Check server configuration for security issues
2. **Connect** — Start the server process (stdio) or open an HTTP connection, then run the rmcp handshake
3. **Query** — List tools page by page, stopping as soon as the tool limit is exceeded
4. **Extract** — Parse tool definitions and schemas within size limits

`Introspector` holds no state: every call connects again.

## Related Crates

This crate is part of the [mcp-execution](https://github.com/bug-ops/mcp-execution) workspace:

- [`mcp-execution-core`](../mcp-core) - Foundation types (`ServerId`, `ServerConfig`)
- [`mcp-execution-codegen`](../mcp-codegen) - Uses introspection results for code generation
- [`rmcp`](https://docs.rs/rmcp) - Official Rust MCP SDK

## MSRV Policy

Minimum Supported Rust Version: **1.100**

MSRV = stable minus two, raised in a minor release. 1.100 is a [one-time exception](https://github.com/bug-ops/mcp-execution#msrv-policy).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
