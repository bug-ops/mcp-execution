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

# Delta: skill follow-ups (skill)

Issues: #721, #722, #723, #724, #725, #726 (all done). Follow-ups: #730, #731. Merged into [[../../spec]].

## ADDED

- §2, §9, §15: `SkillDescription`, `SkillDescriptionError` (#722).
- §2: the README compiles as doctests (#723).
- §4: counted nouns (#726).
- §6: the `servers_dir` serialized key (#724).
- §13: bounded read of the opened script file; on Windows reparse points are refused (#721).

## MODIFIED

### `server_description`

Old: `Option<String>`; "A `server_description` that a caller assigns to `GenerateSkillResult` itself is not bounded by the render."

New: `Option<SkillDescription>` (breaking).

### §6 `ServersDirText`

Old: free of backtick, `'`, `@` and U+2018 to U+201B; every `@` refused.

New: free of backtick, `'` and U+2018 to U+201B; an `@` a skill host would read as a mention is refused (user-approved).

### §6 serialization

Old: private `#[serde(skip)]` field, no wire change; a deserialized result renders the default directory.

New: serialized as `servers_dir` for a custom directory (breaking, user-approved).

## REMOVED

- The two §6 known limits stated as old text above.

## Deviations

- The crate-level example in `lib.rs` no longer passes a literal `~` path (same defect class as #723).
