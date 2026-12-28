import McpExec.Model.Fs

/-! The walk of `resolve_confined_dir` and `resolve_confined_file` on Unix. Each kernel call is one tick: the adversary acts, then the
call runs. There is one program for the theorems and for the oracle, which passes `quiet`. -/

namespace McpExec.Model

/-- What another process does before the call at time `t`. -/
abbrev Adversary := Nat → Fs → Fs

/-- Nothing else runs. -/
def quiet : Adversary := fun _ fs => fs

/-- The kernel call of a tick, with what matters of its answer. -/
inductive Call where
  | openChild (dir : Ino) (name : Name) (got : Option Ino)
  | statChild (dir : Ino) (name : Name)
  | mkdirat (dir : Ino) (name : Name) (made : Option Ino)
  | canonicalize (path : List Name)
  | canonicalizeSegment (path : List Name)
  | terminalStat
  | metadata (path : List Name)

/-- One tick: the state the call saw, the state it left, and the call. -/
structure Step where
  seen : Fs
  after : Fs
  call : Call

/-- The filesystem, the clock and the calls made so far, newest first. -/
structure World where
  fs : Fs
  time : Nat
  log : List Step

/-- `ConfinementError`. -/
inductive Refusal where
  | invalidSegment
  | segmentIsSymlink
  | escape
  | notADirectory
  | wrongTargetKind
  | createDir
  | io
  deriving DecidableEq, Repr

/-- A successful walk. `held` lists, from the segment down, each name below the base and the
directory held there; `path` is the returned path. -/
structure Resolved where
  held : List (Name × Ino)
  path : List Name

/-- The directory the walk ended in. -/
def heldDir (base : Ino) (held : List (Name × Ino)) : Ino :=
  (held.getLast?.map Prod.snd).getD base

/-- The walk: a world transformer that may refuse. -/
abbrev WalkM (α : Type) := World → Except Refusal α × World

/-- Returns without a call. -/
def WalkM.pure {α : Type} (a : α) : WalkM α := fun w => (.ok a, w)

/-- Fails without a call. -/
def WalkM.fail {α : Type} (e : Refusal) : WalkM α := fun w => (.error e, w)

