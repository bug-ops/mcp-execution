---
aliases:
  - formal requirements
tags:
  - sdd
  - spec
  - formal
created: 2026-12-27
status: draft
related:
  - "[[../core/spec]]"
---

# Block: Formal requirements (`formal/`, Lean 4)

## 1. Scope

Requirements on path confinement, provenance digests and environment-variable names that are stated
in Lean 4 (issue #777). They span `mcp-execution-core`, `mcp-execution-skill`,
`mcp-execution-server` and `mcp-execution-files`, so they live in one block and
[[../core/spec]] links here.

- The model is `formal/McpExec/Model/`, the statements `formal/McpExec/Spec/`, the proofs
  `formal/McpExec/Proofs/`, and `formal/trace.yaml` maps each id below to them.
- The link between model and code is the differential test against the oracle
  (`formal/Oracle.lean`) and the tick map in section 3. Neither is a proof.
- SHA-256 is a parameter of the statements. A statement about digests assumes no collision among
  the preimages hashed in the two computations; there is no axiom.
- A digest is modelled as the hash bytes; the lowercase-hex encoding is not modelled.

## 2. Requirements

### CONF-001

**Priority**: must
**Formal**: invariant
**Formal target**: L2

WHEN `resolve_confined_path` accepts a call on Unix and no other process changes the tree THE SYSTEM
SHALL return a path whose directory is `canonical(base)/segment` or below, reached without a link:
the parent of the returned path for a `File` or `Directory` target, the returned path itself for no
target. With a target, the returned path SHALL be that directory followed by the target name, as the
caller spelled it. A `File` target SHALL be absent, a regular file or a special file (a FIFO, socket
or device). A `Directory` target SHALL be absent or a real directory. The requirement holds for
every `relative_dirs`; its one assumption is that the raw target name is byte-equal to its single
`Normal` component.

Statement: `confinedResult`.

### CONF-002

**Priority**: must
**Formal**: policy
**Formal target**: L2

WHEN `relative_target` or `RecipeName` with `file_name_of` accepts an input THE SYSTEM SHALL produce
a target name that meets the assumption of CONF-001, and directory components without `..` or a
root. WHEN `relative_subpath` accepts a path THE SYSTEM SHALL have found no `..` and no root in it.

Statements: `relativeTargetSimple`, `scriptFileNameSimple`, `relativeSubpathDescends`. The other two
callers of `resolve_confined_path` pass no target.

### CONF-003

**Priority**: must
**Formal**: invariant
**Formal target**: L2

On Unix:

1. WHILE every call of a walk sees a region that no directory entry leads out of, and that holds
   the directory named by the segment in the base, THE SYSTEM SHALL create directories only in the
   held base or in a directory of that region, also in a walk that fails (`createdInRegion`). This
   speaks about the identity of directories, not about their place.
2. WHILE no real directory is moved between the calls of a walk THE SYSTEM SHALL have every
   directory it creates, right after its creation, at `canonical(base)/segment` or below, reached
   without a link, also in a walk that fails. Links and files may change freely, directories may be
   added, and a directory may be removed (`createdUnderSegment`).
3. WHEN a walk is accepted THE SYSTEM SHALL end in a directory it opened as a real directory, and
   SHALL have opened again every name it tried to create, also after `AlreadyExists`; where that
   open did not give a directory, that name was resolved (`reopenedAfterCreate`).

Residuals, each stated as an existence theorem in which each step of the other process is at most
one rename: a real directory renamed away while the walk holds it takes the new directory with it
(`residualHeldDirMovedOut`); a directory renamed into the tree can receive a new directory
(`residualDirMovedIn`).

### CONF-004

**Priority**: must
**Formal**: invariant
**Formal target**: L2

WHEN the content of a `File` target is opened for writing on Unix AND unused inodes are empty AND
every directory entry along the parent of the returned path leads to the directory the walk held
there THE SYSTEM SHALL write in the directory the walk ended in, at that path under
`canonical(base)/segment` (`writeLandsInHeldDir`). THE SYSTEM SHALL NOT write through a link at the
last name (`writeRefusesTerminalLink`). "Writes" means where the open ends up, not what a later
rename does.

Residuals: the segment directory renamed aside and replaced by a link after the walk is followed by
the write into a directory the walk did not hold (`residualParentSwap`); a hard link made at the
target after the walk to a file also named outside `canonical(base)/segment` is written through
(`residualHardlink`). The same residual applies to the export of `mcp-execution-files`, which also
reopens the returned path.

### PROV-001

**Priority**: must
**Formal**: algorithm
**Formal target**: L2

The encoding of a JSON value SHALL be prefix-free up to key order, for lengths below 2^64
(`valueEncodingPrefixFree`, `valueEncodingIgnoresKeyOrder`). WHEN no two hashed preimages collide
THE SYSTEM SHALL produce equal `ToolDigest` values exactly when the projected tool lists are
permutations of each other (`toolDigestExact`). The projection of a tool is its name, description,
input and output schema up to key order, and, when annotations are present, the four hints.

### PROV-002

**Priority**: must
**Formal**: algorithm
**Formal target**: L2

The `ConfigFingerprint` preimage SHALL be equal exactly when the projection is
(`fingerprintPreimageExact`), and WHEN the two preimages do not collide the fingerprints SHALL be
equal exactly then (`fingerprintExact`). The projection is:

- `stdio`: command, working directory, argument count, sorted environment variable names.
- `http` and `sse`: the transport; for a URL `split_url` parses, `scheme://authority/path`, the
  sorted and deduplicated query-parameter names (a bare parameter is one marker) and whether
  userinfo is present; for any other URL one marker; the sorted header names, ASCII-lowercased and
  not deduplicated.

Consequences stated separately: all unparseable URLs with equal headers are alike
(`unparseableUrlsCollapse`); header values and the case of header names do not matter
(`headerCaseAndValuesIgnored`); argument and environment values do not matter
(`stdioValuesIgnored`).

### ENV-001

**Priority**: must
**Formal**: policy
**Formal target**: L2

The verdict of the environment-variable name check SHALL depend only on the ASCII-uppercased name
(`envVerdictIgnoresCase`). THE SYSTEM SHALL accept a name exactly when it is an ASCII identifier,
is not a listed name in any case and does not start with `DYLD_` in any case
(`envAcceptedExactly`). The length limit of `ServerConfig` is outside this requirement.

## 3. Tick map

Each kernel call of the model is one tick: before it an arbitrary other process acts. A reviewer of
the statements also reviews this table, because the sequential oracle cannot see the order of calls
or reach `AlreadyExists`.

| Model call | Rust function (`mcp-execution-core`) | System call |
|---|---|---|
| `openChild` | `DirHandle::child` | `openat` of one name, directory only, no follow |
| `statChild` | `DirHandle::child`, after a refused open | `statat`, no follow |
| `mkdirat` | `DirHandle::create` | `mkdirat` on the held directory |
| `canonicalize` | the walk, for an existing link in `relative_dirs` and for an existing `Directory` target | `canonicalize` |
| `terminalStat` | the terminal check, `DirHandle::entry` | `statat`, no follow |
| `openWrite` | `open_confined_write` | `open` with `O_CREAT`, `O_TRUNC`, `O_NOFOLLOW` |

Rules the model fixes for `child`:

- An open refused with `ENOENT` means missing, without a second call.
- After any other refusal `statat` decides: a link, something else, or missing. If it then sees a
  directory, the walk fails with `Io`.
- A missing name is created once and opened once more, whether the creation succeeded or returned
  `AlreadyExists`. Missing again is `Io`.
- In the part of `relative_dirs` walked again after `canonicalize`, a link or a gap is `Escape` and
  anything else that is not a directory is `NotADirectory`.

Rule for the terminal check:

- The answer of `canonicalize` for an existing `Directory` target is only checked against the
  segment directory; the returned path keeps the caller's spelling.
- A target name is resolved as the text of the joined path: `..` is the parent, and a trailing `/`
  or `/.` follows the last component and wants a directory.

## 4. Not modelled

Windows (no statement about the walk applies to it), case-insensitive file names, permissions, I/O
errors other than the ones above, name length limits, mounts. `create_dir_all(base)`,
`canonicalize(base)` and the open of the held base are taken as done: a walk starts with the base
held at its canonical path. `canonicalize` and the path lookup inside `open` are one tick in the
model and several steps in the kernel; CONF-003 holds for any answer of `canonicalize`.
`DefinitionFingerprint` and `resolve_confined_existing` are not modelled. A terminal name that is
not a single plain component is looked up by path, so only CONF-001 without interference and the
oracle cover it.

`canonicalize` in the model is the kernel's resolution. macOS `realpath(3)` also accepts `..` or a
trailing `/` after a non-directory, which the kernel and the model refuse, so there the code can
accept a link that the model answers with `Io`. CONF-001 still holds for such a call: the answer of
`canonicalize` for a link is walked again from the held segment directory without following links.
The differential test skips this shape on macOS only.

A link target ending in `/.` asks the kernel for a directory, but the model does not: it answers
for `f/.`, `f` a file, as for `f`. The differential test generates no such target. It also discards
the cases that follow 30 to 45 links, because the model takes one hop bound and the kernels give up
at different depths in that range.

## 5. See Also

- [[../core/spec]]
