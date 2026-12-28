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

/-- A state that keeps every entry and every directory keeps every path of real directories. -/
private theorem chain_mono {fs after : Fs}
    (entries : ∀ d n c, fs.lookup d n = some c → after.lookup d n = some c)
    (dirs : ∀ c, fs.isDir c = true → after.isDir c = true) {names : List Name} {j : Ino} :
    ∀ {i : Ino}, fs.chain i names = some j → after.chain i names = some j := by
  induction names with
  | nil =>
    intro i walked
    obtain ⟨dir, rfl⟩ := chain_nil.mp walked
    exact chain_nil.mpr ⟨dirs _ dir, rfl⟩
  | cons name rest ih =>
    intro i walked
    obtain ⟨c, found, below⟩ := chain_cons.mp walked
    exact chain_cons.mpr ⟨c, entries _ _ _ found, ih below⟩

/-- The two ways an open succeeds. -/
private theorem openWrite_cases {fs after : Fs} {d ino : Ino} {name : EntryName}
    (opened : openWrite fs d name = .ok (ino, after)) :
    ∃ entries, fs.nodes d = some (.dir entries) ∧
      ((entries name.val = none ∧ ino = fs.next ∧
          after = fs.create d entries name.val .file) ∨
        (entries name.val = some ino ∧ after = fs)) := by
  unfold openWrite at opened
  split at opened
  · rename_i entries node
    refine ⟨entries, node, ?_⟩
    split at opened
    · rename_i free
      cases opened
      exact Or.inl ⟨free, rfl, rfl⟩
    · rename_i i found
      split at opened <;> cases opened
      exact Or.inr ⟨found, rfl⟩
  · cases opened
  · cases opened

/-- A new file is a regular file, an old one is neither a link nor a directory. -/
private theorem openedKind (fs after : Fs) (d ino : Ino) (name : EntryName)
    (run : openWrite fs d name = .ok (ino, after)) :
    after.nodes ino = some .file ∨ after.nodes ino = some .special := by
  unfold openWrite at run
  split at run
  · split at run
    · cases run; left; simp [Fs.create, Fs.set]
    · split at run <;> first | (cases run; done) | skip
      rename_i n h2 h3 h1
      cases run
      cases n with
      | file => exact Or.inl h1
      | special => exact Or.inr h1
      | symlink t => exact absurd rfl (h2 t)
      | dir e => exact absurd rfl (h3 e)
  · cases run
  · cases run
/-- CONF-004: the open touches nothing but the name. -/
theorem writeStaysAtName : McpExec.Spec.writeStaysAtName := by
  intro fs after d ino name unused opened
  have kind := openedKind fs after d ino name opened
  obtain ⟨entries, node, created | ⟨found, rfl⟩⟩ := openWrite_cases opened
  · obtain ⟨free, rfl, rfl⟩ := created
    have old : d < fs.next := lt_next_of_isDir unused (by simp [Fs.isDir, node])
    refine ⟨?_, ?_, lookup_create (Nat.ne_of_lt old), Or.inr ⟨?_, rfl⟩, kind⟩
    · intro d' name' other
      by_cases fresh : d' = fs.next
      · have none_ : fs.nodes fs.next = none := unused _ (Nat.le_refl _)
        simp only [Fs.lookup, create_nodes, ite_eq_left fresh]
        rw [fresh, none_]
      · by_cases parent : d' = d
        · have otherName : name' ≠ name.val := other.resolve_left (fun h => h parent)
          simp only [Fs.lookup, create_nodes, ite_eq_right fresh, ite_eq_left parent]
          rw [parent, node]
          simp [addEntry, otherName]
        · simp only [Fs.lookup, create_nodes, ite_eq_right fresh, ite_eq_right parent]
    · intro i notParent past
      rw [create_nodes, ite_eq_right (Nat.ne_of_lt past), ite_eq_right notParent]
    · simp [Fs.lookup, node, free]
  · have same : after.lookup d name.val = some ino := by simp [Fs.lookup, node, found]
    exact ⟨fun _ _ _ => rfl, fun _ _ _ => rfl, same, Or.inl same, kind⟩

/-- CONF-004: a link at the name is refused. -/
theorem writeRefusesTerminalLink : McpExec.Spec.writeRefusesTerminalLink := by
  intro fs d name target linked
  obtain ⟨i, found, node⟩ := Option.bind_eq_some_iff.mp linked
  unfold openWrite
  unfold Fs.lookup at found
  split at found
  · rename_i entries isEntries
    simp [isEntries, found, node]
  · cases found

