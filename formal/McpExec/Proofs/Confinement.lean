import McpExec.Proofs.Reopened

/-! Proofs of CONF-001 and CONF-003. -/

namespace McpExec.Proofs

open McpExec.Model McpExec.Spec

/-! CONF-001: with nothing else running every held directory stays where it is. -/

private def quietRules (segName : Name) (base : List Name) : Rules quiet segName where
  good _ := True
  good_suffix _ h := h
  inv w := Unused w.fs
  dir w names d := w.fs.chain rootIno (base ++ names) = some d
  observe _ _ _ _ unused := ⟨unused, fun _ _ h => h⟩
  opened w names d name i _ _ held _ found isDir := by
    show w.fs.chain rootIno (base ++ (names ++ [name])) = some i
    rw [← List.append_assoc]
    exact chain_snoc held found isDir
  made w _ d name _ unused _ _ :=
    ⟨(keepsDirs_mkdirat unused d name).2.1, fun _ _ h => chain_mkdirat unused d name h⟩

/-- With nothing else running, the terminal check changes nothing and reports what is there. -/
private theorem terminal_quiet {hops : Nat} {segPath dirs path : List Name} {d : Ino}
    {t : Target} {w w' : World} (run : terminal quiet hops segPath dirs d t w = (.ok path, w')) :
    w'.fs = w.fs ∧
      match t with
      | .file raw => SimpleName raw → path = dirs ++ [raw] ∧
          (w.fs.entry d raw = none ∨ w.fs.entry d raw = some .file ∨
            w.fs.entry d raw = some .special)
      | .directory raw => SimpleName raw → path = dirs ++ [raw] ∧
          (w.fs.entry d raw = none ∨ ∃ entries, w.fs.entry d raw = some (.dir entries)) := by
  cases t with
  | file raw =>
    simp only [terminal, terminalStat, run_bind, tick, quiet] at run ⊢
    by_cases simple : SimpleName raw
    · rw [ite_eq_left simple] at run
      cases found : w.fs.entry d raw with
      | none =>
        rw [found] at run
        cases run
        exact ⟨rfl, fun _ => ⟨joinRaw_simple _ simple, Or.inl rfl⟩⟩
      | some node =>
        rw [found] at run
        cases node with
        | dir _ => cases run
        | symlink _ => cases run
        | file =>
          cases run
          exact ⟨rfl, fun _ => ⟨joinRaw_simple _ simple, Or.inr (Or.inl rfl)⟩⟩
        | special =>
          cases run
          exact ⟨rfl, fun _ => ⟨joinRaw_simple _ simple, Or.inr (Or.inr rfl)⟩⟩
    · refine ⟨?_, fun h => absurd h simple⟩
      rw [ite_eq_right simple] at run
      cases found : lstatPath w.fs hops dirs raw with
      | error e =>
        rw [found] at run
        cases e <;> cases run <;> rfl
      | ok node =>
        rw [found] at run
        cases node <;> cases run <;> rfl
  | directory raw =>
    simp only [terminal] at run
    split at run
    · simp only [terminalStat, run_bind, tick, quiet] at run ⊢
      by_cases simple : SimpleName raw
      · rw [ite_eq_left simple] at run
        cases found : w.fs.entry d raw with
        | none =>
          rw [found] at run
          cases run
          exact ⟨rfl, fun _ => ⟨joinRaw_simple _ simple, Or.inl rfl⟩⟩
        | some node =>
          rw [found] at run
          cases node with
          | symlink _ => cases run
          | dir entries =>
            simp only [run_bind, tick, quiet] at run
            rcases answer : canonicalize w.fs hops (joinComponents dirs raw) with
              e | ⟨resolved, ino⟩ <;> rw [answer] at run
            · cases run
            · by_cases inside : segPath.isPrefixOf resolved = true
              · simp only [ite_eq_left inside] at run
                cases run
                exact ⟨rfl, fun _ => ⟨joinRaw_simple _ simple, Or.inr ⟨entries, rfl⟩⟩⟩
              · simp only [ite_eq_right inside] at run
                cases run
          | file | special =>
            simp only [run_bind, tick, quiet] at run
            rcases answer : canonicalize w.fs hops (joinComponents dirs raw) with
              e | ⟨resolved, ino⟩ <;> rw [answer] at run
            · cases run
            · by_cases inside : segPath.isPrefixOf resolved = true
              · simp only [ite_eq_left inside] at run
                cases run
              · simp only [ite_eq_right inside] at run
                cases run
      · refine ⟨?_, fun h => absurd h simple⟩
        rw [ite_eq_right simple] at run
        cases found : lstatPath w.fs hops dirs raw with
        | error e =>
          rw [found] at run
          cases e <;> cases run <;> rfl
        | ok node =>
          rw [found] at run
          cases node with
          | symlink _ => cases run
          | dir _ | file | special =>
            simp only [run_bind, tick, quiet] at run
            rcases answer : canonicalize w.fs hops (joinComponents dirs raw) with
              e | ⟨resolved, ino⟩ <;> rw [answer] at run
            · cases run
            · by_cases inside : segPath.isPrefixOf resolved = true
              · simp only [ite_eq_left inside] at run
                cases run <;> rfl
              · simp only [ite_eq_right inside] at run
                cases run <;> rfl
    · cases run

