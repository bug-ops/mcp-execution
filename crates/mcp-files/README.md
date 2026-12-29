# mcp-execution-files

[![Crates.io](https://img.shields.io/crates/v/mcp-execution-files.svg)](https://crates.io/crates/mcp-execution-files)
[![docs.rs](https://img.shields.io/docsrs/mcp-execution-files)](https://docs.rs/mcp-execution-files)
[![codecov](https://codecov.io/gh/bug-ops/mcp-execution/graph/badge.svg?token=2UEW36O9AN&flag=mcp-files)](https://codecov.io/gh/bug-ops/mcp-execution)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/bug-ops/mcp-execution)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)

In-memory virtual filesystem for MCP tools organization and export.

## Installation

```bash
cargo add mcp-execution-files
```

> [!IMPORTANT]
> Requires Rust 1.100 or later.

## Usage

### Basic Usage

```rust
use mcp_execution_files::{FileSystem, FilesBuilder};

let fs = FilesBuilder::new()
    .add_file("/mcp-tools/manifest.json", "{\"version\": \"1.0\"}")
    .add_file("/mcp-tools/createIssue.ts", "export function createIssue() {}")
    .build()
    .unwrap();

// Read files
let content = fs.read_file("/mcp-tools/manifest.json").unwrap();

// Check existence
assert!(fs.exists("/mcp-tools/createIssue.ts"));
```

### Directory Operations

```rust
use mcp_execution_files::FilesBuilder;

let fs = FilesBuilder::new()
    .add_file("/servers/github/createIssue.ts", "// code")
    .add_file("/servers/github/updateIssue.ts", "// code")
    .add_file("/servers/github/getIssue.ts", "// code")
    .build()
    .unwrap();

let files = fs.list_dir("/servers/github").unwrap();
assert_eq!(files.len(), 3);
```

### Integration with Code Generation

```rust
use mcp_execution_files::FilesBuilder;
use mcp_execution_codegen::{GeneratedCode, GeneratedFile};

let mut code = GeneratedCode::new();
code.add_file(GeneratedFile::new(
    "createIssue.ts".to_string(),
    "export function createIssue() {}".to_string(),
))
.unwrap();

let vfs = FilesBuilder::from_generated_code(code, "/servers/github")
    .build()
    .unwrap();

assert!(vfs.exists("/servers/github/createIssue.ts"));
```

> [!TIP]
> Use `from_generated_code` to seamlessly integrate with `mcp-execution-codegen` output.

### Export to Disk

```rust,no_run
use mcp_execution_files::{ExportOptions, FilesBuilder};
use std::path::Path;

let fs = FilesBuilder::new()
    .add_file("/createIssue.ts", "// code")
    .build()?;

// The target is one server's directory; its parent must exist
let target = Path::new("/home/user/.claude/servers/github");

// Default options (files are synced to disk before the export is published)
fs.export_to_filesystem(target)?;

// Or with custom options
let options = ExportOptions::default().with_atomic_writes(false);
fs.export_to_filesystem_with_options(target, &options)?;
# Ok::<(), mcp_execution_files::FilesError>(())
```

> [!CAUTION]
> Export replaces the target directory as a whole: files already there that the virtual filesystem
> does not hold are removed. Never pass a shared directory such as `~/.claude/servers` itself.
> When a user chooses the target, set `ExportOptions::with_replace_policy` to
> `ReplacePolicy::GeneratedPackageOnly`, which replaces only an empty directory or a generated
> package.

> [!NOTE]
> Paths are used as given (`~` is not expanded) and are validated against directory traversal.
> `ExportOptions::with_confine_to` additionally requires the target to resolve inside a base
> directory.

The export holds the target's parent directory while it stages and publishes, so a directory on the
way that is exchanged for a link does not redirect a written file. `FileSystem::export_to_target`
takes a `DirTarget` whose parent was already walked inside a base directory with
`mcp_execution_core::resolve_confined_segment`; its documentation lists the steps that still go by
path. A file more than 64 directories below the target refuses the export
(`FilesResourceKind::ExportDepth`).

### Parallel Export

The `parallel` feature (off by default) adds `FileSystem::export_to_filesystem_parallel`, which
writes the files of one directory in parallel with [rayon](https://docs.rs/rayon), one directory
after another. A tree with few files per directory gains little or nothing:

```toml
[dependencies]
mcp-execution-files = { version = "0.14", features = ["parallel"] }
```

## Features

- **In-Memory Storage**: Fast access without disk I/O during generation
- **Builder Pattern**: Fluent API for VFS construction
- **Strong Types**: Type-safe paths and error handling
- **Disk Export**: Write VFS contents to filesystem
- **Thread-Safe**: All types are `Send + Sync`

## Types Reference

| Type | Description |
|------|-------------|
| `FileSystem` | In-memory virtual filesystem |
| `FilesBuilder` | Builder for constructing FileSystem |
| `FilePath` | Validated file path (newtype) |
| `FileEntry` | Content and size of one file |
| `ExportOptions` | Options for disk export |
| `ReplacePolicy` | Which existing target an export may replace |
| `FilesError` | Error type for file operations |
| `FilesResourceKind` | Which export limit was exceeded |

## Performance

Export and virtual filesystem timings come from the Criterion benchmarks; reproduce them with:

```bash
cargo bench --profile bench-fast -p mcp-execution-files
```

## Related Crates

This crate is part of the [mcp-execution](https://github.com/bug-ops/mcp-execution) workspace:

- [`mcp-execution-core`](../mcp-core) - Foundation types used by this crate
- [`mcp-execution-codegen`](../mcp-codegen) - Generates code that this crate organizes

## MSRV Policy

Minimum Supported Rust Version: **1.100**

MSRV = stable minus two, raised in a minor release. 1.100 is a [one-time exception](https://github.com/bug-ops/mcp-execution#msrv-policy).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
