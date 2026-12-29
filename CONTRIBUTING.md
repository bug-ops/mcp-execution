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
  - [Formal Verification](#formal-verification)
- [Submitting Changes](#submitting-changes)
  - [Commit Messages](#commit-messages)
  - [Pull Request Process](#pull-request-process)
- [Releasing](#releasing)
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
- Node.js 24.7.0+, not 25 (for testing generated TypeScript code)
- Git

**Recommended:**
- Rust nightly toolchain (for formatting)
- cargo-nextest (faster test execution)
- cargo-llvm-cov (code coverage)
- cargo-sort (CI checks the dependency order in `Cargo.toml`)
- TypeScript (`tsc`, for the tests that type-check generated code; they skip without it locally and fail in CI)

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

# Cargo.toml dependency order check
cargo install cargo-sort

# Optional: Security audit tools
cargo install cargo-deny cargo-audit

# Optional: Performance profiling
cargo install flamegraph
```

To use the same TypeScript version as CI, install it from the committed lockfile and put it on `PATH`:

```bash
npm ci --prefix .github/tools --ignore-scripts
export PATH="$PWD/.github/tools/node_modules/.bin:$PATH"
```

4. **Verify installation:**

```bash
# Run all tests
cargo nextest run --all-features --workspace

# Run doc tests
cargo test --doc --all-features --workspace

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
   - Use `ServerId`, `ServerSlug`, `ToolName` instead of raw `String`
   - Create newtype wrappers for domain-specific values
   - Example: `pub struct ToolName(String);`

2. **Error Handling**
   - Use `thiserror` for library crates (mcp-execution-core, mcp-execution-codegen, etc.)
   - Use `anyhow` only in binaries: `mcp-execution-cli` and the `mcp-execution-server` entry point (`crates/mcp-server/src/main.rs`)
   - All errors must implement `std::error::Error`

3. **Public Types Must Be:**
   - `Send + Sync` (thread-safe)
   - `Debug` (implement or derive Debug)
   - Well-documented with examples

4. **Safety**
   - The workspace denies `unsafe_code`
   - The existing exceptions are platform calls and test-only environment changes; each carries a lint attribute with a `reason`
   - A new exception needs the same, plus a `// SAFETY:` comment on each block

5. **Formatting**
   - Use nightly rustfmt: `cargo +nightly fmt --all`
   - Default rustfmt settings; the repository has no `rustfmt.toml`

6. **Lints**
   - Workspace-level lints in `Cargo.toml`
   - Clippy pedantic level enabled
   - All warnings treated as errors in CI

**Before committing:**

```bash
# Format code with nightly rustfmt
cargo +nightly fmt --all

# Check the dependency order in Cargo.toml files
cargo sort --check --workspace --order package,lints,workspace,lib,bin,features,dependencies,build-dependencies,dev-dependencies

# Run clippy with pedantic lints
cargo clippy --all-targets --all-features --workspace -- -D warnings

# Ensure no warnings in documentation
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --workspace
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

- Place in the `tests/` directory of the crate under test (`crates/<name>/tests/`)
- Test end-to-end workflows
- Use `tempfile` for filesystem operations
- Clean up resources in tests

#### Running Tests

```bash
# Run all tests with nextest (fast, recommended)
cargo nextest run --all-features --workspace

# Run doc tests (nextest doesn't support these)
cargo test --doc --all-features --workspace

# Run a specific test by name
cargo nextest run --all-features --workspace -E 'test(test_name)'

# Run tests with their output shown
cargo nextest run --all-features --workspace --no-capture

# Run tests for specific crate
cargo nextest run --all-features -p mcp-execution-codegen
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
//! use mcp_execution_codegen::package::PackageGenerator;
//!
//! let generator = PackageGenerator::new().unwrap();
//! ```
```

2. **Function documentation:**
```rust
/// Validates `text` and keeps it unchanged.
///
/// # Errors
///
/// Returns an error if `text` is blank or longer than
/// `MAX_SKILL_DESCRIPTION_LENGTH` characters.
///
/// # Examples
///
/// ```
/// use mcp_execution_skill::SkillDescription;
///
/// assert!(SkillDescription::new("Acme tools").is_ok());
/// assert!(SkillDescription::new(" ").is_err());
/// ```
pub fn new(text: &str) -> Result<Self, SkillDescriptionError> {
    // ...
}
```

3. **Type documentation:**
```rust
/// Unique identifier for an MCP server.
///
/// A server ID names a directory on disk, so the constructor
/// rejects values that are not a single safe path segment.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::ServerId;
///
/// let id = ServerId::new("github").unwrap();
/// assert_eq!(id.as_str(), "github");
/// ```
pub struct ServerId(String);
```

#### Checking Documentation

```bash
# Build documentation (warnings as errors)
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --workspace

# Open documentation in browser
cargo doc --open

# Check one crate for missing documentation
cargo rustdoc -p mcp-execution-core --lib -- -D missing_docs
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

Dependabot updates indirect Cargo dependencies too. Until it runs cargo 1.100 or later, it ignores the cooldown while resolving, so its pull request can lock a version younger than 7 days and fail the [lockfile age check](#lockfile-age-check). To repair it, check out the branch, run `cargo update` with cargo 1.100 or later (every dependency moves to the newest version old enough), commit `Cargo.lock`, and correct the version numbers in the squash commit message. Dependabot then stops rebasing the pull request. Your push disables auto-merge, so merge it by hand.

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

Only Cargo patch and minor pull requests are merged automatically, after CI. A push by a person, "Update branch" included, disables auto-merge. Review and merge GitHub Actions and npm (`.github/tools`) pull requests by hand: Dependabot security updates skip the 7-day cooldown.

### Formal Verification

`formal/` holds a Lean 4 model with proofs of path confinement, the provenance digests and the environment variable name check, plus an executable model of credential masking; [`specs/formal/spec.md`](specs/formal/spec.md) states the requirements. `formal/trace.yaml` maps each requirement to its theorems and to the Rust sources they model. If you change one of those files, update the model too. `crates/mcp-formal-tests` compares the Rust code with the model; its tests are `#[ignore]`d, so the normal test run needs no Lean.

The tools and tasks are managed with [mise](https://mise.jdx.dev) (`.config/mise/`), on Linux x64 and arm64 and on Apple silicon:

```bash
mise install            # Lean, Python and uv at the locked versions
mise run formal:build   # build the Lean package
mise run formal:diff    # differential tests against the Lean oracle
mise run formal:gate    # proof gate
mise run formal         # all three
```

The gate scripts are not part of this repository: `formal:fetch-gate` fetches them from [`bug-ops/pjs`](https://github.com/bug-ops/pjs) at a pinned commit, so the gate needs network access.

Dependabot does not update three pins of the formal tooling, so a fix in any of them is not announced. Bump them by hand:

- `.config/mise/tasks/formal/fetch-gate`: `rev`, the `bug-ops/pjs` commit of the gate scripts. It must be on `main` there. CI runs these scripts, so read what changed in `formal/scripts/` since the current commit.
- `.config/mise/mise.lock`: the versions and checksums of Lean, Python and uv. Check their releases and security advisories, then run `mise lock --bump --platform linux-x64,linux-arm64,macos-arm64`. A newer Lean, or a new Python or uv minor version, needs an edit of `.config/mise/config.toml` first; Lean also needs one of `formal/lean-toolchain`, and Python one of `UV_PYTHON` in `.config/mise/tasks/formal/venv`.
- `formal/gate-requirements.txt`: the version of `fastyaml-rs`, the YAML parser of the gate, and the hashes of its wheels. Check its releases and advisories on PyPI.

A statement approval is a `statements_approved` file under `formal/events/`. The gate checks that its digest matches the statements, not who wrote it. When a pull request adds one, the reviewer confirms that a maintainer gave that approval.

Pull requests that change a path in `.github/formal-filters.yml` run the `formal-*` CI jobs. Every push to `master` runs them too, so it needs `bug-ops/pjs` to be reachable. A nightly run (`.github/workflows/formal.yml`) uses more differential cases.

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
- `skill`: mcp-execution-skill crate
- `server`: mcp-execution-server crate
- `cli`: mcp-execution-cli crate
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
cargo sort --check --workspace --order package,lints,workspace,lib,bin,features,dependencies,build-dependencies,dev-dependencies
cargo clippy --all-targets --all-features --workspace -- -D warnings
cargo nextest run --all-features --workspace --no-fail-fast
cargo test --doc --all-features --workspace
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --workspace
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

All pull requests must pass the `CI Success` job, which covers:
- Formatting (nightly rustfmt), `Cargo.toml` dependency order, Clippy and the documentation build
- Build, tests and doctests on Linux, macOS and Windows (stable Rust), and on Linux with beta Rust
- Tests on the oldest supported Node.js (24.7.0), and CLI tests with Node.js 26, Bun and Deno
- Linux release binaries against glibc 2.28 and Windows release binaries with a static Visual C++ runtime, when the publish dry run also runs
- Code coverage, uploaded to codecov
- MSRV check (Rust 1.100)
- Security audit (cargo-deny)
- [Lockfile publish age](#lockfile-age-check)
- `server.json` against the vendored MCP Registry schema
- Benchmark build
- Formal verification (Lean build, proof gate and differential tests), when a path in `.github/formal-filters.yml` changes
- Semver check against the latest release tag (a breaking change fails it once that tag is `v1.0.0` or later)
- Publish dry run, when manifests, `Cargo.lock`, `server.json`, license files, the CI or release workflow, or `.github/scripts/` change

A pull request that changes only files under `specs/` (other than `specs/formal/`, which runs the formal jobs), or `CHANGELOG*`, `LICENSE*` and `SECURITY*` files in the repository root, skips these checks (a root `LICENSE*` change still runs the publish dry run). Changes to READMEs, `CONTRIBUTING.md`, `examples/` and `.github/` Markdown run the checks, because tests read those files. The `crates/*/LICENSE-*` links also run them: the `LICENSE*` exclusion matches only the repository root.

7. **Review Process:**
   - Maintainers will review your PR
   - Address feedback promptly
   - Keep PR focused and small (easier to review)
   - Be patient and respectful

8. **After Approval:**
   - Maintainer will merge using squash merge
   - Delete your feature branch

---

## Releasing

A release has one version. Change it in all of these places:

- `Cargo.toml` (the workspace version and the workspace dependencies)
- `server.json` (`version` and the version of the package)
- `plugins/mcp-execution/.claude-plugin/plugin.json`

The release preflight rejects a tag that differs from the workspace or from `server.json`, and a test compares all of them.

Dependabot does not update two pins of the release pipeline. Bump them by hand:

- `mcp-publisher` in the `publish-registry` job of `.github/workflows/release.yml`: the version and the SHA-256 of the `linux_amd64` archive
- the MCP Registry schema in `.github/schemas/`, together with the `$schema` of `server.json`

---

## Running Benchmarks

The project includes Criterion benchmarks for performance-critical code.

### Running Benchmarks Locally

```bash
# Run all benchmarks
cargo bench --workspace

# Run specific benchmark
cargo bench -p mcp-execution-codegen --bench code_generation

# Run with profiling (for flamegraphs)
cargo bench -p mcp-execution-codegen --bench code_generation -- --profile-time=5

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
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use mcp_execution_files::FilesBuilder;

fn benchmark_vfs_build(c: &mut Criterion) {
    c.bench_function("build_one_file_vfs", |b| {
        b.iter(|| {
            FilesBuilder::new()
                .add_file("/mcp-tools/tool.ts", black_box("export {};"))
                .build()
        });
    });
}

criterion_group!(benches, benchmark_vfs_build);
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
│   ├── mcp-core/          # mcp-execution-core: types, errors, validation
│   ├── mcp-introspector/  # mcp-execution-introspector: MCP client (rmcp)
│   ├── mcp-codegen/       # mcp-execution-codegen: TypeScript generation
│   ├── mcp-files/         # mcp-execution-files: virtual filesystem and export
│   ├── mcp-skill/         # mcp-execution-skill: SKILL.md and saved scripts
│   ├── mcp-server/        # mcp-execution-server: MCP server
│   ├── mcp-cli/           # mcp-execution-cli: CLI application
│   └── mcp-formal-tests/  # mcp-execution-formal-tests: the code against the Lean model (not published)
├── formal/                # Lean 4 model and proofs
├── examples/              # Usage guides and a sample mcp.json
├── plugins/mcp-execution/ # Plugin bundle for the vendor's directory
├── server.json            # MCP Registry entry
└── specs/                 # Specifications; decision records in specs/decisions/
```

Directory names are shorter than package names: pass the package name to `cargo -p`. Integration tests live in each crate's `tests/` directory.

### Dependency Graph

Each crate depends only on the crates listed after the arrow (dev-dependencies are not shown). Do not introduce a cycle.

```
mcp-execution-cli          → {core, introspector, codegen, files, skill}
mcp-execution-server       → {core, introspector, codegen, files, skill}
mcp-execution-files        → {core, codegen}
mcp-execution-codegen      → {core, introspector}
mcp-execution-introspector → {core}
mcp-execution-skill        → {core}
mcp-execution-core         → (no workspace crates)
```

### Key Technologies

- **rmcp**: official Rust MCP SDK (critical dependency)
- **Tokio**: async runtime
- **Handlebars**: templates for the generated code and skills
- **jiff**: timestamps
- **Criterion**: benchmarks
- **cargo-nextest**: test runner

Versions and features are declared in the workspace [`Cargo.toml`](Cargo.toml).

### Specifications and Decision Records

Read [`specs/README.md`](specs/README.md) first: it describes the data flow and links the specification of each crate. A change to public API, behavior, error conditions or a cross-crate contract updates the affected `specs/<block>/spec.md` in the same change.

Before making architectural changes, check the records in [`specs/decisions/`](specs/decisions/). Record a significant new decision there as `ADR-<issue>-<slug>.md`.

---

## Getting Help

- **Documentation**: Start with [README.md](README.md)
- **Examples**: Check [examples/](examples/) directory
- **Issues**: Search existing issues or create a new one
- **Discussions**: Use GitHub Discussions for questions
- **Security**: Report security issues privately (see SECURITY.md)

### Useful Resources

- [Microsoft Rust Guidelines](https://microsoft.github.io/rust-guidelines/agents/all.txt)
- [MCP Specification](https://modelcontextprotocol.io/specification)
- [rmcp Documentation](https://docs.rs/rmcp)
- [Criterion Benchmarking](https://bheisler.github.io/criterion.rs/book/)
- [Conventional Commits](https://www.conventionalcommits.org/)

---

## Thank You!

Your contributions make this project better. We appreciate your time and effort! 🎉