/-- Runs `m`, then `f` unless it failed. -/
def WalkM.bind {α β : Type} (m : WalkM α) (f : α → WalkM β) : WalkM β := fun w =>
  match m w with
  | (.ok a, w') => f a w'
  | (.error e, w') => (.error e, w')

instance : Monad WalkM where
  pure := WalkM.pure
  bind := WalkM.bind

/-- One kernel call. -/
def tick {α : Type} (adv : Adversary) (act : Fs → α × Fs × Call) : WalkM α := fun w =>
  let seen := adv w.time w.fs
  let (a, after, call) := act seen
  (.ok a, ⟨after, w.time + 1, ⟨seen, after, call⟩ :: w.log⟩)

/-- What a name in a held directory is. -/
inductive Child where
  | dir (i : Ino)
  | link
  | other
  | missing

/-- `openat` without following; after a refusal, `statat` says what was there. -/
def child (adv : Adversary) (d : Ino) (name : Name) : WalkM Child := do
  let opened ← tick adv fun fs =>
    let got : Except Errno Ino :=
      match fs.lookup d name with
      | none => .error .noent
      | some i =>
        match fs.nodes i with
        | some (.dir _) => .ok i
        | some _ => .error .notdir
        | none => .error .noent
    (got, fs, .openChild d name (match got with | .ok i => some i | .error _ => none))
  match opened with
  | .ok i => pure (.dir i)
  | .error .noent => pure .missing
  | .error _ =>
    let found ← tick adv fun fs => (fs.entry d name, fs, .statChild d name)
    match found with
    | some (.symlink _) => pure .link
    | some (.dir _) => WalkM.fail .io
    | some _ => pure .other
    | none => pure .missing

/-- `child`, creating a missing directory and then opening it again, once. -/
def obtain (adv : Adversary) (d : Ino) (name : Name) : WalkM Child := do
  match ← child adv d name with
  | .missing =>
    let made ← tick adv fun fs =>
      let (result, fs') := fs.mkdirat d name
      (result, fs', .mkdirat d name (match result with | .ok i => some i | .error _ => none))
    match made with
    | .ok _ | .error .exist =>
      match ← child adv d name with
      | .missing => WalkM.fail .io
      | found => pure found
    | .error _ => WalkM.fail .createDir
  | found => pure found

/-- Walks an already resolved path again from a held directory, creating nothing: a link or a gap
means the tree changed. -/
def reopen (adv : Adversary) (d : Ino) (held : List (Name × Ino)) :
    List Name → WalkM (Ino × List (Name × Ino))
  | [] => pure (d, held)
  | name :: rest => do
    match ← child adv d name with
    | .dir i => reopen adv i (held ++ [(name, i)]) rest
    | .link | .missing => WalkM.fail .escape
    | .other => WalkM.fail .notADirectory

/-- The `relative_dirs` components. `seg` is the held segment directory, at `segPath`. -/
def walkDirs (adv : Adversary) (hops : Nat) (base : List Name) (segName : Name) (seg : Ino)
    (d : Ino) (held : List (Name × Ino)) :
    List Component → WalkM (List (Name × Ino))
  | [] => pure held
  | .curDir :: rest => walkDirs adv hops base segName seg d held rest
  | .rootDir :: _ => WalkM.fail .escape
  | .parentDir :: _ => WalkM.fail .escape
  | .normal name :: rest => do
    match ← obtain adv d name with
    | .dir i => walkDirs adv hops base segName seg i (held ++ [(name, i)]) rest
    | .other => WalkM.fail .notADirectory
    | .missing => WalkM.fail .io
    | .link =>
      let spelled := base ++ held.map Prod.fst ++ [name]
      let answer ← tick adv fun fs =>
        (canonicalize fs hops (spelled.map Component.normal), fs, .canonicalize spelled)
      match answer with
      | .error _ => WalkM.fail .io
      | .ok (resolved, _) =>
        let segPath := base ++ [segName]
        let root ← tick adv fun fs =>
          (canonicalize fs hops (segPath.map Component.normal), fs, .canonicalizeSegment segPath)
        match root with
        | .error _ => WalkM.fail .io
        | .ok (segReal, _) =>
          if segReal.isPrefixOf resolved then
            let (i, held') ← reopen adv seg [(segName, seg)] (resolved.drop segReal.length)
            walkDirs adv hops base segName seg i held' rest
          else WalkM.fail .escape

/-- The check of the target name in the held directory: absent, or neither a link nor a
directory. Nothing is created. -/
def terminal (adv : Adversary) (d : Ino) (dirs : List Name) (name : EntryName) :
    WalkM (List Name) := do
  let found ← tick adv fun fs => (fs.entry d name.val, fs, .terminalStat)
  match found with
  | some (.symlink _) => WalkM.fail .escape
  | some (.dir _) => WalkM.fail .wrongTargetKind
  | _ => pure (dirs ++ [name.val])

/-- The walk, from the held base directory `baseIno` whose canonical names are `base`. -/
def walk (adv : Adversary) (hops : Nat) (baseIno : Ino) (base : List Name) (segment rel : Bytes)
    (target : Option EntryName) : WalkM Resolved :=
  match validSegment segment with
  | none => WalkM.fail .invalidSegment
  | some segName => do
    match ← obtain adv baseIno segName with
    | .link => WalkM.fail .segmentIsSymlink
    | .other => WalkM.fail .notADirectory
    | .missing => WalkM.fail .io
    | .dir seg =>
      let held ← walkDirs adv hops base segName seg seg [(segName, seg)] (components rel)
      let dirs := base ++ held.map Prod.fst
      match target with
      | none => pure ⟨held, dirs⟩
      | some t =>
        let path ← terminal adv (heldDir baseIno held) dirs t
        pure ⟨held, path⟩

/-- A walk from the state `fs`. -/
def runWalk (adv : Adversary) (hops : Nat) (fs : Fs) (baseIno : Ino) (base : List Name)
    (segment rel : Bytes) (target : Option EntryName) : Except Refusal Resolved × World :=
  walk adv hops baseIno base segment rel target ⟨fs, 0, []⟩

end McpExec.Model
