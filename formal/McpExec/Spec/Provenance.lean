import McpExec.Model.ToolDigest
import McpExec.Model.Fingerprint

/-! Statements PROV-001 and PROV-002: what equal digests say about the hashed values. -/

namespace McpExec.Spec

open McpExec.Model

/-- PROV-001: the value encoding is prefix-free up to key order. -/
def valueEncodingPrefixFree : Prop :=
  ∀ (v w : JsonValue) (restV restW : Bytes), v.wf = true → w.wf = true →
    enc v ++ restV = enc w ++ restW → canon v = canon w ∧ restV = restW

/-- PROV-001: values that differ only in key order encode alike. -/
def valueEncodingIgnoresKeyOrder : Prop :=
  ∀ v w : JsonValue, v.wf = true → w.wf = true → canon v = canon w → enc v = enc w

/-- Every tool is well formed and the count fits `u64`. -/
def WfTools (tools : List Tool) : Prop :=
  Fits tools.length ∧ ∀ t ∈ tools, t.wf = true

/-- PROV-001: without a collision among the hashed preimages, two tool digests are equal exactly
when the projected tool lists are permutations of each other. -/
def toolDigestExact : Prop :=
  ∀ (H : Bytes → Bytes) (a b : List Tool), (∀ x, (H x).length = 32) → WfTools a → WfTools b →
    CollisionFree H (hashedBy H a ++ hashedBy H b) →
    (toolDigest H a = toolDigest H b ↔ (a.map Tool.proj).Perm (b.map Tool.proj))

/-- PROV-002: two preimages are equal exactly when the projections are. -/
def fingerprintPreimageExact : Prop :=
  ∀ t u : Transport, t.wf = true → u.wf = true →
    (fingerprintPreimage t = fingerprintPreimage u ↔ project t = project u)

/-- PROV-002: without a collision between the two preimages, two fingerprints are equal exactly
when the projections are. -/
def fingerprintExact : Prop :=
  ∀ (H : Bytes → Bytes) (t u : Transport), t.wf = true → u.wf = true →
    CollisionFree H [fingerprintPreimage t, fingerprintPreimage u] →
    (fingerprint H t = fingerprint H u ↔ project t = project u)

/-- PROV-002: all URLs `split_url` rejects are alike, for equal headers. -/
def unparseableUrlsCollapse : Prop :=
  ∀ (first second : Bytes) (headers : List (Bytes × Bytes)),
    splitUrl first = none → splitUrl second = none →
    fingerprintPreimage (.http first headers) = fingerprintPreimage (.http second headers) ∧
      fingerprintPreimage (.sse first headers) = fingerprintPreimage (.sse second headers)

/-- PROV-002: header values and the case of header names do not matter. -/
def headerCaseAndValuesIgnored : Prop :=
  ∀ (url : Bytes) (first second : List (Bytes × Bytes)),
    (first.map fun h => h.1.map asciiLower).Perm (second.map fun h => h.1.map asciiLower) →
    fingerprintPreimage (.http url first) = fingerprintPreimage (.http url second) ∧
      fingerprintPreimage (.sse url first) = fingerprintPreimage (.sse url second)

/-- PROV-002: argument values and environment values do not matter. -/
def stdioValuesIgnored : Prop :=
  ∀ (command : Bytes) (args args' : List Bytes) (env env' : List (Bytes × Bytes))
    (cwd : Option Bytes),
    args.length = args'.length → (env.map Prod.fst).Perm (env'.map Prod.fst) →
    fingerprintPreimage (.stdio command args env cwd) =
      fingerprintPreimage (.stdio command args' env' cwd)

/-! Witnesses. -/

/-- PROV-001, encoding: two well formed values that differ in key order only. -/
theorem valueEncoding_witness :
    let v := JsonValue.obj [([97], .null), ([98], .null)]
    let w := JsonValue.obj [([98], .null), ([97], .null)]
    v.wf = true ∧ w.wf = true ∧ canon v = canon w ∧ enc v ++ [] = enc w ++ [] := by
  intro v w
  exact ⟨rfl, rfl, rfl, rfl⟩