/-- CONF-001: the returned path is confined. -/
theorem confinedResult : McpExec.Spec.confinedResult := by
  intro hops fs baseIno base segment rel segName target out w start valid simple run
  unfold runWalk at run
  have kept := keeps_walk (quietRules segName base) (w := ⟨fs, 0, []⟩) (hops := hops)
    (baseIno := baseIno) (base := base) (segment := segment) (rel := rel) (target := target)
    valid (show fs.chain rootIno (base ++ []) = some baseIno by simpa using start.2)
  rw [Keeps, run] at kept
  obtain ⟨_, _, result⟩ := kept trivial start.1
  obtain ⟨seg, ⟨⟨rest, shape⟩, _⟩, here⟩ := result out rfl
  have under : (base ++ [segName]) <+: base ++ out.held.map Prod.fst :=
    ⟨rest.map Prod.fst, by simp [shape]⟩
  refine ⟨_, _, ⟨under, here⟩, ?_⟩
  have shaped := walk_ok valid run
  cases target with
  | none => exact shaped
  | some t =>
    obtain ⟨w₁, checked⟩ := shaped
    obtain ⟨same, facts⟩ := terminal_quiet checked
    cases t with
    | file name =>
      rw [TargetKept, same]
      exact facts simple
    | directory name =>
      rw [TargetKept, same]
      exact facts simple

/-! CONF-003 a: every held directory below the base is in the region. -/

private def regionRules (segName : Name) (baseIno : Ino) (inside : Ino → Prop)
    (adv : Adversary) : Rules adv segName where
  good log := ∀ s ∈ log, Closed inside baseIno segName s.seen
  good_suffix suffix good s mem := good s (suffix.subset mem)
  inv w := ∀ s ∈ w.log, ∀ parent name made, s.call = .mkdirat parent name (some made) →
    parent = baseIno ∨ inside parent
  dir _ names d := (names = [] → d = baseIno) ∧ (names ≠ [] → inside d)
  observe _ _ notMake _ inv :=
    ⟨List.forall_mem_cons.mpr ⟨fun parent name made call => absurd call (notMake _ _ _), inv⟩,
      fun _ _ h => h⟩
  opened w names d name i good _ held allowed found isDir := by
    refine ⟨fun empty => by simp at empty, fun _ => ?_⟩
    have closed := good _ List.mem_cons_self
    cases names with
    | nil =>
      rw [allowed rfl, held.1 rfl] at found
      exact closed.2 i found isDir
    | cons head tail => exact closed.1 d name i (held.2 (by simp)) found isDir
  made w names d name _ inv held _ := by
    refine ⟨List.forall_mem_cons.mpr ⟨fun parent n made call => ?_, inv⟩, fun _ _ h => h⟩
    simp only [Call.mkdirat.injEq] at call
    obtain ⟨rfl, _, _⟩ := call
    cases names with
    | nil => exact Or.inl (held.1 rfl)
    | cons head tail => exact Or.inr (held.2 (by simp))

/-- CONF-003 a: creations stay in a closed region. -/
theorem createdInRegion : McpExec.Spec.createdInRegion := by
  intro adv hops fs baseIno base segment rel segName target inside valid closed
  have kept := keeps_walk (regionRules segName baseIno inside adv) (w := ⟨fs, 0, []⟩)
    (hops := hops) (baseIno := baseIno) (base := base) (segment := segment) (rel := rel)
    (target := target) valid ⟨fun _ => rfl, fun h => absurd rfl h⟩
  exact (kept closed (fun _ mem => by cases mem)).1

/-! CONF-003 b: a held directory is where it was opened, or is gone. -/

/-- `d` is an old inode that is the directory at `path`, or is no directory any more. -/
private def Alive (fs : Fs) (path : List Name) (d : Ino) : Prop :=
  d < fs.next ∧ (fs.chain rootIno path = some d ∨ fs.isDir d = false)

