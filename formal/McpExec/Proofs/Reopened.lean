import McpExec.Proofs.Walk

/-! What the log of an accepted walk says about its `mkdirat` calls: each is followed by another
open of the same name, and an open that gave no directory by resolving it. -/

namespace McpExec.Proofs

open McpExec.Model McpExec.Spec

/-- The second conjunct of CONF-003 c, for one stretch of the log, newest first. -/
def Reopened (log : List Step) : Prop :=
  ∀ newer s older, log = newer ++ s :: older → ∀ d name made, s.call = .mkdirat d name made →
    ∃ later s' between got, newer = later ++ s' :: between ∧ s'.call = .openChild d name got ∧
      (got = none → ∃ s'' ∈ later, ∃ dirs, s''.call = .canonicalize (dirs ++ [name]))

/-- A step that is not a `mkdirat`. -/
def NotMake (s : Step) : Prop :=
  ∀ d name made, s.call ≠ .mkdirat d name made

/-- Some call of the log opened `i` as a directory. -/
def Opened (log : List Step) (i : Ino) : Prop :=
  ∃ s ∈ log, ∃ d name, s.call = .openChild d name (some i)

/-- A longer log still holds the open. -/
theorem opened_append_left {log : List Step} {i : Ino} (new : List Step) (opened : Opened log i) :
    Opened (new ++ log) i := by
  obtain ⟨s, mem, call⟩ := opened
  exact ⟨s, List.mem_append_right _ mem, call⟩

/-- A stretch without `mkdirat` owes nothing. -/
theorem reopened_of_notMake {log : List Step} (quietLog : ∀ s ∈ log, NotMake s) : Reopened log := by
  intro newer s older same d name made call
  exact absurd call (quietLog s (by simp [same]) d name made)

/-- Two stretches that owe nothing still owe nothing together. -/
theorem reopened_append {new old : List Step} (first : Reopened new) (second : Reopened old) :
    Reopened (new ++ old) := by
  intro newer s older same d name made call
  rcases List.append_eq_append_iff.mp same with ⟨mid, rfl, inOld⟩ | ⟨mid, inNew, inOlder⟩
  · obtain ⟨later, s', between, got, rfl, opened, resolved⟩ :=
      second mid s older inOld d name made call
    refine ⟨new ++ later, s', between, got, by simp, opened, fun none => ?_⟩
    obtain ⟨s'', mem, found⟩ := resolved none
    exact ⟨s'', List.mem_append_right _ mem, found⟩
  · cases mid with
    | nil =>
      simp only [List.nil_append] at inOlder
      simp only [List.append_nil] at inNew
      obtain ⟨later, s', between, got, empty, _⟩ :=
        second [] s older inOlder.symm d name made call
      simp at empty
    | cons head tail =>
      simp only [List.cons_append, List.cons.injEq] at inOlder
      obtain ⟨rfl, rfl⟩ := inOlder
      exact first newer s tail inNew d name made call

