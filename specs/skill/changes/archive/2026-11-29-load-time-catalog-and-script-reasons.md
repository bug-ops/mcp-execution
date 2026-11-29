---
tags:
  - sdd
  - delta
  - skill
created: 2026-11-29
status: merged
related:
  - "[[../../spec]]"
---

# Delta: load-time catalog, inert server text and script reasons (skill)

Issues: #615, #712 (both done). Merged into [[../../spec]].

## ADDED

- §5a "Inert Server Text": `to_inert_skill_text`, its six rules and the detectors (FR-043.9).
- §6: `CatalogInsertion::{Static, AtLoad}`, `ensure_no_delimiter`, the render check, `TemplateError::{DelimiterInName, NotInert}`.
- §7: save-path checks `LoadTimeCommand`, `RestrictedFrontmatterKey`, `AmbiguousFrontmatterDelimiter`; new generation guideline lines.
- §13: `InvalidScript`, `InvalidScriptReason` with `code()`.
- §14: "Landed (#615)", including the host oracle pinned to 2.1.332.
- §15: `CatalogInsertion`, `to_inert_skill_text`, `ensure_no_delimiter`, `InvalidScript`, `InvalidScriptReason`.

## MODIFIED

### FR-043.8

Old:

> bounded by the named catalog byte bound owned by [[../codegen/spec]], wrapped in the untrusted-data boundary with escaping, with a static fallback

New:

> opt-in (`skill --catalog at-load`, default `static`), bounded by `MAX_LOAD_TIME_CATALOG_BYTES` (below the codegen catalog bound), cut at an entry boundary, wrapped in the untrusted-data boundary with escaping, with a static fallback

### §4 field handling

Old: each server field passes `sanitize_untrusted_text`; `display_param_name`; `typescript_name` copied as recorded.

New: each server- and caller-derived field passes `skill_field`; `display_identifier` covers parameter keys and `typescript_name`; example parameters are omitted rather than rewritten; `cli_command` uses the requested `ServerSlug`.

### §2 and §15 `render_skill_md`

Old: `render_skill_md(context)`.

New: `render_skill_md(context, CatalogInsertion)` (breaking).

### §13 `check` report

Old: invalid files are reported by name only; "The report of a device-named script does not say why it is rejected (#712)."

New: each invalid script is reported once with its reason.

## REMOVED

- The "Deferred" decision on FR-043.8 and the Ask-first item "whether the optional load-time inclusion ships at all".

## Deviations

- The rules live in `mcp-skill`, not in `core::untrusted` (user-approved plan).
- A `---` in a server id or skill name is refused (`DelimiterInName`) rather than rewritten.
- The save path accepts argument placeholders and `@` mentions written by the author (user decision).
- The save path keeps refusing `${CLAUDE_SKILL_DIR}!` followed by a backtick span (user decision).
- The catalog command keeps its own regular-file check (#719).