private theorem alive_keeps {s s' : Fs} (keeps : KeepsDirs s s') {path : List Name} {d : Ino}
    (alive : Alive s path d) : Alive s' path d := by
  refine ⟨Nat.lt_of_lt_of_le alive.1 keeps.1, ?_⟩
  rcases alive.2 with walked | gone
  · rcases chain_keeps keeps walked with ⟨_, kept⟩ | removed
    · exact Or.inl kept
    · exact Or.inr removed
  · refine Or.inr (Bool.eq_false_iff.mpr fun now => ?_)
    rcases keeps.2.2.1 d now with was | fresh
    · rw [gone] at was
      exact Bool.noConfusion was
    · exact Nat.lt_irrefl _ (Nat.lt_of_lt_of_le alive.1 fresh)

private theorem chain_of_alive {fs : Fs} {path : List Name} {d : Ino} (alive : Alive fs path d)
    (dir : fs.isDir d = true) : fs.chain rootIno path = some d := by
  rcases alive.2 with walked | gone
  · exact walked
  · rw [dir] at gone
    exact Bool.noConfusion gone

private theorem between_suffix {r : Fs → Fs → Prop} {fs : Fs} {older log : List Step}
    (suffix : older <:+ log) (between : Between r fs log) : Between r fs older := by
  obtain ⟨newer, rfl⟩ := suffix
  induction newer with
  | nil => exact between
  | cons s rest ih => exact ih between.2

private def segmentRules (segName : Name) (base : List Name) (fs : Fs) (adv : Adversary) :
    Rules adv segName where
  good log := Between KeepsDirs fs log
  good_suffix := between_suffix
  inv w := Unused w.fs ∧ w.fs = (w.log.head?.map Step.after).getD fs ∧
    ∀ s ∈ w.log, ∀ parent name made, s.call = .mkdirat parent name (some made) →
      ∃ below, s.after.chain rootIno (base ++ segName :: below) = some made
  dir w names d := Alive w.fs (base ++ names) d ∧ (names = [] ∨ names.head? = some segName)
  observe w call notMake good inv := by
    obtain ⟨_, current, log⟩ := inv
    have keeps : KeepsDirs w.fs (adv w.time w.fs) := by
      have step := good.1
      rwa [← current] at step
    exact ⟨⟨keeps.2.1, rfl, List.forall_mem_cons.mpr
        ⟨fun parent name made made_ => absurd made_ (notMake _ _ _), log⟩⟩,
      fun _ _ held => ⟨alive_keeps keeps held.1, held.2⟩⟩
  opened w names d name i good inv held allowed found isDir := by
    have keeps : KeepsDirs w.fs (adv w.time w.fs) := by
      have step := good.1
      rwa [← inv.2.1] at step
    have walked := chain_of_alive (alive_keeps keeps held.1) (isDir_of_lookup found)
    refine ⟨⟨lt_next_of_isDir keeps.2.1 isDir, Or.inl ?_⟩, Or.inr ?_⟩
    · show (adv w.time w.fs).chain rootIno (base ++ (names ++ [name])) = some i
      rw [← List.append_assoc]
      exact chain_snoc walked found isDir
    · cases names with
      | nil => simp [allowed rfl]
      | cons head tail => simpa using held.2
  made w names d name good inv held allowed := by
    obtain ⟨_, current, log⟩ := inv
    have keeps : KeepsDirs w.fs (adv w.time w.fs) := by
      have step := good.1
      rwa [← current] at step
    have unused : Unused (adv w.time w.fs) := keeps.2.1
    have makes := keepsDirs_mkdirat unused d name
    refine ⟨⟨makes.2.1, rfl, List.forall_mem_cons.mpr ⟨fun parent n made call => ?_, log⟩⟩,
      fun _ _ h => ⟨alive_keeps makes (alive_keeps keeps h.1), h.2⟩⟩
    simp only [Call.mkdirat.injEq] at call
    obtain ⟨rfl, rfl, ok⟩ := call
    have result : ((adv w.time w.fs).mkdirat d name).1 = .ok made := by
      cases r : ((adv w.time w.fs).mkdirat d name).1 with
      | error e =>
        rw [r] at ok
        cases ok
      | ok i =>
        rw [r] at ok
        cases ok
        rfl
    have parentDir : (adv w.time w.fs).isDir d = true := by
      rcases mkdirat_cases (adv w.time w.fs) d name with ⟨_, same⟩ | ⟨_, isEntries, _, _⟩
      · rw [same] at result
        cases result
      · simp [Fs.isDir, isEntries]
    have walked := chain_of_alive (alive_keeps keeps held.1) parentDir
    have below := chain_mkdirat_made unused walked result
    cases names with
    | nil =>
      refine ⟨[], ?_⟩
      rw [allowed rfl] at below ⊢
      simpa using below
    | cons head tail =>
      have first : head = segName := by simpa using held.2
      refine ⟨tail ++ [name], ?_⟩
      simpa [first] using below

