import McpExec.Proofs.Framing

/-! Nothing a transport projection frames is longer than what the transport holds. -/

namespace McpExec.Proofs

open McpExec.Model McpExec.Spec

private theorem splitScheme_length (url scheme rest : Bytes)
    (split : splitScheme url = some (scheme, rest)) :
    scheme.length + 3 + rest.length = url.length := by
  induction url generalizing scheme rest with
  | nil => simp [splitScheme] at split
  | cons c tail ih =>
    unfold splitScheme at split
    split at split
    · rename_i after shape
      simp only [Option.some.injEq, Prod.mk.injEq] at split
      obtain ⟨rfl, rfl⟩ := split
      rw [shape]
      simp only [List.length_nil, List.length_cons]
      omega
    · simp only [Option.map_eq_some_iff, Prod.mk.injEq, Prod.exists] at split
      obtain ⟨s, r, found, rfl, rfl⟩ := split
      have := ih s r found
      simp only [List.length_cons]
      omega

private theorem splitOn_length (sep : UInt8) (b : Bytes) :
    (splitOn sep b).length ≤ b.length + 1 ∧ ∀ piece ∈ splitOn sep b, piece.length ≤ b.length := by
  induction b with
  | nil => simp [splitOn]
  | cons c rest ih =>
    unfold splitOn
    split
    · simp
    · rename_i piece pieces split
      rw [split] at ih
      simp only [List.length_cons, List.forall_mem_cons] at ih
      obtain ⟨count, head, tail⟩ := ih
      split <;> refine ⟨by simp only [List.length_cons]; omega, fun found mem => ?_⟩ <;>
        rcases List.mem_cons.mp mem with rfl | later
      · simp
      · rcases List.mem_cons.mp later with rfl | deeper
        · simp only [List.length_cons]; omega
        · have := tail found deeper
          simp only [List.length_cons]; omega
      · simp only [List.length_cons]; omega
      · have := tail found later
        simp only [List.length_cons]; omega

private theorem dedup_sublist {α : Type} [BEq α] : ∀ l : List α, (dedup l).Sublist l
  | [] => by simp [dedup]
  | [_] => by simp [dedup]
  | x :: y :: rest => by
    unfold dedup
    split
    · exact (dedup_sublist (y :: rest)).cons _
    · exact (dedup_sublist (y :: rest)).cons_cons _

private theorem queryNames_bounds (query : Bytes) :
    (queryNames query).length ≤ query.length + 1 ∧
      ∀ name, some name ∈ queryNames query → name.length ≤ query.length := by
  have cut : (query.takeWhile (· != 35)).length ≤ query.length :=
    (List.takeWhile_prefix _).length_le
  have split := splitOn_length 38 (query.takeWhile (· != 35))
  constructor
  · refine Nat.le_trans (dedup_sublist _).length_le ?_
    rw [(sortBy_perm _ _).length_eq, List.length_map]
    exact Nat.le_trans (List.length_filter_le _ _) (by omega)
  · intro name mem
    have mapped := (sortBy_perm _ _).mem_iff.mp ((dedup_sublist _).subset mem)
    obtain ⟨segment, inSegments, made⟩ := List.mem_map.mp mapped
    have := split.2 segment (List.mem_filter.mp inSegments).1
    split at made
    · simp only [Option.some.injEq] at made
      subst made
      have : (segment.takeWhile (· != 61)).length ≤ segment.length :=
        (List.takeWhile_prefix _).length_le
      omega
    · simp at made

