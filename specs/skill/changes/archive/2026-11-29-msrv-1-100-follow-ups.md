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

# Delta: shared bounded read and counted nouns (skill)

Issues: #730, #731. Merged into [[../../spec]].

## ADDED

- Nothing.

## MODIFIED

- Counted nouns: `counted` moved to `mcp-execution-core`; the "not covered" clause no longer holds.
- Script read: uses the core `read_bounded`; the open item is closed.

## REMOVED

- Nothing.

## Deviations

- None.
