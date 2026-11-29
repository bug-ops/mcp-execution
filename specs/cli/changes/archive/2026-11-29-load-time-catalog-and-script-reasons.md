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

# Delta: load-time catalog, script reasons, log hint and test tooling (cli)

Issues done: #615, #712, #713, #704, #709, #710, #711. Merged into [[../../spec]].

## ADDED

- §2: the `catalog` subcommand and `skill --catalog {static,at-load}`.
- §8: `--catalog at-load`, the `catalog` command, its fallback lines and `MAX_LOAD_TIME_CATALOG_BYTES`.

## MODIFIED

- §4 log cap (#713). Old: only the cap default is replaced by the base filter's max level hint. New: every cap directive is also clamped to it.
- §8 order. Old: the segment directory is created before the `--overwrite` check and before rendering. New: rendering comes first; `at-load` with `--servers-dir`, and `---` in a server id or skill name, exit 2 with nothing written.
- §16 quiet profile: `catalog` joins `call`, `run` and `helper`.
- §17 `scripts check` (#712). Old: `file.ts: invalid header`, JSON list of file names. New: `<file>: <reason>`, JSON `{"file", "reason"}` objects (breaking, user-approved).
- §18 test environment (#704). Old: other binaries can still be flagged LEAK (open follow-up #704). New: `nextest-version` recommends 0.9.148; the #666 override is unchanged.
- FR-044.15: reports why a script is invalid.

## REMOVED

None.

## Deviations

- #709, #710 and #711 are test gating, a CI step and a doc sample; no spec text.

## Pending

- #616 (`--restrict` on Windows): the code is in this change, but the spec text of §17 and FR-041 still says "Unix only" and Windows refused. It is written only after the Windows CI leg passes, and #616 is not marked done until then.
