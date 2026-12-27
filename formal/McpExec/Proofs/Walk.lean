import McpExec.Proofs.Fs
import McpExec.Proofs.Path

/-! The walk seen as a sequence of ticks: what one kernel call does to the world, and a rule that
carries an invariant and the held directories through `resolve_confined_path`. -/

namespace McpExec.Proofs

open McpExec.Model McpExec.Spec

/-- The world after a call that changes nothing. -/
def observed (adv : Adversary) (w : World) (call : Call) : World :=
  ⟨adv w.time w.fs, w.time + 1, ⟨adv w.time w.fs, adv w.time w.fs, call⟩ :: w.log⟩

/-- The inode a result carries. -/
def madeIno : Except Errno Ino → Option Ino
  | .ok i => some i
  | .error _ => none

/-- The world after the `mkdirat` tick. -/
def created (adv : Adversary) (w : World) (d : Ino) (name : Name) : World :=
  let seen := adv w.time w.fs
  ⟨(seen.mkdirat d name).2, w.time + 1,
    ⟨seen, (seen.mkdirat d name).2, .mkdirat d name (madeIno (seen.mkdirat d name).1)⟩ :: w.log⟩

/-! How the monad of the walk runs. -/

/-- Unfolds a bind of the walk. -/
theorem run_bind {α β : Type} (m : WalkM α) (f : α → WalkM β) (w : World) :
    (m >>= f) w = match m w with
      | (.ok a, w') => f a w'
      | (.error e, w') => (.error e, w') := rfl

/-! The cases of the two composite calls. -/

/-- `child` opens a directory, finds nothing, or looks a second time and refuses. -/
theorem child_cases (adv : Adversary) (d : Ino) (name : Name) (w : World) :
    (∃ i, (adv w.time w.fs).lookup d name = some i ∧ (adv w.time w.fs).isDir i = true ∧
        child adv d name w = (.ok (.dir i), observed adv w (.openChild d name (some i)))) ∨
      child adv d name w = (.ok .missing, observed adv w (.openChild d name none)) ∨
      ∃ result, child adv d name w =
          (result, observed adv (observed adv w (.openChild d name none)) (.statChild d name)) ∧
        (result = .ok .link ∨ result = .ok .other ∨ result = .ok .missing ∨
          result = .error .io) := by
  cases found : (adv w.time w.fs).lookup d name with
  | none =>
    refine Or.inr (Or.inl ?_)
    simp only [child, run_bind, tick, found]
    rfl
  | some i =>
    cases node : (adv w.time w.fs).nodes i with
    | none =>
      refine Or.inr (Or.inl ?_)
      simp only [child, run_bind, tick, found, node]
      rfl
    | some kind =>
      cases kind with
      | dir entries =>
        refine Or.inl ⟨i, rfl, by simp [Fs.isDir, node], ?_⟩
        simp only [child, run_bind, tick, found, node]
        rfl
      | file | symlink _ | special =>
        refine Or.inr (Or.inr ?_)
        simp only [child, run_bind, tick, found, node]
        cases again : (adv (w.time + 1) (adv w.time w.fs)).entry d name with
        | none => exact ⟨.ok .missing, rfl, by simp⟩
        | some kind' =>
          cases kind' with
          | dir _ => exact ⟨.error .io, rfl, by simp⟩
          | file => exact ⟨.ok .other, rfl, by simp⟩
          | special => exact ⟨.ok .other, rfl, by simp⟩
          | symlink _ => exact ⟨.ok .link, rfl, by simp⟩

/-- The verdict of the second `child` of `obtain`: still missing is an error. -/
def secondLook : Except Refusal Child × World → Except Refusal Child × World
  | (.ok .missing, w) => (.error .io, w)
  | (.ok found, w) => (.ok found, w)
  | (.error e, w) => (.error e, w)

/-- The verdict leaves the world alone. -/
theorem secondLook_world (r : Except Refusal Child × World) : (secondLook r).2 = r.2 := by
  obtain ⟨result, w⟩ := r
  rcases result with e | found
  · rfl
  · cases found <;> rfl

/-- An accepted verdict is what `child` found. -/
theorem secondLook_ok {r : Except Refusal Child × World} {a : Child}
    (ok : (secondLook r).1 = .ok a) : r.1 = .ok a := by
  obtain ⟨result, w⟩ := r
  rcases result with e | found
  · cases ok
  · cases found <;> first | exact ok | cases ok

/-- `obtain` is `child`, and on a missing entry `mkdirat` and `child` once more. -/
theorem obtain_run (adv : Adversary) (d : Ino) (name : Name) (w : World) :
    obtain adv d name w =
      match child adv d name w with
      | (.ok .missing, w₁) =>
        match ((adv w₁.time w₁.fs).mkdirat d name).1 with
        | .ok _ | .error .exist => secondLook (child adv d name (created adv w₁ d name))
        | .error _ => (.error .createDir, created adv w₁ d name)
      | (.ok found, w₁) => (.ok found, w₁)
      | (.error e, w₁) => (.error e, w₁) := by
  simp only [obtain, run_bind]
  rcases child adv d name w with ⟨result, w₁⟩
  cases result with
  | error e => rfl
  | ok first =>
    cases first with
    | dir i => rfl
    | link => rfl
    | other => rfl
    | missing =>
      simp only [tick, created, run_bind]
      cases made : ((adv w₁.time w₁.fs).mkdirat d name).1 with
      | ok i =>
        simp only [madeIno]
        rw [run_bind]
        rcases child adv d name _ with ⟨second, w₃⟩
        cases second with
        | error e => rfl
        | ok found => cases found <;> rfl
      | error errno =>
        cases errno with
        | exist =>
          simp only [madeIno]
          rw [run_bind]
          rcases child adv d name _ with ⟨second, w₃⟩
          cases second with
          | error e => rfl
          | ok found => cases found <;> rfl
        | noent | notdir | isdir | loop => rfl

/-! The log of a walk only grows. -/

/-- Running `m` keeps every step already logged. -/
def Grows {α : Type} (m : WalkM α) : Prop :=
  ∀ w, w.log <:+ (m w).2.log

/-- `pure` keeps the log. -/
theorem grows_pure {α : Type} (a : α) : Grows (pure a : WalkM α) := fun _ => List.suffix_refl _

/-- `fail` keeps the log. -/
theorem grows_fail {α : Type} (e : Refusal) : Grows (WalkM.fail e : WalkM α) := fun _ =>
  List.suffix_refl _

/-- A tick prepends its step. -/
theorem grows_tick {α : Type} (adv : Adversary) (act : Fs → α × Fs × Call) :
    Grows (tick adv act) := fun _ => List.suffix_cons _ _

/-- Sequencing keeps `Grows`. -/
theorem grows_bind {α β : Type} {m : WalkM α} {f : α → WalkM β} (first : Grows m)
    (then_ : ∀ a, Grows (f a)) : Grows (m >>= f) := by
  intro w
  have grown := first w
  rw [run_bind]
  rcases run : m w with ⟨result, w'⟩
  rw [run] at grown
  cases result with
  | error e => exact grown
  | ok a => exact grown.trans (then_ a w')

/-- `child` only adds steps. -/
theorem grows_child (adv : Adversary) (d : Ino) (name : Name) : Grows (child adv d name) := by
  intro w
  rcases child_cases adv d name w with ⟨_, _, _, run⟩ | run | ⟨_, run, _⟩ <;> rw [run]
  · exact List.suffix_cons _ _
  · exact List.suffix_cons _ _
  · exact (List.suffix_cons _ _).trans (List.suffix_cons _ _)

/-- `obtain` only adds steps. -/
theorem grows_obtain (adv : Adversary) (d : Ino) (name : Name) : Grows (obtain adv d name) := by
  unfold obtain
  refine grows_bind (grows_child adv d name) fun first => ?_
  cases first with
  | missing =>
    refine grows_bind (grows_tick _ _) fun made => ?_
    have again : Grows (child adv d name >>= fun found => match found with
        | .missing => WalkM.fail .io
        | found => pure found) :=
      grows_bind (grows_child adv d name) fun found => by
        cases found <;> first | exact grows_fail _ | exact grows_pure _
    cases made with
    | ok _ => exact again
    | error errno => cases errno <;> first | exact again | exact grows_fail _
  | dir _ => exact grows_pure _
  | link => exact grows_pure _
  | other => exact grows_pure _

/-- `reopen` only adds steps. -/
theorem grows_reopen (adv : Adversary) (names : List Name) :
    ∀ (d : Ino) (held : List (Name × Ino)), Grows (reopen adv d held names) := by
  induction names with
  | nil => exact fun _ _ => grows_pure _
  | cons name rest ih =>
    intro d held
    unfold reopen
    refine grows_bind (grows_child adv d name) fun found => ?_
    cases found with
    | dir i => exact ih _ _
    | link => exact grows_fail _
    | other => exact grows_fail _
    | missing => exact grows_fail _

/-- `walkDirs` only adds steps. -/
theorem grows_walkDirs (adv : Adversary) (hops : Nat) (base : List Name) (segName : Name)
    (seg : Ino) (cs : List Component) :
    ∀ (d : Ino) (held : List (Name × Ino)),
      Grows (walkDirs adv hops base segName seg d held cs) := by
  induction cs with
  | nil => exact fun _ _ => by unfold walkDirs; exact grows_pure _
  | cons c rest ih =>
    intro d held
    cases c with
    | curDir => unfold walkDirs; exact ih _ _
    | rootDir => unfold walkDirs; exact grows_fail _
    | parentDir => unfold walkDirs; exact grows_fail _
    | normal name =>
      unfold walkDirs
      refine grows_bind (grows_obtain adv d name) fun found => ?_
      cases found with
      | dir i => exact ih _ _
      | other => exact grows_fail _
      | missing => exact grows_fail _
      | link =>
        refine grows_bind (grows_tick _ _) fun answer => ?_
        cases answer with
        | error _ => exact grows_fail _
        | ok resolved =>
          dsimp only
          split
          · exact grows_bind (grows_reopen adv _ _ _) fun _ => ih _ _
          · exact grows_fail _

/-- `terminalStat` only adds steps. -/
theorem grows_terminalStat (adv : Adversary) (hops : Nat) (d : Ino) (dirs : List Name)
    (raw : Bytes) : Grows (terminalStat adv hops d dirs raw) :=
  grows_tick _ _

/-- `terminal` only adds steps. -/
theorem grows_terminal (adv : Adversary) (hops : Nat) (segPath dirs : List Name) (d : Ino)
    (t : Target) : Grows (terminal adv hops segPath dirs d t) := by
  cases t with
  | file raw =>
    unfold terminal
    refine grows_bind (grows_terminalStat _ _ _ _ _) fun found => ?_
    rcases found with e | node
    · cases e <;> first | exact grows_pure _ | exact grows_fail _
    · cases node <;> first | exact grows_pure _ | exact grows_fail _
  | directory raw =>
    unfold terminal
    dsimp only
    split
    · refine grows_bind (grows_terminalStat _ _ _ _ _) fun found => ?_
      rcases found with e | node
      · cases e <;> first | exact grows_pure _ | exact grows_fail _
      · cases node with
        | symlink _ => exact grows_fail _
        | dir _ | file | special =>
          dsimp only
          refine grows_bind (grows_tick _ _) fun answer => ?_
          cases answer <;> dsimp only <;> (repeat' split) <;>
            first | exact grows_pure _ | exact grows_fail _
    · exact grows_fail _

/-! Invariants carried through the walk. -/

/-- What one kernel call has to keep. `good` is assumed of the log the walk ends with, `inv` and
`dir w names d` (the directory held at `names` below the base is `d`) are carried along. -/
structure Rules (adv : Adversary) (segName : Name) where
  good : List Step → Prop
  good_suffix : ∀ {older log}, older <:+ log → good log → good older
  inv : World → Prop
  dir : World → List Name → Ino → Prop
  observe : ∀ w call, (∀ parent name made, call ≠ .mkdirat parent name (some made)) →
    good (observed adv w call).log → inv w →
    inv (observed adv w call) ∧ ∀ names d, dir w names d → dir (observed adv w call) names d
  opened : ∀ w names d name i, good (observed adv w (.openChild d name (some i))).log → inv w →
    dir w names d → (names = [] → name = segName) → (adv w.time w.fs).lookup d name = some i →
    (adv w.time w.fs).isDir i = true →
    dir (observed adv w (.openChild d name (some i))) (names ++ [name]) i
  made : ∀ w names d name, good (created adv w d name).log → inv w → dir w names d →
    (names = [] → name = segName) →
    inv (created adv w d name) ∧ ∀ names' d', dir w names' d' → dir (created adv w d name) names' d'

variable {adv : Adversary} {segName : Name} (R : Rules adv segName)

/-- Whenever the final log is `good`, the invariant holds, every held directory stays held and a
result satisfies `post`. -/
def Keeps {α : Type} (m : WalkM α) (w : World) (post : α → World → Prop) : Prop :=
  R.good (m w).2.log → R.inv w →
    R.inv (m w).2 ∧ (∀ names d, R.dir w names d → R.dir (m w).2 names d) ∧
      ∀ a, (m w).1 = .ok a → post a (m w).2

/-- The rule for `pure`. -/
theorem keeps_pure {α : Type} {a : α} {w : World} {post : α → World → Prop}
    (holds : R.good w.log → R.inv w → post a w) : Keeps R (pure a) w post :=
  fun good inv => ⟨inv, fun _ _ h => h, fun b eq => by
    cases eq
    exact holds good inv⟩

/-- The rule for `fail`. -/
theorem keeps_fail {α : Type} {e : Refusal} {w : World} {post : α → World → Prop} :
    Keeps R (WalkM.fail e : WalkM α) w post :=
  fun _ inv => ⟨inv, fun _ _ h => h, fun _ eq => by cases eq⟩

/-- The rule for sequencing. -/
theorem keeps_bind {α β : Type} {m : WalkM α} {f : α → WalkM β} {w : World}
    {mid : α → World → Prop} {post : β → World → Prop} (first : Keeps R m w mid)
    (grows : ∀ a, Grows (f a))
    (then_ : ∀ a w', (∀ names d, R.dir w names d → R.dir w' names d) → mid a w' →
      Keeps R (f a) w' post) : Keeps R (m >>= f) w post := by
  unfold Keeps at first ⊢
  rcases run : m w with ⟨result, w'⟩
  rw [run] at first
  rw [run_bind, run]
  cases result with
  | error e =>
    intro good inv
    obtain ⟨inv', stable, _⟩ := first good inv
    exact ⟨inv', stable, fun _ eq => by cases eq⟩
  | ok a =>
    intro good inv
    obtain ⟨inv', stable, holds⟩ := first (R.good_suffix (grows a w') good) inv
    obtain ⟨inv'', stable', result⟩ := then_ a w' stable (holds a rfl) good inv'
    exact ⟨inv'', fun names d held => stable' names d (stable names d held), result⟩

/-- One observing call keeps everything. -/
theorem keeps_observe {α : Type} {w : World} {result : Except Refusal α} {call : Call}
    {m : WalkM α} {post : α → World → Prop} (run : m w = (result, observed adv w call))
    (quietCall : ∀ parent name made, call ≠ .mkdirat parent name (some made))
    (holds : R.good (observed adv w call).log → R.inv w → ∀ a, result = .ok a →
      post a (observed adv w call)) : Keeps R m w post := by
  intro good inv
  rw [run] at good ⊢
  obtain ⟨inv', stable⟩ := R.observe w call quietCall good inv
  exact ⟨inv', stable, holds good inv⟩

/-- A directory `child` gives is held. -/
theorem keeps_child {w : World} {names : List Name} {d : Ino} {name : Name}
    (held : R.dir w names d) (allowed : names = [] → name = segName) :
    Keeps R (child adv d name) w fun found w' =>
      ∀ i, found = .dir i → R.dir w' (names ++ [name]) i := by
  rcases child_cases adv d name w with ⟨i, found, isDir, run⟩ | run | ⟨result, run, cases⟩
  · intro good inv
    rw [run] at good ⊢
    obtain ⟨inv', stable⟩ := R.observe w _ (by simp) good inv
    refine ⟨inv', stable, fun a eq j same => ?_⟩
    cases eq
    cases same
    exact R.opened w names d name i good inv held allowed found isDir
  · refine keeps_observe R run (by simp) fun _ _ a eq i same => ?_
    cases eq
    cases same
  · intro good inv
    rw [run] at good ⊢
    have before := R.good_suffix (List.suffix_cons _ _) good
    obtain ⟨inv₁, stable₁⟩ := R.observe w _ (by simp) before inv
    obtain ⟨inv₂, stable₂⟩ := R.observe _ _ (by simp) good inv₁
    refine ⟨inv₂, fun n i h => stable₂ n i (stable₁ n i h), fun a eq i same => ?_⟩
    subst same
    rcases cases with h | h | h | h <;> subst h <;> cases eq

/-- A directory `obtain` gives is held. -/
theorem keeps_obtain {w : World} {names : List Name} {d : Ino} {name : Name}
    (held : R.dir w names d) (allowed : names = [] → name = segName) :
    Keeps R (obtain adv d name) w fun found w' =>
      ∀ i, found = .dir i → R.dir w' (names ++ [name]) i := by
  have first := keeps_child R held allowed
  have growsFirst := grows_child adv d name w
  unfold Keeps at first ⊢
  rw [obtain_run]
  rcases run : child adv d name w with ⟨result, w₁⟩
  rw [run] at first growsFirst
  cases result with
  | error e =>
    intro good inv
    obtain ⟨inv', stable, _⟩ := first good inv
    exact ⟨inv', stable, fun _ eq => by cases eq⟩
  | ok found =>
    cases found with
    | dir i => exact first
    | link => exact first
    | other => exact first
    | missing =>
      dsimp only
      have mkGrows : w₁.log <:+ (created adv w₁ d name).log := List.suffix_cons _ _
      have secondGrows := grows_child adv d name (created adv w₁ d name)
      have afterMk : ∀ good : R.good (created adv w₁ d name).log, R.inv w →
          R.inv (created adv w₁ d name) ∧
            (∀ n i, R.dir w n i → R.dir (created adv w₁ d name) n i) := by
        intro good inv
        obtain ⟨inv₁, stable₁, _⟩ := first (R.good_suffix mkGrows good) inv
        obtain ⟨inv₂, stable₂⟩ := R.made w₁ names d name good inv₁ (stable₁ _ _ held) allowed
        exact ⟨inv₂, fun n i h => stable₂ n i (stable₁ n i h)⟩
      have again : R.good (child adv d name (created adv w₁ d name)).2.log → R.inv w →
          let r := child adv d name (created adv w₁ d name)
          R.inv r.2 ∧ (∀ n i, R.dir w n i → R.dir r.2 n i) ∧
            ∀ i, r.1 = .ok (.dir i) → R.dir r.2 (names ++ [name]) i := by
        intro good inv
        obtain ⟨inv₂, stable₂⟩ := afterMk (R.good_suffix secondGrows good) inv
        obtain ⟨inv₃, stable₃, opened⟩ :=
          keeps_child R (stable₂ _ _ held) allowed good inv₂
        exact ⟨inv₃, fun n i h => stable₃ n i (stable₂ n i h), fun i eq => opened _ eq i rfl⟩
      have retried : R.good (secondLook (child adv d name (created adv w₁ d name))).2.log →
          R.inv w →
          let out := secondLook (child adv d name (created adv w₁ d name))
          R.inv out.2 ∧ (∀ n i, R.dir w n i → R.dir out.2 n i) ∧
            ∀ a, out.1 = .ok a → ∀ i, a = .dir i → R.dir out.2 (names ++ [name]) i := by
        intro good inv
        rw [secondLook_world] at good
        obtain ⟨inv', stable, opened⟩ := again good inv
        dsimp only
        rw [secondLook_world]
        refine ⟨inv', stable, fun a eq i isDir => opened i ?_⟩
        rw [secondLook_ok eq, isDir]
      have failed : R.good (created adv w₁ d name).log → R.inv w →
          R.inv (created adv w₁ d name) ∧
            (∀ n i, R.dir w n i → R.dir (created adv w₁ d name) n i) ∧
            ∀ a, (Except.error .createDir : Except Refusal Child) = .ok a →
              ∀ i, a = .dir i → R.dir (created adv w₁ d name) (names ++ [name]) i := by
        intro good inv
        obtain ⟨inv₂, stable₂⟩ := afterMk good inv
        exact ⟨inv₂, stable₂, fun _ eq => by cases eq⟩
      cases ((adv w₁.time w₁.fs).mkdirat d name).1 with
      | ok i => exact retried
      | error errno =>
        cases errno with
        | exist => exact retried
        | noent | notdir | isdir | loop => exact failed

/-! The held chain. -/

/-- `held` starts at the segment directory `seg` and ends in `d`. -/
def HeldFrom (segName : Name) (seg base d : Ino) (held : List (Name × Ino)) : Prop :=
  (∃ rest, held = (segName, seg) :: rest) ∧ heldDir base held = d

/-- The chain ends in its last directory. -/
theorem heldDir_snoc (base i : Ino) (held : List (Name × Ino)) (name : Name) :
    heldDir base (held ++ [(name, i)]) = i := by
  simp [heldDir]

/-- Descending keeps the chain rooted at the segment. -/
theorem heldFrom_snoc {seg base d i : Ino} {held : List (Name × Ino)} {name : Name}
    (from_ : HeldFrom segName seg base d held) :
    HeldFrom segName seg base i (held ++ [(name, i)]) := by
  obtain ⟨⟨rest, rfl⟩, _⟩ := from_
  exact ⟨⟨rest ++ [(name, i)], rfl⟩, heldDir_snoc _ _ _ _⟩

private theorem names_ne_nil {seg base d : Ino} {held : List (Name × Ino)} {name : Name}
    (from_ : HeldFrom segName seg base d held) : held.map Prod.fst = [] → name = segName := by
  obtain ⟨⟨rest, rfl⟩, _⟩ := from_
  simp

/-- Walking a resolved path again holds where it ends. -/
theorem keeps_reopen {seg base : Ino} (names : List Name) :
    ∀ (w : World) (d : Ino) (held : List (Name × Ino)), HeldFrom segName seg base d held →
      R.dir w (held.map Prod.fst) d →
      Keeps R (reopen adv d held names) w fun out w' =>
        HeldFrom segName seg base out.1 out.2 ∧ R.dir w' (out.2.map Prod.fst) out.1 := by
  induction names with
  | nil =>
    intro w d held from_ here
    exact keeps_pure R fun _ _ => ⟨from_, here⟩
  | cons name rest ih =>
    intro w d held from_ here
    unfold reopen
    refine keeps_bind R (keeps_child R here (names_ne_nil from_)) (fun found => ?_)
      fun found w' _ opened => ?_
    · cases found with
      | dir i => exact grows_reopen _ _ _ _
      | link => exact grows_fail _
      | other => exact grows_fail _
      | missing => exact grows_fail _
    · cases found with
      | dir i =>
        exact ih w' i _ (heldFrom_snoc from_) (by simpa using opened i rfl)
      | link => exact keeps_fail R
      | other => exact keeps_fail R
      | missing => exact keeps_fail R

/-- The descent through `relative_dirs` holds where it ends. -/
theorem keeps_walkDirs {hops : Nat} {base : List Name} {seg baseIno : Ino}
    (cs : List Component) :
    ∀ (w : World) (d : Ino) (held : List (Name × Ino)), HeldFrom segName seg baseIno d held →
      R.dir w (held.map Prod.fst) d → R.dir w [segName] seg →
      Keeps R (walkDirs adv hops base segName seg d held cs) w fun out w' =>
        ∃ i, HeldFrom segName seg baseIno i out ∧ R.dir w' (out.map Prod.fst) i := by
  induction cs with
  | nil =>
    intro w d held from_ here _
    unfold walkDirs
    exact keeps_pure R fun _ _ => ⟨d, from_, here⟩
  | cons c rest ih =>
    intro w d held from_ here segment
    cases c with
    | curDir => unfold walkDirs; exact ih w d held from_ here segment
    | rootDir => unfold walkDirs; exact keeps_fail R
    | parentDir => unfold walkDirs; exact keeps_fail R
    | normal name =>
      have whole := grows_walkDirs adv hops base segName seg (.normal name :: rest) d held
      unfold walkDirs
      refine keeps_bind R (keeps_obtain R here (names_ne_nil from_)) (fun found => ?_)
        fun found w₁ stable₁ opened => ?_
      · cases found with
        | dir i => exact grows_walkDirs _ _ _ _ _ _ _ _
        | other => exact grows_fail _
        | missing => exact grows_fail _
        | link =>
          refine grows_bind (grows_tick _ _) fun answer => ?_
          cases answer with
          | error _ => exact grows_fail _
          | ok resolved =>
            dsimp only
            split
            · exact grows_bind (grows_reopen _ _ _ _) fun _ => grows_walkDirs _ _ _ _ _ _ _ _
            · exact grows_fail _
      · cases found with
        | dir i =>
          exact ih w₁ i _ (heldFrom_snoc from_) (by simpa using opened i rfl) (stable₁ _ _ segment)
        | other => exact keeps_fail R
        | missing => exact keeps_fail R
        | link =>
          dsimp only
          refine keeps_bind R (mid := fun _ _ => True)
            (keeps_observe R (call := .canonicalize _) rfl (by simp) fun _ _ _ _ => trivial)
            (fun answer => ?_) fun answer w₂ stable₂ _ => ?_
          · cases answer with
            | error _ => exact grows_fail _
            | ok resolved =>
              dsimp only
              split
              · exact grows_bind (grows_reopen _ _ _ _) fun _ => grows_walkDirs _ _ _ _ _ _ _ _
              · exact grows_fail _
          · cases answer with
            | error _ => exact keeps_fail R
            | ok resolved =>
              dsimp only
              split
              · have segment₂ := stable₂ _ _ (stable₁ _ _ segment)
                have start : HeldFrom segName seg baseIno seg [(segName, seg)] :=
                  ⟨⟨[], rfl⟩, rfl⟩
                refine keeps_bind R (keeps_reopen R _ w₂ seg _ start segment₂)
                  (fun _ => grows_walkDirs _ _ _ _ _ _ _ _) fun out w₃ stable₃ reopened => ?_
                exact ih w₃ out.1 out.2 reopened.1 reopened.2 (stable₃ _ _ segment₂)
              · exact keeps_fail R

/-! The terminal check only observes. -/

/-- The terminal lookup only observes. -/
theorem keeps_terminalStat {w : World} {hops : Nat} {d : Ino} {dirs : List Name} {raw : Bytes} :
    Keeps R (terminalStat adv hops d dirs raw) w fun _ _ => True :=
  keeps_observe R (call := .terminalStat) rfl (by simp) fun _ _ _ _ => trivial

/-- The terminal check only observes. -/
theorem keeps_terminal {w : World} {hops : Nat} {segPath dirs : List Name} {d : Ino}
    {t : Target} : Keeps R (terminal adv hops segPath dirs d t) w fun _ _ => True := by
  have done : ∀ (path : List Name) (w : World), Keeps R (pure path) w fun _ _ => True :=
    fun _ _ => keeps_pure R fun _ _ => trivial
  cases t with
  | file raw =>
    unfold terminal
    refine keeps_bind R (keeps_terminalStat R) (fun found => ?_) fun found w' _ _ => ?_
    all_goals rcases found with e | node
    · cases e <;> first | exact grows_pure _ | exact grows_fail _
    · cases node <;> first | exact grows_pure _ | exact grows_fail _
    · cases e <;> first | exact done _ _ | exact keeps_fail R
    · cases node <;> first | exact done _ _ | exact keeps_fail R
  | directory raw =>
    unfold terminal
    dsimp only
    split
    · refine keeps_bind R (keeps_terminalStat R) (fun found => ?_) fun found w' _ _ => ?_
      all_goals rcases found with e | node
      · cases e <;> first | exact grows_pure _ | exact grows_fail _
      · cases node with
        | symlink _ => exact grows_fail _
        | dir _ | file | special =>
          dsimp only
          refine grows_bind (grows_tick _ _) fun answer => ?_
          cases answer <;> dsimp only <;> (repeat' split) <;>
            first | exact grows_pure _ | exact grows_fail _
      · cases e <;> first | exact done _ _ | exact keeps_fail R
      · cases node with
        | symlink _ => exact keeps_fail R
        | dir _ | file | special =>
          dsimp only
          refine keeps_bind R (mid := fun _ _ => True)
            (keeps_observe R (call := .canonicalize _) rfl (by simp) fun _ _ _ _ => trivial)
            (fun answer => ?_) fun answer w'' _ _ => ?_
          all_goals
            cases answer with
            | error _ => first | exact grows_fail _ | exact keeps_fail R
            | ok resolved =>
              dsimp only
              split
              · first | exact grows_pure _ | exact grows_fail _ | exact done _ _ |
                  exact keeps_fail R
              · first | exact grows_fail _ | exact keeps_fail R
    · exact keeps_fail R

/-- The whole walk keeps the invariant, and an accepted one ends holding the directory the
returned chain says. -/
theorem keeps_walk {w : World} {hops : Nat} {baseIno : Ino} {base : List Name}
    {segment rel : Bytes} {target : Option Target}
    (valid : validSegment segment = some segName) (start : R.dir w [] baseIno) :
    Keeps R (walk adv hops baseIno base segment rel target) w fun out w' =>
      ∃ seg, HeldFrom segName seg baseIno (heldDir baseIno out.held) out.held ∧
        R.dir w' (out.held.map Prod.fst) (heldDir baseIno out.held) := by
  unfold walk
  rw [valid]
  dsimp only
  have afterDirs : ∀ (seg : Ino) (held : List (Name × Ino)), Grows (match target with
      | none => (pure ⟨held, base ++ held.map Prod.fst⟩ : WalkM Resolved)
      | some t => do
        let path ← terminal adv hops (base ++ [segName]) (base ++ held.map Prod.fst)
          (heldDir baseIno held) t
        pure ⟨held, path⟩) := by
    intro _ held
    cases target with
    | none => exact grows_pure _
    | some t => exact grows_bind (grows_terminal _ _ _ _ _ _) fun _ => grows_pure _
  refine keeps_bind R (keeps_obtain R start fun _ => rfl) (fun found => ?_)
    fun found w₁ _ opened => ?_
  · cases found with
    | dir seg => exact grows_bind (grows_walkDirs _ _ _ _ _ _ _ _) fun held => afterDirs seg held
    | link => exact grows_fail _
    | other => exact grows_fail _
    | missing => exact grows_fail _
  · cases found with
    | link => exact keeps_fail R
    | other => exact keeps_fail R
    | missing => exact keeps_fail R
    | dir seg =>
      have segHeld : R.dir w₁ [segName] seg := opened seg rfl
      have first : HeldFrom segName seg baseIno seg [(segName, seg)] := ⟨⟨[], rfl⟩, rfl⟩
      refine keeps_bind R
        (keeps_walkDirs R (components rel) w₁ seg _ first segHeld segHeld)
        (fun held => afterDirs seg held) fun held w₂ _ walked => ?_
      obtain ⟨i, from_, here⟩ := walked
      have ends : heldDir baseIno held = i := from_.2
      have result : ∃ seg, HeldFrom segName seg baseIno (heldDir baseIno held) held :=
        ⟨seg, ends ▸ from_⟩
      cases target with
      | none =>
        exact keeps_pure R fun _ _ => by
          obtain ⟨s, h⟩ := result
          exact ⟨s, h, ends ▸ here⟩
      | some t =>
        refine keeps_bind R (keeps_terminal R) (fun _ => grows_pure _) fun _ w₃ stable _ => ?_
        exact keeps_pure R fun _ _ => by
          obtain ⟨s, h⟩ := result
          exact ⟨s, h, stable _ _ (ends ▸ here)⟩

/-! What an accepted walk returns. -/

/-- Joining a simple name appends it. -/
theorem joinRaw_simple (dirs : List Name) {raw : Bytes} (simple : SimpleName raw) :
    joinRaw dirs raw = dirs ++ [raw] := by
  obtain ⟨filled, noSlash, notDot, _⟩ := simple
  have whole := splitOn_whole 47 raw noSlash
  have relative : isAbsolute raw = false := by
    cases raw with
    | nil => rfl
    | cons c rest =>
      simp only [List.mem_cons, not_or] at noSlash
      simpa [isAbsolute] using fun same => noSlash.1 same.symm
  have kept : (!raw.isEmpty && raw != [46]) = true := by
    simp [filled, notDot]
  simp [joinRaw, relative, whole, kept]

/-- The returned path is the held chain, plus what the terminal check accepted. -/
theorem walk_ok {hops : Nat} {baseIno : Ino} {base : List Name} {segment rel : Bytes}
    {segName : Name} {target : Option Target} {out : Resolved} {w w' : World}
    (valid : validSegment segment = some segName)
    (run : walk adv hops baseIno base segment rel target w = (.ok out, w')) :
    match target with
    | none => out.path = base ++ out.held.map Prod.fst
    | some t => ∃ w₁, terminal adv hops (base ++ [segName]) (base ++ out.held.map Prod.fst)
        (heldDir baseIno out.held) t w₁ = (.ok out.path, w') := by
  unfold walk at run
  rw [valid] at run
  dsimp only at run
  rw [run_bind] at run
  rcases ran : obtain adv baseIno segName w with ⟨result, w₁⟩
  rw [ran] at run
  cases result with
  | error e => cases run
  | ok found =>
    cases found with
    | link => cases run
    | other => cases run
    | missing => cases run
    | dir seg =>
      dsimp only at run
      rw [run_bind] at run
      rcases walking : walkDirs adv hops base segName seg seg [(segName, seg)] (components rel)
        w₁ with ⟨walked, w₂⟩
      rw [walking] at run
      cases walked with
      | error e => cases run
      | ok held =>
        cases target with
        | none =>
          dsimp only at run ⊢
          cases run
          rfl
        | some t =>
          dsimp only at run ⊢
          rw [run_bind] at run
          rcases checked : terminal adv hops (base ++ [segName]) (base ++ held.map Prod.fst)
            (heldDir baseIno held) t w₂ with ⟨path, w₃⟩
          rw [checked] at run
          cases path with
          | error e => cases run
          | ok path =>
            cases run
            exact ⟨w₂, checked⟩

end McpExec.Proofs
