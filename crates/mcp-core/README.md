# mcp-execution-core

[![Crates.io](https://img.shields.io/crates/v/mcp-execution-core.svg)](https://crates.io/crates/mcp-execution-core)
[![docs.rs](https://img.shields.io/docsrs/mcp-execution-core)](https://docs.rs/mcp-execution-core)
[![codecov](https://codecov.io/gh/bug-ops/mcp-execution/graph/badge.svg?token=2UEW36O9AN&flag=mcp-core)](https://codecov.io/gh/bug-ops/mcp-execution)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/bug-ops/mcp-execution)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)

Foundation types, traits, and error handling for MCP Code Execution.

## Installation

```bash
cargo add mcp-execution-core
```

> [!IMPORTANT]
> Requires Rust 1.100 or later.

## Usage

### Server Configuration

```rust
use mcp_execution_core::{ServerConfig, ServerId};

let config = ServerConfig::builder()
    .command("docker".to_string())
    .arg("run".to_string())
    .arg("-i".to_string())
    .arg("--rm".to_string())
    .arg("ghcr.io/org/mcp-execution-server".to_string())
    .env("LOG_LEVEL".to_string(), "debug".to_string())
    .build()?;

let server_id = ServerId::new("github")?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

### Domain Types

```rust
use mcp_execution_core::{ServerId, ToolName};

// Type-safe identifiers prevent mixing up strings
let server = ServerId::new("github").unwrap();
let tool = ToolName::new("create_issue").unwrap();

assert_eq!(server.as_str(), "github");
assert_eq!(tool.as_str(), "create_issue");
```

> [!TIP]
> Strong types prevent accidentally passing a `ToolName` where a `ServerId` is expected.

> [!IMPORTANT]
> `ServerId::new`/`ToolName::new` enforce a UTS #39 `Identifier_Status=Allowed` invariant: every
> character must be an allowed Unicode identifier character. This rejects spaces and most
> punctuation (`@`/`+`/`(`/`&`/`<`/`>`/etc.) outright, closing a spoofing class where a hostile MCP
> server could publish a tool name that is visually near-identical to a legitimate one using
> invisible or confusable characters.

### Error Handling

```rust
use mcp_execution_core::{Error, Result};

fn process_server(id: &str) -> Result<()> {
    if id.is_empty() {
        return Err(Error::ValidationError {
            field: "id".to_string(),
            reason: "Server ID cannot be empty".to_string(),
        });
    }
    Ok(())
}
```

### Command Validation

`ServerConfigBuilder::build` and deserialization both run `validate_server_config`, so a
`ServerConfig` is validated by construction:

```rust
use mcp_execution_core::ServerConfig;

// A shell metacharacter in an argument is refused
let result = ServerConfig::builder()
    .command("npx".to_string())
    .arg("server; rm -rf /".to_string())
    .build();

assert!(result.is_err());
```

## Features

- **Strong Domain Types**: `ServerId`, `ToolName` instead of raw strings
- **Error Hierarchy**: Contextual errors with `thiserror`
- **Server Configuration**: Type-safe config with security validation
- **Command Validation**: Prevents command injection attacks
- **Thread-Safe**: All types are `Send + Sync`
- **Zero Unsafe**: No `unsafe` code blocks

## Types Reference

| Type | Description |
|------|-------------|
| `ServerId` | Unique server identifier (newtype over String) |
| `ToolName` | MCP tool name (newtype over String) |
| `ServerSlug` | Server identifier restricted to lowercase letters, digits and hyphens |
| `ServersDir`, `SkillsDir` | Resolved base directories for generated servers and skills |
| `ServerConfig` | Validated server configuration |
| `Transport` | Transport-specific config enum (Stdio, Http, Sse) |
| `Error` | Error type with contextual information |
| `Result<T>` | Alias for `std::result::Result<T, Error>` |

### Modules

| Module | Description |
|--------|-------------|
| `provenance` | `GenerationProvenance`/`ConfigFingerprint`/`ToolDigest` — SHA-256 digests and a `jiff::Timestamp` recording when and against what server state a `_meta.json` sidecar was generated |
| `untrusted` | `sanitize_untrusted_text`/`sanitize_untrusted_inline` — neutralizes attacker-controlled text (control chars, bidi overrides, invisible Unicode) before it reaches LLM-facing prompts or error messages |
| `metadata` | `ServerMetadata`, `METADATA_SCHEMA_VERSION`, shared generated-file naming constants |
| `annotations` | `ToolAnnotations` and `Hint` — the annotations a server declares for a tool |
| `helper_protocol` | Wire constants shared by the generated runtime bridge and the `mcp-execution-cli` helper |
| `cli` | Shared CLI types reused by the binaries (`OutputFormat`, `LogFormat`, `ExitCode`) |

Path confinement is exported at the crate root. `resolve_confined_dir`, `resolve_confined_file` and
`resolve_confined_segment` walk a path inside a base directory and return what they hold (`HeldDir`,
`FileTarget`, `DirTarget`), so a directory exchanged for a link after the walk does not redirect a
write. `resolve_confined_existing`, `write_confined_file`, `open_confined_write` and
`open_regular_file` work by path. Every write open truncates and writes a regular file only and
never blocks on a FIFO (on Windows, deduplicated files and cloud placeholders are refused too);
`HeldDir::publish_dir` hands the directory back in its `PublishError`, so
a failed publish can be retried.

Timestamps in this workspace are [`jiff::Timestamp`](https://docs.rs/jiff). Serialized as RFC 3339,
a fraction of a second drops its trailing zeros.

## Related Crates

This crate is part of the [mcp-execution](https://github.com/bug-ops/mcp-execution) workspace:

- [`mcp-execution-introspector`](../mcp-introspector) - MCP server analysis
- [`mcp-execution-codegen`](../mcp-codegen) - TypeScript code generation
- [`mcp-execution-files`](../mcp-files) - Virtual filesystem
- [`mcp-execution-skill`](../mcp-skill) - SKILL.md generation
- [`mcp-execution-server`](../mcp-server) - MCP server implementation
- [`mcp-execution-cli`](../mcp-cli) - Command-line interface

## MSRV Policy

Minimum Supported Rust Version: **1.100**

MSRV = stable minus two, raised in a minor release. 1.100 is a [one-time exception](https://github.com/bug-ops/mcp-execution#msrv-policy).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
