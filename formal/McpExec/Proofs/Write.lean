import McpExec.Proofs.Walk
import McpExec.Spec.Write

/-! Proofs of CONF-004. -/

namespace McpExec.Proofs

open McpExec.Model McpExec.Spec

/-- A walk that only needs to report the shape of what it holds. -/
private def shapeRules (adv : Adversary) (segName : Name) : Rules adv segName where
  good _ := True
  good_suffix _ h := h
  inv _ := True
  dir _ _ _ := True
  observe _ _ _ _ _ := ⟨trivial, fun _ _ _ => trivial⟩
  opened _ _ _ _ _ _ _ _ _ _ _ := trivial
  made _ _ _ _ _ _ _ _ := ⟨trivial, fun _ _ _ => trivial⟩

/-- A held chain whose entries are all still there is a path of real directories. -/
private theorem chain_of_unchanged {fs : Fs} {held : List (Name × Ino)} :
    ∀ {d : Ino}, fs.isDir d = true → Unchanged fs d held →
      fs.chain d (held.map Prod.fst) = some (heldDir d held) := by
  induction held with
  | nil => exact fun dir _ => chain_nil.mpr ⟨dir, rfl⟩
  | cons head rest ih =>
    intro d _ unchanged
    obtain ⟨name, i⟩ := head
    obtain ⟨found, dir, below⟩ := unchanged
    have shift : heldDir d ((name, i) :: rest) = heldDir i rest := by
      cases rest <;> simp [heldDir, List.getLast?_cons]
    rw [shift]
    exact chain_cons.mpr ⟨i, found, ih dir below⟩

private theorem chain_append {fs : Fs} {j k : Ino} {first second : List Name} {i : Ino}
    (walked : fs.chain i first = some j) (rest : fs.chain j second = some k) :
    fs.chain i (first ++ second) = some k := by
  induction first generalizing i with
  | nil =>
    obtain ⟨_, rfl⟩ := chain_nil.mp walked
    exact rest
  | cons name more ih =>
    obtain ⟨c, found, below⟩ := chain_cons.mp walked
    exact chain_cons.mpr ⟨c, found, ih below⟩

/-- The kernel resolves a path of real directories to where it leads, following nothing. -/
private theorem walkPath_chain {fs : Fs} {hops : Nat} {names : List Name} {j : Ino} :
    ∀ stack : List (Name × Ino), fs.chain (cursor stack) names = some j →
      ∃ end_, walkPath fs hops stack (names.map Component.normal) = .ok end_ ∧
        cursor end_ = j ∧ end_.map Prod.fst = names.reverse ++ stack.map Prod.fst := by
  induction names with
  | nil =>
    intro stack walked
    exact ⟨stack, by simp [walkPath], (chain_nil.mp walked).2, rfl⟩
  | cons name rest ih =>
    intro stack walked
    obtain ⟨c, found, below⟩ := chain_cons.mp walked
    have here := isDir_of_lookup found
    have there : fs.isDir c = true := by
      cases rest with
      | nil => exact (chain_nil.mp below).1
      | cons next more =>
        obtain ⟨_, step, _⟩ := chain_cons.mp below
        exact isDir_of_lookup step
    obtain ⟨end_, run, last, names_⟩ := ih ((name, c) :: stack) below
    refine ⟨end_, ?_, last, by simp [names_]⟩
    rw [← run, List.map_cons, walkPath.eq_def]
    simp only [here, ite_true, found]
    unfold Fs.isDir at there
    split at there
    · rename_i entries node
      simp [node]
    · exact Bool.noConfusion there

private theorem canonicalize_chain {fs : Fs} {hops : Nat} {names : List Name} {j : Ino}
    (walked : fs.chain rootIno names = some j) :
    canonicalize fs hops (names.map Component.normal) = .ok (names, j) := by
  obtain ⟨end_, run, last, names_⟩ := walkPath_chain (hops := hops) [] walked
  simp [canonicalize, run, Except.map, last, names_]

