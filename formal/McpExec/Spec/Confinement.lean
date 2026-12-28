import McpExec.Model.Confine

/-! Statements CONF-001 and CONF-003: what the confinement walk returns and creates on Unix. -/

namespace McpExec.Spec

open McpExec.Model

/-- Unused inodes are empty. -/
def Unused (fs : Fs) : Prop :=
  ∀ i, fs.next ≤ i → fs.nodes i = none

/-- The state a walk starts in: the held base is the directory at the link-free names `base`. -/
def Start (fs : Fs) (base : List Name) (baseIno : Ino) : Prop :=
  Unused fs ∧ fs.chain rootIno base = some baseIno

/-- `dirs` is at `segPath` or below, and is a directory reached without any link, so it
canonicalizes to itself. -/
def Confined (fs : Fs) (segPath dirs : List Name) (i : Ino) : Prop :=
  segPath <+: dirs ∧ fs.chain rootIno dirs = some i

/-- What the returned `path` is, given the walked directory `dirs`: that directory, or the target
name in it, where the entry is absent or neither a link nor a directory. -/
def TargetKept (fs : Fs) (dirs : List Name) (i : Ino) (path : List Name) :
    Option EntryName → Prop
  | none => path = dirs
  | some name =>
    path = dirs ++ [name.val] ∧
      (fs.entry i name.val = none ∨ fs.entry i name.val = some .file ∨
        fs.entry i name.val = some .special)

/-- CONF-001: with nothing else running, the directory an accepted call holds is at
`base/segment` or below without a link, and the returned path names it: followed by the target name
when there is one, whose entry there is absent, a regular file or a special file. -/
def confinedResult : Prop :=
  ∀ (hops : Nat) (fs : Fs) (baseIno : Ino) (base : List Name) (segment rel : Bytes)
    (segName : Name) (target : Option EntryName) (out : Resolved) (w : World),
    Start fs base baseIno → validSegment segment = some segName →
    runWalk quiet hops fs baseIno base segment rel target = (.ok out, w) →
    ∃ dirs, Confined w.fs (base ++ [segName]) dirs (heldDir baseIno out.held) ∧
      TargetKept w.fs dirs (heldDir baseIno out.held) out.path target

/-- No directory entry leads out of the region `inside`, and the base's entry for the segment
leads into it. -/
def Closed (inside : Ino → Prop) (baseIno : Ino) (segName : Name) (fs : Fs) : Prop :=
  (∀ d name c, inside d → fs.lookup d name = some c → fs.isDir c = true → inside c) ∧
    (∀ c, fs.lookup baseIno segName = some c → fs.isDir c = true → inside c)

/-- CONF-003 a: whatever happens between two calls and however the walk ends, if every call sees
a closed region, every directory the walk creates has the held base or a directory of the region
as its parent. -/
def createdInRegion : Prop :=
  ∀ (adv : Adversary) (hops : Nat) (fs : Fs) (baseIno : Ino) (base : List Name)
    (segment rel : Bytes) (segName : Name) (target : Option EntryName) (inside : Ino → Prop),
    validSegment segment = some segName →
    (∀ s ∈ (runWalk adv hops fs baseIno base segment rel target).2.log,
      Closed inside baseIno segName s.seen) →
    ∀ s ∈ (runWalk adv hops fs baseIno base segment rel target).2.log,
      ∀ parent name made, s.call = .mkdirat parent name (some made) →
        parent = baseIno ∨ inside parent

