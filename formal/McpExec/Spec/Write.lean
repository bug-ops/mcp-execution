import McpExec.Model.Write
import McpExec.Spec.Confinement

/-! Statement CONF-004: where the write that follows an accepted walk lands. -/

namespace McpExec.Spec

open McpExec.Model

/-- Every entry of `held` still leads from its parent to the directory the walk held there. -/
def Unchanged (fs : Fs) : Ino → List (Name × Ino) → Prop
  | _, [] => True
  | parent, (name, i) :: rest =>
    fs.lookup parent name = some i ∧ fs.isDir i = true ∧ Unchanged fs i rest

/-- CONF-004: if at the open every entry along the parent of the returned path leads to the
directory the walk held there, the write lands in the directory the walk ended in, at that path
under `base/segment`. The open may happen in any state, after any walk. -/
def writeLandsInHeldDir : Prop :=
  ∀ (adv : Adversary) (hops hops' : Nat) (fs : Fs) (baseIno : Ino) (base : List Name)
    (segment rel : Bytes) (segName name : Name) (out : Resolved) (w : World) (atOpen after : Fs)
    (landing : Landing),
    validSegment segment = some segName → SimpleName name →
    runWalk adv hops fs baseIno base segment rel (some (.file name)) = (.ok out, w) →
    Unused atOpen → atOpen.chain rootIno base = some baseIno →
    Unchanged atOpen baseIno out.held →
    openWrite atOpen hops' out.path = .ok (landing, after) →
    landing.dir = heldDir baseIno out.held ∧
      landing.dirs = base ++ out.held.map Prod.fst ∧
      (base ++ [segName]) <+: landing.dirs ∧ landing.name = name ∧
      after.lookup landing.dir name = some landing.ino

/-- CONF-004: an open whose last name is a link fails, whatever else the state holds. -/
def writeRefusesTerminalLink : Prop :=
  ∀ (fs : Fs) (hops : Nat) (path dirs : List Name) (name : Name) (d : Ino) (target : Bytes),
    path.getLast? = some name →
    canonicalize fs hops (path.dropLast.map Component.normal) = .ok (dirs, d) →
    fs.entry d name = some (.symlink target) →
    openWrite fs hops path = .error .loop

/-- A new symbolic link to `target` as `name` in directory `d`. -/
def plantLink (fs : Fs) (d : Ino) (name : Name) (target : Bytes) : Fs :=
  setEntry { fs.set fs.next (some (.symlink target)) with next := fs.next + 1 } d name (some fs.next)

/-- Residual: the segment directory renamed aside and replaced by a link after the walk is
followed by the write into a directory the walk did not hold, outside `base/segment`. -/
def residualParentSwap : Prop :=
  ∃ (hops : Nat) (fs : Fs) (baseIno : Ino) (base : List Name) (segment rel : Bytes)
    (segName name : Name) (out : Resolved) (w : World) (after : Fs) (landing : Landing)
    (held : Ino) (aside : Name) (target : Bytes),
    Start fs base baseIno ∧ validSegment segment = some segName ∧ SimpleName name ∧
    runWalk quiet hops fs baseIno base segment rel (some (.file name)) = (.ok out, w) ∧
    w.fs.lookup baseIno segName = some held ∧ w.fs.lookup baseIno aside = none ∧
    openWrite (plantLink (setEntry (setEntry w.fs baseIno segName none) baseIno aside (some held))
      baseIno segName target) hops out.path = .ok (landing, after) ∧
    landing.dir ≠ heldDir baseIno out.held ∧ ¬ (base ++ [segName]) <+: landing.dirs

/-- Residual: a hard link made at the target after the walk is written through, so a file also
named outside `base/segment` is opened for writing. -/
def residualHardlink : Prop :=
  ∃ (hops : Nat) (fs : Fs) (baseIno : Ino) (base : List Name) (segment rel : Bytes)
    (segName name : Name) (out : Resolved) (w : World) (after : Fs) (landing : Landing)
    (outside : Ino) (other : Name),
    Start fs base baseIno ∧ validSegment segment = some segName ∧ SimpleName name ∧
    runWalk quiet hops fs baseIno base segment rel (some (.file name)) = (.ok out, w) ∧
    w.fs.lookup outside other = some landing.ino ∧ outside ≠ landing.dir ∧
    (∀ below, w.fs.chain rootIno (base ++ segName :: below) ≠ some outside) ∧
    openWrite (setEntry w.fs (heldDir baseIno out.held) name (some landing.ino)) hops out.path =
      .ok (landing, after) ∧
    after.lookup outside other = some landing.ino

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

/-- CONF-004 is not vacuous: an unrelated entry changes, the walk is accepted, the held chain is
unchanged and the open succeeds. -/
theorem writeLandsInHeldDir_witness :
    let fs := fsOf [some (.dir (oneEntry [115] 1)), some (.dir noEntries)]
    ∃ out w landing after,
      runWalk addUnrelated 8 fs 0 [] [115] [] (some (.file [102])) = (.ok out, w) ∧
      SimpleName [102] ∧ Unused w.fs ∧ w.fs.chain rootIno [] = some 0 ∧
      Unchanged w.fs 0 out.held ∧
      openWrite w.fs 8 out.path = .ok (landing, after) := by
  intro fs
  let changed : Fs :=
    fsOf [some (.dir (addEntry (oneEntry [115] 1) [117] 2)), some (.dir noEntries), some .file]
  have resolved : canonicalize changed 8 [.normal [115]] = .ok ([[115]], 1) :=
    canonicalize_child changed 8 [115] 1 noEntries rfl rfl rfl
  have opened : openWrite changed 8 [[115], [102]] =
      .ok (⟨[[115]], 1, [102], 3⟩, changed.create 1 noEntries [102] .file) := by
    have split : [[115], [102]].dropLast.map Component.normal = [.normal [115]] := rfl
    simp only [openWrite, split, resolved]
    rfl
  refine ⟨⟨[([115], 1)], [[115], [102]]⟩, _, _, _, rfl, by decide, fsOf_unused _, rfl, ?_, opened⟩
  exact ⟨rfl, rfl, trivial⟩

/-- CONF-004 is not vacuous: a link at the last name of a path whose parent resolves. -/
theorem writeRefusesTerminalLink_witness :
    let fs := fsOf [some (.dir (oneEntry [102] 1)), some (.symlink [47, 111])]
    canonicalize fs 8 [] = .ok ([], 0) ∧ fs.entry 0 [102] = some (.symlink [47, 111]) := by
  intro fs
  refine ⟨?_, rfl⟩
  simp [canonicalize, walkPath, cursor, Except.map, rootIno]

end McpExec.Spec
