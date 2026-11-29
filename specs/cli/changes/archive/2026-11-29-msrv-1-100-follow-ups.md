---
tags:
  - sdd
  - delta
  - cli
created: 2026-11-29
status: merged
related:
  - "[[../../spec]]"
---

# Delta: bounded reads and counted nouns (cli)

Issues: #730, #731. Merged into [[../../spec]].

## ADDED

- `stats` first line and tool-count log lines use agreeing nouns (#731).

## MODIFIED

- `run --save` script read and dry-run policy read. Old: size from path metadata, then an unbounded read. New: type and
  size judged on the opened handle, bounded read (#730).

## REMOVED

- Nothing.

## Deviations

- The two reads share a crate-private helper `read_followed_file` in `runtime/policy.rs` (architect-approved).
