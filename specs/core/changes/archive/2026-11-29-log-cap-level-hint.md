---
tags:
  - sdd
  - delta
  - core
created: 2026-11-29
status: merged
related:
  - "[[../../spec]]"
---

# Delta: log cap level hint (core)

Issue: #713 (done). Merged into [[../../spec]].

## ADDED

None.

## MODIFIED

- `RmcpLogCap`. Old: each binary replaces the `trace` default with the base filter's max level hint. New: it also lowers every level of the parsed cap to that hint. The quiet profile list gains `catalog`.

## REMOVED

None.

## Deviations

- `sanitize_untrusted_text` is unchanged: the inert-text rules of #615 live in `mcp-skill`.
