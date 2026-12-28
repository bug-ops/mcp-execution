import McpExec.Model.Write
import McpExec.Spec.Confinement

/-! Statement CONF-004: what opening a name in a held directory for writing does. File content is
not modelled; the differential test covers it. -/

namespace McpExec.Spec

open McpExec.Model

/-- Every entry of `held` still leads from its parent to the directory the walk held there. -/
def Unchanged (fs : Fs) : Ino → List (Name × Ino) → Prop
  | _, [] => True
  | parent, (name, i) :: rest =>
    fs.lookup parent name = some i ∧ fs.isDir i = true ∧ Unchanged fs i rest

/-- CONF-004, the effect: a successful open changes no entry of any other directory and no other
entry of the held one, leaves every other existing inode as it was, and opens the inode the name
leads to afterwards: the one it led to before, or a new one; a regular or a special file. -/
def writeStaysAtName : Prop :=
  ∀ (fs after : Fs) (d ino : Ino) (name : EntryName),
    Unused fs → openWrite fs d name = .ok (ino, after) →
    (∀ d' name', d' ≠ d ∨ name' ≠ name.val → after.lookup d' name' = fs.lookup d' name') ∧
    (∀ i, i ≠ d → i < fs.next → after.nodes i = fs.nodes i) ∧
    after.lookup d name.val = some ino ∧
    (fs.lookup d name.val = some ino ∨ (fs.lookup d name.val = none ∧ ino = fs.next)) ∧
    (after.nodes ino = some .file ∨ after.nodes ino = some .special)

/-- CONF-004: a link at the name is refused, whatever else the state holds. -/
def writeRefusesTerminalLink : Prop :=
  ∀ (fs : Fs) (d : Ino) (name : EntryName) (target : Bytes),
    fs.entry d name.val = some (.symlink target) → openWrite fs d name = .error .loop

/-- CONF-004, the place: if at the open every entry from the base down to the held directory still
leads where the walk went, the opened file is `name` in that directory, under `base/segment`. The
open may happen in any state, after any walk. -/
def writeLandsInHeldDir : Prop :=
  ∀ (adv : Adversary) (hops : Nat) (fs : Fs) (baseIno : Ino) (base : List Name)
    (segment rel : Bytes) (segName : Name) (name : EntryName) (out : Resolved) (w : World)
    (atOpen after : Fs) (ino : Ino),
    validSegment segment = some segName →
    runWalk adv hops fs baseIno base segment rel (some name) = (.ok out, w) →
    Unused atOpen → atOpen.chain rootIno base = some baseIno →
    Unchanged atOpen baseIno out.held →
    openWrite atOpen (heldDir baseIno out.held) name = .ok (ino, after) →
    (base ++ [segName]) <+: base ++ out.held.map Prod.fst ∧
      out.path = base ++ out.held.map Prod.fst ++ [name.val] ∧
      after.chain rootIno (base ++ out.held.map Prod.fst) = some (heldDir baseIno out.held) ∧
      after.lookup (heldDir baseIno out.held) name.val = some ino

/-- Residual: the held directory renamed out of the segment after the walk takes the write with
it. -/
def residualHeldDirMovedOutWrite : Prop :=
  ∃ (hops : Nat) (fs : Fs) (baseIno : Ino) (base : List Name) (segment rel : Bytes)
    (segName : Name) (name : EntryName) (out : Resolved) (w : World) (moved after : Fs) (ino : Ino)
    (outside : List Name),
    Start fs base baseIno ∧ validSegment segment = some segName ∧
    runWalk quiet hops fs baseIno base segment rel (some name) = (.ok out, w) ∧
    Renamed w.fs moved ∧
    openWrite moved (heldDir baseIno out.held) name = .ok (ino, after) ∧
    after.lookup (heldDir baseIno out.held) name.val = some ino ∧
    after.chain rootIno outside = some (heldDir baseIno out.held) ∧
    ¬ (base ++ [segName]) <+: outside ∧
    ∀ below, after.chain rootIno (base ++ segName :: below) ≠ some (heldDir baseIno out.held)

/-- Residual: a hard link made at the name after the walk is written through, so a file also named
outside `base/segment` is opened for writing. -/
def residualHardlink : Prop :=
  ∃ (hops : Nat) (fs : Fs) (baseIno : Ino) (base : List Name) (segment rel : Bytes)
    (segName : Name) (name : EntryName) (out : Resolved) (w : World) (after : Fs)
    (ino outside : Ino) (other : Name),
    Start fs base baseIno ∧ validSegment segment = some segName ∧
    runWalk quiet hops fs baseIno base segment rel (some name) = (.ok out, w) ∧
    w.fs.lookup outside other = some ino ∧ outside ≠ heldDir baseIno out.held ∧
    (∀ below, w.fs.chain rootIno (base ++ segName :: below) ≠ some outside) ∧
    openWrite (setEntry w.fs (heldDir baseIno out.held) name.val (some ino))
      (heldDir baseIno out.held) name = .ok (ino, after) ∧
    after.lookup outside other = some ino

/-! Witnesses. -/

/-- CONF-004, the effect, is not vacuous: opening a free name in the base succeeds. -/
theorem writeStaysAtName_witness :
    let fs := fsOf [some (.dir noEntries)]
    Unused fs ∧ ∃ ino after, openWrite fs 0 ⟨[102], by decide⟩ = .ok (ino, after) :=
  ⟨fsOf_unused _, _, _, rfl⟩

/-- A directory entry of `/` that is a directory canonicalizes to itself. -/
theorem canonicalize_child (fs : Fs) (hops : Nat) (name : Name) (i : Ino)
    (entries : Name → Option Ino) (root : fs.isDir rootIno = true)
    (found : fs.lookup rootIno name = some i) (dir : fs.nodes i = some (.dir entries)) :
    canonicalize fs hops [.normal name] = .ok ([name], i) := by
  simp [canonicalize, walkPath, cursor, root, found, dir, Except.map]

/-- An unrelated file appears in the base while the walk runs. -/
def addUnrelated : Adversary := fun t fs =>
  if t = 1 then
    fsOf [some (.dir (addEntry (oneEntry [115] 1) [117] 2)), some (.dir noEntries), some .file]
  else fs

/-- CONF-004, the place, is not vacuous: an unrelated entry changes, the walk is accepted, the held
chain is unchanged and the open succeeds. -/
theorem writeLandsInHeldDir_witness :
    let fs := fsOf [some (.dir (oneEntry [115] 1)), some (.dir noEntries)]
    ∃ out w ino after,
      runWalk addUnrelated 8 fs 0 [] [115] [] (some ⟨[102], by decide⟩) = (.ok out, w) ∧
      Unused w.fs ∧ w.fs.chain rootIno [] = some 0 ∧ Unchanged w.fs 0 out.held ∧
      openWrite w.fs (heldDir 0 out.held) ⟨[102], by decide⟩ = .ok (ino, after) := by
  intro fs
  refine ⟨⟨[([115], 1)], [[115], [102]]⟩, _, _, _, rfl, fsOf_unused _, rfl, ?_, rfl⟩
  exact ⟨rfl, rfl, trivial⟩

/-- CONF-004, the refusal, is not vacuous: a link at a name of the base. -/
theorem writeRefusesTerminalLink_witness :
    (fsOf [some (.dir (oneEntry [102] 1)), some (.symlink [47, 111])]).entry 0 [102] =
      some (.symlink [47, 111]) :=
  rfl

end McpExec.Spec
