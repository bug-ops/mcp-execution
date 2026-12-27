import McpExec.Model.Bytes

/-! The insertion sort of the model and the byte order it sorts by. -/

namespace McpExec.Proofs

open McpExec.Model

/-- The byte order is total. -/
theorem bytesLe_total (a b : Bytes) : bytesLe a b = true ∨ bytesLe b a = true := by
  induction a generalizing b with
  | nil => simp [bytesLe]
  | cons x xs ih =>
    cases b with
    | nil => simp [bytesLe]
    | cons y ys =>
      simp only [bytesLe, Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq, beq_iff_eq,
        UInt8.lt_iff_toNat_lt, ← UInt8.toNat_inj]
      rcases Nat.lt_trichotomy x.toNat y.toNat with less | same | more
      · exact Or.inl (Or.inl less)
      · rcases ih ys with h | h
        · exact Or.inl (Or.inr ⟨same, h⟩)
        · exact Or.inr (Or.inr ⟨same.symm, h⟩)
      · exact Or.inr (Or.inl more)

/-- The byte order is transitive. -/
theorem bytesLe_trans (a b c : Bytes) (ab : bytesLe a b = true) (bc : bytesLe b c = true) :
    bytesLe a c = true := by
  induction a generalizing b c with
  | nil => simp [bytesLe]
  | cons x xs ih =>
    cases b with
    | nil => simp [bytesLe] at ab
    | cons y ys =>
      cases c with
      | nil => simp [bytesLe] at bc
      | cons z zs =>
        simp only [bytesLe, Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq, beq_iff_eq,
          UInt8.lt_iff_toNat_lt, ← UInt8.toNat_inj] at ab bc ⊢
        rcases ab with ab | ⟨ab, abs⟩
        · rcases bc with bc | ⟨bc, _⟩ <;> exact Or.inl (by omega)
        · rcases bc with bc | ⟨bc, bcs⟩
          · exact Or.inl (by omega)
          · exact Or.inr ⟨by omega, ih ys zs abs bcs⟩

/-- The byte order is antisymmetric. -/
theorem bytesLe_antisymm (a b : Bytes) (ab : bytesLe a b = true) (ba : bytesLe b a = true) :
    a = b := by
  induction a generalizing b with
  | nil =>
    cases b with
    | nil => rfl
    | cons y ys => simp [bytesLe] at ba
  | cons x xs ih =>
    cases b with
    | nil => simp [bytesLe] at ab
    | cons y ys =>
      simp only [bytesLe, Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq, beq_iff_eq,
        UInt8.lt_iff_toNat_lt, ← UInt8.toNat_inj] at ab ba
      rcases ab with ab | ⟨ab, abs⟩
      · rcases ba with ba | ⟨ba, _⟩ <;> omega
      · rcases ba with ba | ⟨_, bas⟩
        · omega
        · rw [UInt8.toNat_inj.mp ab, ih ys abs bas]

section
variable {α : Type} (le : α → α → Bool)

/-- Inserting adds exactly the element. -/
theorem insertBy_perm (x : α) (l : List α) : (insertBy le x l).Perm (x :: l) := by
  induction l with
  | nil => exact .refl _
  | cons y ys ih =>
    unfold insertBy
    split
    · exact .refl _
    · exact (ih.cons y).trans (.swap x y ys)

/-- Sorting only reorders. -/
theorem sortBy_perm (l : List α) : (sortBy le l).Perm l := by
  induction l with
  | nil => exact .refl _
  | cons x xs ih => exact (insertBy_perm le x _).trans (ih.cons x)

variable (total : ∀ a b, le a b = true ∨ le b a = true)
  (trans : ∀ a b c, le a b = true → le b c = true → le a c = true)
include total trans

/-- Inserting keeps a sorted list sorted. -/
theorem insertBy_sorted (x : α) (l : List α) (sorted : l.Pairwise (le · · = true)) :
    (insertBy le x l).Pairwise (le · · = true) := by
  induction l with
  | nil => simp [insertBy]
  | cons y ys ih =>
    obtain ⟨below, rest⟩ := List.pairwise_cons.mp sorted
    unfold insertBy
    split
    · rename_i xy
      refine List.pairwise_cons.mpr ⟨fun z mem => ?_, sorted⟩
      rcases List.mem_cons.mp mem with rfl | later
      · exact xy
      · exact trans _ _ _ xy (below z later)
    · rename_i notXy
      refine List.pairwise_cons.mpr ⟨fun z mem => ?_, ih rest⟩
      rcases List.mem_cons.mp ((insertBy_perm le x ys).mem_iff.mp mem) with rfl | later
      · exact (total z y).resolve_left notXy
      · exact below z later

/-- The sort sorts. -/
theorem sortBy_sorted (l : List α) : (sortBy le l).Pairwise (le · · = true) := by
  induction l with
  | nil => exact .nil
  | cons x xs ih => exact insertBy_sorted le total trans x _ ih

omit total trans in
/-- A sorted list is left alone. -/
theorem sortBy_of_sorted (l : List α) (sorted : l.Pairwise (le · · = true)) : sortBy le l = l := by
  induction l with
  | nil => rfl
  | cons x xs ih =>
    obtain ⟨below, rest⟩ := List.pairwise_cons.mp sorted
    rw [sortBy, ih rest]
    cases xs with
    | nil => rfl
    | cons y ys => simp [insertBy, below y List.mem_cons_self]

/-- Sorting twice is sorting once. -/
theorem sortBy_idem (l : List α) : sortBy le (sortBy le l) = sortBy le l :=
  sortBy_of_sorted le _ (sortBy_sorted le total trans l)

end

/-- A map that keeps the order commutes with the sort. -/
theorem sortBy_map {α β : Type} (leA : α → α → Bool) (leB : β → β → Bool) (f : α → β)
    (keeps : ∀ a b, leB (f a) (f b) = leA a b) (l : List α) :
    sortBy leB (l.map f) = (sortBy leA l).map f := by
  have insert : ∀ (x : α) (l : List α),
      insertBy leB (f x) (l.map f) = (insertBy leA x l).map f := by
    intro x l
    induction l with
    | nil => rfl
    | cons y ys ih =>
      simp only [List.map_cons, insertBy, keeps]
      split
      · rfl
      · rw [ih, List.map_cons]
  induction l with
  | nil => rfl
  | cons x xs ih => simp only [List.map_cons, sortBy, ih, insert]

/-- Sorted byte strings do not depend on the order given. -/
theorem sortBytes_perm {a b : List Bytes} (perm : a.Perm b) : sortBytes a = sortBytes b := by
  have sorted := sortBy_sorted bytesLe bytesLe_total bytesLe_trans
  refine List.Perm.eq_of_pairwise (le := fun x y => bytesLe x y = true)
    (fun x y _ _ => bytesLe_antisymm x y) (sorted a) (sorted b) ?_
  exact (sortBy_perm _ a).trans (perm.trans (sortBy_perm _ b).symm)

end McpExec.Proofs
