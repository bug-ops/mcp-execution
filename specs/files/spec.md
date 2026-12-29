---
aliases:
  - mcp-execution-files spec
  - Virtual Filesystem spec
tags:
  - sdd
  - spec
  - files
  - security
created: 2026-07-27
status: documented
related:
  - "[[../constitution]]"
  - "[[../codegen/spec]]"
  - "[[../server/spec]]"
---

# Block: Virtual Filesystem & Export (`mcp-execution-files`)

> [!abstract]
> Path: `crates/mcp-files`. An in-memory, read-only VFS for generated tool
> files, plus a high-performance, **atomic** export to the real filesystem.
> Depends on `mcp-execution-codegen` (for `GeneratedCode` and its derived
> resource bounds) and, since #504, `mcp-execution-core` directly (for
> `confinement::{DirTarget, HeldDir, open_confined_write}`).

## 1. Responsibility

Stage `mcp-codegen`'s `GeneratedCode` (or any hand-built file set) entirely
in memory as a `FileSystem`, validate every path, then publish it to disk
such that:
- a process killed mid-export never leaves a half-written tree at the
  target path, and
- a failed export never corrupts a previously-published one.

## 2. Public API Surface

```rust
// crate root
pub use builder::FilesBuilder;
pub use filesystem::{ExportOptions, FileSystem, ReplacePolicy};
pub use types::{FileEntry, FilePath, FilesError, FilesResourceKind, Result};

pub struct FilePath(String); // validated: absolute ('/'-prefixed), no ".." component, no empty/"." components, Unix-style on all platforms
impl FilePath {
    pub fn new(path: impl AsRef<Path>) -> Result<Self>;
    pub fn as_path(&self) -> &Path;
    pub fn as_str(&self) -> &str;
    pub fn parent(&self) -> Option<Self>;
}

pub struct FileEntry { /* content: String */ }
impl FileEntry {
    pub fn new(content: impl Into<String>) -> Self;
    pub fn content(&self) -> &str;
    pub fn size(&self) -> usize;
}

pub struct FileSystem { /* files: HashMap<FilePath, FileEntry> */ }
impl FileSystem {
    pub fn new() -> Self;
    pub fn add_file(&mut self, path: impl AsRef<Path>, content: impl Into<String>) -> Result<()>;
    pub fn read_file(&self, path: impl AsRef<Path>) -> Result<&str>;
    pub fn exists(&self, path: impl AsRef<Path>) -> bool;
    pub fn list_dir(&self, path: impl AsRef<Path>) -> Result<Vec<FilePath>>;
    pub fn file_count(&self) -> usize;
    pub fn all_paths(&self) -> Vec<&FilePath>; // sorted
    pub fn files(&self) -> impl Iterator<Item = (&FilePath, &FileEntry)>;
    pub fn clear(&mut self);
    pub fn export_to_filesystem(&self, base_path: impl AsRef<Path>) -> Result<()>;
    pub fn export_to_filesystem_with_options(&self, base_path: impl AsRef<Path>, options: &ExportOptions) -> Result<()>;
    pub fn export_to_target(&self, target: &DirTarget, options: &ExportOptions) -> Result<()>; // #912
    #[cfg(feature = "parallel")]
    pub fn export_to_filesystem_parallel(&self, base_path: impl AsRef<Path>) -> Result<()>;
}

#[non_exhaustive]
pub enum ReplacePolicy { Always /* default */, GeneratedPackageOnly }
impl ReplacePolicy {
    pub fn check(self, target: impl AsRef<Path>) -> Result<()>; // writes nothing
}

// atomic default true; replace_policy default Always; confine_to default None
pub struct ExportOptions { pub atomic: bool, replace_policy: ReplacePolicy, confine_to: Option<PathBuf> }
impl ExportOptions {
    pub const fn new() -> Self;
    pub const fn with_atomic_writes(mut self, atomic: bool) -> Self;
    pub const fn with_replace_policy(mut self, policy: ReplacePolicy) -> Self;
    pub fn with_confine_to(mut self, base_dir: impl Into<PathBuf>) -> Self;
}

pub struct FilesBuilder { /* vfs: FileSystem, errors: Vec<FilesError> */ }
impl FilesBuilder {
    pub fn new() -> Self;
    pub fn from_generated_code(code: GeneratedCode, base_path: impl AsRef<Path>) -> Self;
    pub fn add_file(self, path: impl AsRef<Path>, content: impl Into<String>) -> Self;
    pub fn add_files<P,C>(self, files: impl IntoIterator<Item=(P,C)>) -> Self;
    pub fn build(self) -> Result<FileSystem>;
    pub fn build_and_export(self, base_path: impl AsRef<Path>) -> Result<FileSystem>;
    pub fn file_count(&self) -> usize;
}

pub const MAX_EXPORT_FILES: usize; // = mcp_execution_codegen::package::generator::MAX_GENERATED_FILES
pub const MAX_EXPORT_BYTES: usize; // = mcp_execution_codegen::package::generator::MAX_GENERATED_BYTES
```