/-- CONF-003 b: creations are below the segment if no directory moves. -/
theorem createdUnderSegment : McpExec.Spec.createdUnderSegment := by
  intro adv hops fs baseIno base segment rel segName target start valid between
  have held : (segmentRules segName base fs adv).dir ⟨fs, 0, []⟩ [] baseIno := by
    refine ⟨⟨lt_next_of_isDir start.1 (isDir_of_chain start.2), Or.inl ?_⟩, Or.inl rfl⟩
    simpa using start.2
  have kept := keeps_walk (segmentRules segName base fs adv) (w := ⟨fs, 0, []⟩)
    (hops := hops) (baseIno := baseIno) (base := base) (segment := segment) (rel := rel)
    (target := target) valid held
  exact (kept between ⟨start.1, rfl, fun _ mem => by cases mem⟩).1.2.2

/-- CONF-003 c: every creation is followed by another open. -/
theorem reopenedAfterCreate : McpExec.Spec.reopenedAfterCreate := by
  intro adv hops fs baseIno base segment rel target out w run
  exact walk_reopened run

/-! The residuals of CONF-003: one rename each. -/

/-- A base holding the empty directories `s` and `o`. -/
private def twoDirs : Fs :=
  fsOf [some (.dir (addEntry (oneEntry [115] 1) [111] 2)), some (.dir noEntries),
    some (.dir noEntries)]

/-- `s` is renamed into `o` just before the walk creates below it. -/
private def moveOut : Adversary := fun t fs =>
  if t = 2 then setEntry (setEntry fs 0 [115] none) 2 [115] (some 1) else fs

/-- Residual: a held directory renamed away takes the new one along. -/
theorem residualHeldDirMovedOut : McpExec.Spec.residualHeldDirMovedOut := by
  refine ⟨moveOut, 8, twoDirs, 0, [], [115], [100], [115], ⟨fsOf_unused _, rfl⟩, rfl, ?_, ?_⟩
  · show Between AtMostRenamed twoDirs [_, _, _, _]
    refine ⟨Or.inl rfl, Or.inr ?_, Or.inl rfl, Or.inl rfl, trivial⟩
    exact ⟨0, [115], 2, [115], 1, rfl, rfl, rfl, rfl⟩
  · refine ⟨_, List.mem_cons_of_mem _ List.mem_cons_self, _, _, _, rfl, fun below => ?_⟩
    have missing : ((setEntry (setEntry twoDirs 0 [115] none) 2 [115] (some 1)).mkdirat 1
        [100]).2.lookup 0 [115] = none := rfl
    intro walked
    obtain ⟨c, found, _⟩ := chain_cons.mp walked
    have impossible := found.symm.trans missing
    cases impossible

/-- `o` is renamed to `s/m` just before the walk opens `m`. -/
private def moveIn : Adversary := fun t fs =>
  if t = 1 then setEntry (setEntry fs 0 [111] none) 1 [109] (some 2) else fs

/-- Residual: a directory renamed into the tree can receive a new one. -/
theorem residualDirMovedIn : McpExec.Spec.residualDirMovedIn := by
  refine ⟨moveIn, 8, twoDirs, 0, [], [115], [109, 47, 110], [115], ⟨fsOf_unused _, rfl⟩, rfl,
    ?_, ?_⟩
  · show Between AtMostRenamed twoDirs [_, _, _, _, _]
    refine ⟨Or.inl rfl, Or.inl rfl, Or.inl rfl, Or.inr ?_, Or.inl rfl, trivial⟩
    exact ⟨0, [111], 1, [109], 2, rfl, rfl, rfl, rfl⟩
  · refine ⟨_, List.mem_cons_of_mem _ List.mem_cons_self, 2, [110], 3, rfl, by decide, rfl,
      fun below walked => ?_⟩
    obtain ⟨c, found, rest⟩ := chain_cons.mp walked
    have segment : twoDirs.lookup rootIno [115] = some 1 := rfl
    cases segment.symm.trans found
    cases below with
    | nil =>
      obtain ⟨_, same⟩ := chain_nil.mp rest
      exact absurd same (by decide)
    | cons name more =>
      obtain ⟨_, step, _⟩ := chain_cons.mp rest
      have impossible := step.symm.trans (show twoDirs.lookup 1 name = none from rfl)
      cases impossible

end McpExec.Proofs
