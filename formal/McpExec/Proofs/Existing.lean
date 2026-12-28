import McpExec.Proofs.Reopened
import McpExec.Spec.Existing

/-! Proofs of CONF-005: the kernel's resolution gives link-free paths, and resolves every prefix
of a path it resolves. -/

namespace McpExec.Proofs

open McpExec.Model McpExec.Spec

/-- Every entry of the stack still leads from the one below it, and is not a link. -/
private def Stacked (fs : Fs) : List (Name × Ino) → Prop
  | [] => True
  | (name, i) :: rest =>
    Stacked fs rest ∧ fs.lookup (cursor rest) name = some i ∧
      ∀ target, fs.nodes i ≠ some (.symlink target)

private theorem stacked_tail {fs : Fs} {stack : List (Name × Ino)} (held : Stacked fs stack) :
    Stacked fs stack.tail := by
  cases stack with
  | nil => trivial
  | cons _ _ => exact held.1

private theorem walkPath_stacked (fs : Fs) (hops : Nat) (stack : List (Name × Ino))
    (cs : List Component) :
    ∀ end_, Stacked fs stack → walkPath fs hops stack cs = .ok end_ → Stacked fs end_ := by
  fun_induction walkPath fs hops stack cs with
  | case1 => intro end_ held run; cases run; exact held
  | case2 _ _ _ ih => intro end_ _ run; exact ih end_ trivial run
  | case3 _ _ _ _ ih => intro end_ held run; exact ih end_ held run
  | case4 => intro _ _ run; cases run
  | case5 _ _ _ _ ih => intro end_ held run; exact ih end_ (stacked_tail held) run
  | case6 => intro _ _ run; cases run
  | case7 => intro _ _ run; cases run
  | case8 => intro _ _ run; cases run
  | case9 => intro _ _ run; cases run
  | case10 => intro _ _ run; cases run
  | case11 _ _ _ _ _ _ _ _ _ _ ih => intro end_ held run; exact ih end_ held run
  | case12 hops stack name rest dir i found kind notLink node ih =>
    intro end_ held run
    refine ih end_ ⟨held, found, fun target linked => ?_⟩ run
    rw [node] at linked
    cases linked
    exact notLink target rfl
  | case13 => intro _ _ run; cases run

private theorem stacked_chain {fs : Fs} {stack : List (Name × Ino)} (held : Stacked fs stack) :
    fs.isDir (cursor stack) = true →
      fs.chain rootIno (stack.map Prod.fst).reverse = some (cursor stack) := by
  induction stack with
  | nil => exact fun dir => chain_nil.mpr ⟨dir, rfl⟩
  | cons head rest ih =>
    intro dir
    obtain ⟨name, i⟩ := head
    obtain ⟨below, found, _⟩ := held
    have walked := ih below (isDir_of_lookup found)
    simpa [cursor] using chain_snoc walked found dir

/-- `canonicalize` answers a link-free path. -/
private theorem canonicalize_linkFree {fs : Fs} {hops : Nat} {cs : List Component}
    {names : List Name} {i : Ino} (run : canonicalize fs hops cs = .ok (names, i)) :
    LinkFree fs names i := by
  unfold canonicalize at run
  cases walked : walkPath fs hops [] cs with
  | error e => rw [walked] at run; cases run
  | ok stack =>
    rw [walked] at run
    simp only [Except.map, Except.ok.injEq, Prod.mk.injEq] at run
    obtain ⟨rfl, rfl⟩ := run
    have held := walkPath_stacked fs hops [] cs stack trivial walked
    cases stack with
    | nil => exact Or.inl ⟨rfl, rfl⟩
    | cons head rest =>
      obtain ⟨name, i⟩ := head
      obtain ⟨below, found, notLink⟩ := held
      refine Or.inr ⟨(rest.map Prod.fst).reverse, name, cursor rest, by simp,
        stacked_chain below (isDir_of_lookup found), found, notLink⟩

