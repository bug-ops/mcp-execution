---
aliases:
  - ADR-670
  - 1.0 contract
tags:
  - sdd
  - decision
  - release
  - api
created: 2026-11-25
status: accepted
decided: 2026-11-25
decided-by: user (stable crate set, OD-1, OD-2, OD-3, OD-4, OD-5, per-tool digest deferral and its withdrawal)
related:
  - "[[../constitution]]"
  - "[[../README]]"
  - "[[../NFR-mcp-execution-2026-07-27]]"
  - "[[../core/spec]]"
  - "[[../cli/spec]]"
  - "[[ADR-529-rmcp-3-5-latest-promotion-revisit]]"
---

# ADR-670: The 1.0 API, Wire-Format and Release Contract

> [!important]
> Decision record for #670 (parent #669, API freeze #673 with #674 to #680).
>
> **Status: accepted.** Decided on 2026-11-25 by the user: all seven workspace crates are stable
> 1.x libraries, and the decisions of section 3. OD-3 (MSRV against semver) and the saved-script header version were
> decided on 2026-11-30. The numbered requirements are in [[../NFR-mcp-execution-2026-07-27#12. 1.0 Contract Requirements]].

## 1. Context

Anything public at 1.0.0 becomes a semver commitment. At 9473243 the specs say nothing about what 1.0 promises:
`#[non_exhaustive]` exists on one type; the `cli` and `server` libraries export their internals; one concept is
defined three times; foreign types (`rmcp`, `tracing-subscriber`) appear in public signatures; server ids are
`String`; CI has no semver check; the release workflow creates the GitHub Release before it runs tests, builds its
notes from `git log` and has no publish dry-run. The constitution says the MSRV is raised "in a minor release",
which sits unclearly beside library semver.

## 2. Decision taken

All seven crates (`mcp-execution-core`, `-introspector`, `-codegen`, `-files`, `-skill`, `-server`, `-cli`) are
declared stable 1.x libraries at one workspace version. Consequences: each needs a listed public surface
(`NFR-COM-031`, `NFR-COM-032`), a `#[non_exhaustive]` pass (`NFR-COM-042`), and `cargo semver-checks`
(`NFR-MNT-046`).

Not a user decision but recorded here as an assumption to confirm: lockstep versioning (`NFR-COM-030`), the
deprecation window of one minor release (`NFR-COM-045`), and that `--format text` and `--format pretty` are not
part of the CLI contract (`NFR-COM-065`).

## 3. Decisions on the Ask First points

| ID | Plan id | Question | Decision (2026-11-25) |
|----|---------|----------|------------------------|
| OD-5 | D1 | Public surface of `cli` and `server` (#675) | (a), narrower than the first proposal: `cli` exposes only `Cli` and `run` (`runtime` is `#[doc(hidden)]`); `server` hides `clock`, `state` and the output-directory re-exports |
| OD-4 | D2 | Foreign types (#678) | (c): `rmcp::ServerHandler` on the server only; core drops `log_filter`, the `tracing-filter` feature and `tracing-subscriber`; the cap policy is the `#[doc(hidden)]` `core::cli::RmcpLogCap` (workspace-internal, no copied helper); `handlebars` errors are boxed; `serde`, `serde_json`, `schemars`, `jiff`, and `clap`/`anyhow` on `cli`, are accepted. **Amended 2026-11-29 (#734, section 3.2):** `jiff` replaces the `chrono` accepted on 2026-11-25 |
| OD-1 | D3 | Rename "progressive" (#680) | (a): module `package`, `PackageGenerator`, `templates/package/`, flag `--servers-dir`, `examples/generated-package-usage.md`; no shim |
| none | D4 | Per-tool digests (#683) | Deferred past 1.0; if added, an optional `_meta.json` v3 field (`NFR-COM-053`); post-1.0 work in #688. **Amended 2026-11-25 (section 3.1):** landed before 1.0.0 |
| OD-2 | OD-2 | Wire compatibility window | (a): exact match for 1.x, a bump only in a major, additive optional fields inside a version. Saved-script header (decided 2026-11-30): `v` = 1, read by exact match for the whole 1.x line; any format change, including a new `v`, is a major release |
| OD-3 | none | MSRV raise against semver | (a), decided 2026-11-30: an MSRV raise is not breaking; a minor release only, never a patch, at most stable minus two (the 1.100 exception stands), recorded under `Changed` |

Also decided with the API freeze: the server-id slug rule `[a-z0-9-]{1,64}` is frozen with no hyphen-position rule
(#677, [[../core/spec]]).

### 3.1 Amendments (2026-11-25)

**D4, per-tool digests (#688).** The deferral is withdrawn: the user included #688 in the pre-1.0 batch. The digests
land as the optional `tools[].digest` field of `_meta.json` version 3, with no version bump and an unchanged aggregate
preimage. When the file would exceed the 1 MiB cap with digests, all are omitted with a warning. `drift` names changed
tools ([[../core/spec#7. Per-tool digests (#688)]]).

**Remaining public surface (#687), per item.**

| Item | Verdict |
|---|---|
| codegen `TemplateContext`, `ToolDefinition` | deleted |
| codegen `ToolSummary`, `CategoryInfo`, `ToolContext`, `IndexContext`, modules `package::types` and `common::typescript` | internal |
| codegen `BridgeContext`, `TemplateEngine`, module `template_engine` | `#[doc(hidden)]`, workspace-internal |
| codegen `PackageGenerator`, `TSCONFIG_JSON`, generator bounds, `GeneratedCode`, `GeneratedFile`, `ToolCategorization`, `convert_schema`, `ConvertedType`, `RenderStyle` | public |
| core `forbidden_*` and `env_name_charset_*` helpers | removed (no users) |
| core path-confinement primitives | public |
| server `GeneratedServerInfo::id` | `ServerSlug`; the listing skips other directories |
| core `read_bounded`, `BoundedBytes` (#730), `counted` (#731), added 2026-11-29 | `#[doc(hidden)]`, workspace-internal |

In the same batch the never-constructed `TemplateError::RegistrationFailed` and the unreachable
`OutputPathError::InvalidServerId` are removed (#691), and Windows reserved device names leave the slug rule (#696).

### 3.2 Amendments (2026-11-29)

**OD-4, date and time type (#734, user decision on the issue).** The accepted foreign date type is `jiff::Timestamp`
(`jiff` 1.x) in place of `chrono::DateTime<Utc>`: `chrono` is unmaintained (RUSTSEC-2026-0543). `chrono` leaves the
whole dependency tree, which needs `rmcp` 3.12 with `default-features = false`, and `deny.toml` no longer ignores the
advisory. Timestamps are still RFC 3339 UTC with `Z`; a serialized fraction drops trailing zeros (`.500Z` becomes
`.5Z`). The JSON schemas of the server results are unchanged in type, format and required fields. This is a breaking
change of `mcp-execution-core` and `mcp-execution-server`.

## 4. Consequences

- The decisions above are implemented with the API freeze (#673, #674 to #680) and the release pipeline (#672).
- The `cargo semver-checks` job of #679 blocks once the baseline release tag is 1.0.0 or later (#686,
  `NFR-MNT-046`). The `release` environment item of the crates.io trusted publishers (#706) is closed.
- Not yet done before the 1.0.0 tag: the confirmation that the semver step reaches all seven crates (NFR section
  12.6; #747, open, related to #669, not a sub-issue).
- The next release is 0.13.0 (dated 2026-11-30; being prepared, not tagged), not 1.0.0. It is the first run of the
  release graph and publishing script of #728 (NFR section 12.6). The semver promise stays not in force.

## 5. See Also

- [[../NFR-mcp-execution-2026-07-27]] — section 12, the requirements
- [[../README]] — the 1.0 contract index
- [[../constitution]] — the MSRV rule (II. Technology Stack)
