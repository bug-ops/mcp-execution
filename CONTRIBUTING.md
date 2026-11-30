# Contributing to MCP Code Execution

Thank you for your interest in contributing to MCP Code Execution! This document provides guidelines and instructions for contributing to the project.

## Table of Contents

- [Code of Conduct](#code-of-conduct)
- [Getting Started](#getting-started)
  - [Prerequisites](#prerequisites)
  - [Development Setup](#development-setup)
- [Development Workflow](#development-workflow)
  - [Code Style](#code-style)
  - [Testing Requirements](#testing-requirements)
  - [Documentation Requirements](#documentation-requirements)
  - [Dependency Cooldown](#dependency-cooldown)
- [Submitting Changes](#submitting-changes)
  - [Commit Messages](#commit-messages)
  - [Pull Request Process](#pull-request-process)
- [Running Benchmarks](#running-benchmarks)
- [Project Architecture](#project-architecture)
- [Getting Help](#getting-help)

---

## Code of Conduct

This project adheres to a code of conduct that we expect all contributors to follow. Please be respectful and constructive in all interactions.

---

## Getting Started

### Prerequisites

**Required:**
- Rust 1.100 or higher (Edition 2024)
- Cargo (comes with Rust)
- Node.js 22.18.0+ (23.6.0+ on the 23 line; for testing generated TypeScript code)
- Git

**Recommended:**
- Rust nightly toolchain (for formatting)
- cargo-nextest (faster test execution)
- cargo-llvm-cov (code coverage)

### Development Setup

1. **Clone the repository:**

```bash
git clone https://github.com/bug-ops/mcp-execution.git
cd mcp-execution
```

2. **Install required Rust toolchains:**

```bash
# Install stable toolchain (default)
rustup install stable

# Install nightly toolchain (for rustfmt)
rustup install nightly
```

3. **Install development tools:**

```bash
# Fast test runner (highly recommended)
cargo install cargo-nextest

# Code coverage tool
cargo install cargo-llvm-cov

# Optional: Security audit tools
cargo install cargo-deny cargo-audit

# Optional: Performance profiling
cargo install cargo-flamegraph
```

4. **Verify installation:**

```bash
# Run all tests
cargo nextest run --workspace

# Run doc tests
cargo test --doc --workspace

# Check code formatting
cargo +nightly fmt --all -- --check

# Run clippy lints
cargo clippy --all-targets --all-features --workspace -- -D warnings
```

If all commands pass, you're ready to contribute!

---

## Development Workflow

### Code Style

**This project strictly follows the [Microsoft Rust Guidelines](https://microsoft.github.io/rust-guidelines/agents/all.txt).**

Key requirements:

1. **Strong Types Over Primitives**
   - Use `ServerId`, `ToolName`, `SessionId` instead of raw `String`
   - Create newtype wrappers for domain-specific values
   - Example: `pub struct ToolName(String);`

2. **Error Handling**
   - Use `thiserror` for library crates (mcp-execution-core, mcp-execution-codegen, etc.)
   - Use `anyhow` ONLY in CLI crates (mcp-cli)
   - All errors must implement `std::error::Error`

3. **Public Types Must Be:**
   - `Send + Sync` (thread-safe)
   - `Debug` (implement or derive Debug)
   - Well-documented with examples

4. **Safety**
   - Zero `unsafe` blocks (current status: 0 unsafe)
   - Any `unsafe` code requires detailed documentation and justification

5. **Formatting**
   - Use nightly rustfmt: `cargo +nightly fmt --all`
   - Configuration in `rustfmt.toml`

6. **Lints**
   - Workspace-level lints in `Cargo.toml`
   - Clippy pedantic level enabled
   - All warnings treated as errors in CI

**Before committing:**

```bash
# Format code with nightly rustfmt
cargo +nightly fmt --all

# Run clippy with pedantic lints
cargo clippy --all-targets --all-features --workspace -- -D warnings

# Ensure no warnings in documentation
cargo doc --no-deps --all-features --workspace
```

### Testing Requirements

**All contributions must include tests.**

#### Unit Tests

- Place tests in the same file as the code: `#[cfg(test)] mod tests { ... }`
- Test all public functions
- Test error cases explicitly
- Use descriptive test names: `test_tool_generation_with_optional_params`

Example:
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_server_id_from_string() {
        let id = ServerId::new("github").unwrap();
        assert_eq!(id.as_str(), "github");
    }

    #[test]
    fn test_invalid_tool_name_returns_error() {
        let result = ToolName::new("");
        assert!(result.is_err());
    }
}
```

#### Integration Tests

- Place in workspace-level `tests/` directory
- Test end-to-end workflows
- Use `tempfile` for filesystem operations
- Clean up resources in tests

#### Running Tests

```bash
# Run all tests with nextest (fast, recommended)
cargo nextest run --workspace

# Run doc tests (nextest doesn't support these)
cargo test --doc --workspace

# Run specific test
cargo nextest run --test test_name

# Run tests with logging output
cargo nextest run --workspace -- --nocapture

# Run tests for specific crate
cargo nextest run -p mcp-execution-codegen
```

#### Code Coverage

```bash
# Generate coverage report
cargo llvm-cov --all-features --workspace --lcov \
  --output-path lcov.info nextest

# View HTML report
cargo llvm-cov --all-features --workspace --html nextest
open target/llvm-cov/html/index.html
```

**Coverage Requirements:**
- Aim for 70%+ overall coverage
- New code should have 80%+ coverage
- Critical paths must have 100% coverage

### Documentation Requirements

**Every public item must be documented.**

#### Documentation Standards

1. **Module-level documentation:**
```rust
//! Brief module description.
//!
//! Detailed explanation of what this module provides,
//! when to use it, and key concepts.
//!
//! # Examples
//!
//! ```
//! use mcp_execution_codegen::Generator;
//!
//! let gen = Generator::new();
//! ```
```

2. **Function documentation:**
```rust
/// Generates TypeScript code for an MCP tool.
///
/// Creates a standalone TypeScript file that can be executed
/// directly via Node.js CLI.
///
/// # Arguments
///
/// * `tool` - The MCP tool definition
/// * `options` - Code generation options
///
/// # Returns
///
/// Returns the generated TypeScript code as a `String`.
///
/// # Errors
///
/// Returns an error if:
/// - Tool schema is invalid
/// - Template rendering fails
///
/// # Examples
///
/// ```
/// use mcp_execution_codegen::{Generator, Tool};
///
/// let tool = Tool::new("my-tool");
/// let code = Generator::generate(&tool)?;
/// ```
pub fn generate(tool: &Tool, options: &Options) -> Result<String> {
    // ...
}
```

3. **Type documentation:**
```rust
/// Unique identifier for an MCP server.
///
/// Server IDs must be valid directory names and are used
/// to organize generated code files.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::ServerId;
///
/// let id = ServerId::from("github");
/// assert_eq!(id.as_str(), "github");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerId(String);
```

#### Checking Documentation

```bash
# Build documentation (warnings as errors)
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --workspace

# Open documentation in browser
cargo doc --open

# Check for missing documentation
cargo rustdoc -- -D missing_docs
```

### Dependency Cooldown

`.cargo/config.toml` sets `registry.global-min-publish-age = "7 days"`: when cargo resolves dependencies, it skips versions published less than 7 days ago. Builds from the existing `Cargo.lock` are unaffected. If only a too-new version meets a manifest requirement, cargo fails instead of skipping it. Cargo honours the key from 1.100 on.

To take an urgent security fix before it is 7 days old, override the check for that one command:

```bash
CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE=allow cargo update -p <crate> --precise <version>
```

The override also lifts the age check for any other dependency that command has to resolve, so review the `Cargo.lock` diff. Until the fix is 7 days old, a plain `cargo update` downgrades it again; update other crates by name (`cargo update -p <other>`).

A version taken this way also needs an exemption for the [lockfile age check](#lockfile-age-check) in CI.

Once Dependabot runs cargo 1.100 or later, the key may delay its security updates too. A delayed update opens no pull request. Two signals show it: the open Dependabot alert, with the error Dependabot records on it, and the `cargo deny` advisories check in CI (on pushes and weekly). Apply the override by hand.

#### Lockfile Age Check

Cargo applies the cooldown only while it resolves, so the "Lockfile Publish Age" CI job (`lockfile-age`) checks what is already written to `Cargo.lock`. It runs on pull requests and pushes, not on the weekly schedule. It fails if the registry index shows that a crates.io version absent from the baseline was published more recently than the cooldown. Path, git and other-registry dependencies are skipped; a version without a publish time only raises a warning.

In CI, pull requests and pushes run the same mode, `--since-release`: the baseline is the nearest release tag (`v[0-9]*.[0-9]*.[0-9]*`) before `HEAD` (a tag on `HEAD` itself does not count). Without such a tag, every crates.io entry is checked. A pull request is checked on its merge commit, so the result predicts that of the push after merging; removing an exemption too early, or raising the cooldown over a version added since the release, fails in the pull request itself.

A young version without an exemption, added since the last release, therefore keeps pushes red, which blocks the next release. While `master` is red for this reason, every pull request is red too, until the version is old enough or `master` gets an exemption.

The cooldown is the stricter of the values in `.cargo/config.toml` at the baseline and in your working tree. A change that lowers or removes it is still checked under the old value (a notice says so); the new value applies once the baseline contains it.

To run the check locally, pick exactly one mode (`--base` is for local use only) and run it from the repository root (Python 3.11+, network access, tags fetched):

```bash
# Only the versions your branch adds over master
python3 .github/scripts/check-lock-publish-age.py --base origin/master

# As in CI
python3 .github/scripts/check-lock-publish-age.py --since-release
```

Its tests are in `.github/scripts/check-lock-publish-age.test.sh`. The exit status tells you what went wrong:

- `1`, policy failure: a young version without an exemption, a malformed exemption line, or an invalid cooldown or TOML in your `.cargo/config.toml`.
- `2`, the check could not run: wrong usage or an absolute `PUBLISH_AGE_CONFIG`, Python older than 3.11, an unreadable or all-zero `--base`, an invalid config at the baseline, a git or network error, or a version missing from the index.

To accept a young version on purpose, add one line per version to `.github/publish-age-exemptions.txt`, including companion crates that arrive with it:

```text
# <crate> <version> <reason>
rmcp-macros 3.12.0 released together with rmcp 3.12.0 (#734)
```

The version is exact (`MAJOR.MINOR.PATCH`, optionally with `-pre` or `+build`): ranges and wildcards are rejected. Blank lines and `#` comments are allowed. The check reads exemptions from your working tree. Keep an entry until its version is older than the cooldown, even after the pull request merges: CI re-checks everything since the last release, so removing it earlier fails the check. Remove it afterwards; a leftover entry only raises a warning.

A Dependabot security pull request can bring in a young version and fail this check. Commit the exemption on that branch; Dependabot then stops rebasing the pull request.

#### Manifest Requirement Age

Every registry version requirement in a `Cargo.toml` must be met by a version published at least 7 days ago. The "Semver Check" CI job resolves the manifests without `Cargo.lock` under the cooldown and otherwise reports that a version "is too new". This fails the job once the baseline release tag is `v1.0.0` or later; with a 0.x baseline the error shows only in the job log.

Take an urgent fix into `Cargo.lock` only, with the override command above and a [lockfile age exemption](#lockfile-age-check). Raise the requirement in a later pull request, once that version is 7 days old.

#### When Semver Check Cannot Resolve

This happens when a fix needs a raised requirement right away (a new major or 0.y minor version), or when a yank leaves only too-new versions. The only way to unblock it is a temporary `exclude` of the affected crates in the semver step of `.github/workflows/ci.yml`, and a maintainer must approve it first.

`exclude` is one comma-separated string. Above the key, add one comment line per excluded crate, and remove the entry when that comment says:

```yaml
# Temporary (#<issue>, approved <date>): <crate>: <dep> <version> too new or yanked; remove from <date + 7 days>
```

A new workspace crate is excluded the same way until the first release that contains it:

```yaml
# Temporary (#<issue>, approved <date>): <crate> added after the baseline; remove after v<next release>
```

#### Dependabot Pull Requests

Only Cargo patch and minor pull requests are merged automatically, after CI. Review and merge GitHub Actions and npm (`.github/tools`) pull requests by hand: Dependabot security updates skip the 7-day cooldown.

---

## Submitting Changes

### Commit Messages

We use [Conventional Commits](https://www.conventionalcommits.org/) format:

```
<type>(<scope>): <subject>

<body>

<footer>
```

**Types:**
- `feat`: New feature
- `fix`: Bug fix
- `docs`: Documentation changes
- `style`: Code style changes (formatting, etc.)
- `refactor`: Code refactoring
- `perf`: Performance improvements
- `test`: Adding or updating tests
- `chore`: Maintenance tasks
- `ci`: CI/CD changes

**Scopes:**
- `core`: mcp-execution-core crate
- `codegen`: mcp-execution-codegen crate
- `introspector`: mcp-execution-introspector crate
- `files`: mcp-execution-files crate
- `server`: mcp-execution-server crate
- `cli`: mcp-cli crate
- `deps`: Dependency updates
- `docs`: Documentation
- `ci`: CI/CD workflows

**Examples:**

```
feat(codegen): add support for TypeScript generics

Implements generic type generation for tools with
parameterized schemas.

Closes #123
```

```
fix(cli): correct error handling in generate command

Previously, the command would panic on invalid input.
Now returns a proper error message.

Fixes #456
```

```
docs(README): update installation instructions

Added Node.js requirement and clarified MSRV.
```

### Pull Request Process

1. **Create a feature branch:**

```bash
git checkout -b feature/my-feature
# or
git checkout -b fix/issue-123
```

2. **Make your changes:**
   - Write code following style guidelines
   - Add tests for new functionality
   - Update documentation
   - Run local checks (format, clippy, tests)

3. **Before submitting:**

```bash
# Format code
cargo +nightly fmt --all

# Run all quality checks
cargo clippy --all-targets --all-features --workspace -- -D warnings
cargo nextest run --workspace
cargo test --doc --workspace
cargo doc --no-deps --all-features --workspace
```

4. **Create pull request:**
   - Fill out the PR template completely
   - Reference related issues
   - Describe changes clearly
   - List any breaking changes

5. **PR Review Checklist:**

- [ ] Code follows Microsoft Rust Guidelines
- [ ] All tests pass locally
- [ ] Code coverage is adequate (70%+)
- [ ] Documentation is complete and accurate
- [ ] Clippy lints pass with no warnings
- [ ] Code is formatted with nightly rustfmt
- [ ] Commit messages follow Conventional Commits
- [ ] No breaking changes (or clearly documented)
- [ ] Performance impact considered
- [ ] Security implications reviewed

6. **CI Checks:**

All PRs must pass:
- Formatting check (nightly rustfmt)
- Clippy lints (all targets, all features)
- Tests on Linux, macOS, Windows
- Tests on stable and beta Rust
- Code coverage upload to codecov
- MSRV check (Rust 1.100)
- Security audit (cargo-deny)
- Documentation build
- Benchmark build

A pull request that changes only files under `specs/`, or `CHANGELOG*`, `LICENSE*` and `SECURITY*` files in the repository root, skips these checks (a root `LICENSE*` change still runs the publish dry run). Changes to READMEs, `CONTRIBUTING.md`, `examples/` and `.github/` Markdown run everything, because tests read those files. The `crates/*/LICENSE-*` links also run everything: the `LICENSE*` exclusion matches only the repository root.

7. **Review Process:**
   - Maintainers will review your PR
   - Address feedback promptly
   - Keep PR focused and small (easier to review)
   - Be patient and respectful

8. **After Approval:**
   - Maintainer will merge using squash merge
   - Delete your feature branch

---

## Running Benchmarks

The project includes Criterion benchmarks for performance-critical code.

### Running Benchmarks Locally

```bash
# Run all benchmarks
cargo bench --workspace

# Run specific benchmark
cargo bench --bench codegen_benchmarks

# Run with profiling (for flamegraphs)
cargo bench --bench codegen_benchmarks -- --profile-time=5

# Build benchmarks only (fast, for CI)
cargo bench --no-run --profile bench-fast --workspace
```

### Benchmark Guidelines

1. **When to Add Benchmarks:**
   - Code generation functions
   - Template rendering
   - File system operations
   - JSON parsing/serialization
   - Any code in hot paths

2. **Benchmark Structure:**

```rust
use criterion::{black_box, criterion_group, criterion_main, Criterion};

fn benchmark_tool_generation(c: &mut Criterion) {
    c.bench_function("generate_10_tools", |b| {
        b.iter(|| {
            // Setup
            let generator = Generator::new();
            let tools = create_test_tools(10);

            // Benchmark (use black_box to prevent optimization)
            black_box(generator.generate_all(&tools))
        });
    });
}

criterion_group!(benches, benchmark_tool_generation);
criterion_main!(benches);
```

3. **Performance Targets:**
   - Code generation: <100ms for 10 tools
   - VFS export: <10ms per operation
   - Keep benchmarks fast (<30 seconds total)

---

## Project Architecture

### Workspace Structure

```
mcp-execution/
├── crates/
│   ├── mcp-execution-core/          # Foundation: types, traits, errors
│   ├── mcp-execution-introspector/  # MCP server analysis (uses rmcp SDK)
│   ├── mcp-execution-codegen/       # TypeScript code generation
│   ├── mcp-execution-files/         # Virtual filesystem
│   ├── mcp-execution-server/        # MCP server for generation
│   └── mcp-cli/           # CLI application
├── examples/              # Usage examples
├── docs/adr/              # Architecture Decision Records
└── tests/                 # Integration tests
```

### Dependency Graph

**No circular dependencies allowed:**

```
mcp-cli → {mcp-execution-server, mcp-execution-codegen, mcp-execution-introspector, mcp-execution-files, mcp-execution-core}
mcp-execution-server → {mcp-execution-codegen, mcp-execution-introspector, mcp-execution-files, mcp-execution-core}
mcp-execution-codegen → {mcp-execution-files, mcp-execution-core}
mcp-execution-introspector → {rmcp, mcp-execution-core}
mcp-execution-files → mcp-execution-core
```

### Key Technologies

- **rmcp 3.5+**: Official Rust MCP SDK (critical dependency)
- **Tokio**: Async runtime
- **Handlebars**: Template engine for code generation
- **Criterion**: Benchmarking framework
- **cargo-nextest**: Fast test runner

### Architecture Decision Records

Before making architectural changes, check existing ADRs in `docs/adr/`:

- ADR-004: Use rmcp official SDK
- ADR-010: Simplify to progressive loading only
- (See `docs/adr/` for complete list)

If proposing significant architectural changes, create a new ADR.

---

## Getting Help

- **Documentation**: Start with [README.md](README.md)
- **Examples**: Check [examples/](examples/) directory
- **Issues**: Search existing issues or create a new one
- **Discussions**: Use GitHub Discussions for questions
- **Security**: Report security issues privately (see SECURITY.md)

### Useful Resources

- [Microsoft Rust Guidelines](https://microsoft.github.io/rust-guidelines/agents/all.txt)
- [MCP Specification](https://spec.modelcontextprotocol.io/)
- [rmcp Documentation](https://docs.rs/rmcp)
- [Criterion Benchmarking](https://bheisler.github.io/criterion.rs/book/)
- [Conventional Commits](https://www.conventionalcommits.org/)

---

## Thank You!

Your contributions make this project better. We appreciate your time and effort! 🎉
