import McpExec.Spec.Confinement

/-! What `mkdirat` changes in the modelled filesystem, and what it keeps. -/

namespace McpExec.Proofs

open McpExec.Model McpExec.Spec

/-- Only a directory has entries. -/
theorem isDir_of_lookup {fs : Fs} {d c : Ino} {name : Name} (found : fs.lookup d name = some c) :
    fs.isDir d = true := by
  unfold Fs.lookup at found
  unfold Fs.isDir
  cases node : fs.nodes d with
  | none => simp [node] at found
  | some n => cases n <;> simp [node] at found ⊢

/-- A directory is a used inode. -/
theorem lt_next_of_isDir {fs : Fs} {i : Ino} (unused : Unused fs) (dir : fs.isDir i = true) :
    i < fs.next := by
  refine Nat.lt_of_not_le fun past => ?_
  simp [Fs.isDir, unused i past] at dir

/-- The empty path leads to the directory it starts in. -/
theorem chain_nil {fs : Fs} {i j : Ino} :
    fs.chain i [] = some j ↔ fs.isDir i = true ∧ i = j := by
  simp [Fs.chain]

/-- A path is one entry followed by the rest. -/
theorem chain_cons {fs : Fs} {i j : Ino} {name : Name} {rest : List Name} :
    fs.chain i (name :: rest) = some j ↔
      ∃ c, fs.lookup i name = some c ∧ fs.chain c rest = some j := by
  simp only [Fs.chain]
  constructor
  · intro walked
    split at walked
    · exact Option.bind_eq_some_iff.mp walked
    · simp at walked
  · rintro ⟨c, found, walked⟩
    simp [isDir_of_lookup found, found, walked]

/-- A path of real directories ends in a directory. -/
theorem isDir_of_chain {fs : Fs} {i j : Ino} {names : List Name}
    (walked : fs.chain i names = some j) : fs.isDir j = true := by
  induction names generalizing i with
  | nil =>
    obtain ⟨dir, rfl⟩ := chain_nil.mp walked
    exact dir
  | cons name rest ih =>
    obtain ⟨c, _, below⟩ := chain_cons.mp walked
    exact ih below

/-- A path extends by one directory entry. -/
theorem chain_snoc {fs : Fs} {i j c : Ino} {names : List Name} {name : Name}
    (walked : fs.chain i names = some j) (found : fs.lookup j name = some c)
    (dir : fs.isDir c = true) : fs.chain i (names ++ [name]) = some c := by
  induction names generalizing i with
  | nil =>
    obtain ⟨_, rfl⟩ := chain_nil.mp walked
    exact chain_cons.mpr ⟨c, found, chain_nil.mpr ⟨dir, rfl⟩⟩
  | cons head rest ih =>
    obtain ⟨next, step, below⟩ := chain_cons.mp walked
    exact chain_cons.mpr ⟨next, step, ih below⟩

/-- `mkdirat` either changes nothing or links one new empty directory at a free name. -/
theorem mkdirat_cases (fs : Fs) (d : Ino) (name : Name) :
    (∃ e, fs.mkdirat d name = (.error e, fs)) ∨
      ∃ entries, fs.nodes d = some (.dir entries) ∧ entries name = none ∧
        fs.mkdirat d name = (.ok fs.next, fs.create d entries name (.dir fun _ => none)) := by
  unfold Fs.mkdirat
  cases node : fs.nodes d with
  | none => exact Or.inl ⟨_, rfl⟩
  | some n =>
    cases n with
    | dir entries =>
      cases found : entries name with
      | none => exact Or.inr ⟨entries, rfl, found, by simp [found]⟩
      | some i => exact Or.inl ⟨_, by simp [found]; rfl⟩
    | file => exact Or.inl ⟨_, rfl⟩
    | symlink _ => exact Or.inl ⟨_, rfl⟩
    | special => exact Or.inl ⟨_, rfl⟩

/-- The inodes after `create`: the new one, its parent, and the rest unchanged. -/
theorem create_nodes (fs : Fs) (d j : Ino) (entries : Name → Option Ino) (name : Name)
    (node : Node) :
    (fs.create d entries name node).nodes j =
      if j = fs.next then some node
      else if j = d then some (.dir (addEntry entries name fs.next)) else fs.nodes j := rfl

/-- Creating keeps every directory a directory. -/
theorem isDir_create {fs : Fs} {d c : Ino} {entries : Name → Option Ino} {name : Name}
    {e : Name → Option Ino} (unused : Unused fs) (dir : fs.isDir c = true) :
    (fs.create d entries name (.dir e)).isDir c = true := by
  have notFresh : c ≠ fs.next := Nat.ne_of_lt (lt_next_of_isDir unused dir)
  by_cases parent : c = d
  · simp only [Fs.isDir, create_nodes, ite_eq_right notFresh, ite_eq_left parent]
  · simpa only [Fs.isDir, create_nodes, ite_eq_right notFresh, ite_eq_right parent] using dir

