---
tags:
  - sdd
  - delta
  - server
created: 2026-11-29
status: merged
related:
  - "[[../../spec]]"
---

# Delta: jiff timestamps (server)

Issues: #734. Merged into [[../../spec]].

## ADDED

- Wire form and schema of `expires_at` and `generated_at`; an out-of-range modification time gives `None`.

## MODIFIED

- `Clock::now`, `TestClock`, `PendingGeneration`, result fields. Old: `chrono::DateTime<Utc>`. New: `jiff::Timestamp` (breaking).

## REMOVED

- The `chrono` foreign type and the `schemars` `chrono04` integration.

## Deviations

- The `expires_at` schema description reads `RFC 3339, UTC` instead of `ISO 8601`.