/-- CONF-004: the write lands in the directory the walk ended in. -/
theorem writeLandsInHeldDir : McpExec.Spec.writeLandsInHeldDir := by
  intro adv hops fs baseIno base segment rel segName name out w atOpen after ino
    valid run unused atBase unchanged opened
  unfold runWalk at run
  have kept := keeps_walk (shapeRules adv segName) (w := ⟨fs, 0, []⟩) (hops := hops)
    (baseIno := baseIno) (base := base) (segment := segment) (rel := rel)
    (target := some name) valid trivial
  rw [Keeps, run] at kept
  obtain ⟨_, _, result⟩ := kept trivial trivial
  obtain ⟨seg, ⟨⟨rest, shape⟩, _⟩, _⟩ := result out rfl
  obtain ⟨w₁, checked⟩ := walk_ok valid run
  have path : out.path = base ++ out.held.map Prod.fst ++ [name.val] := by
    generalize out.path = returned at checked ⊢
    unfold terminal at checked
    rw [run_bind] at checked
    simp only [tick] at checked
    rcases stat : (adv w₁.time w₁.fs).entry (heldDir baseIno out.held) name.val with _ | node <;>
      rw [stat] at checked
    · cases checked
      rfl
    · cases node <;> cases checked <;> rfl
  have parent : atOpen.chain rootIno (base ++ out.held.map Prod.fst) =
      some (heldDir baseIno out.held) := by
    have append : ∀ {first second : List Name} {i j k : Ino}, atOpen.chain i first = some j →
        atOpen.chain j second = some k → atOpen.chain i (first ++ second) = some k := by
      intro first
      induction first with
      | nil =>
        intro second i j k walked more
        obtain ⟨_, rfl⟩ := chain_nil.mp walked
        exact more
      | cons n ns ih =>
        intro second i j k walked more
        obtain ⟨c, found, below⟩ := chain_cons.mp walked
        exact chain_cons.mpr ⟨c, found, ih below more⟩
    exact append atBase (chain_of_unchanged (isDir_of_chain atBase) unchanged)
  have under : (base ++ [segName]) <+: base ++ out.held.map Prod.fst :=
    ⟨rest.map Prod.fst, by simp [shape]⟩
  obtain ⟨_, _, there, _⟩ := writeStaysAtName atOpen after _ ino name unused opened
  refine ⟨under, path, ?_, there⟩
  obtain ⟨entries, node, created | ⟨_, rfl⟩⟩ := openWrite_cases opened
  · obtain ⟨free, rfl, rfl⟩ := created
    have old : heldDir baseIno out.held ≠ atOpen.next :=
      Nat.ne_of_lt (lt_next_of_isDir unused (isDir_of_chain parent))
    refine chain_mono ?_ ?_ parent
    · intro d n c found
      have dir := isDir_of_lookup found
      have notFresh : d ≠ atOpen.next := Nat.ne_of_lt (lt_next_of_isDir unused dir)
      by_cases here : d = heldDir baseIno out.held
      · have other : n ≠ name.val := by
          rintro rfl
          simp [Fs.lookup, here, node, free] at found
        rw [here] at found
        simp only [Fs.lookup, node] at found
        rw [here]
        simp only [Fs.lookup, create_nodes, ite_eq_right old, ite_eq_left, addEntry,
          ite_eq_right other, found]
      · simpa only [Fs.lookup, create_nodes, ite_eq_right notFresh, ite_eq_right here] using found
    · intro c dir
      have notFresh : c ≠ atOpen.next := Nat.ne_of_lt (lt_next_of_isDir unused dir)
      by_cases here : c = heldDir baseIno out.held
      · simp only [Fs.isDir, create_nodes, ite_eq_right notFresh, ite_eq_left here]
      · simpa only [Fs.isDir, create_nodes, ite_eq_right notFresh, ite_eq_right here] using dir
  · exact parent

/-! The residuals of CONF-004. -/

/-- A base holding the empty directories `s` and `o`. -/
private def baseDirs : Fs :=
  fsOf [some (.dir (addEntry (oneEntry [115] 1) [111] 2)), some (.dir noEntries),
    some (.dir noEntries)]

/-- Residual: the held directory renamed into `o` takes the write with it. -/
theorem residualHeldDirMovedOutWrite : McpExec.Spec.residualHeldDirMovedOutWrite := by
  obtain ⟨w, run, same⟩ : ∃ w, runWalk quiet 8 baseDirs 0 [] [115] [] (some ⟨[102], by decide⟩) =
      (.ok ⟨[([115], 1)], [[115], [102]]⟩, w) ∧ w.fs = baseDirs :=
    ⟨_, rfl, rfl⟩
  let moved := setEntry (setEntry baseDirs 0 [115] none) 2 [115] (some 1)
  have missing : (moved.create 1 noEntries [102] .file).lookup 0 [115] = none := rfl
  refine ⟨8, baseDirs, 0, [], [115], [], [115], ⟨[102], by decide⟩,
    ⟨[([115], 1)], [[115], [102]]⟩, w, moved, moved.create 1 noEntries [102] .file, 3,
    [[111], [115]], ⟨fsOf_unused _, rfl⟩, rfl, run, ?_, rfl, rfl, rfl, by decide,
    fun below walked => ?_⟩
  · rw [same]
    exact ⟨0, [115], 2, [115], 1, rfl, rfl, rfl, rfl⟩
  · obtain ⟨c, found, _⟩ := chain_cons.mp walked
    have impossible := found.symm.trans missing
    cases impossible

/-- A base holding the empty directory `s` and, at `o`, a file. -/
private def dirAndFile : Fs :=
  fsOf [some (.dir (addEntry (oneEntry [115] 1) [111] 2)), some (.dir noEntries), some .file]

/-- Residual: a hard link at the name is written through. -/
theorem residualHardlink : McpExec.Spec.residualHardlink := by
  obtain ⟨w, run, same⟩ : ∃ w, runWalk quiet 8 dirAndFile 0 [] [115] [] (some ⟨[102], by decide⟩) =
      (.ok ⟨[([115], 1)], [[115], [102]]⟩, w) ∧ w.fs = dirAndFile :=
    ⟨_, rfl, rfl⟩
  refine ⟨8, dirAndFile, 0, [], [115], [], [115], ⟨[102], by decide⟩,
    ⟨[([115], 1)], [[115], [102]]⟩, w, setEntry dirAndFile 1 [102] (some 2), 2, 0, [111],
    ⟨fsOf_unused _, rfl⟩, rfl, run, by rw [same]; rfl, by decide,
    fun below walked => ?_, by rw [same]; rfl, rfl⟩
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