/-- A new directory moves nothing that was there. -/
theorem keepsDirs_create {fs : Fs} {d : Ino} {entries : Name → Option Ino} {name : Name}
    (unused : Unused fs) (isEntries : fs.nodes d = some (.dir entries))
    (free : entries name = none) :
    KeepsDirs fs (fs.create d entries name (.dir fun _ => none)) := by
  have old : d < fs.next := lt_next_of_isDir unused (by simp [Fs.isDir, isEntries])
  have nextCreate : (fs.create d entries name (.dir fun _ => none)).next = fs.next + 1 := rfl
  refine ⟨Nat.le_succ _, ?_, ?_, ?_⟩
  · intro i past
    have past : fs.next < i := past
    have h1 : i ≠ fs.next := Nat.ne_of_gt past
    have h2 : i ≠ d := Nat.ne_of_gt (Nat.lt_trans old past)
    rw [create_nodes, ite_eq_right h1, ite_eq_right h2]
    exact unused i (Nat.le_of_lt past)
  · intro c dir
    by_cases fresh : c = fs.next
    · exact Or.inr (Nat.le_of_eq fresh.symm)
    · refine Or.inl ?_
      by_cases parent : c = d
      · simp only [Fs.isDir, parent, isEntries]
      · simpa only [Fs.isDir, create_nodes, ite_eq_right fresh, ite_eq_right parent] using dir
  · intro d' name' c found dir
    refine Or.inl ⟨?_, isDir_create unused dir⟩
    have dirD' := isDir_of_lookup found
    have : d' ≠ fs.next := Nat.ne_of_lt (lt_next_of_isDir unused dirD')
    by_cases parent : d' = d
    · have other : name' ≠ name := by
        rintro rfl
        simp [Fs.lookup, parent, isEntries, free] at found
      rw [parent] at found this ⊢
      simp only [Fs.lookup, isEntries] at found
      simp only [Fs.lookup, create_nodes, ite_eq_right this, ite_eq_left, addEntry,
        ite_eq_right other, found]
    · simpa only [Fs.lookup, create_nodes, ite_eq_right this, ite_eq_right parent] using found

/-- The new entry leads to the new inode. -/
theorem lookup_create {fs : Fs} {d : Ino} {entries : Name → Option Ino} {name : Name}
    {node : Node} (old : d ≠ fs.next) :
    (fs.create d entries name node).lookup d name = some fs.next := by
  unfold Fs.lookup
  rw [create_nodes, ite_eq_right old, ite_eq_left rfl]
  simp [addEntry]

/-- A created directory is one. -/
theorem isDir_create_fresh (fs : Fs) (d : Ino) (entries : Name → Option Ino) (name : Name)
    (e : Name → Option Ino) : (fs.create d entries name (.dir e)).isDir fs.next = true := by
  unfold Fs.isDir
  rw [create_nodes, ite_eq_left rfl]

/-- A step that moves no directory keeps a path of real directories, unless it removes its end. -/
theorem chain_keeps {s s' : Fs} (keeps : KeepsDirs s s') {i j : Ino} {names : List Name}
    (walked : s.chain i names = some j) :
    (s'.isDir i = true ∧ s'.chain i names = some j) ∨ s'.isDir j = false := by
  have moved := keeps.2.2.2
  induction names generalizing i with
  | nil =>
    obtain ⟨_, rfl⟩ := chain_nil.mp walked
    cases now : s'.isDir i with
    | true => exact Or.inl ⟨rfl, chain_nil.mpr ⟨now, rfl⟩⟩
    | false => exact Or.inr rfl
  | cons name rest ih =>
    obtain ⟨c, found, below⟩ := chain_cons.mp walked
    have dirC : s.isDir c = true := by
      cases rest with
      | nil => exact (chain_nil.mp below).1
      | cons next more =>
        obtain ⟨_, step, _⟩ := chain_cons.mp below
        exact isDir_of_lookup step
    rcases ih below with ⟨stillC, walkedC⟩ | gone
    · rcases moved i name c found dirC with ⟨still, _⟩ | removed
      · exact Or.inl ⟨isDir_of_lookup still, chain_cons.mpr ⟨c, still, walkedC⟩⟩
      · rw [stillC] at removed
        exact Bool.noConfusion removed
    · exact Or.inr gone

/-- `mkdirat` moves no directory. -/
theorem keepsDirs_mkdirat {fs : Fs} (unused : Unused fs) (d : Ino) (name : Name) :
    KeepsDirs fs (fs.mkdirat d name).2 := by
  rcases mkdirat_cases fs d name with ⟨_, same⟩ | ⟨entries, isEntries, free, made⟩
  · rw [same]
    exact keepsDirs_refl fs unused
  · rw [made]
    exact keepsDirs_create unused isEntries free

/-- `mkdirat` keeps every path of real directories. -/
theorem chain_mkdirat {fs : Fs} (unused : Unused fs) (d : Ino) (name : Name) {i j : Ino}
    {names : List Name} (walked : fs.chain i names = some j) :
    (fs.mkdirat d name).2.chain i names = some j := by
  have stillDir : (fs.mkdirat d name).2.isDir j = true := by
    rcases mkdirat_cases fs d name with ⟨_, same⟩ | ⟨_, _, _, made⟩
    · rw [same]
      exact isDir_of_chain walked
    · rw [made]
      exact isDir_create unused (isDir_of_chain walked)
  rcases chain_keeps (keepsDirs_mkdirat unused d name) walked with ⟨_, kept⟩ | gone
  · exact kept
  · rw [stillDir] at gone
    exact Bool.noConfusion gone

/-- A successful `mkdirat` adds the new directory below any path that leads to its parent. -/
theorem chain_mkdirat_made {fs : Fs} (unused : Unused fs) {d made i : Ino} {name : Name}
    {names : List Name} (walked : fs.chain i names = some d)
    (ok : (fs.mkdirat d name).1 = .ok made) :
    (fs.mkdirat d name).2.chain i (names ++ [name]) = some made := by
  have kept := chain_mkdirat unused d name walked
  rcases mkdirat_cases fs d name with ⟨_, same⟩ | ⟨entries, isEntries, _, run⟩
  · rw [same] at ok
    cases ok
  · rw [run] at ok kept ⊢
    cases ok
    have old : d ≠ fs.next := Nat.ne_of_lt (lt_next_of_isDir unused (isDir_of_chain walked))
    exact chain_snoc kept (lookup_create old) (isDir_create_fresh ..)

end McpExec.Proofs
