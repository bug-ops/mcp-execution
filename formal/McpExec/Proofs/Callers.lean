import McpExec.Proofs.Path
import McpExec.Spec.Callers

/-! Proofs of CONF-002. -/

namespace McpExec.Proofs

open McpExec.Model McpExec.Spec

private theorem descends_of {raw : Bytes} {cs : List Component}
    (sub : ∀ c ∈ cs, c ∈ components raw) (relative : isAbsolute raw = false)
    (noParent : (components raw).contains .parentDir = false) : Descends cs := by
  intro c mem
  have inRaw := sub c mem
  constructor
  · rintro rfl
    rw [List.contains_iff_mem.mpr inRaw] at noParent
    exact Bool.noConfusion noParent
  · rintro rfl
    exact rootDir_not_mem_components relative inRaw

/-- CONF-002 for `relative_target`. -/
theorem relativeTargetSimple : McpExec.Spec.relativeTargetSimple := by
  intro raw dirs name accepted
  simp only [relativeTarget] at accepted
  split at accepted
  · simp at accepted
  rename_i relative
  split at accepted
  · simp at accepted
  split at accepted
  · simp at accepted
  rename_i noParent
  split at accepted
  · rename_i found last
    simp only [Except.ok.injEq, Prod.mk.injEq] at accepted
    obtain ⟨rfl, rfl⟩ := accepted
    exact ⟨simpleName_of_mem_components (List.mem_of_getLast? last),
      descends_of (fun _ mem => List.dropLast_subset _ mem) (by simpa using relative)
        (by simpa using noParent)⟩
  · simp at accepted

/-- CONF-002 for `file_name_of`. -/
theorem scriptFileNameSimple : McpExec.Spec.scriptFileNameSimple := by
  intro name valid
  simp only [validRecipeName, Bool.and_eq_true, List.all_eq_true] at valid
  obtain ⟨⟨_, _⟩, chars⟩ := valid
  have noSlash : (47 : UInt8) ∉ name := by
    intro mem
    exact absurd (chars 47 mem) (by decide)
  have long : 3 ≤ (scriptFileName name).length := by
    simp [scriptFileName]
  refine ⟨?_, ?_, ?_, ?_⟩
  · intro empty
    rw [empty] at long
    simp at long
  · simp only [scriptFileName, List.mem_append, not_or]
    exact ⟨noSlash, by decide⟩
  · intro dot
    rw [dot] at long
    simp at long
  · intro dots
    rw [dots] at long
    simp at long

/-- CONF-002 for `relative_subpath`. -/
theorem relativeSubpathDescends : McpExec.Spec.relativeSubpathDescends := by
  intro raw path accepted
  unfold relativeSubpath at accepted
  split at accepted
  · simp at accepted
  rename_i relative
  split at accepted
  · simp at accepted
  rename_i noParent
  simp only [Except.ok.injEq] at accepted
  subst accepted
  exact descends_of (fun _ mem => mem) (by simpa using relative) (by simpa using noParent)

end McpExec.Proofs
