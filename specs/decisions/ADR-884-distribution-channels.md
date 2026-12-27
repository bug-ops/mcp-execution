---
aliases:
  - ADR-884
  - distribution channels
tags:
  - sdd
  - decision
  - release
  - server
created: 2026-12-27
status: accepted
decided: 2026-12-27
related:
  - "[[../constitution]]"
  - "[[../server/spec]]"
---

# ADR-884: Distribution Channels of the MCP Server

> [!important]
> Decision record for #884, covering the channels added by #883 (MCP Registry) and #885 (plugin bundle), parent #879.
>
> **Status: accepted.** The server is listed as a `cargo` package now. An npm wrapper is built when users ask for
> one. An OCI image and an MCPB bundle are not built.

## 1. Context

The official MCP Registry accepts crates.io packages (`registryType: cargo`), so a listing needs no new packaging.
Editor galleries are narrower: the gallery code of VS Code (`bec937b615`, 2026-12-25) installs `npm`, `oci`, `pypi`
and `nuget` packages and reports other types as needing manual setup. A `cargo` install also needs a Rust toolchain at
the workspace MSRV and compiles from source.

## 2. Options

| Packaging | Decision | Reason |
|-----------|----------|--------|
| `cargo` package (crates.io) | adopted | exists already; enough for discovery |
| npm wrapper with per-platform optional dependencies and `mcpName` in `package.json` | when users ask | galleries can install it, a Node.js runtime is already required to run generated tools, and it can ship the server and the CLI. It needs an npm account and a new publish job, and npm provenance signatures are classical |
| OCI image on `ghcr.io` | rejected | the server starts commands from the user's configuration and writes into the user's home directory, which a container hides |
| MCPB bundle on GitHub releases | rejected | the VS Code gallery does not install it, one bundle per architecture is needed because the manifest selects by operating system only, and the desktop chat application it targets does not run the generated scripts |

## 3. MCP Registry entry

- `server.json` at the repository root (schema `2025-12-11`, vendored in `.github/schemas/` and checked in CI),
  name `io.github.bug-ops/mcp-execution`, one `cargo` package `mcp-execution-server` with `stdio` transport.
- The registry proves ownership by the line `mcp-name: io.github.bug-ops/mcp-execution` in the README that crates.io
  renders for that version. An HTML comment does not work, because crates.io strips comments.
- The release job `publish-registry` runs after `publish-crates`, waits for that README
  (`.github/scripts/wait-crate-readme.sh`), and publishes with `mcp-publisher` pinned by version and SHA-256. It holds
  `id-token: write` and builds no dependency. The GitHub release does not wait for it.
- Published versions are immutable: a metadata error is corrected by the next release.
- Publication authenticates with classical signatures only; this is a tracked post-quantum risk (#886).

## 4. Plugin bundle

`plugins/mcp-execution/` holds a plugin manifest, the MCP server entry (`command: mcp-execution-server`, installed by
the user), a byte-identical copy of the served skill `generate-tool-sdk`, a README and the licence texts. It ships no
executable and no package runner. Its version, `server.json` and the workspace share one version.

### Policy check: instructions from external sources

Rule 2.F of the [directory policy](https://support.claude.com/en/articles/13145358-anthropic-software-directory-policy)
(page dated 2026-10-27, read on 2026-12-27) says that "Instructional Software must not direct Claude to dynamically pull
behavioral instructions from external sources ... for Claude to execute". `generate_skill` returns a prompt, so it was
checked against that rule:

- the instructions in the prompt are compiled into the server; nothing is fetched when the tool runs;
- tool names, descriptions and keywords reported by the introspected server are data inside an explicit
  untrusted-data boundary, sanitized first ([[../server/spec]], [[../skill/spec]]);
- `save_skill` refuses content that a host would act on when it loads the skill.

No conflict was found. A change that lets fetched text act as instructions needs a new check.
