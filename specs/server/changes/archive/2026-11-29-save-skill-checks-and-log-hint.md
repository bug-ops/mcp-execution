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

# Delta: skill tool checks and log hint (server)

Issues: #615, #713 (both done). Merged into [[../../spec]].

## ADDED

- `generate_skill` refuses a `server_id` holding `---` with `invalid_params`, before any filesystem access.
- `save_skill` refuses `LoadTimeCommand`, `AmbiguousFrontmatterDelimiter` and `RestrictedFrontmatterKey`; placeholders and `@` mentions are accepted.

## MODIFIED

- Log cap (#713). Old: only the cap default is replaced by the base filter's max level hint. New: every cap directive is also clamped to it.
- §14 resolved decision. Old: load-time catalog insertion (FR-043.8) is deferred by the user. New: landed in the CLI only (#615).

## REMOVED

None.

## Deviations

- The `---` refusal in `generate_skill` was added during implementation (lead instruction), so that no prompt is produced for a skill that cannot be saved.