/-- CONF-004: the write lands in the directory the walk ended in. -/
theorem writeLandsInHeldDir : McpExec.Spec.writeLandsInHeldDir := by
  intro adv hops hops' fs baseIno base segment rel segName name out w atOpen after landing
    valid simple run unused atBase unchanged opened
  unfold runWalk at run
  have kept := keeps_walk (shapeRules adv segName) (w := ⟨fs, 0, []⟩) (hops := hops)
    (baseIno := baseIno) (base := base) (segment := segment) (rel := rel)
    (target := some (.file name)) valid trivial
  rw [Keeps, run] at kept
  obtain ⟨_, _, result⟩ := kept trivial trivial
  obtain ⟨seg, ⟨⟨rest, shape⟩, _⟩, _⟩ := result out rfl
  obtain ⟨w₁, checked⟩ := walk_ok valid run
  have path : out.path = (base ++ out.held.map Prod.fst) ++ [name] := by
    rw [← joinRaw_simple _ simple]
    generalize out.path = returned at checked ⊢
    unfold terminal at checked
    dsimp only at checked
    rw [run_bind] at checked
    rcases stat : terminalStat adv hops (heldDir baseIno out.held)
      (base ++ out.held.map Prod.fst) name w₁ with ⟨found, w₂⟩
    rw [stat] at checked
    rcases found with refused | found
    · cases checked
    · rcases found with errno | node
      · cases errno <;> cases checked <;> rfl
      · cases node <;> cases checked <;> rfl
  have parent : atOpen.chain rootIno (base ++ out.held.map Prod.fst) =
      some (heldDir baseIno out.held) :=
    chain_append atBase (chain_of_unchanged (isDir_of_chain atBase) unchanged)
  have under : (base ++ [segName]) <+: base ++ out.held.map Prod.fst :=
    ⟨rest.map Prod.fst, by simp [shape]⟩
  have dir := isDir_of_chain parent
  have old := lt_next_of_isDir unused dir
  unfold openWrite at opened
  rw [path, List.getLast?_concat, List.dropLast_concat] at opened
  dsimp only at opened
  rw [canonicalize_chain parent] at opened
  dsimp only at opened
  split at opened
  · rename_i entries node
    split at opened
    · cases opened
      exact ⟨rfl, rfl, under, rfl, lookup_create (Nat.ne_of_lt old)⟩
    · rename_i i found
      have looked : atOpen.lookup (heldDir baseIno out.held) name = some i := by
        simp [Fs.lookup, node, found]
      split at opened <;> cases opened
      exact ⟨rfl, rfl, under, rfl, looked⟩
  · cases opened

/-- CONF-004: a link as the last name is refused. -/
theorem writeRefusesTerminalLink : McpExec.Spec.writeRefusesTerminalLink := by
  intro fs hops path dirs name d target last resolved linked
  obtain ⟨i, found, node⟩ := Option.bind_eq_some_iff.mp linked
  unfold openWrite
  rw [last]
  dsimp only
  rw [resolved]
  dsimp only
  unfold Fs.lookup at found
  split at found
  · rename_i entries isEntries
    simp [isEntries, found, node]
  · cases found

/-- The directory a successful open lands in is what its parent path resolves to at that moment. -/
private theorem openWrite_resolves_parent {fs after : Fs} {hops : Nat} {path : List Name}
    {landing : Landing} (opened : openWrite fs hops path = .ok (landing, after)) :
    canonicalize fs hops (path.dropLast.map Component.normal) =
      .ok (landing.dirs, landing.dir) := by
  unfold openWrite at opened
  split at opened
  · cases opened
  split at opened
  · cases opened
  rename_i dirs d resolved
  rw [resolved]
  split at opened
  · split at opened
    · cases opened
      rfl
    · split at opened <;> cases opened
      rfl
  · cases opened

/-- CONF-004, the iff: an open that succeeds lands under `segPath` exactly when the parent of the
path resolves under it at open time, whatever happened to the tree before. -/
theorem writeLandsUnderIff {fs after : Fs} {hops : Nat} {path segPath : List Name}
    {landing : Landing} (opened : openWrite fs hops path = .ok (landing, after)) :
    segPath <+: landing.dirs ↔
      ∃ dirs d, canonicalize fs hops (path.dropLast.map Component.normal) = .ok (dirs, d) ∧
        segPath <+: dirs := by
  have resolved := openWrite_resolves_parent opened
  constructor
  · exact fun under => ⟨_, _, resolved, under⟩
  · rintro ⟨dirs, d, found, under⟩
    rw [resolved] at found
    cases found
    exact under

/-! The residuals of CONF-004. -/

/-- A base holding the empty directories `s` and `o`. -/
private def baseDirs : Fs :=
  fsOf [some (.dir (addEntry (oneEntry [115] 1) [111] 2)), some (.dir noEntries),
    some (.dir noEntries)]

