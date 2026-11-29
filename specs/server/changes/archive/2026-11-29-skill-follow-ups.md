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

# Delta: skill follow-ups (server)

Issues: #722, #724, #725, #726 (all done). Merged into [[../../spec]].

## ADDED

- `generate_skill` returns a `servers_dir` key for a custom directory (#724).
- §2, §15: re-export of `SkillDescription`, `SkillDescriptionError` (#722).

## MODIFIED

- `servers_dir` refusal. Old: any path `ServersDirText` refused, every `@` included. New: an `@` a skill host would read as a mention is refused (#725).

## REMOVED

None.

## Deviations

- The re-export was added during review.