## 3. Input Contract

`FilesBuilder::from_generated_code(code, base_path)` prefixes every
`GeneratedFile.path` with `base_path` (string concatenation, always
forward-slash, so VFS paths stay Unix-style even on Windows) and adds each
as a VFS file. `base_path` is typically `/mcp-tools/servers/<server-id>` or,
for `mcp-server`'s `save_categorized_tools`, the VFS root `/` (with the real
disk target supplied later to `export_to_target`).

## 4. `FilePath` Validation Rules

Rejects (as `FilesError::PathNotAbsolute` or `InvalidPathComponent`):
not starting with `/`; a `..` component (a name such as `notes..draft.ts` is accepted, #818); an empty component (doubled `//` or
trailing `/`); a bare `.` component; on Windows, a name it does not allow: a component with a `:`, or one ending in a
dot or a space. The **root path `/` itself** is valid
(no components to check). This validation exists specifically to close a
real bug (issue referenced in tests): an empty top-level component from
`"//x.ts"` used to make `base.join("")` resolve to `base` itself, letting a
single-file "group" swap the shared base directory wholesale in
`FilesBuilder::build_and_export`.

## 5. Atomic Export (`export_to_filesystem_with_options`)

`export_to_target` takes a `mcp_execution_core::DirTarget` ([[../core/spec]], #912): a held parent directory and the
name of the directory to publish. `export_to_filesystem*` keep their signatures: they check that the parent exists (so a
bare relative name is still `FileNotFound`), build a `DirTarget::at` and run the same implementation. A destination
ending in a path separator or `/.` is refused when a file or a link is there, and nothing is replaced. The export holds
the parent, never the target, because the target is renamed. On Windows nobody may hold the target directory or
anything below it during the call.

1. `check_export_bounds()` — file count ≤ `MAX_EXPORT_FILES`, total content
   bytes ≤ `MAX_EXPORT_BYTES`, and no file more than 64 directories below the
   target (`MAX_EXPORT_DEPTH`, private; #935) (CWE-400). A violation creates
   nothing. `build_and_export` measures the depth of its whole batch from
   `base_path`.
2. Stage:
   - If `options.confine_to` is set, the check of
     [[#Confinement check (`with_confine_to`)]].
   - Sweeps stale sibling artifacts from a **previous crashed** export of
     the *same* target (`sweep_stale_artifacts`, age-gated — see
     [[#Stale-artifact sweep]]), under `options.replace_policy`.
   - Creates a fresh sibling temp directory via `tempfile::Builder`
     (prefix `.{target-stem}.staging-...`) and opens it from the held parent
     (`HeldDir::open_dir`).
3. Writes every file into the staging directory, grouped by directory and one
   chain of handles at a time, so open handles are bounded by the depth. Each
   file is opened with `HeldDir::open_write` in its held directory, so modes come
   from the umask as before and nothing is written by path. No temp file or
   rename is needed, since the directory is invisible until step 4. With
   `options.atomic` each file gets a plain sync (`rustix::fs::fsync` on Unix,
   `File::sync_all` elsewhere), then on Unix one `File::sync_all` (`F_FULLFSYNC`
   on macOS) on the last written file flushes the drive cache for the whole
   export (#833). Without `options.atomic` nothing is synced.
4. Publish into the held parent (see [[#Publish and its retry]]).
5. On any failure before step 4 completes, the staging `TempDir`'s own
   `Drop` removes the partial tree — `target` is never touched.

This gives **per-call atomicity for a single `export_to_filesystem` call**,
and (via `FilesBuilder::build_and_export`, see below)
**per-top-level-group atomicity** for a multi-group batch — not
whole-batch atomicity across groups.

### Publish and its retry

No lock is taken between exports of one target, in one process or in several
(#933). The publish step is repeated instead, keeping two things across
attempts: the held staging directory, and everything moved aside so far. One
attempt:

1. If something is at the target (a link that leads nowhere does not count),
   `options.replace_policy` is checked ([[#Replace policy]]) and the target is
   moved aside to a unique `.{stem}.stale-{pid}-{nanos}-{seq}` sibling with
   `HeldDir::rename` (a directory rename can't replace a non-empty destination
   on any supported platform), where it is checked again (#942). Nothing moved
   aside is deleted before the publish has ended, so no tree is removed while the
   target is absent.
2. The staging directory is published with `HeldDir::publish_dir`, which gives
   the held directory back on failure ([[../core/spec]]), so every attempt
   compares the same directory and an exchanged staging name is never adopted.
   After the last attempt everything moved aside is deleted, as far as the
   policy allows ([[#Replace policy]]).

Another attempt follows when the target vanished between the look and the move,
or when the publish failed with the staging directory given back and either the
rename found the target occupied (`DirectoryNotEmpty`, `AlreadyExists`; the
occupant may be gone again by the time of the next look) or something is at the
target now; on Windows also for raw errors 5 (access denied) and 32 (sharing
violation) in a look, move or publish, and when the policy check finds that the
target kept changing. There are at most 200 attempts, with a
pause of 1 ms doubling to 32 ms (about 6 s together). The bound is that wide
because a lost attempt is not only another export's publish: on Windows any open
handle below a directory, another export's policy check or a virus scanner,
refuses its rename, and 20 attempts ran out there with two exports. Any other
failure, a refusal by the policy included, ends the publish.

Only a generated package in a non-empty directory (the sidecar rule of
[[#Replace policy]]) is taken for another export's work and supersedes what was
moved aside, under `Always` too: an empty directory, a file or any other
directory is not. A publish that ends without success, something having been
moved aside, therefore does this:

- `previous` is the newest package moved aside, or else the oldest entry that is
  not an empty directory. A later entry that is no package (under `Always`, one
  put there during this publish) was replaced by nothing and stays in its
  sibling; a later empty directory and everything older is deleted, as far as
  the policy allows;
- target absent or an empty directory: `previous` is renamed back (on Windows
  the empty directory is removed first) and the error that stopped the publish
  is returned. If the rename fails, the target is looked at again and these
  cases apply again; a rename that found the target occupied, or a transient
  failure, is retried within the same bound even if the target is absent by
  then;
- target holds a generated package: another export has superseded this one, so
  `previous` is deleted and the error is returned. An occupant that is gone by
  the time it is judged supersedes nothing: the target counts as absent;
- target holds anything else, or `previous` cannot be moved back: `previous` is
  kept and the error is `FilesError::RollbackFailed`, which names it (#817).
  `rollback` is the failed rename or look, or, when the target is taken and no
  rename was tried, says so. A later export of the same target may sweep that
  sibling if its policy allows. If the publish ended because a refused entry was kept
  ([[#Replace policy]]), the error names that entry instead.

So after an error the previous target is in place, or another export's package
has superseded it, or the error is `RollbackFailed`. Within the bound,
concurrent exports of one target all succeed and leave no sibling behind; the
target is the whole package of the publish made last, and a reader can see it
absent for a moment. Beyond the bound, exports of files that are no generated
package can end in `RollbackFailed` and leave siblings, since they supersede
nothing. The Windows handling rests on an assumption that only Windows CI
exercises.

### Replace policy

Publishing deletes everything at `target`. With
`ReplacePolicy::GeneratedPackageOnly` (#789) an existing `target` is replaced
only if it is an empty directory, or a directory whose `_meta.json` the core
reader `read_server_metadata` accepts, or refuses solely as `SchemaMismatch` or
`TooLarge` while `_runtime/mcp-bridge.ts` is a file (so older packages and
packages with an oversized sidecar can be regenerated; a sidecar whose content
was not validated proves nothing on its own). Anything else, including a regular file, a missing, symlinked or
malformed sidecar, fails with `FilesError::NotAGeneratedPackage` and nothing at
`target` changes. A symlinked `target` is judged by what it points at.
`ReplacePolicy::check` applies the same rule without writing, for early failure
and previews. The default, `Always`, keeps the replace-anything behavior for
library callers and `build_and_export`.

The check precedes the move and is not atomic with it, so under
`GeneratedPackageOnly` what was moved aside is judged again under its `.stale-*`
name before the publish (#942). A link that leads nowhere is refused at this
point, since one found at the target stays where it is. A refused entry is
returned to the target (a directory by a rename, a file or a link by a hard
link, which replaces nothing that arrived meanwhile) and the export fails with
`NotAGeneratedPackage`. If it cannot be returned, it is renamed to
`.{stem}.kept-{pid}-{nanos}-{seq}`, which no export deletes or sweeps, and the
error is `FilesError::RollbackFailed` naming it; `rollback` is the failed rename
or link. A hard link cannot be made of a Windows junction or directory symlink,
nor of anything on a file system without hard links: such an entry ends under
the `.kept-*` name although the target is free. On Windows both renames are
retried on a transient failure within the publish bound.

Every deletion of an entry moved aside, after the publish and in the sweep,
judges it again. What the policy refuses by then stays under its `.stale-*`
name, and the export does not report it: a directory accepted as empty and
filled since is such an entry. One accepted as empty is removed with a removal
that is not recursive, so content written after the judgement keeps it. A tree
that may go is first renamed to `.{stem}.trash-{pid}-{nanos}-{seq}`, so a removal
cut short leaves a name the sweep finishes rather than a partial package the
policy refuses.

The judgement and the removal of a package are two steps. What is written into a
generated package between them, through a handle or under its `.stale-*` name,
is removed with it. The policy of the export that deletes is the one that
applies: an export under `Always`, `build_and_export` included, deletes every
old `.stale-*` entry of the same target name, one that a
`GeneratedPackageOnly` export refused or had yet to judge included.

Other exports may rename `target` while `check` reads it by path. A refusal
therefore stands only after 3 refused looks in a row, 5 ms apart, each with the
same device and inode at `target` before and after (Windows has no such
identity in stable `std`, so only the count applies). A `target` that was
exchanged or vanished during a look is looked at again, up to 20 looks in all,
after which `check` returns `FilesError::IoError` of the kind `ResourceBusy` and
a publish takes it as contention. A missing sidecar in an unchanged
directory is a refused look. A genuine refusal takes about 10 ms.

### Stale-artifact sweep

`sweep_stale_artifacts` removes the `.{stem}.staging-*`, `.{stem}.stale-*` and
`.{stem}.trash-*` siblings left by a **previous process that was killed** before
its own `Drop`/rollback ran. Scoped to the exact target's name (`target_stem`),
so it never touches a concurrent sibling export's own in-flight artifacts. Gated
by `STALE_ARTIFACT_MIN_AGE` = 5 minutes (by mtime): a concurrent sibling's
staging directory and the previous output it displaced are younger than this
within a single export call, so a live export keeps what it needs to roll back.
The age says nothing about an entry that arrived at the target just before the
move and keeps its old mtime (#942): a `.stale-*` entry is therefore deleted only
if the sweeping export's [[#Replace policy]] would replace it. `.staging-*` and
`.trash-*` are what exports made or had cleared for deletion, and are removed
without a judgement. A `.{stem}.kept-*` sibling is never swept: it is its owner's
to remove.

### Confinement check (`with_confine_to`)

`ExportOptions::with_confine_to(base_dir)` is opt-in, defense-in-depth
against a caller-built `target` that was assembled by joining untrusted
input (e.g. a server id) onto a base directory: `PathBuf::join` silently
discards `base_dir` entirely if the joined component is absolute, and a
`..`-bearing component can walk back out of it even for a relative join.
The export canonicalizes the target's parent and `base_dir` and rejects it with
`FilesError::PathEscapesBase` unless the first starts with the second (a
canonicalization failure is a plain `FilesError::IoError`). The check is made
after the parent was opened; the staging directory is created in the checked
directory and then opened from the held parent, which fails unless the two are
one directory. A check that passed therefore applies to the directory written to.
Messages name the path as the caller gave it.
Only `export_to_target` and `export_to_filesystem_with_options` accept
`ExportOptions`, so this check is unavailable through `export_to_filesystem`
(which always uses `ExportOptions::default()`, `confine_to: None`) or
`export_to_filesystem_parallel` (which passes none). `mcp-cli`'s `generate`
command wires this in as a second
layer behind its primary guard (sanitizing the server-id-derived directory
name) — see [[../cli/spec#generate]].

### Symlink guard

`replace_file(dir, name, content)` replaces one file of a held directory: a new
temporary file, a full sync, a rename. It writes the bare top-level files of
`build_and_export` (through `write_file_atomic`, which holds the parent with
`FileTarget::at`) and the CLI's `SKILL.md` ([[../cli/spec]]).

Every call has a temporary file of its own, `.mcp-execution-{pid}-{number}.tmp`,
so of several writers of one file, in one process or in several, the last rename
wins with its complete content and on Unix none fails because of another (#941).
Windows refuses the rename for a moment while another writer or a reader holds
`name` (raw errors 5 and 32): it is retried up to 200 times, about 6 s together,
and a name held longer fails that call. The
name does not contain the target's, so it fits wherever the target's does. It is
created with `HeldDir::create_new_umask` (`O_EXCL`): an entry of any kind already
there, a planted symlink included, is never opened or followed (#501, #504), and
the next number is tried. The umask decides the mode. The temporary file is
removed when the write or the rename fails; a killed process can leave it
behind, and nothing sweeps it. Entries at the former name `{name}.tmp` are
neither used nor touched.

Staged files are not opened this way: they are opened through the held staging
directory (step 3 above). `touch_dir` sets the modification time with
`std::fs::set_times_nofollow` and creates no marker file in the target
(issues #505, #912).

### Non-goals / accepted gaps

- The stale-artifact sweep, the removal of staging and displaced directories and
  `ReplacePolicy::check` work by path, not through the held parent. If the parent
  directory or an ancestor of it is exchanged for a link during the call, they act
  on what the path then names: old `.{stem}.staging-*`/`.stale-*`/`.trash-*` entries there can
  be swept, the staging directory can be made and removed there, the replaced
  directory is removed by path, and the policy can judge another directory than
  the one displaced. No exported file is written outside the held parent.
- An entry the policy refuses stays under a `.stale-*` name, unreported, when a
  process is killed between the move aside and the second check of
  [[#Replace policy]], or when the entry was accepted as empty and filled later.
  Under `GeneratedPackageOnly` nothing removes it.
- A partial package that an earlier version left under `.stale-*`, or that a
  removal in place left there because the rename to `.trash-*` failed, is no
  generated package and stays in the same way.
- Concurrent exports of the **same** target are not locked against each other
  ([[#Publish and its retry]]): one can be overwritten by another, and contention
  that outlasts the retry bound fails an export. `mcp-server` serializes its own
  calls ([[../server/spec#5. Per-Resource Locking]]).
- A process killed **between** the two renames of a publish leaves
  `target` transiently absent, with the previous export sitting at a
  `.stale-*` sibling until a later export's sweep reclaims it, if that export's
  policy allows — accepted as
  a louder failure mode (a visibly missing directory) than the silent
  broken-import bug this design replaces.

## 6. `FilesBuilder::build_and_export`

Unlike `FileSystem::export_to_filesystem` (which treats `base_path` as
exclusively owned, replacing it wholesale), `build_and_export` treats
`base_path` as a **shared** directory (e.g. `~/.claude/servers/`) that other
independent batches (other servers) already occupy. `base_path` is first expanded through the core `expand_home` (a leading
`~` component, a bare `~` included; an unusable home maps to `FilesError::HomeDirectory { source: HomeDirError }` (#657; no longer an I/O-kind `IoError`), so a direct `build_and_export` caller can match on the `HomeDirError` variant, and the CLI classifier maps `UnsupportedUserHome` (a `~name` path, #647) to `INVALID_INPUT` and `Unknown` and `NotAbsolute` to the general error code):

1. Whole-batch bound check (`vfs.check_export_bounds()`) up front — a
   payload crafted as many small per-group files could otherwise bypass the
   per-group check each `export_to_filesystem` call performs on its own.
2. Splits the VFS by top-level path component into a `BTreeMap<String,
   FileSystem>` of groups (deterministic alphabetical publish order) plus a
   list of bare top-level files (no subdirectory).
3. Each **group** (a real subtree, e.g. `github/createIssue.ts`) is
   published via `FileSystem::export_to_filesystem` into
   `base_path/<group-name>` — inheriting that method's atomic
   staging/swap, and therefore its **replace-not-merge semantics for that
   one group**: re-exporting `github/` with a smaller tool set deletes any
   file previously under `base_path/github` absent from the new batch.
   Sibling groups are unaffected.
4. Each **bare top-level file** (e.g. `/manifest.json`) is written directly
   via `replace_file` ([[#Symlink guard]]) — always additive/overwriting,
   never deleting.

This gives **per-top-level-group atomicity, not whole-batch atomicity**: if
one group's publish fails partway through a multi-group batch, groups
already published (or bare files already written) remain in place, and the
failure is surfaced to the caller — the batch as a whole is not rolled
back.

## 7. Error Conditions (`FilesError`)

```rust
pub enum FilesError {
    FileNotFound { path },
    NotADirectory { path },
    InvalidPath { path },
    PathNotAbsolute { path },
    InvalidPathComponent { path },
    IoError { path, source: std::io::Error }, // every I/O failure of an export (#816)
    RollbackFailed { path, displaced, source: std::io::Error, rollback: std::io::Error }, // #817; target missing or taken
    NotAGeneratedPackage { path }, // #789, ReplacePolicy::GeneratedPackageOnly
    HomeDirectory { source: HomeDirError },   // #657: base_path ~ expansion failed
    ResourceLimitExceeded { resource: FilesResourceKind, actual, limit }, // is_resource_limit_exceeded()
    PathEscapesBase { path, base },
}

pub enum FilesResourceKind {
    ExportFileCount,
    ExportTotalSize,
    ExportDepth, // #935: more than 64 directories below the target
}
```
`FilesResourceKind` (`types::FilesResourceKind`, re-exported at crate root) closes what was a
free-form `resource: String` (issue #343), mirroring `mcp-core::ResourceKind`'s closed-enum
pattern (issue #317, [[../core/spec#`Error` / `Result<T>` (`src/error.rs`)]]) without adding
variants to that enum: `mcp-core`'s `ResourceKind` already has semantically adjacent variants
(`GeneratedOutputSize`/`GeneratedFileCount`, the closest neighbors to
`ExportTotalSize`/`ExportFileCount`), but sharing that enum would mean growing it with a variant
pair used by exactly one downstream crate for a single error case — a local enum avoids that
coupling regardless of the dependency edge below. At the time of #343 this crate also had no
direct dependency on `mcp-execution-core` (only a transitive one via `mcp-execution-codegen`),
which was the deciding factor then; #504 has since added a direct dependency for
`confinement`, so that specific rationale no longer applies, but the
decision to keep `FilesResourceKind` local stands on the enum-scope argument above and was not
revisited by #504. Each variant's `Display` reproduces the same wording `check_export_bounds`
used to build by hand (`"export file count"` / `"export total size"`), so
`FilesError::ResourceLimitExceeded`'s message is unchanged in substance.

`PathEscapesBase` is returned only by `export_to_filesystem_with_options` when
`ExportOptions::with_confine_to` is set and the confinement check fails (see
[[#Confinement check (`with_confine_to`)]]); `path` is the canonicalized
export-target parent, `base` the canonicalized confinement directory. A
canonicalization failure on either side is `FilesError::IoError` instead —
`PathEscapesBase` specifically means "both paths resolved, and the target
is outside the base" (#311).

## 8. Cross-Crate Contracts

- **Consumes** `mcp-codegen::GeneratedCode`/`GeneratedFile`; derives
  `MAX_EXPORT_FILES`/`MAX_EXPORT_BYTES` **equal to**
  `mcp-codegen`'s `MAX_GENERATED_FILES`/`MAX_GENERATED_BYTES` (not
  independently chosen) so a `FileSystem` built from that crate's normal
  output can never be rejected here for merely being "as large as codegen
  already allows."
- **Used by** `mcp-server::save_categorized_tools` (via
  `FilesBuilder::from_generated_code(code, "/").build()` then
  `vfs.export_to_target(..)` on a held `DirTarget` with `ReplacePolicy::GeneratedPackageOnly`, inside `spawn_blocking`,
  guarded by a per-`output_dir` lock — see [[../server/spec#save_categorized_tools]]).
- **Used by** `mcp-cli generate` (via
  `FilesBuilder::from_generated_code(code, "/").build()` then
  `vfs.export_to_filesystem_with_options(output_path, ..)` with `with_confine_to(base_dir)` and
  `with_replace_policy(ReplacePolicy::GeneratedPackageOnly)`
  — one server's tree per call, not the shared-root `build_and_export` path,
  with the confinement check as a second defense-in-depth layer behind
  sanitizing the server-id-derived directory name — see
  [[../cli/spec#generate]]).

## 9. Edge Cases & Notable Behaviors

- Displacing an existing **file** (not directory) at the group-collision
  boundary (e.g. `base/sub` already exists as a plain file, but this batch
  wants `/sub/nested.ts`) is handled: `remove_artifact_best_effort` falls
  back to `fs::remove_file` whenever `remove_dir_all` fails for any
  reason — including, but not limited to, `NotADirectory` when the
  artifact is a plain file rather than a directory — preventing a
  permanently-unremovable `.stale-*` artifact (a real bug found in review,
  per test comments).
  `touch_dir` similarly handles both directory (`set_times_nofollow`) and
  plain-file (`File::set_modified`) mtime refresh, since the thing being
  displaced isn't always a directory.
- `export_to_filesystem`'s documented performance target is **<50ms for a
  30-file export** (typical GitHub-server case).
- `#[cfg(feature = "parallel")]` `export_to_filesystem_parallel` shares the
  same staging and publish steps. Directories are visited one after another, so
  open handles stay bounded by the depth; only the files of one directory are
  written in parallel with `rayon`, and the last of them after the others. A
  tree with few files per directory gains little. Write order is not preserved.
- `vfs_to_disk_path` is the single VFS-to-disk resolver (`pub(crate)`):
  `FilesBuilder::build_and_export`'s bare top-level files go through it too,
  so the `..` check and Windows separator handling are not duplicated
  (issue #474).
- `vfs_to_disk_path`'s defense-in-depth `..`-traversal check (a safety net
  behind `FilePath::new`'s own validation) used to `assert!` on a match,
  panicking the whole process if a `..` ever reached it. It now returns
  `Result<PathBuf, FilesError>`, surfacing `FilesError::InvalidPathComponent`
  instead. Its callers, `files_by_directory` (the staged export) and the bare
  top-level files of `build_and_export`, propagate this via `?` (#318), so a bug
  that would have reached this check is a normal `Err`, not a crash.

## 10. Export Bounds Follow the Code-Generation Bounds (#566, #567, #482)

`MAX_EXPORT_FILES` is defined as `mcp_execution_codegen::package::generator::MAX_GENERATED_FILES`
and `MAX_EXPORT_BYTES` as `MAX_GENERATED_BYTES` (`crates/mcp-files/src/filesystem.rs`);
`check_export_bounds` rejects above either. This block holds no number of its own: the equality that
keeps a normal `GeneratedCode` from being rejected at export survives every change to the fixed
files or the byte derivation by construction.

As built after #556: `MAX_GENERATED_FILES` is `MAX_TOOL_COUNT` (1,000) plus `FIXED_FILE_COUNT` = 7
(`index.ts`, `catalog.ts`, `_runtime/mcp-bridge.ts`, `_runtime/cli.ts`, `package.json`,
`tsconfig.json`, `_meta.json`) = 1,007, and `MAX_GENERATED_BYTES` is `MAX_TOOL_COUNT *
PER_TOOL_BYTES_MAX + FIXED_FILES_BYTES_MAX` = 148,230,144, where `PER_TOOL_BYTES_MAX` covers one
tool's file, `_meta.json` entry, `catalog.ts` entry and `index.ts` line (a tool that would exceed it is
rendered degraded). Derivation and proof: [[../codegen/spec#9. Resource-Exhaustion Bounds (CWE-400)]].

| ID | Requirement | Status |
|----|-------------|--------|
| FR-032.F1 | WHEN a fixed generated file is added or removed (#566, #567, #571, #575) THE SYSTEM SHALL keep `MAX_EXPORT_FILES` equal to `MAX_GENERATED_FILES`, through the existing derivation and not an independent number | implemented for #566 and #567 (7 fixed files); still applies to #571 and #575 |
| FR-032.F2 | WHEN the generated-bytes bound is re-derived (for example to count an output schema per tool, or the catalog) THE SYSTEM SHALL keep `MAX_EXPORT_BYTES` equal to `MAX_GENERATED_BYTES` | implemented for #482/#566 |
| FR-032.F3 | WHEN a package changes either generated bound THE SYSTEM SHALL cover it with a test that generates at `MAX_TOOL_COUNT` tools and exports the result without a bound error | covered: a codegen test generates at `MAX_TOOL_COUNT` (file count `MAX_TOOL_COUNT + FIXED_FILE_COUNT`, compact sidecar under the scan cap), and `test_export_of_output_generated_at_the_maximum_tool_count_succeeds` (`crates/mcp-files/tests/integration_filesystem.rs`, #602) exports that output without a bound error and checks every file on disk |
| FR-032.F4 | THE SYSTEM SHALL update, in the same pull request, the as-built text of this block that cites the bounds ([[#2. Public API Surface]] and [[#8. Cross-Crate Contracts]]) when a bound's derivation changes | done: the doc comments on `MAX_EXPORT_FILES`/`MAX_EXPORT_BYTES` describe the 7 fixed files and the per-tool bound |

The IDs above carry the FR-032 prefix but serve every capability that adds or removes a fixed file
(FR-032, FR-033, FR-036, FR-040); they are written once here because the `mcp-files` side is
identical for each.

**Constraints**
- Resource bounds are derived from the layer below, never chosen independently
  ([[../constitution#V. Security (the dominant concern of this codebase)]]); `mcp-files` adds no
  headroom of its own for generated files.
- A fixed file placed in a subdirectory (such as `_runtime/`) needs no change to path validation
  (section 4) or to the staging steps of [[#5. Atomic Export (`export_to_filesystem_with_options`)]].
- Per-group publication in `build_and_export` ([[#6. `FilesBuilder::build_and_export`]]) is unchanged.

Ask first: giving `mcp-files` a bound that is not equal to the code-generation bound.

**Still pending.** The runner's helpers (#571) and the bridge retirement (#575) may add or remove a
fixed file; each follows the rule above in the same pull request
([[../codegen/spec#15. Bridge Retirement Requirements (#575)]]).

## 11. 1.0 Public API Contract

> [!info] As built; the semver promise binds from the 1.0.0 tag
> Policy in [[../NFR-mcp-execution-2026-07-27#12. 1.0 Contract Requirements]] (`NFR-COM-030` to `NFR-COM-046`);
> decisions in [[../decisions/ADR-670-1-0-api-wire-release-contract]]. The listing describes the code after the
> API freeze (#673, #674 to #680) and the surface cut of #687 (`NFR-COM-031`: whatever is public at the tag is
> frozen).

| ID | Requirement | Priority |
|----|-------------|----------|
| FR-047.4 | THE SYSTEM SHALL expose from `mcp-execution-files` only the surface listed in this section, mark `#[non_exhaustive]` every enum and growable struct not listed as closed, and keep every foreign type of its public signatures on the list below | must |

### Public surface

| Item | Kind | Notes |
|------|------|-------|
| `FilesBuilder`, `FileSystem`, `ExportOptions` | builder and export | `build_and_export`, `export_to_filesystem` |
| `ReplacePolicy` | export policy | Used with `ExportOptions::with_replace_policy` (#789) |
| `replace_file` | single-file replace | New public item (#941), for the CLI's `SKILL.md` and `build_and_export`'s bare files ([[#Symlink guard]]); takes `mcp-core`'s `HeldDir` and `EntryName` |
| `FileEntry`, `FilePath` | types | `FilePath` is a validated newtype |
| `FilesError`, `FilesResourceKind`, `Result` | errors | `FilesError::HomeDirectory` exists since #657 |
| `MAX_EXPORT_FILES`, `MAX_EXPORT_BYTES` | bounds | Equal to the code-generation bounds ([[#10. Export Bounds Follow the Code-Generation Bounds (#566, #567, #482)]]) |
| feature `parallel` | cargo feature | Optional `rayon`; documented, off by default |

### Foreign types (`NFR-COM-044`)

None beyond the `serde` implementations, if any.

### `#[non_exhaustive]` and closed sets (`NFR-COM-042`, `NFR-COM-043`)

`#[non_exhaustive]`: `FilesError`, `FilesResourceKind`, `ReplacePolicy`, `ExportOptions` (built with `new`/`default` and its `with_*`
methods). `FileEntry` has private fields, so it needs no attribute.

### docs.rs build and packaging (#681)

docs.rs builds this crate with `features = ["parallel"]` and `--cfg docsrs`, so the `parallel` item carries its
feature badge. No published crate uses `all-features` on docs.rs, which would document the fixture-only
`test-fixtures` features (`NFR-COM-033`). Every published crate packages `LICENSE-MIT` and `LICENSE-APACHE`.

## 12. See Also

- [[../codegen/spec]] — source of `GeneratedCode` and derived resource bounds
- [[../codegen/spec#15. Bridge Retirement Requirements (#575)]] — the fixed-file rule
- [[../server/spec#Per-resource locking]] — higher-layer serialization for concurrent exports to the same target
- [[../cli/spec#generate]] — CLI-side consumer, via `export_to_filesystem_with_options` with `ExportOptions::with_confine_to`
- [[../NFR-mcp-execution-2026-07-27#12. 1.0 Contract Requirements]] — 1.0 API, wire-format, CLI and release contract