/-- One `mkdirat` between calls that are not, answered by an open in front of it. -/
theorem reopened_single {front back later between : List Step} {mk s' : Step} {d : Ino}
    {name : Name} {made got : Option Ino} (isMake : mk.call = .mkdirat d name made)
    (frontQuiet : ∀ s ∈ front, NotMake s) (backQuiet : ∀ s ∈ back, NotMake s)
    (split : front = later ++ s' :: between) (opened : s'.call = .openChild d name got)
    (resolved : got = none → ∃ s'' ∈ later, ∃ dirs, s''.call = .canonicalize (dirs ++ [name])) :
    Reopened (front ++ mk :: back) := by
  intro newer s older same d' name' made' call
  have here : newer = front ∧ s = mk := by
    rcases List.append_eq_append_iff.mp same with ⟨mid, rfl, tail⟩ | ⟨mid, rfl, tail⟩
    · cases mid with
      | nil =>
        simp only [List.nil_append, List.cons.injEq] at tail
        exact ⟨by simp, tail.1.symm⟩
      | cons head rest =>
        simp only [List.cons_append, List.cons.injEq] at tail
        exact absurd call (backQuiet s (by simp [tail.2]) d' name' made')
    · cases mid with
      | nil =>
        simp only [List.nil_append, List.cons.injEq] at tail
        exact ⟨by simp, tail.1⟩
      | cons head rest =>
        simp only [List.cons_append, List.cons.injEq] at tail
        obtain ⟨rfl, _⟩ := tail
        exact absurd call (frontQuiet s (by simp) d' name' made')
  obtain ⟨rfl, rfl⟩ := here
  rw [isMake] at call
  cases call
  exact ⟨later, s', between, got, split, opened, resolved⟩

/-- The calls of `child` make nothing, and say what they opened. -/
private theorem child_log (adv : Adversary) (d : Ino) (name : Name) (w : World) :
    ∃ new, (child adv d name w).2.log = new ++ w.log ∧ (∀ s ∈ new, NotMake s) ∧
      match (child adv d name w).1 with
      | .ok (.dir i) => ∃ s, new = [s] ∧ s.call = .openChild d name (some i)
      | .ok .link => ∃ st op, new = [st, op] ∧ op.call = .openChild d name none
      | _ => True := by
  rcases child_cases adv d name w with ⟨i, _, _, run⟩ | run | ⟨result, run, cases⟩ <;> rw [run]
  · refine ⟨[_], rfl, ?_, _, rfl, rfl⟩
    simp [NotMake]
  · refine ⟨[_], rfl, ?_, trivial⟩
    simp [NotMake]
  · refine ⟨[_, _], rfl, ?_, ?_⟩
    · simp [NotMake]
    · rcases cases with rfl | rfl | rfl | rfl
      · exact ⟨_, _, rfl, rfl⟩
      all_goals trivial

/-- What `obtain` leaves in the log, by what it gives. -/
private def ObtainLog (name : Name) (new : List Step) :
    Except Refusal Child → Prop
  | .ok (.dir i) => Reopened new ∧ Opened new i
  | .ok .link => ∀ s dirs, s.call = .canonicalize (dirs ++ [name]) → Reopened (s :: new)
  | _ => True

private theorem obtain_log (adv : Adversary) (d : Ino) (name : Name) (w : World) :
    ∃ new, (obtain adv d name w).2.log = new ++ w.log ∧
      ObtainLog name new (obtain adv d name w).1 := by
  obtain ⟨first, log₁, quiet₁, says₁⟩ := child_log adv d name w
  rw [obtain_run]
  rcases run : child adv d name w with ⟨result, w₁⟩
  rw [run] at log₁ says₁
  have direct : ∀ found : Child, result = .ok found → found ≠ .missing →
      ObtainLog name first (.ok found) := by
    rintro found rfl _
    cases found with
    | dir i =>
      obtain ⟨s, rfl, call⟩ := says₁
      exact ⟨reopened_of_notMake quiet₁, s, List.mem_cons_self, d, name, call⟩
    | link =>
      intro s dirs call
      refine reopened_of_notMake (List.forall_mem_cons.mpr ⟨?_, quiet₁⟩)
      simp [NotMake, call]
    | other => trivial
    | missing => trivial
  cases result with
  | error e => exact ⟨first, log₁, trivial⟩
  | ok found =>
    cases found with
    | dir i => exact ⟨first, log₁, direct _ rfl (by simp)⟩
    | link => exact ⟨first, log₁, direct _ rfl (by simp)⟩
    | other => exact ⟨first, log₁, direct _ rfl (by simp)⟩
    | missing =>
      dsimp only
      obtain ⟨second, log₂, quiet₂, says₂⟩ := child_log adv d name (created adv w₁ d name)
      obtain ⟨mk, made, isMake, mkLog⟩ : ∃ (mk : Step) (made : Option Ino),
          mk.call = .mkdirat d name made ∧ (created adv w₁ d name).log = mk :: first ++ w.log := by
        have before : w₁.log = first ++ w.log := log₁
        refine ⟨⟨adv w₁.time w₁.fs, ((adv w₁.time w₁.fs).mkdirat d name).2,
          .mkdirat d name (madeIno ((adv w₁.time w₁.fs).mkdirat d name).1)⟩, _, rfl, ?_⟩
        simp only [created, before, List.cons_append]
      have retried : ∃ new, (child adv d name (created adv w₁ d name)).2.log = new ++ w.log ∧
          ObtainLog name new (secondLook (child adv d name (created adv w₁ d name))).1 := by
        refine ⟨second ++ mk :: first, by rw [log₂, mkLog]; simp, ?_⟩
        rcases again : child adv d name (created adv w₁ d name) with ⟨result₃, w₃⟩
        rw [again] at says₂
        cases result₃ with
        | error e => trivial
        | ok found =>
          dsimp only at says₂
          cases found with
          | missing => trivial
          | other => trivial
          | dir i =>
            obtain ⟨s, rfl, call⟩ := says₂
            refine ⟨reopened_single isMake quiet₂ quiet₁ (later := []) (between := []) rfl call
              (by simp), s, by simp, d, name, call⟩
          | link =>
            obtain ⟨st, op, rfl, call⟩ := says₂
            intro s dirs resolving
            refine reopened_single (front := s :: [st, op]) isMake ?_ quiet₁
              (later := [s, st]) (between := []) rfl call
              fun _ => ⟨s, List.mem_cons_self, dirs, resolving⟩
            refine List.forall_mem_cons.mpr ⟨?_, quiet₂⟩
            simp [NotMake, resolving]
      cases ((adv w₁.time w₁.fs).mkdirat d name).1 with
      | ok i =>
        obtain ⟨new, log, says⟩ := retried
        exact ⟨new, by dsimp only; rw [secondLook_world]; exact log, says⟩
      | error errno =>
        cases errno with
        | exist =>
          obtain ⟨new, log, says⟩ := retried
          exact ⟨new, by dsimp only; rw [secondLook_world]; exact log, says⟩
        | noent | notdir | isdir | loop | notRegular => exact ⟨mk :: first, mkLog, trivial⟩

private theorem reopen_log (adv : Adversary) (base : Ino) (names : List Name) :
    ∀ (d : Ino) (held : List (Name × Ino)) (w : World), heldDir base held = d →
      Opened w.log d →
      ∃ new, (reopen adv d held names w).2.log = new ++ w.log ∧ (∀ s ∈ new, NotMake s) ∧
        ∀ i held', (reopen adv d held names w).1 = .ok (i, held') →
          heldDir base held' = i ∧ Opened (new ++ w.log) i := by
  induction names with
  | nil =>
    intro d held w ends opened
    refine ⟨[], rfl, by simp, fun i held' eq => ?_⟩
    cases eq
    exact ⟨ends, opened⟩
  | cons name rest ih =>
    intro d held w ends opened
    obtain ⟨first, log₁, quiet₁, says₁⟩ := child_log adv d name w
    unfold reopen
    rw [run_bind]
    rcases run : child adv d name w with ⟨result, w₁⟩
    rw [run] at log₁ says₁
    cases result with
    | error e => exact ⟨first, log₁, quiet₁, fun _ _ eq => by cases eq⟩
    | ok found =>
      cases found with
      | link => exact ⟨first, log₁, quiet₁, fun _ _ eq => by cases eq⟩
      | other => exact ⟨first, log₁, quiet₁, fun _ _ eq => by cases eq⟩
      | missing => exact ⟨first, log₁, quiet₁, fun _ _ eq => by cases eq⟩
      | dir j =>
        obtain ⟨s, rfl, call⟩ := says₁
        dsimp only at log₁ ⊢
        have openedJ : Opened w₁.log j := ⟨s, by simp [log₁], d, name, call⟩
        obtain ⟨second, log₂, quiet₂, says₂⟩ :=
          ih j (held ++ [(name, j)]) w₁ (heldDir_snoc ..) openedJ
        refine ⟨second ++ [s], by simp [log₂, log₁], ?_, fun i held' eq => ?_⟩
        · intro step mem
          exact (List.mem_append.mp mem).elim (quiet₂ step) (quiet₁ step)
        · have := says₂ i held' eq
          rwa [log₁, ← List.append_assoc] at this

/-- An accepted descent logs answered creations and ends in an opened directory. -/
theorem walkDirs_log (adv : Adversary) (hops : Nat) (base : List Name) (segName : Name)
    (seg baseIno : Ino) (cs : List Component) :
    ∀ (d : Ino) (held : List (Name × Ino)) (w : World), heldDir baseIno held = d →
      Opened w.log d → Opened w.log seg →
      ∃ new, (walkDirs adv hops base segName seg d held cs w).2.log = new ++ w.log ∧
        ∀ held', (walkDirs adv hops base segName seg d held cs w).1 = .ok held' →
          Reopened new ∧ Opened (new ++ w.log) (heldDir baseIno held') := by
  induction cs with
  | nil =>
    intro d held w ends opened _
    unfold walkDirs
    refine ⟨[], rfl, fun held' eq => ?_⟩
    cases eq
    exact ⟨reopened_of_notMake (by simp), ends ▸ opened⟩
  | cons c rest ih =>
    intro d held w ends opened segment
    cases c with
    | curDir => unfold walkDirs; exact ih d held w ends opened segment
    | rootDir => unfold walkDirs; exact ⟨[], rfl, fun _ eq => by cases eq⟩
    | parentDir => unfold walkDirs; exact ⟨[], rfl, fun _ eq => by cases eq⟩
    | normal name =>
      obtain ⟨first, log₁, says₁⟩ := obtain_log adv d name w
      unfold walkDirs
      rw [run_bind]
      rcases run : obtain adv d name w with ⟨result, w₁⟩
      rw [run] at log₁ says₁
      dsimp only at log₁
      cases result with
      | error e => exact ⟨first, log₁, fun _ eq => by cases eq⟩
      | ok found =>
        cases found with
        | other => exact ⟨first, log₁, fun _ eq => by cases eq⟩
        | missing => exact ⟨first, log₁, fun _ eq => by cases eq⟩
        | dir i =>
          dsimp only
          obtain ⟨reopenedFirst, openedI⟩ := says₁
          obtain ⟨second, log₂, says₂⟩ := ih i (held ++ [(name, i)]) w₁ (heldDir_snoc ..)
            (by
              obtain ⟨s, mem, call⟩ := openedI
              exact ⟨s, by simp [log₁, mem], call⟩)
            (by rw [log₁]; exact opened_append_left _ segment)
          refine ⟨second ++ first, by simp [log₂, log₁], fun held' eq => ?_⟩
          obtain ⟨reopenedSecond, last⟩ := says₂ held' eq
          exact ⟨reopened_append reopenedSecond reopenedFirst,
            by rwa [log₁, ← List.append_assoc] at last⟩
        | link =>
          dsimp only
          rw [run_bind]
          simp only [tick]
          cases answer : canonicalize (adv w₁.time w₁.fs) hops
              ((base ++ held.map Prod.fst ++ [name]).map Component.normal) with
          | error e =>
            exact ⟨_ :: first, by simp only [log₁, List.cons_append]; rfl, fun _ eq => by cases eq⟩
          | ok resolved =>
            obtain ⟨names, ino⟩ := resolved
            dsimp only
            generalize stepEq : (Step.mk (adv w₁.time w₁.fs) (adv w₁.time w₁.fs)
              (.canonicalize (base ++ held.map Prod.fst ++ [name]))) = step
            have resolving : step.call = .canonicalize ((base ++ held.map Prod.fst) ++ [name]) := by
              rw [← stepEq]
            have reopenedFirst := says₁ step _ resolving
            rw [run_bind]
            simp only [tick]
            cases root : canonicalize (adv (w₁.time + 1) (adv w₁.time w₁.fs)) hops
                ((base ++ [segName]).map Component.normal) with
            | error e =>
              exact ⟨_ :: step :: first, by simp only [log₁, List.cons_append]; rfl,
                fun _ eq => by cases eq⟩
            | ok segReal =>
              obtain ⟨segNames, segIno⟩ := segReal
              dsimp only
              generalize rootEq : (Step.mk (adv (w₁.time + 1) (adv w₁.time w₁.fs))
                (adv (w₁.time + 1) (adv w₁.time w₁.fs))
                (.canonicalizeSegment (base ++ [segName]))) = rootStep
              have quietRoot : NotMake rootStep := by
                rw [← rootEq]
                simp [NotMake]
              have reopenedTwo : Reopened (rootStep :: step :: first) :=
                reopened_append (new := [rootStep]) (reopened_of_notMake (by simpa using quietRoot))
                  reopenedFirst
              split
              · rw [run_bind]
                have segment₂ : Opened (rootStep :: step :: w₁.log) seg := by
                  rw [log₁]
                  exact opened_append_left (rootStep :: step :: first) segment
                obtain ⟨again, log₂, quiet₂, says₂⟩ := reopen_log adv baseIno
                  (names.drop segNames.length) seg [(segName, seg)]
                  ⟨adv (w₁.time + 1) (adv w₁.time w₁.fs), w₁.time + 1 + 1,
                    rootStep :: step :: w₁.log⟩ rfl segment₂
                rcases ran : reopen adv seg [(segName, seg)] (names.drop segNames.length)
                  ⟨adv (w₁.time + 1) (adv w₁.time w₁.fs), w₁.time + 1 + 1,
                    rootStep :: step :: w₁.log⟩ with ⟨reopened, w₂⟩
                rw [ran] at log₂ says₂
                dsimp only at log₂
                cases reopened with
                | error e =>
                  exact ⟨again ++ rootStep :: step :: first, by simp [log₂, log₁],
                    fun _ eq => by cases eq⟩
                | ok pair =>
                  obtain ⟨i, held₂⟩ := pair
                  dsimp only
                  obtain ⟨ends₂, openedI⟩ := says₂ i held₂ rfl
                  have openedI : Opened w₂.log i := by rw [log₂]; exact openedI
                  obtain ⟨third, log₃, says₃⟩ := ih i held₂ w₂ ends₂ openedI
                    (by rw [log₂]; exact opened_append_left _ segment₂)
                  refine ⟨third ++ again ++ rootStep :: step :: first, by simp [log₃, log₂, log₁],
                    fun held' eq => ?_⟩
                  obtain ⟨reopenedThird, last⟩ := says₃ held' eq
                  refine ⟨reopened_append (reopened_append reopenedThird
                    (reopened_of_notMake quiet₂)) reopenedTwo, ?_⟩
                  have logs : third ++ w₂.log =
                      third ++ again ++ rootStep :: step :: first ++ w.log := by
                    simp [log₂, log₁]
                  rwa [logs] at last
              · exact ⟨rootStep :: step :: first, by simp [log₁, WalkM.fail],
                  fun _ eq => by cases eq⟩

/-! The terminal check makes nothing. -/

/-- `m` logs no `mkdirat`. -/
def Makes0 {α : Type} (m : WalkM α) : Prop :=
  ∀ w, ∃ new, (m w).2.log = new ++ w.log ∧ ∀ s ∈ new, NotMake s

/-- `pure` logs no `mkdirat`. -/
theorem makes0_pure {α : Type} (a : α) : Makes0 (pure a : WalkM α) := fun _ => ⟨[], rfl, by simp⟩

/-- `fail` logs no `mkdirat`. -/
theorem makes0_fail {α : Type} (e : Refusal) : Makes0 (WalkM.fail e : WalkM α) := fun _ =>
  ⟨[], rfl, by simp⟩

/-- A tick that is no `mkdirat` logs none. -/
theorem makes0_tick {α : Type} (adv : Adversary) (act : Fs → α × Fs × Call)
    (notMake : ∀ fs d name made, (act fs).2.2 ≠ .mkdirat d name made) : Makes0 (tick adv act) := by
  intro w
  refine ⟨[_], rfl, fun s mem => ?_⟩
  cases List.mem_singleton.mp mem
  exact notMake _

/-- Sequencing keeps `Makes0`. -/
theorem makes0_bind {α β : Type} {m : WalkM α} {f : α → WalkM β} (first : Makes0 m)
    (then_ : ∀ a, Makes0 (f a)) : Makes0 (m >>= f) := by
  intro w
  obtain ⟨new, log, quietNew⟩ := first w
  rw [run_bind]
  rcases run : m w with ⟨result, w'⟩
  rw [run] at log
  cases result with
  | error e => exact ⟨new, log, quietNew⟩
  | ok a =>
    obtain ⟨more, log', quietMore⟩ := then_ a w'
    refine ⟨more ++ new, ?_, fun s mem => ?_⟩
    · dsimp only at log ⊢
      rw [log', log, List.append_assoc]
    · exact (List.mem_append.mp mem).elim (quietMore s) (quietNew s)

/-- The terminal check creates nothing. -/
theorem makes0_terminal (adv : Adversary) (d : Ino) (dirs : List Name) (name : EntryName) :
    Makes0 (terminal adv d dirs name) := by
  unfold terminal
  refine makes0_bind (makes0_tick _ _ fun _ _ _ _ => by simp) fun found => ?_
  rcases found with _ | node
  · exact makes0_pure _
  · cases node <;> first | exact makes0_pure _ | exact makes0_fail _

/-- CONF-003 c for any accepted walk. -/
theorem walk_reopened {adv : Adversary} {hops : Nat} {baseIno : Ino} {base : List Name}
    {segment rel : Bytes} {target : Option EntryName} {out : Resolved} {fs : Fs} {w : World}
    (run : walk adv hops baseIno base segment rel target ⟨fs, 0, []⟩ = (.ok out, w)) :
    Opened w.log (heldDir baseIno out.held) ∧ Reopened w.log := by
  unfold walk at run
  cases valid : validSegment segment with
  | none =>
    rw [valid] at run
    cases run
  | some segName =>
    rw [valid] at run
    dsimp only at run
    rw [run_bind] at run
    obtain ⟨first, log₁, says₁⟩ := obtain_log adv baseIno segName ⟨fs, 0, []⟩
    rcases ran : obtain adv baseIno segName ⟨fs, 0, []⟩ with ⟨result, w₁⟩
    rw [ran] at run log₁ says₁
    simp only [List.append_nil] at log₁
    cases result with
    | error e => cases run
    | ok found =>
      cases found with
      | link => cases run
      | other => cases run
      | missing => cases run
      | dir seg =>
        obtain ⟨reopenedFirst, openedSeg⟩ := says₁
        rw [← log₁] at reopenedFirst openedSeg
        dsimp only at run
        rw [run_bind] at run
        obtain ⟨second, log₂, says₂⟩ := walkDirs_log adv hops base segName seg baseIno
          (components rel) seg [(segName, seg)] w₁ rfl openedSeg openedSeg
        rcases walked : walkDirs adv hops base segName seg seg [(segName, seg)]
          (components rel) w₁ with ⟨result₂, w₂⟩
        rw [walked] at run log₂ says₂
        dsimp only at log₂
        cases result₂ with
        | error e => cases run
        | ok held =>
          obtain ⟨reopenedSecond, openedLast⟩ := says₂ held rfl
          rw [← log₂] at openedLast
          have both : Reopened w₂.log := log₂ ▸ reopened_append reopenedSecond reopenedFirst
          cases target with
          | none =>
            cases run
            exact ⟨openedLast, both⟩
          | some t =>
            dsimp only at run
            rw [run_bind] at run
            obtain ⟨last, log₃, quiet₃⟩ := makes0_terminal adv (heldDir baseIno held)
              (base ++ held.map Prod.fst) t w₂
            rcases checked : terminal adv (heldDir baseIno held) (base ++ held.map Prod.fst)
              t w₂ with ⟨result₃, w₃⟩
            rw [checked] at run log₃
            dsimp only at log₃
            cases result₃ with
            | error e => cases run
            | ok path =>
              cases run
              rw [log₃]
              exact ⟨opened_append_left _ openedLast,
                reopened_append (reopened_of_notMake quiet₃) both⟩

end McpExec.Proofs