/-- PROV-001, digest: a hash that separates the preimages of one tool and of none. -/
theorem toolDigestExact_witness :
    ∃ (H : Bytes → Bytes) (a b : List Tool), (∀ x, (H x).length = 32) ∧ WfTools a ∧ WfTools b ∧
      a.length ≠ b.length ∧ CollisionFree H (hashedBy H a ++ hashedBy H b) := by
  let tool : Tool := ⟨[97], [], .null, none, none⟩
  let H : Bytes → Bytes := fun x =>
    if x = entryPreimage tool then List.replicate 32 0
    else if x = digestPreimage [List.replicate 32 0] then List.replicate 32 1
    else List.replicate 32 2
  have entryNeOne : digestPreimage [List.replicate 32 0] ≠ entryPreimage tool := by decide +kernel
  have entryNeNone : digestPreimage [] ≠ entryPreimage tool := by decide +kernel
  have noneNeOne : digestPreimage [] ≠ digestPreimage [List.replicate 32 0] := by decide +kernel
  have hEntry : H (entryPreimage tool) = List.replicate 32 0 := ite_eq_left rfl
  have hOne : H (digestPreimage [List.replicate 32 0]) = List.replicate 32 1 := by
    simp only [H, ite_eq_right entryNeOne, ite_eq_left]
  have hNone : H (digestPreimage []) = List.replicate 32 2 := by
    simp only [H, ite_eq_right entryNeNone, ite_eq_right noneNeOne]
  refine ⟨H, [tool], [], ?_, ?_, ?_, by decide, ?_⟩
  · intro x
    simp only [H]
    split
    · exact List.length_replicate
    · split <;> exact List.length_replicate
  · exact ⟨show Fits 1 by decide, fun t h => by
      cases List.mem_singleton.mp h
      decide +kernel⟩
  · exact ⟨show Fits 0 by decide, fun _ h => by cases h⟩
  · have hashed : hashedBy H [tool] ++ hashedBy H [] =
        [digestPreimage [List.replicate 32 0], entryPreimage tool, digestPreimage []] := by
      simp [hashedBy, hEntry]
    rw [hashed]
    intro a ha b hb same
    simp only [List.mem_cons, List.not_mem_nil, or_false] at ha hb
    rcases ha with rfl | rfl | rfl <;> rcases hb with rfl | rfl | rfl <;>
      first
      | with_reducible rfl
      | (simp only [hEntry, hOne, hNone] at same; exact absurd same (by decide))

/-- PROV-002: two well formed transports and a hash that separates their preimages. -/
theorem fingerprintExact_witness :
    ∃ (H : Bytes → Bytes) (t u : Transport), t.wf = true ∧ u.wf = true ∧ project t ≠ project u ∧
      CollisionFree H [fingerprintPreimage t, fingerprintPreimage u] := by
  let t : Transport := .stdio [97] [] [] none
  let u : Transport := .stdio [98] [] [] none
  let H : Bytes → Bytes := fun x => if x = fingerprintPreimage t then [0] else [1]
  have apart : fingerprintPreimage u ≠ fingerprintPreimage t := by decide +kernel
  have ht : H (fingerprintPreimage t) = [0] := ite_eq_left rfl
  have hu : H (fingerprintPreimage u) = [1] := ite_eq_right apart
  refine ⟨H, t, u, by decide +kernel, by decide +kernel, by decide +kernel, ?_⟩
  intro a ha b hb same
  simp only [List.mem_cons, List.not_mem_nil, or_false] at ha hb
  rcases ha with rfl | rfl <;> rcases hb with rfl | rfl <;>
    first
    | with_reducible rfl
    | (simp only [ht, hu] at same; exact absurd same (by decide))

/-- PROV-002, corollaries: two rejected URLs, and header lists that differ in case and value. -/
theorem fingerprintCorollaries_witness :
    splitUrl [] = none ∧ splitUrl [97] = none ∧
      ([([65], [49])].map fun h : Bytes × Bytes => h.1.map asciiLower).Perm
        ([([97], [50])].map fun h : Bytes × Bytes => h.1.map asciiLower) := by
  exact ⟨rfl, rfl, List.Perm.refl _⟩

end McpExec.Spec