private theorem splitUrl_bounds (url : Bytes) (parts : UrlParts)
    (split : splitUrl url = some parts) :
    parts.scheme.length + 3 + parts.authority.length + parts.path.length ≤ url.length ∧
      ∀ query, parts.query = some query → query.length < url.length := by
  unfold splitUrl at split
  split at split
  · simp at split
  rename_i scheme rest found
  have whole := splitScheme_length url scheme rest found
  split at split
  · simp at split
  simp only at split
  split at split
  · simp at split
  simp only [Option.some.injEq] at split
  subst split
  have halves (p : UInt8 → Bool) (l : Bytes) :
      (l.takeWhile p).length + (l.dropWhile p).length = l.length := by
    rw [← List.length_append, List.takeWhile_append_dropWhile]
  have host (p : UInt8 → Bool) (l : Bytes) : (l.reverse.takeWhile p).reverse.length ≤ l.length := by
    rw [List.length_reverse, ← List.length_reverse (as := l)]
    exact (List.takeWhile_prefix _).length_le
  have first := halves (fun c => c != 47 && c != 63 && c != 35) rest
  have second := halves (fun c => c != 63 && c != 35)
    (rest.dropWhile fun c => c != 47 && c != 63 && c != 35)
  have third := host (· != 64) (rest.takeWhile fun c => c != 47 && c != 63 && c != 35)
  constructor
  · simp only
    omega
  · intro query eq
    simp only at eq
    split at eq
    · rename_i tail shape
      simp only [Option.some.injEq] at eq
      subst eq
      have := congrArg List.length shape
      simp only [List.length_cons] at this
      omega
    · simp at eq

private theorem urlProj_fits (url : Bytes) (fits : Fits url.length) : UrlFits (urlProj url) := by
  unfold urlProj
  cases split : splitUrl url with
  | none => trivial
  | some parts =>
    have bounds := splitUrl_bounds url parts split
    simp only [Option.map_some, UrlFits, Fits] at fits ⊢
    refine ⟨?_, ?_⟩
    · simp only [List.length_append, List.length_cons, List.length_nil]
      omega
    cases query : parts.query with
    | none => simp
    | some q =>
      have short := bounds.2 q query
      have names := queryNames_bounds q
      simp only
      refine ⟨by omega, fun name mem => ?_⟩
      have := names.2 name mem
      omega

private theorem sortedNames_fit (names : List Bytes) (count : Fits names.length)
    (each : ∀ n ∈ names, Fits n.length) : NamesFit (sortBytes names) := by
  have perm : (sortBytes names).Perm names := sortBy_perm _ _
  exact ⟨perm.length_eq ▸ count, fun n mem => each n (perm.mem_iff.mp mem)⟩

private theorem headerNames_fit (headers : List (Bytes × Bytes)) (count : Fits headers.length)
    (each : headers.all (fun h => decide (Fits h.1.length)) = true) :
    NamesFit (headerNames headers) := by
  refine sortedNames_fit _ (by simpa using count) fun n mem => ?_
  obtain ⟨header, inHeaders, rfl⟩ := List.mem_map.mp mem
  simpa using List.all_eq_true.mp each header inHeaders

/-- A well formed transport has a projection that frames exactly. -/
theorem project_fits (t : Transport) (wf : t.wf = true) : ProjectionFits (project t) := by
  cases t with
  | stdio command args env cwd =>
    simp only [Transport.wf, Bool.and_eq_true, decide_eq_true_eq] at wf
    obtain ⟨⟨⟨⟨commandFits, argsFit⟩, envFits⟩, envNames⟩, cwdFits⟩ := wf
    refine ⟨commandFits, ?_, argsFit, ?_⟩
    · rintro p rfl
      simpa using cwdFits
    · refine sortedNames_fit _ (by simpa using envFits) fun n mem => ?_
      obtain ⟨entry, inEnv, rfl⟩ := List.mem_map.mp mem
      simpa using List.all_eq_true.mp envNames entry inEnv
  | http url headers =>
    simp only [Transport.wf, Bool.and_eq_true, decide_eq_true_eq] at wf
    exact ⟨urlProj_fits url wf.1.1, headerNames_fit headers wf.1.2 wf.2⟩
  | sse url headers =>
    simp only [Transport.wf, Bool.and_eq_true, decide_eq_true_eq] at wf
    exact ⟨urlProj_fits url wf.1.1, headerNames_fit headers wf.1.2 wf.2⟩

end McpExec.Proofs