/-- After the walk `s` is renamed to `a` and a link to `/o` takes its name. -/
private theorem parentSwap (w : Fs)
    (walked : w = baseDirs) :
    openWrite (plantLink (setEntry (setEntry w 0 [115] none) 0 [97] (some 1)) 0 [115] [47, 111])
        8 [[115], [102]] =
      .ok (⟨[[111]], 2, [102], 4⟩,
        (plantLink (setEntry (setEntry w 0 [115] none) 0 [97] (some 1)) 0 [115] [47, 111]).create
          2 noEntries [102] .file) := by
  subst walked
  have link : linkComponents [47, 111] = [.rootDir, .normal [111]] := rfl
  have resolved : canonicalize
      (plantLink (setEntry (setEntry baseDirs 0 [115] none) 0 [97] (some 1)) 0 [115] [47, 111])
      8 [.normal [115]] = .ok ([[111]], 2) := by
    simp [canonicalize, walkPath, cursor, rootIno, plantLink, setEntry, baseDirs, fsOf, Fs.set,
      Fs.isDir, Fs.lookup, oneEntry, noEntries, addEntry, link, Except.map]
  have split : [[115], [102]].dropLast.map Component.normal = [.normal [115]] := rfl
  simp only [openWrite, split, resolved]
  rfl

/-- Residual: a parent swapped after the walk is followed. -/
theorem residualParentSwap : McpExec.Spec.residualParentSwap := by
  obtain ⟨w, run, same⟩ : ∃ w, runWalk quiet 8 baseDirs 0 [] [115] [] (some (.file [102])) =
      (.ok ⟨[([115], 1)], [[115], [102]]⟩, w) ∧ w.fs = baseDirs :=
    ⟨_, rfl, rfl⟩
  refine ⟨8, baseDirs, 0, [], [115], [], [115], [102], ⟨[([115], 1)], [[115], [102]]⟩, w, _,
    ⟨[[111]], 2, [102], 4⟩, 1, [97], [47, 111], ⟨fsOf_unused _, rfl⟩, rfl, by decide, run,
    by rw [same]; rfl, by rw [same]; rfl, parentSwap _ same, by decide, by decide⟩

/-- A base holding the empty directory `s` and, at `o`, a file. -/
private def dirAndFile : Fs :=
  fsOf [some (.dir (addEntry (oneEntry [115] 1) [111] 2)), some (.dir noEntries), some .file]

/-- The file named `o` is linked at `s/f` after the walk. -/
private theorem hardlinkOpen :
    openWrite (setEntry dirAndFile 1 [102] (some 2)) 8 [[115], [102]] =
      .ok (⟨[[115]], 1, [102], 2⟩, setEntry dirAndFile 1 [102] (some 2)) := by
  have resolved : canonicalize (setEntry dirAndFile 1 [102] (some 2)) 8 [.normal [115]] =
      .ok ([[115]], 1) :=
    canonicalize_chain (names := [[115]]) rfl
  have split : [[115], [102]].dropLast.map Component.normal = [.normal [115]] := rfl
  simp only [openWrite, split, resolved]
  rfl

/-- Residual: a hard link at the target is written through. -/
theorem residualHardlink : McpExec.Spec.residualHardlink := by
  obtain ⟨w, run, same⟩ : ∃ w, runWalk quiet 8 dirAndFile 0 [] [115] [] (some (.file [102])) =
      (.ok ⟨[([115], 1)], [[115], [102]]⟩, w) ∧ w.fs = dirAndFile :=
    ⟨_, rfl, rfl⟩
  refine ⟨8, dirAndFile, 0, [], [115], [], [115], [102], ⟨[([115], 1)], [[115], [102]]⟩, w,
    setEntry dirAndFile 1 [102] (some 2), ⟨[[115]], 1, [102], 2⟩, 0, [111],
    ⟨fsOf_unused _, rfl⟩, rfl, by decide, run, by rw [same]; rfl, by decide,
    fun below walked => ?_, by rw [same]; exact hardlinkOpen, rfl⟩
  rw [same] at walked
  obtain ⟨c, found, rest⟩ := chain_cons.mp walked
  have segment : dirAndFile.lookup rootIno [115] = some 1 := rfl
  cases segment.symm.trans found
  cases below with
  | nil =>
    obtain ⟨_, same⟩ := chain_nil.mp rest
    exact absurd same (by decide)
  | cons name more =>
    obtain ⟨_, step, _⟩ := chain_cons.mp rest
    have impossible := step.symm.trans (show dirAndFile.lookup 1 name = none from rfl)
    cases impossible

end McpExec.Proofs
