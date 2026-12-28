import McpExec.Model.Confine

/-! `resolve_confined_existing` on Unix: the read-only sibling of the walk. It creates nothing
and holds no directory. -/

namespace McpExec.Model

/-- The file names of a relative path. -/
def relNames (rel : Bytes) : List Name :=
  (components rel).filterMap fun
    | .normal name => some name
    | _ => none

/-- The path text ends in `/` or `/.`, so the kernel wants a directory there. -/
def wantsDir (rel : Bytes) : Bool :=
  let text := 47 :: rel
  text.getLast? == some 47 || [46, 47].isPrefixOf text.reverse

/-- `metadata` succeeds: the path resolves, following links, and is a directory where its text
asks for one. -/
def statFollows (fs : Fs) (hops : Nat) (names : List Name) (dir : Bool) : Bool :=
  match canonicalize fs hops (names.map Component.normal) with
  | .ok (_, i) => !dir || fs.isDir i
  | .error _ => false

/-- One `canonicalize` call; any failure is `Io`. -/
def resolveTick (adv : Adversary) (hops : Nat) (names : List Name) : WalkM (List Name) := do
  let answer ← tick adv fun fs =>
    (canonicalize fs hops (names.map Component.normal), fs, .canonicalize names)
  match answer with
  | .ok (resolved, _) => pure resolved
  | .error _ => WalkM.fail .io

/-- `resolve_confined_existing` of `rel` under the base spelled `base`. -/
def existing (adv : Adversary) (hops : Nat) (base : List Name) (rel : Bytes) :
    WalkM (List Name) :=
  if rel.isEmpty then pure base
  else if (components rel).any fun c => c == .rootDir || c == .parentDir then WalkM.fail .escape
  else do
    let joined := base ++ relNames rel
    let found ← tick adv fun fs =>
      (statFollows fs hops joined (wantsDir rel), fs, .metadata joined)
    if found then
      let root ← resolveTick adv hops base
      let path ← resolveTick adv hops joined
      if root.isPrefixOf path then pure path else WalkM.fail .escape
    else pure joined

/-- A call from the state `fs`. -/
def runExisting (adv : Adversary) (hops : Nat) (fs : Fs) (base : List Name) (rel : Bytes) :
    Except Refusal (List Name) × World :=
  existing adv hops base rel ⟨fs, 0, []⟩

end McpExec.Model