/-- A path the kernel resolves has every prefix resolved. -/
private theorem walkPath_prefix (fs : Fs) (hops : Nat) (stack : List (Name × Ino))
    (cs : List Component) :
    ∀ more end_, walkPath fs hops stack (cs ++ more) = .ok end_ →
      ∃ mid, walkPath fs hops stack cs = .ok mid := by
  fun_induction walkPath fs hops stack cs with
  | case1 => intro _ _ _; exact ⟨_, rfl⟩
  | case2 _ _ _ ih =>
    intro more end_ run
    rw [List.cons_append, walkPath] at run
    exact ih more end_ run
  | case3 _ _ _ dir ih =>
    intro more end_ run
    rw [List.cons_append, walkPath, ite_eq_left dir] at run
    exact ih more end_ run
  | case4 _ _ _ notDir =>
    intro more end_ run
    rw [List.cons_append, walkPath, ite_eq_right notDir] at run
    cases run
  | case5 _ _ _ dir ih =>
    intro more end_ run
    rw [List.cons_append, walkPath, ite_eq_left dir] at run
    exact ih more end_ run
  | case6 _ _ _ notDir =>
    intro more end_ run
    rw [List.cons_append, walkPath, ite_eq_right notDir] at run
    cases run
  | case7 _ _ _ _ dir missing =>
    intro more end_ run
    rw [List.cons_append, walkPath, ite_eq_left dir] at run
    simp [missing] at run
  | case8 _ _ _ _ dir i found gone =>
    intro more end_ run
    rw [List.cons_append, walkPath, ite_eq_left dir] at run
    simp [found, gone] at run
  | case9 _ _ _ _ dir i found target link empty =>
    intro more end_ run
    rw [List.cons_append, walkPath, ite_eq_left dir] at run
    simp [found, link, empty] at run
  | case10 _ _ _ dir i found target link filled =>
    intro more end_ run
    rw [List.cons_append, walkPath, ite_eq_left dir] at run
    simp [found, link, filled] at run
  | case11 _ _ _ dir i found target link filled h ih =>
    intro more end_ run
    rw [List.cons_append, walkPath, ite_eq_left dir] at run
    simp only [found, link, ite_eq_right filled] at run
    rw [← List.append_assoc] at run
    exact ih more end_ run
  | case12 _ _ _ _ dir i found kind notLink node ih =>
    intro more end_ run
    rw [List.cons_append, walkPath, ite_eq_left dir] at run
    simp only [found, node] at run
    cases kind with
    | symlink target => exact absurd rfl (notLink target)
    | dir _ => exact ih more end_ run
    | file => exact ih more end_ run
    | special => exact ih more end_ run
  | case13 _ _ _ _ notDir =>
    intro more end_ run
    rw [List.cons_append, walkPath, ite_eq_right notDir] at run
    cases run

private theorem rooted_or_parent {cs : List Component} :
    (cs.any fun c => c == .rootDir || c == .parentDir) = true ↔
      Component.rootDir ∈ cs ∨ Component.parentDir ∈ cs := by
  simp only [List.any_eq_true, Bool.or_eq_true, beq_iff_eq]
  constructor
  · rintro ⟨c, mem, rfl | rfl⟩
    · exact Or.inl mem
    · exact Or.inr mem
  · rintro (mem | mem)
    · exact ⟨_, mem, Or.inl rfl⟩
    · exact ⟨_, mem, Or.inr rfl⟩

private theorem downward_checks {rel : Bytes} (down : Downward rel) :
    ¬ rel.isEmpty = true ∧
      ¬ ((components rel).any fun c => c == .rootDir || c == .parentDir) = true := by
  refine ⟨by simpa using down.1, fun found => ?_⟩
  exact (rooted_or_parent.mp found).elim down.2.1 down.2.2

/-- CONF-005: no lookup for an empty, rooted or `..` path. -/
theorem existingWithoutLookup : McpExec.Spec.existingWithoutLookup := by
  intro adv hops fs base rel
  constructor
  · rintro rfl
    rfl
  · intro filled rooted
    have empty : ¬ rel.isEmpty = true := by simpa using filled
    unfold runExisting existing
    rw [ite_eq_right empty, ite_eq_left (rooted_or_parent.mpr rooted)]
    rfl

/-- CONF-005: an unresolved path is returned as joined. -/
theorem existingMissing : McpExec.Spec.existingMissing := by
  intro hops fs base rel down missing
  obtain ⟨empty, rooted⟩ := downward_checks down
  unfold runExisting existing
  rw [ite_eq_right empty, ite_eq_right rooted]
  simp only [run_bind, tick, quiet, missing]
  rfl

