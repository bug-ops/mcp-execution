import McpExec.Spec.EnvName

/-! Proofs of ENV-001. -/

namespace McpExec.Proofs

open McpExec.Model

/-- The character classes of `validate_env_name` do not see ASCII case. -/
private theorem charClasses_asciiUpper (c : UInt8) :
    isAlpha (asciiUpper c) = isAlpha c ∧ isAlnum (asciiUpper c) = isAlnum c ∧
      (asciiUpper c == 95) = (c == 95) := by
  have all : ∀ n : Fin 256,
      isAlpha (asciiUpper (UInt8.ofNat n.val)) = isAlpha (UInt8.ofNat n.val) ∧
      isAlnum (asciiUpper (UInt8.ofNat n.val)) = isAlnum (UInt8.ofNat n.val) ∧
      (asciiUpper (UInt8.ofNat n.val) == 95) = (UInt8.ofNat n.val == 95) := by
    decide +kernel
  have h := all ⟨c.toNat, c.toNat_lt⟩
  simpa using h

private theorem envCharset_map_asciiUpper (name : Bytes) :
    envCharset (name.map asciiUpper) = envCharset name := by
  cases name with
  | nil => rfl
  | cons first rest =>
    simp only [List.map_cons, envCharset, List.all_map]
    congr 1
    · rw [(charClasses_asciiUpper first).1, (charClasses_asciiUpper first).2.2]
    · congr 1
      funext c
      simp only [Function.comp_apply]
      rw [(charClasses_asciiUpper c).2.1, (charClasses_asciiUpper c).2.2]

/-- ENV-001: case does not change the verdict. -/
theorem envVerdictIgnoresCase : McpExec.Spec.envVerdictIgnoresCase := by
  intro a b same
  have charset : envCharset a = envCharset b := by
    rw [← envCharset_map_asciiUpper a, ← envCharset_map_asciiUpper b, same]
  simp only [envVerdict, charset, List.map_take, same]

private theorem forbiddenEnvNames_uppercase :
    ∀ f ∈ forbiddenEnvNames, f.map asciiUpper = f := by
  decide +kernel

private theorem any_forbidden_iff (upper : Bytes) :
    (forbiddenEnvNames.any fun f => upper == f.map asciiUpper) = true ↔
      upper ∈ forbiddenEnvNames := by
  simp only [List.any_eq_true, beq_iff_eq]
  constructor
  · rintro ⟨f, mem, rfl⟩
    rwa [forbiddenEnvNames_uppercase f mem]
  · intro mem
    exact ⟨upper, mem, (forbiddenEnvNames_uppercase upper mem).symm⟩

/-- ENV-001: the exact set of accepted names. -/
theorem envAcceptedExactly : McpExec.Spec.envAcceptedExactly := by
  intro name
  have prefixed : ((name.take forbiddenEnvPrefix.length).map asciiUpper == forbiddenEnvPrefix) =
      true ↔ forbiddenEnvPrefix <+: name.map asciiUpper := by
    rw [beq_iff_eq, List.map_take, List.prefix_iff_eq_take]
    exact eq_comm
  unfold envVerdict
  rw [← any_forbidden_iff, ← prefixed]
  cases envCharset name <;>
    cases (forbiddenEnvNames.any fun f => name.map asciiUpper == f.map asciiUpper) <;>
    cases ((name.take forbiddenEnvPrefix.length).map asciiUpper == forbiddenEnvPrefix) <;>
    simp

end McpExec.Proofs
