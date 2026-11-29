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

# Delta: jiff timestamps and shared helpers (core)

Issues: #734, #730, #731. Merged into [[../../spec]].

## ADDED

- Provenance: wire form of `generated_at` (#734).
- Bounded read and counted nouns: `read_bounded`, `BoundedBytes`, `counted`, hidden (#730, #731).

## MODIFIED

- `generated_at`, `GenerationProvenance::new`. Old: `chrono::DateTime<Utc>`. New: `jiff::Timestamp` (breaking).
- Metadata size rule. Old: `take(MAX_METADATA_FILE_BYTES + 1)`. New: `read_bounded`.
- Foreign types, consumer table, workspace-internal list: updated to match.

## REMOVED

- The `chrono` foreign type.

## Deviations

- None.
