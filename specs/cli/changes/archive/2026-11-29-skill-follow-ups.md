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

# Delta: skill follow-ups (cli)

Issues: #721, #725 (done). Merged into [[../../spec]].

## ADDED

- `scripts list` and `scripts check` judge a script on the opened file with a bounded read; on Windows reparse points are refused (#721).

## MODIFIED

- `skill --servers-dir`. Old: every `@` refused. New: an `@` a skill host would read as a mention is refused (#725).

## REMOVED

None.

## Deviations

None.
