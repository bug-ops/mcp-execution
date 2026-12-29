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
in Lean 4 (issues #777, #915). They span `mcp-execution-core`, `mcp-execution-skill`,
`mcp-execution-server` and `mcp-execution-files`, so they live in one block and
[[../core/spec]] links here.

- The model is `formal/McpExec/Model/`, the statements `formal/McpExec/Spec/`, the proofs
  `formal/McpExec/Proofs/`, and `formal/trace.yaml` maps each id below to them.
- The link between model and code is the differential test against the oracle
  (`formal/Oracle.lean`) and the tick map in section 3. Neither is a proof.
- SHA-256 is a parameter of the statements. A statement about digests assumes no collision among
  the preimages hashed in the two computations; there is no axiom.
- A digest is modelled as the hash bytes; the lowercase-hex encoding is not modelled.
- CI runs the `formal-build`, `formal-verify` and `formal-diff` jobs of `ci.yml` when a path in
  `.github/formal-filters.yml` changes and on every push to `master`; `CI Success` needs them.
  `formal-verify` gives the verdict, on a fresh runner. `formal.yml` repeats them nightly with more
  differential cases.

## 2. Requirements

### CONF-001

**Priority**: must
**Formal**: invariant
**Formal target**: L2

WHEN `resolve_confined_dir` or `resolve_confined_file` accepts a call on Unix and no other process
changes the tree THE SYSTEM SHALL end in a directory at `canonical(base)/segment` or below, reached
without a link: the directory the returned `HeldDir` holds (the statement names that held
directory, not only the reported path). The reported path SHALL name that directory, followed for a
file by the target name. A file target SHALL be absent, a regular file or
a special file (a FIFO, socket or device). The requirement holds for every `relative_dirs` and every
`EntryName`.

Statement: `confinedResult`.

### CONF-002

**Priority**: must
**Formal**: policy
**Formal target**: L2

A target name SHALL be an `EntryName`: exactly one plain component, byte for byte. WHEN
`relative_target` or `RecipeName` with `file_name_of` accepts an input THE SYSTEM SHALL produce such
a name, and directory components without `..` or a root. WHEN `relative_subpath` accepts a path THE
SYSTEM SHALL have found no `..` and no root in it.

Statements: `relativeTargetSimple`, `scriptFileNameSimple`, `relativeSubpathDescends`. That
`EntryName::new` accepts exactly the model's names is checked by the oracle (`entry_name`).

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

`HeldDir::open_write` opens one name in a held directory for writing, on Unix:

1. WHEN the open succeeds THE SYSTEM SHALL change no entry of any other directory and no other entry
   of the held one, leave every other existing inode as it was, and open the inode the name leads to
   afterwards: the one it led to before, or a new one; a regular file, never a directory, a link or
   a special file (`writeStaysAtName`).
2. THE SYSTEM SHALL NOT open through a link at the name (`writeRefusesTerminalLink`).
3. WHILE every directory entry from the base down to the held directory still leads where the walk
   went THE SYSTEM SHALL open `name` in that directory, at the reported path under
   `canonical(base)/segment` (`writeLandsInHeldDir`).

The model has no file content. That the write changes the content of the opened file only, and of no
other file, is covered by the differential test alone, not by a statement. "Writes" means where the
open ends up, not what a later `rename` does.

Residuals: the held directory renamed out of the segment after the walk takes the write with it
(`residualHeldDirMovedOutWrite`); a hard link made at the name after the walk to a file also named
outside `canonical(base)/segment` is written through (`residualHardlink`). A directory exchanged
for a link at the old path is no longer followed, because the open goes through the held handle.

### CONF-005

**Priority**: must
**Formal**: invariant
**Formal target**: L2

WHEN `resolve_confined_existing` is called and no other process changes the tree THE SYSTEM SHALL:

1. return `base_dir` as spelled, without a filesystem call, for an empty `relative`, and refuse a
   root or `..` in it as `Escape`, also without a call (`existingWithoutLookup`);
2. return the joined path as joined when it does not resolve, for any reason (`existingMissing`);
3. otherwise return its link-free path when that is at or below `canonical(base_dir)`, and refuse it
   as `Escape` when it is not (`existingResolved`).

THE SYSTEM SHALL change nothing in any case: no call changes the state it sees
(`existingCreatesNothing`, which holds whatever another process does, as does the first clause).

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

### PROV-003

**Priority**: must
**Formal**: algorithm
**Formal target**: L2

Over a definition whose texts are already masked, the `DefinitionFingerprint` preimage SHALL be
equal exactly when the projection is (`definitionPreimageExact`), and WHEN the two preimages do not
collide the fingerprints SHALL be equal exactly then (`definitionExact`). A masked text is a list of
kept pieces and markers. The projection is:

- `stdio`: command, masked arguments in order, the environment as name and masked value in any
  order (names are unique), working directory (`definitionStdioExact`);
- `http` and `sse`: the transport, the masked URL, and the header names, ASCII-lowercased, sorted
  and not deduplicated; header values never enter (`definitionUrlExact`).

The statements take the pieces as given. Which parts of a text are credentials is PROV-004, which
has no statement, so no theorem covers masking followed by hashing.

### PROV-004

**Priority**: must
**Formal**: algorithm
**Formal target**: L0

WHEN `mask_argument`, `mask_env_value` or `mask_url` masks a text THE SYSTEM SHALL produce the pieces
that the model (`Model/Masking.lean`, a port of ADR-786 section 5) produces for it. This is checked by
the differential test only (`mask_argument`, `mask_env_value`, `mask_url`): there is no statement and
no proof.

Not stated:

- that no credential reaches a kept piece;
- that no real change of a definition is hidden by a marker;
- that the rules themselves are right: a mistake shared by ADR-786, the model and the code is not seen;
- `url_userinfo`;
- the masking of header values in the approval prompt.

## 3. Tick map

Each kernel call of the model is one tick: before it an arbitrary other process acts. A reviewer of
the statements also reviews this table, because the sequential oracle cannot see the order of calls
or reach `AlreadyExists`.

| Model call | Rust function (`mcp-execution-core`) | System call |
|---|---|---|
| `openChild` | `DirHandle::child` | `openat` of one name, directory only, no follow |
| `statChild` | `DirHandle::child`, after a refused open | `statat`, no follow |
| `mkdirat` | `DirHandle::create` | `mkdirat` on the held directory |
| `canonicalize`, `canonicalizeSegment` | the walk, for an existing link in `relative_dirs`: first the link, then the segment directory | `canonicalize` |
| `terminalStat` | the file target check, `DirHandle::entry` | `statat`, no follow |
| `metadata`, `canonicalize` | `resolve_confined_existing`: the joined path, then the base, then the joined path | `stat`, `canonicalize` |
| `openWrite` | `HeldDir::open_write` | `openat` of one name with `O_WRONLY`, `O_CREAT`, `O_TRUNC`, `O_NOFOLLOW`, `O_NONBLOCK`, then `fstat` of the opened file |

Rules the model fixes for `child`:

- An open refused with `ENOENT` means missing, without a second call.
- After any other refusal `statat` decides: a link, something else, or missing. If it then sees a
  directory, the walk fails with `Io`.
- A missing name is created once and opened once more, whether the creation succeeded or returned
  `AlreadyExists`. Missing again is `Io`.
- In the part of `relative_dirs` walked again after `canonicalize`, a link or a gap is `Escape` and
  anything else that is not a directory is `NotADirectory`.

Rule for an existing link in `relative_dirs` (#918): its `canonicalize` answer is compared with the
`canonicalize` answer for the segment directory, not with the caller's spelling of the segment. A
failure of either call is `Io`. The answer only says where to go: the way is walked again from the
held segment directory.

## 4. Not modelled

- Windows. The walk there holds a handle for every directory from the canonical base down and shares
  no deletion, so those directories cannot be renamed or removed while held; no statement about the
  walk applies to it.
- A `base_dir` of `resolve_confined_existing` that is relative or holds `..`: the model takes the base
  as names from `/`, so CONF-005 does not speak about such a spelling, which the function accepts.
  Links in the base are covered.
- Case-insensitive file names. Issue #918 (a segment spelled in another case) is covered by a Rust
  test only.
- File content; the other operations of `HeldDir` (`create_new`, `rename`, `publish_dir`,
  `hard_link`, `remove_file`), and `FileTarget::at` and `DirTarget::at`, which confine nothing.
- Any property of the masking rules: PROV-004 compares model and code and states nothing.
- A spelling of an output path as a directory: since #939 `resolve_skill_output_path` refuses spellings
  such as `notes/` and `a/.`, which the model's `relativeTarget` accepts.
- Permissions, I/O errors other than the ones above, name length limits, mounts.

`create_dir_all(base)`, `canonicalize(base)` and the open of the held base are taken as done: a walk
starts with the base held at its canonical path. `canonicalize` and a path lookup are one tick in the
model and several steps in the kernel; CONF-003 holds for any answer of `canonicalize`.

`canonicalize` in the model is the kernel's resolution. macOS `realpath(3)` also accepts `..` or a
trailing `/` after a non-directory, which the kernel and the model refuse, so there the code can
accept a link that the model answers with `Io`. CONF-001 still holds for such a call: the answer of
`canonicalize` for a link is walked again from the held segment directory without following links.
The differential test skips this shape on macOS only.

A link target ending in `/.` asks the kernel for a directory, but the model does not: it answers
for `f/.`, `f` a file, as for `f`. The differential test generates no such target. It also discards
the cases that follow 30 to 45 links, because the model takes one hop bound and the kernels give up
at different depths in that range.

A special file at the name is refused by the model (`not_regular`) and by `open_write`, which the
differential test runs for a FIFO with and without a reader. The kernel refuses the second case in the
open itself (`ENXIO`), before `fstat`; the code reports both as the same refusal.

## 5. See Also

- [[../core/spec]]