/-- One step moves no real directory: inodes are not reused, a new directory is a new inode, and
every directory entry is kept unless the directory it leads to is removed. -/
def KeepsDirs (s s' : Fs) : Prop :=
  s.next ≤ s'.next ∧ (∀ i, s'.next ≤ i → s'.nodes i = none) ∧
    (∀ c, s'.isDir c = true → s.isDir c = true ∨ s.next ≤ c) ∧
    (∀ d name c, s.lookup d name = some c → s.isDir c = true →
      (s'.lookup d name = some c ∧ s'.isDir c = true) ∨ s'.isDir c = false)

/-- `between` relates the state each call left to the state the next call saw, in a run that
started in `fs`. The log is newest first. -/
def Between (between : Fs → Fs → Prop) (fs : Fs) : List Step → Prop
  | [] => True
  | s :: older => between ((older.head?.map Step.after).getD fs) s.seen ∧ Between between fs older

/-- Sets or removes one entry of a directory. -/
def setEntry (fs : Fs) (d : Ino) (name : Name) (to : Option Ino) : Fs :=
  match fs.nodes d with
  | some (.dir entries) => fs.set d (some (.dir fun n => if n = name then to else entries n))
  | _ => fs

/-- One `rename` of an entry to a free name. -/
def Renamed (s s' : Fs) : Prop :=
  ∃ d name d' name' c, s.lookup d name = some c ∧ s.isDir d' = true ∧ s.lookup d' name' = none ∧
    s' = setEntry (setEntry s d name none) d' name' (some c)

/-- Nothing happens, or one entry is renamed. -/
def AtMostRenamed (s s' : Fs) : Prop :=
  s' = s ∨ Renamed s s'

/-- CONF-003 b: if no real directory is moved between calls, every directory the walk
creates is, right after its creation, at `base/segment` or below, reached without a link. Also
for walks that fail. -/
def createdUnderSegment : Prop :=
  ∀ (adv : Adversary) (hops : Nat) (fs : Fs) (baseIno : Ino) (base : List Name)
    (segment rel : Bytes) (segName : Name) (target : Option EntryName),
    Start fs base baseIno → validSegment segment = some segName →
    Between KeepsDirs fs (runWalk adv hops fs baseIno base segment rel target).2.log →
    ∀ s ∈ (runWalk adv hops fs baseIno base segment rel target).2.log,
      ∀ parent name made, s.call = .mkdirat parent name (some made) →
        ∃ below, s.after.chain rootIno (base ++ segName :: below) = some made

/-- CONF-003 c: an accepted walk ends in a directory it opened as a real directory, and after
every creation attempt, also an `AlreadyExists` one, it opened that name again. After an open
that did not give a directory, that name was resolved. The log is newest first. -/
def reopenedAfterCreate : Prop :=
  ∀ (adv : Adversary) (hops : Nat) (fs : Fs) (baseIno : Ino) (base : List Name)
    (segment rel : Bytes) (target : Option EntryName) (out : Resolved) (w : World),
    runWalk adv hops fs baseIno base segment rel target = (.ok out, w) →
    (∃ s ∈ w.log, ∃ d name, s.call = .openChild d name (some (heldDir baseIno out.held))) ∧
    ∀ newer s older, w.log = newer ++ s :: older →
      ∀ d name made, s.call = .mkdirat d name made →
        ∃ later s' between got, newer = later ++ s' :: between ∧
          s'.call = .openChild d name got ∧
          (got = none → ∃ s'' ∈ later, ∃ dirs, s''.call = .canonicalize (dirs ++ [name]))

/-- A creation whose new directory is not below `base/segment` right afterwards. -/
def Escaped (base : List Name) (segName : Name) (w : World) : Prop :=
  ∃ s ∈ w.log, ∃ parent name made, s.call = .mkdirat parent name (some made) ∧
    ∀ below, s.after.chain rootIno (base ++ segName :: below) ≠ some made

/-- Residual: a real directory renamed away while the walk holds it takes the new directory with
it. -/
def residualHeldDirMovedOut : Prop :=
  ∃ (adv : Adversary) (hops : Nat) (fs : Fs) (baseIno : Ino) (base : List Name)
    (segment rel : Bytes) (segName : Name),
    Start fs base baseIno ∧ validSegment segment = some segName ∧
    Between AtMostRenamed fs (runWalk adv hops fs baseIno base segment rel none).2.log ∧
    Escaped base segName (runWalk adv hops fs baseIno base segment rel none).2

/-- Residual: a directory that was outside at the start and is renamed into the tree can receive a
new directory. -/
def residualDirMovedIn : Prop :=
  ∃ (adv : Adversary) (hops : Nat) (fs : Fs) (baseIno : Ino) (base : List Name)
    (segment rel : Bytes) (segName : Name),
    Start fs base baseIno ∧ validSegment segment = some segName ∧
    Between AtMostRenamed fs (runWalk adv hops fs baseIno base segment rel none).2.log ∧
    ∃ s ∈ (runWalk adv hops fs baseIno base segment rel none).2.log,
      ∃ parent name made, s.call = .mkdirat parent name (some made) ∧
        parent ≠ baseIno ∧ fs.isDir parent = true ∧
        ∀ below, fs.chain rootIno (base ++ segName :: below) ≠ some parent

/-! Witnesses: each premise is met by a concrete run. -/

/-- A directory with no entry. -/
def noEntries : Name → Option Ino := fun _ => none

/-- A directory with one entry. -/
def oneEntry (name : Name) (i : Ino) : Name → Option Ino := addEntry noEntries name i

/-- The only entry of `oneEntry`. -/
theorem oneEntry_some {name asked : Name} {i c : Ino} (found : oneEntry name i asked = some c) :
    asked = name ∧ c = i := by
  unfold oneEntry addEntry noEntries at found
  split at found
  · exact ⟨by assumption, (Option.some.inj found).symm⟩
  · simp at found

/-- A filesystem listing its inodes from `/` on. -/
def fsOf (nodes : List (Option Node)) : Fs :=
  ⟨fun i => (nodes[i]?).join, nodes.length⟩

/-- `fsOf` leaves every unused inode empty. -/
theorem fsOf_unused (nodes : List (Option Node)) :
    ∀ i, (fsOf nodes).next ≤ i → (fsOf nodes).nodes i = none := by
  intro i h
  simp [fsOf] at h ⊢
  simp [h]

/-- CONF-001 is not vacuous: a walk in an empty base is accepted. -/
theorem confinedResult_witness :
    let fs := fsOf [some (.dir noEntries)]
    Start fs [] 0 ∧ validSegment [115] = some [115] ∧
      ∃ out w, runWalk quiet 8 fs 0 [] [115] [] (some ⟨[102], by decide⟩) = (.ok out, w) :=
  ⟨⟨fsOf_unused _, rfl⟩, rfl, _, _, rfl⟩

/-- A state that keeps itself: its unused inodes are empty. -/
theorem keepsDirs_refl (s : Fs) (unused : ∀ i, s.next ≤ i → s.nodes i = none) : KeepsDirs s s := by
  refine ⟨Nat.le_refl _, unused, fun c h => Or.inl h, ?_⟩
  intro d name c found dir
  exact Or.inl ⟨found, dir⟩

/-- A segment directory holding one file. -/
def fileInSegment : Fs :=
  fsOf [some (.dir (oneEntry [115] 1)), some (.dir (oneEntry [102] 2)), some .file]

/-- The same directory renamed to `o`, a link left in its place. -/
def segmentSwapped : Fs :=
  fsOf [some (.dir (addEntry (oneEntry [115] 3) [111] 1)), some (.dir (oneEntry [102] 2)),
    some .file, some (.symlink [47, 111])]

/-- The swap happens between opening the segment and looking below it. -/
def swapSegment : Adversary := fun t fs => if t = 1 then segmentSwapped else fs

/-- The walked directories of the example above. -/
def walkedDirs (i : Ino) : Prop := i = 1 ∨ i = 4

/-- CONF-003 a is not vacuous: the segment is swapped for a link, the walk still creates, and
every call sees the walked directories closed. -/
theorem createdInRegion_witness :
    let log := (runWalk swapSegment 8 fileInSegment 0 [] [115] [100] none).2.log
    validSegment [115] = some [115] ∧ (∀ s ∈ log, Closed walkedDirs 0 [115] s.seen) ∧
      ∃ s ∈ log, ∃ parent name made, s.call = .mkdirat parent name (some made) := by
  have before : Closed walkedDirs 0 [115] fileInSegment := by
    constructor
    · intro d name c inside found dir
      rcases inside with rfl | rfl
      · have entry : oneEntry [102] 2 name = some c := found
        obtain ⟨_, rfl⟩ := oneEntry_some entry
        simp [fileInSegment, fsOf, Fs.isDir] at dir
      · simp [fileInSegment, fsOf, Fs.lookup] at found
    · intro c found _
      simp [fileInSegment, fsOf, Fs.lookup, oneEntry, addEntry] at found
      exact Or.inl found.symm
  have swapped : Closed walkedDirs 0 [115] segmentSwapped := by
    constructor
    · intro d name c inside found dir
      rcases inside with rfl | rfl
      · have entry : oneEntry [102] 2 name = some c := found
        obtain ⟨_, rfl⟩ := oneEntry_some entry
        simp [segmentSwapped, fsOf, Fs.isDir] at dir
      · simp [segmentSwapped, fsOf, Fs.lookup] at found
    · intro c found dir
      simp [segmentSwapped, fsOf, Fs.lookup, oneEntry, addEntry] at found
      subst found
      simp [segmentSwapped, fsOf, Fs.isDir] at dir
  have created : Closed walkedDirs 0 [115] (segmentSwapped.mkdirat 1 [100]).2 := by
    have state : (segmentSwapped.mkdirat 1 [100]).2 =
        segmentSwapped.create 1 (oneEntry [102] 2) [100] (.dir fun _ => none) := rfl
    rw [state]
    constructor
    · intro d name c inside found dir
      rcases inside with rfl | rfl
      · simp [segmentSwapped, fsOf, Fs.create, Fs.set, Fs.lookup, oneEntry, addEntry,
          noEntries] at found
        split at found
        · simp at found
          exact Or.inr found.symm
        · split at found
          · simp at found
            subst found
            simp [segmentSwapped, fsOf, Fs.create, Fs.set, Fs.isDir] at dir
          · simp at found
      · simp [segmentSwapped, fsOf, Fs.create, Fs.set, Fs.lookup] at found
    · intro c found dir
      simp [segmentSwapped, fsOf, Fs.create, Fs.set, Fs.lookup, oneEntry, addEntry] at found
      subst found
      simp [segmentSwapped, fsOf, Fs.create, Fs.set, Fs.isDir] at dir
  intro log
  refine ⟨rfl, ?_, ?_⟩
  · show ∀ s ∈ [_, _, _, _], _
    simp only [List.forall_mem_cons]
    exact ⟨created, swapped, swapped, before, fun _ h => by cases h⟩
  · exact ⟨_, List.mem_cons_of_mem _ (List.mem_cons_self ..), _, _, _, rfl⟩

/-- A base holding one empty directory `s`. -/
def emptySegment : Fs := fsOf [some (.dir (oneEntry [115] 1)), some (.dir noEntries)]

/-- The empty directory `s` removed and a link planted at its name. -/
def segmentReplaced : Fs :=
  fsOf [some (.dir (oneEntry [115] 2)), none, some (.symlink [47, 111])]

/-- The replacement happens just before the walk creates below the segment. -/
def removeSegment : Adversary := fun t fs => if t = 4 then segmentReplaced else fs

/-- CONF-003 b is not vacuous: the walk creates the segment, which is then removed and replaced by
a link while the walk holds it. That moves no directory. -/
theorem createdUnderSegment_witness :
    let fs := fsOf [some (.dir noEntries)]
    let log := (runWalk removeSegment 8 fs 0 [] [115] [100] none).2.log
    Start fs [] 0 ∧ validSegment [115] = some [115] ∧ Between KeepsDirs fs log ∧
      ∃ s ∈ log, ∃ parent name made, s.call = .mkdirat parent name (some made) := by
  intro fs log
  have startUnused := fsOf_unused [some (.dir noEntries)]
  have createdUnused : ∀ i, (fs.mkdirat 0 [115]).2.next ≤ i → (fs.mkdirat 0 [115]).2.nodes i = none := by
    have state : (fs.mkdirat 0 [115]).2 = fs.create 0 noEntries [115] (.dir fun _ => none) := rfl
    rw [state]
    intro (i : Nat) h
    change (2 : Nat) ≤ i at h
    have h0 : i ≠ 0 := by omega
    have h1 : i ≠ 1 := by omega
    simp [fs, fsOf, Fs.create, Fs.set, h0, h1]
  have replaced : KeepsDirs (fs.mkdirat 0 [115]).2 segmentReplaced := by
    have state : (fs.mkdirat 0 [115]).2 = fs.create 0 noEntries [115] (.dir fun _ => none) := rfl
    rw [state]
    refine ⟨by decide, fsOf_unused _, ?_, ?_⟩
    · intro c dir
      left
      match c, dir with
      | 0, _ => rfl
      | 1, dir => simp [segmentReplaced, fsOf, Fs.isDir] at dir
      | 2, dir => simp [segmentReplaced, fsOf, Fs.isDir] at dir
      | n + 3, dir => simp [segmentReplaced, fsOf, Fs.isDir] at dir
    · intro d name c found dir
      right
      match c, dir with
      | 0, _ =>
        exfalso
        match d, found with
        | 0, found =>
          simp [fs, fsOf, Fs.create, Fs.set, Fs.lookup, addEntry, noEntries] at found
        | 1, found => simp [fs, fsOf, Fs.create, Fs.set, Fs.lookup] at found
        | n + 2, found => simp [fs, fsOf, Fs.create, Fs.set, Fs.lookup] at found
      | 1, _ => rfl
      | n + 2, dir => simp [fs, fsOf, Fs.create, Fs.set, Fs.isDir] at dir
  have removedUnused : ∀ i, segmentReplaced.next ≤ i → segmentReplaced.nodes i = none := fsOf_unused _
  refine ⟨⟨startUnused, rfl⟩, rfl, ?_, ?_⟩
  · show Between KeepsDirs fs [_, _, _, _, _]
    exact ⟨replaced, keepsDirs_refl _ createdUnused, keepsDirs_refl _ createdUnused,
      keepsDirs_refl _ startUnused, keepsDirs_refl _ startUnused, trivial⟩
  · exact ⟨_, List.mem_cons_of_mem _ (List.mem_cons_of_mem _ (List.mem_cons_of_mem _
      (List.mem_cons_self ..))), _, _, _, rfl⟩

-- `rfl` evaluates the whole run in the kernel and elaborator, past the default limit.
set_option maxHeartbeats 2000000 in
/-- CONF-003 c is not vacuous: an accepted walk that creates two directories. -/
theorem reopenedAfterCreate_witness :
    ∃ out w, runWalk quiet 8 (fsOf [some (.dir noEntries)]) 0 [] [115] [100] none = (.ok out, w) ∧
      ∃ s ∈ w.log, ∃ parent name made, s.call = .mkdirat parent name (some made) := by
  refine ⟨_, _, rfl, ?_⟩
  exact ⟨_, List.mem_cons_of_mem _ (List.mem_cons_self ..), _, _, _, rfl⟩

/-- A directory `e` below the segment. -/
def emptyBelowSegment : Fs :=
  fsOf [some (.dir (oneEntry [115] 1)), some (.dir (oneEntry [101] 2)), some (.dir noEntries)]

/-- The empty directory `e` removed and a link planted at its name. -/
def belowReplaced : Fs :=
  fsOf [some (.dir (oneEntry [115] 1)), some (.dir (oneEntry [101] 3)), none,
    some (.symlink [47, 111])]

/-- The replacement happens just before the walk creates beside it. -/
def removeBelow : Adversary := fun t fs => if t = 2 then belowReplaced else fs

/-- CONF-003 b is not vacuous for a creation that succeeds after the interference. -/
theorem createdAfterInterference_witness :
    let log := (runWalk removeBelow 8 emptyBelowSegment 0 [] [115] [100] none).2.log
    Start emptyBelowSegment [] 0 ∧ Between KeepsDirs emptyBelowSegment log ∧
      ∃ s ∈ log, ∃ parent name made, s.call = .mkdirat parent name (some made) := by
  intro log
  have unused : Unused emptyBelowSegment := fsOf_unused _
  have replaced : KeepsDirs emptyBelowSegment belowReplaced := by
    refine ⟨by decide, fsOf_unused _, ?_, ?_⟩
    · intro c dir
      left
      match c, dir with
      | 0, _ => rfl
      | 1, _ => rfl
      | 2, dir => simp [belowReplaced, fsOf, Fs.isDir] at dir
      | 3, dir => simp [belowReplaced, fsOf, Fs.isDir] at dir
      | n + 4, dir => simp [belowReplaced, fsOf, Fs.isDir] at dir
    · intro d name c found dir
      match c, dir with
      | 0, _ =>
        exfalso
        match d, found with
        | 0, found =>
          have entry : oneEntry [115] 1 name = some 0 := found
          exact absurd (oneEntry_some entry).2 (by decide)
        | 1, found =>
          have entry : oneEntry [101] 2 name = some 0 := found
          exact absurd (oneEntry_some entry).2 (by decide)
        | 2, found => simp [emptyBelowSegment, fsOf, Fs.lookup, noEntries] at found
        | n + 3, found => simp [emptyBelowSegment, fsOf, Fs.lookup] at found
      | 1, _ =>
        left
        match d, found with
        | 0, found => exact ⟨found, rfl⟩
        | 1, found =>
          have entry : oneEntry [101] 2 name = some 1 := found
          exact absurd (oneEntry_some entry).2 (by decide)
        | 2, found => simp [emptyBelowSegment, fsOf, Fs.lookup, noEntries] at found
        | n + 3, found => simp [emptyBelowSegment, fsOf, Fs.lookup] at found
      | 2, _ => exact Or.inr rfl
      | n + 3, dir => simp [emptyBelowSegment, fsOf, Fs.isDir] at dir
  have afterUnused : Unused (belowReplaced.mkdirat 1 [100]).2 := by
    have state : (belowReplaced.mkdirat 1 [100]).2 =
        belowReplaced.create 1 (oneEntry [101] 3) [100] (.dir fun _ => none) := rfl
    rw [state]
    intro (i : Nat) h
    change (5 : Nat) ≤ i at h
    have h1 : i ≠ 1 := by omega
    have h4 : i ≠ 4 := by omega
    have old : belowReplaced.nodes i = none := fsOf_unused _ i (Nat.le_of_succ_le h)
    simp [Fs.create, Fs.set, show belowReplaced.next = 4 from rfl, h1, h4, old]
  refine ⟨⟨unused, rfl⟩, ?_, ?_⟩
  · show Between KeepsDirs emptyBelowSegment [_, _, _, _]
    exact ⟨keepsDirs_refl _ afterUnused, replaced, keepsDirs_refl _ unused, keepsDirs_refl _ unused,
      trivial⟩
  · exact ⟨_, List.mem_cons_of_mem _ (List.mem_cons_self ..), _, _, _, rfl⟩

/-- The segment holding, at `a`, a link to the segment itself. -/
def linkToSegment : Fs :=
  fsOf [some (.dir (oneEntry [115] 1)), some (.dir (oneEntry [97] 2)), some (.symlink [47, 115])]

/-- The link appears just before the walk creates `a`. -/
def linkBeforeCreate : Adversary := fun t fs => if t = 2 then linkToSegment else fs

/-- Following the link leads back to the segment. -/
theorem canonicalize_linkToSegment :
    canonicalize linkToSegment 8 [.normal [115], .normal [97]] = .ok ([[115]], 1) := by
  have link : linkComponents [47, 115] = [.rootDir, .normal [115]] := rfl
  simp [canonicalize, walkPath, cursor, rootIno, linkToSegment, fsOf, Fs.isDir, Fs.lookup,
    oneEntry, addEntry, link, Except.map]

/-- The segment of that tree is its own canonical path. -/
theorem canonicalize_segmentOfLink :
    canonicalize linkToSegment 8 [.normal [115]] = .ok ([[115]], 1) := by
  simp [canonicalize, walkPath, cursor, rootIno, linkToSegment, fsOf, Fs.isDir, Fs.lookup,
    oneEntry, addEntry, Except.map]

/-- Whether a walk was accepted after a creation that found the name taken. -/
def acceptedAfterExists (result : Except Refusal Resolved × World) : Bool :=
  match result with
  | (.ok _, w) => w.log.any fun s =>
    match s.call with
    | .mkdirat _ _ none => true
    | _ => false
  | _ => false

-- `rfl` evaluates the whole run in the kernel and elaborator, past the default limit.
set_option maxHeartbeats 4000000 in
/-- CONF-003 c is not vacuous for `AlreadyExists` with a link: the walk is accepted. -/
theorem reopenedAfterExists_witness :
    acceptedAfterExists (runWalk linkBeforeCreate 8
      (fsOf [some (.dir (oneEntry [115] 1)), some (.dir noEntries)]) 0 [] [115] [97] none) = true := by
  have segment : validSegment [115] = some [115] := rfl
  have below : components [97] = [.normal [97]] := rfl
  simp only [runWalk, walk, segment, below, walkDirs, obtain, child, tick, bind, pure, WalkM.bind]
  simp [linkBeforeCreate, linkToSegment, fsOf, oneEntry, noEntries, addEntry, Fs.lookup,
    Fs.entry, Fs.mkdirat, WalkM.bind, WalkM.pure, acceptedAfterExists, tick]
  erw [canonicalize_linkToSegment]
  simp only [tick, WalkM.bind, linkBeforeCreate, Nat.reduceAdd, Nat.reduceEqDiff, ite_false]
  erw [canonicalize_segmentOfLink]
  rfl

end McpExec.Spec