/-- CONF-005: a resolved path is confined to the base. -/
theorem existingResolved : McpExec.Spec.existingResolved := by
  intro hops fs base rel down resolves
  have found := resolves
  unfold statFollows at found
  cases joined : canonicalize fs hops ((base ++ relNames rel).map Component.normal) with
  | error e => rw [joined] at found; cases found
  | ok answer =>
    obtain ⟨path, i⟩ := answer
    obtain ⟨root, r, atBase⟩ : ∃ root r,
        canonicalize fs hops (base.map Component.normal) = .ok (root, r) := by
      unfold canonicalize at joined ⊢
      cases walked : walkPath fs hops [] ((base ++ relNames rel).map Component.normal) with
      | error e => rw [walked] at joined; cases joined
      | ok end_ =>
        rw [List.map_append] at walked
        obtain ⟨mid, prefix_⟩ := walkPath_prefix fs hops [] _ _ end_ walked
        exact ⟨_, _, by rw [prefix_]; rfl⟩
    refine ⟨root, r, path, i, atBase, rfl, canonicalize_linkFree atBase,
      canonicalize_linkFree joined, ?_⟩
    obtain ⟨empty, rooted⟩ := downward_checks down
    have step : ∀ (w : World) (names resolved : List Name) (ino : Ino), w.fs = fs →
        canonicalize fs hops (names.map Component.normal) = .ok (resolved, ino) →
        resolveTick quiet hops names w =
          (.ok resolved, ⟨fs, w.time + 1, ⟨fs, fs, .canonicalize names⟩ :: w.log⟩) := by
      intro w names resolved ino same run
      simp only [resolveTick, run_bind, tick, quiet, same, run]
      rfl
    unfold runExisting existing
    rw [ite_eq_right empty, ite_eq_right rooted]
    simp only [run_bind, tick, quiet, resolves, ite_true]
    rw [step _ base root r rfl atBase]
    dsimp only
    rw [step _ _ path i rfl joined]
    dsimp only
    split <;> rfl

/-- `m` leaves every state it sees. -/
private def Reads {α : Type} (m : WalkM α) : Prop :=
  ∀ w, ∃ new, (m w).2.log = new ++ w.log ∧ ∀ s ∈ new, s.after = s.seen

private theorem reads_pure {α : Type} (a : α) : Reads (pure a : WalkM α) := fun _ => ⟨[], rfl, by simp⟩
private theorem reads_fail {α : Type} (e : Refusal) : Reads (WalkM.fail e : WalkM α) :=
  fun _ => ⟨[], rfl, by simp⟩
private theorem reads_tick {α : Type} (adv : Adversary) (act : Fs → α × Fs × Call)
    (same : ∀ fs, (act fs).2.1 = fs) : Reads (tick adv act) := by
  intro w
  refine ⟨[_], rfl, fun s mem => ?_⟩
  cases List.mem_singleton.mp mem
  exact same _
private theorem reads_bind {α β : Type} {m : WalkM α} {f : α → WalkM β} (first : Reads m)
    (then_ : ∀ a, Reads (f a)) : Reads (m >>= f) := by
  intro w
  obtain ⟨new, log, ok⟩ := first w
  show ∃ n, (WalkM.bind m f w).2.log = n ++ w.log ∧ _
  unfold WalkM.bind
  rcases run : m w with ⟨result, w'⟩
  rw [run] at log
  cases result with
  | error e => exact ⟨new, log, ok⟩
  | ok a =>
    obtain ⟨more, log', ok'⟩ := then_ a w'
    refine ⟨more ++ new, ?_, ?_⟩
    · show (f a w').2.log = _
      rw [log', log, List.append_assoc]
    · intro s mem
      rcases List.mem_append.mp mem with h | h
      · exact ok' s h
      · exact ok s h

/-- CONF-005: no call changes the state it sees. -/
theorem existingCreatesNothing : McpExec.Spec.existingCreatesNothing := by
  intro adv hops fs base rel s mem
  have r : Reads (existing adv hops base rel) := by
    have t : ∀ names, Reads (resolveTick adv hops names) := by
      intro names
      unfold resolveTick
      refine reads_bind (reads_tick _ _ fun _ => rfl) fun answer => ?_
      cases answer <;> first | exact reads_pure _ | exact reads_fail _
    unfold existing
    split
    · exact reads_pure _
    · split
      · exact reads_fail _
      · refine reads_bind (reads_tick _ _ fun _ => rfl) fun found => ?_
        split
        · refine reads_bind (t _) fun root => reads_bind (t _) fun path => ?_
          split
          · exact reads_pure _
          · exact reads_fail _
        · exact reads_pure _
  obtain ⟨new, log, ok⟩ := r ⟨fs, 0, []⟩
  unfold runExisting at mem
  rw [log, List.append_nil] at mem
  exact ok s mem

end McpExec.Proofs
