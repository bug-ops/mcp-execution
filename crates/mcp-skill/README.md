# mcp-execution-skill

[![Crates.io](https://img.shields.io/crates/v/mcp-execution-skill.svg)](https://crates.io/crates/mcp-execution-skill)
[![docs.rs](https://img.shields.io/docsrs/mcp-execution-skill)](https://docs.rs/mcp-execution-skill)
[![codecov](https://codecov.io/gh/bug-ops/mcp-execution/graph/badge.svg?token=2UEW36O9AN&flag=mcp-skill)](https://codecov.io/gh/bug-ops/mcp-execution)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/bug-ops/mcp-execution)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)

Skill generation for generated MCP tool SDKs. Builds Claude Code skill files (`SKILL.md`) from the
`_meta.json` metadata file that `mcp-execution-codegen` writes next to a server's TypeScript tools.

## Installation

```bash
cargo add mcp-execution-skill mcp-execution-core
cargo add tokio --features macros,rt,fs,io-util
```

**Important:** Requires Rust 1.100 or later.

## Usage

Scan a generated server directory, build the context and render the skill. Paths are used as given,
so resolve the default `~/.claude` directories with `mcp-execution-core` rather than writing `~`
yourself.

```rust,no_run
use mcp_execution_core::{ServerId, ServerSlug, ServersDir, SkillsDir};
use mcp_execution_skill::{
    CatalogInsertion, build_skill_context, render_skill_md, resolve_skill_output_path,
    scan_tools_directory,
};
use std::io::Write as _;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let slug = ServerSlug::new("github")?;
    let server_dir = ServersDir::resolve(None)?.server(&ServerId::from(slug.clone()));
    let scan = scan_tools_directory(&server_dir).await?;

    let mut context = build_skill_context(&slug, &scan.tools, None, None, None);
    context.warnings.extend(scan.warnings);
    for warning in &context.warnings {
        eprintln!("warning: {warning}");
    }

    let skill = render_skill_md(&context, CatalogInsertion::Static)?;
    let target = resolve_skill_output_path(SkillsDir::resolve(None)?.as_path(), &slug, None).await?;
    // Fails instead of replacing an existing skill, in the directory the target holds.
    let mut file = target.dir().create_new(target.name())?;
    file.write_all(skill.as_bytes())?;
    println!("{} tools written to {}", context.tool_count, target.path().display());
    Ok(())
}
```

`render_skill_md` needs no language model. For a hand-written or model-written skill, use
`context.generation_prompt` instead.

## Features

- **Metadata scan** - `scan_tools_directory` reads `_meta.json` and checks that each listed tool has
  its `.ts` file. A `.ts` file the metadata does not list is left out and reported as a warning
- **Context building** - `build_skill_context` groups tools by category and picks examples
- **Direct rendering** - `render_skill_md` produces the final `SKILL.md`
- **Validation** - `extract_skill_metadata` checks a `SKILL.md` before it is saved
- **Inert text** - server metadata and use-case hints are rewritten so that a host loading the skill
  does not act on them. A caller-set description is not rewritten
- **Saved scripts** - the `scripts` module validates, stores, lists and checks scripts kept next to a
  skill. It never runs them

## Architecture

```text
_meta.json -> scan_tools_directory -> build_skill_context -> GenerateSkillResult
GenerateSkillResult -> render_skill_md -> SKILL.md
GenerateSkillResult.generation_prompt -> language model -> SKILL.md
```

## Examples

### Set the Description and Hints

By default the description is inferred from the tools. A `SkillDescription` is not blank and holds
at most `MAX_SKILL_DESCRIPTION_LENGTH` (1024) characters. A description you set is written as given,
and `render_skill_md` returns `TemplateError::NotInert` when a host would act on it. Use-case hints
beyond the limits are dropped or truncated, and `warnings` says so.

```rust
use mcp_execution_core::ServerSlug;
use mcp_execution_skill::{
    CatalogInsertion, SkillDescription, build_skill_context, extract_skill_metadata,
    render_skill_md,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let slug = ServerSlug::new("github")?;
    let hints = ["managing pull requests".to_string(), "code review".to_string()];
    let mut context = build_skill_context(&slug, &[], Some(&hints), None, None);
    context.server_description = Some(SkillDescription::new("Work with GitHub repositories")?);

    let skill = render_skill_md(&context, CatalogInsertion::Static)?;
    let metadata = extract_skill_metadata(&skill)?;
    assert_eq!(metadata.description, "Work with GitHub repositories");
    Ok(())
}
```

A custom skill name is a `SkillName`. It must follow the Agent Skills `name` rule and, to be saved,
equal the name of the skill's directory (`SkillName::in_directory`).

### Insert the Catalog at Load Time

`CatalogInsertion::AtLoad` makes the skill ask the host to insert the tool catalog when it loads.
Such a skill holds a load-time command, so `extract_skill_metadata` refuses it.

```rust
use mcp_execution_core::ServerSlug;
use mcp_execution_skill::{CatalogInsertion, build_skill_context, render_skill_md};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let slug = ServerSlug::new("github")?;
    let context = build_skill_context(&slug, &[], None, None, None);

    let skill = render_skill_md(&context, CatalogInsertion::AtLoad)?;
    assert!(skill.contains("mcp-execution-cli catalog --server=github"));
    Ok(())
}
```

### Name a Custom Servers Directory

By default the skill and prompt name `~/.claude/servers`. For another directory, pass it as a
`ServersDirText`. The path is written verbatim, so one that cannot be is refused: it must be
absolute, UTF-8, at most 500 characters, and free of control characters, backticks, single quotes
(`'` or U+2018 to U+201B), `---` and host placeholders. An `@` a skill host would read as a mention
is refused.

```rust,no_run
use mcp_execution_core::ServerSlug;
use mcp_execution_skill::{ServersDirText, build_skill_context, scan_tools_directory};
use std::path::Path;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new("/srv/mcp servers");
    let dir = ServersDirText::new(root)?;
    let slug = ServerSlug::new("github")?;
    let scan = scan_tools_directory(&root.join(slug.as_str())).await?;

    let context = build_skill_context(&slug, &scan.tools, None, None, Some(&dir));
    println!("{}", context.generation_prompt);
    Ok(())
}
```

A custom directory cannot be combined with `CatalogInsertion::AtLoad`. It is kept when a
`GenerateSkillResult` is serialized, as the `servers_dir` key, and checked again on deserialization.
Whether a path is absolute depends on the platform, so a value with a custom directory may not
deserialize on a different one.

## Types

| Type | Description |
|------|-------------|
| `ScanResult` | Parsed tools and non-fatal scan warnings |
| `ParsedToolFile` | Metadata of one tool |
| `ParsedParameter` | Metadata of one tool parameter |
| `GenerateSkillResult` | Context for rendering or prompting |
| `SkillCategory` | Tools grouped by category |
| `SkillTool` | Tool entry of a category |
| `SkillName` | Validated skill name |
| `SkillDescription` | Validated skill description |
| `ServersDirText` | Servers directory that a skill can name verbatim |
| `CatalogInsertion` | How the skill gives its reader the tool catalog |
| `SkillMetadata` | Name, description and counts read from a `SKILL.md` |

## Error Handling

| Error | Returned by |
|-------|-------------|
| `ScanError` | `scan_tools_directory` |
| `TemplateError` | `render_skill_md`, `ensure_no_delimiter` |
| `SkillMetadataError` | `extract_skill_metadata` |
| `SkillNameError` | `SkillName::new` |
| `SkillDirectoryMismatch` | `SkillName::in_directory` |
| `SkillDescriptionError` | `SkillDescription::new` |
| `ServersDirTextError` | `ServersDirText::new` |
| `OutputPathError` | `resolve_skill_output_path` |
| `scripts::ScriptError` | `scripts::parse_header`, `scripts::save`, `scripts::list` |

```rust,no_run
use mcp_execution_skill::{ScanError, scan_tools_directory};
use std::path::Path;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), ScanError> {
    match scan_tools_directory(Path::new("/srv/servers/github")).await {
        Ok(scan) => println!("{} tools", scan.tools.len()),
        Err(ScanError::MissingMetadata { path }) => eprintln!("regenerate the server: {path}"),
        Err(error) => return Err(error),
    }
    Ok(())
}
```

## Security

Server metadata is treated as untrusted input.

- **Metadata size** - `_meta.json` is limited to `MAX_FILE_SIZE` (1 MiB)
- **Tool count** - at most `MAX_TOOL_FILES` (1000) tools
- **Regular files only** - a `_meta.json` that is a link, FIFO or directory is refused
- **Frontmatter** - at most `MAX_FRONTMATTER_SIZE` (8 KiB); keys that change what a host may do are
  refused
- **Output confinement** - `resolve_skill_output_path` keeps a caller-supplied path inside the
  server's skill directory and refuses one of more than 16 components or 512 bytes

## Related Crates

This crate is part of the [mcp-execution](https://github.com/bug-ops/mcp-execution) workspace:

- [`mcp-execution-core`](https://crates.io/crates/mcp-execution-core) - Foundation types and traits
- [`mcp-execution-codegen`](https://crates.io/crates/mcp-execution-codegen) - TypeScript code generation
- [`mcp-execution-files`](https://crates.io/crates/mcp-execution-files) - Virtual filesystem
- [`mcp-execution-cli`](https://crates.io/crates/mcp-execution-cli) - CLI with the `skill` command

## MSRV Policy

Minimum Supported Rust Version: **1.100**

MSRV = stable minus two, raised in a minor release. 1.100 is a [one-time exception](https://github.com/bug-ops/mcp-execution#msrv-policy).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
