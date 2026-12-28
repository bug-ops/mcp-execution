import McpExec.Model.Existing
import McpExec.Spec.Confinement

/-! Statements CONF-005: what `resolve_confined_existing` returns on Unix when no other process
changes the tree, and that it creates nothing. -/

namespace McpExec.Spec

open McpExec.Model

/-- A non-empty relative path with no `..` and no root in it. -/
def Downward (rel : Bytes) : Prop :=
  rel ≠ [] ∧ Component.rootDir ∉ components rel ∧ Component.parentDir ∉ components rel

/-- The link-free names `path` lead from `/` to the inode `i`: every name but the last is a real
directory, and the last is not a link. -/
def LinkFree (fs : Fs) (path : List Name) (i : Ino) : Prop :=
  (path = [] ∧ i = rootIno) ∨
    ∃ dirs name d, path = dirs ++ [name] ∧ fs.chain rootIno dirs = some d ∧
      fs.lookup d name = some i ∧ ∀ target, fs.nodes i ≠ some (.symlink target)

/-- CONF-005: an empty path answers the base as spelled and a rooted or `..` path is refused, both
without a call, whatever another process does. -/
def existingWithoutLookup : Prop :=
  ∀ (adv : Adversary) (hops : Nat) (fs : Fs) (base : List Name) (rel : Bytes),
    (rel = [] → runExisting adv hops fs base rel = (.ok base, ⟨fs, 0, []⟩)) ∧
      (rel ≠ [] → Component.rootDir ∈ components rel ∨ Component.parentDir ∈ components rel →
        runExisting adv hops fs base rel = (.error .escape, ⟨fs, 0, []⟩))

/-- CONF-005: a joined path that does not resolve, for any reason, is returned as joined. -/
def existingMissing : Prop :=
  ∀ (hops : Nat) (fs : Fs) (base : List Name) (rel : Bytes), Downward rel →
    statFollows fs hops (base ++ relNames rel) (wantsDir rel) = false →
    (runExisting quiet hops fs base rel).1 = .ok (base ++ relNames rel)

/-- CONF-005: a joined path that resolves is answered by its link-free path when that is at or
below the link-free path of the base, and refused otherwise. -/
def existingResolved : Prop :=
  ∀ (hops : Nat) (fs : Fs) (base : List Name) (rel : Bytes), Downward rel →
    statFollows fs hops (base ++ relNames rel) (wantsDir rel) = true →
    ∃ root r path i,
      canonicalize fs hops (base.map Component.normal) = .ok (root, r) ∧
      canonicalize fs hops ((base ++ relNames rel).map Component.normal) = .ok (path, i) ∧
      LinkFree fs root r ∧ LinkFree fs path i ∧
      (runExisting quiet hops fs base rel).1 =
        if root.isPrefixOf path then .ok path else .error .escape

/-- CONF-005: no call changes the state it sees, whatever another process does between calls. -/
def existingCreatesNothing : Prop :=
  ∀ (adv : Adversary) (hops : Nat) (fs : Fs) (base : List Name) (rel : Bytes),
    ∀ s ∈ (runExisting adv hops fs base rel).2.log, s.after = s.seen

/-- CONF-005 is not vacuous: under the base `s`, `a` resolves and `x` does not. -/
theorem existing_witness :
    let fs := fsOf [some (.dir (oneEntry [115] 1)), some (.dir (oneEntry [97] 2)),
      some (.dir noEntries)]
    Downward [97] ∧ Downward [120] ∧
      statFollows fs 8 ([[115]] ++ relNames [97]) (wantsDir [97]) = true ∧
      statFollows fs 8 ([[115]] ++ relNames [120]) (wantsDir [120]) = false := by
  intro fs
  have a : relNames [97] = [[97]] ∧ wantsDir [97] = false := ⟨rfl, rfl⟩
  have x : relNames [120] = [[120]] ∧ wantsDir [120] = false := ⟨rfl, rfl⟩
  refine ⟨⟨by decide, by decide, by decide⟩, ⟨by decide, by decide, by decide⟩, ?_, ?_⟩
  · simp [statFollows, a, canonicalize, walkPath, cursor, rootIno, fs, fsOf, Fs.isDir, Fs.lookup,
      oneEntry, addEntry, Except.map]
  · simp [statFollows, x, canonicalize, walkPath, cursor, rootIno, fs, fsOf, Fs.isDir, Fs.lookup,
      oneEntry, addEntry, noEntries, Except.map]

end McpExec.Spec
