import McpExec.Proofs.UrlBounds

/-! Proofs of PROV-001 and PROV-002. -/

namespace McpExec.Proofs

open McpExec.Model McpExec.Spec

/-- PROV-001: the value encoding is prefix-free. -/
theorem valueEncodingPrefixFree : McpExec.Spec.valueEncodingPrefixFree :=
  fun _ _ _ _ wfV wfW same => enc_append_inj wfV wfW same

/-- PROV-001: member order does not change the encoding. -/
theorem valueEncodingIgnoresKeyOrder : McpExec.Spec.valueEncodingIgnoresKeyOrder := by
  intro v w _ _ same
  rw [← enc_canon v, ← enc_canon w, same]

private theorem filterMap_id_map_some {α : Type} (l : List α) :
    (l.map some).filterMap id = l := by
  simp [List.filterMap_map]

/-- Equal entry digests, up to order, force equal projections when the digests tell the entry
preimages apart. -/
private theorem proj_perm_of_digest_perm (H : Bytes → Bytes) (a b : List Tool) (wfA : WfTools a)
    (wfB : WfTools b) (apart : ∀ x ∈ a ++ b, ∀ y ∈ a ++ b,
      H (entryPreimage x) = H (entryPreimage y) → entryPreimage x = entryPreimage y)
    (perm : (a.map fun t => H (entryPreimage t)).Perm (b.map fun t => H (entryPreimage t))) :
    (a.map Tool.proj).Perm (b.map Tool.proj) := by
  have wf : ∀ t ∈ a ++ b, t.wf = true := fun t mem =>
    (List.mem_append.mp mem).elim (wfA.2 t) (wfB.2 t)
  let back : Bytes → Option ToolProj := fun digest =>
    ((a ++ b).find? fun t => H (entryPreimage t) == digest).map Tool.proj
  have recover : ∀ l : List Tool, (∀ t ∈ l, t ∈ a ++ b) →
      (l.map fun t => H (entryPreimage t)).map back = (l.map Tool.proj).map some := by
    intro l sub
    rw [List.map_map, List.map_map]
    refine List.map_congr_left fun t mem => ?_
    simp only [Function.comp_apply, back]
    cases found : (a ++ b).find? fun u => H (entryPreimage u) == H (entryPreimage t) with
    | none =>
      have := List.find?_eq_none.mp found t (sub t mem)
      simp at this
    | some u =>
      have inBoth := List.mem_of_find?_eq_some found
      have digest := beq_iff_eq.mp (List.find?_some (p := fun u =>
        H (entryPreimage u) == H (entryPreimage t)) found)
      have preimage := apart u inBoth t (sub t mem) digest
      simp [proj_of_entryPreimage_eq (wf u inBoth) (wf t (sub t mem)) preimage]
  have mapped := perm.map back
  rw [recover a fun t h => List.mem_append_left _ h,
    recover b fun t h => List.mem_append_right _ h] at mapped
  have := mapped.filterMap id
  rwa [filterMap_id_map_some, filterMap_id_map_some] at this

/-- PROV-001: equal tool digests mean equal projected tool lists. -/
theorem toolDigestExact : McpExec.Spec.toolDigestExact := by
  intro H a b width wfA wfB free
  have digests : ∀ l : List Tool, (l.map Tool.proj).map (fun p => H (projPreimageOf p)) =
      l.map fun t => H (entryPreimage t) := by
    intro l
    rw [List.map_map]
    exact List.map_congr_left fun t _ => by
      rw [Function.comp_apply, ← entryPreimage_eq_of_proj]
  constructor
  · intro same
    have inS : ∀ l : List Tool, (l = a ∨ l = b) → ∀ t ∈ l,
        entryPreimage t ∈ hashedBy H a ++ hashedBy H b := by
      rintro l (rfl | rfl) t mem
      · exact List.mem_append_left _ (List.mem_cons_of_mem _ (List.mem_map_of_mem mem))
      · exact List.mem_append_right _ (List.mem_cons_of_mem _ (List.mem_map_of_mem mem))
    have inBoth : ∀ t ∈ a ++ b, entryPreimage t ∈ hashedBy H a ++ hashedBy H b := fun t mem =>
      (List.mem_append.mp mem).elim (inS a (.inl rfl) t) (inS b (.inr rfl) t)
    have preimages := free _ (List.mem_append_left _ List.mem_cons_self) _
      (List.mem_append_right _ List.mem_cons_self) same
    have widths : ∀ l : List Tool, ∀ x ∈ l.map (fun t => H (entryPreimage t)), x.length = 32 := by
      intro l x mem
      obtain ⟨t, _, rfl⟩ := List.mem_map.mp mem
      exact width _
    exact proj_perm_of_digest_perm H a b wfA wfB
      (fun x hx y hy h => free _ (inBoth x hx) _ (inBoth y hy) h)
      (perm_of_digestPreimage_eq (widths a) (widths b) (by simpa using wfA.1)
        (by simpa using wfB.1) preimages)
  · intro perm
    have mapped := perm.map fun p => H (projPreimageOf p)
    rw [digests a, digests b] at mapped
    unfold toolDigest digestPreimage
    rw [sortBytes_perm mapped, mapped.length_eq]

/-- PROV-002: equal preimages mean equal projections. -/
theorem fingerprintPreimageExact : McpExec.Spec.fingerprintPreimageExact := by
  intro t u wfT wfU
  constructor
  · exact encProjection_inj (project_fits t wfT) (project_fits u wfU)
  · intro same
    simp only [fingerprintPreimage, same]

/-- PROV-002: equal fingerprints mean equal projections. -/
theorem fingerprintExact : McpExec.Spec.fingerprintExact := by
  intro H t u wfT wfU free
  rw [← fingerprintPreimageExact t u wfT wfU]
  constructor
  · exact free _ List.mem_cons_self _ (List.mem_cons_of_mem _ List.mem_cons_self)
  · intro same
    simp only [fingerprint, same]

/-- PROV-002: rejected URLs are alike. -/
theorem unparseableUrlsCollapse : McpExec.Spec.unparseableUrlsCollapse := by
  intro first second headers rejected rejected'
  simp [fingerprintPreimage, project, urlProj, rejected, rejected']

/-- PROV-002: header values and name case are not hashed. -/
theorem headerCaseAndValuesIgnored : McpExec.Spec.headerCaseAndValuesIgnored := by
  intro url first second perm
  have names : headerNames first = headerNames second := sortBytes_perm perm
  simp only [fingerprintPreimage, project, names, and_self]

/-- PROV-002: argument and environment values are not hashed. -/
theorem stdioValuesIgnored : McpExec.Spec.stdioValuesIgnored := by
  intro command args args' env env' cwd count perm
  simp only [fingerprintPreimage, project, count, sortBytes_perm perm]

end McpExec.Proofs
