import McpExec.Proofs.Sort
import McpExec.Spec.Provenance

/-! The length framing and `hash_value_into` are prefix-free: what follows an encoded item never
changes how the item is read. -/

namespace McpExec.Proofs

open McpExec.Model McpExec.Spec

/-- Eight bytes determine a length that fits `u64`. -/
theorem be64_inj {n m : Nat} (hn : Fits n) (hm : Fits m) (same : be64 n = be64 m) : n = m := by
  unfold Fits at hn hm
  simp only [be64, List.cons.injEq, and_true] at same
  obtain ⟨h7, h6, h5, h4, h3, h2, h1, h0⟩ := same
  replace h7 := congrArg UInt8.toNat h7
  replace h6 := congrArg UInt8.toNat h6
  replace h5 := congrArg UInt8.toNat h5
  replace h4 := congrArg UInt8.toNat h4
  replace h3 := congrArg UInt8.toNat h3
  replace h2 := congrArg UInt8.toNat h2
  replace h1 := congrArg UInt8.toNat h1
  replace h0 := congrArg UInt8.toNat h0
  simp only [UInt8.toNat_ofNat', Nat.shiftRight_eq_div_pow, Nat.reducePow]
    at h7 h6 h5 h4 h3 h2 h1 h0 hn hm
  omega

/-- Equal counts followed by anything: equal counts and equal tails. -/
theorem be64_append_inj {n m : Nat} {r s : Bytes} (hn : Fits n) (hm : Fits m)
    (same : be64 n ++ r = be64 m ++ s) : n = m ∧ r = s := by
  have parts := List.append_inj same rfl
  exact ⟨be64_inj hn hm parts.1, parts.2⟩

/-- A framed string is read back whatever follows it. -/
theorem frame_append_inj {a b r s : Bytes} (ha : Fits a.length) (hb : Fits b.length)
    (same : frame a ++ r = frame b ++ s) : a = b ∧ r = s := by
  simp only [frame, List.append_assoc] at same
  obtain ⟨lengths, rest⟩ := be64_append_inj ha hb same
  exact List.append_inj rest lengths

/-- Equally many prefix-free items in a row are read back one by one, up to `g`. -/
theorem flatten_map_inj {α β : Type} (f : α → Bytes) (g : α → β) (l l' : List α) (r s : Bytes)
    (prefixFree : ∀ x ∈ l, ∀ y ∈ l', ∀ r s, f x ++ r = f y ++ s → g x = g y ∧ r = s)
    (count : l.length = l'.length) (same : (l.map f).flatten ++ r = (l'.map f).flatten ++ s) :
    l.map g = l'.map g ∧ r = s := by
  induction l generalizing l' with
  | nil =>
    cases l' with
    | nil => exact ⟨rfl, by simpa using same⟩
    | cons y ys => simp at count
  | cons x xs ih =>
    cases l' with
    | nil => simp at count
    | cons y ys =>
      simp only [List.map_cons, List.flatten_cons, List.append_assoc] at same
      obtain ⟨head, rest⟩ :=
        prefixFree x List.mem_cons_self y List.mem_cons_self _ _ same
      obtain ⟨tail, done⟩ := ih ys
        (fun x hx y hy => prefixFree x (List.mem_cons_of_mem _ hx) y (List.mem_cons_of_mem _ hy))
        (by simpa using count) rest
      exact ⟨by simp [head, tail], done⟩

/-- Array items are encoded one after another. -/
theorem encItems_eq (items : List JsonValue) : encItems items = (items.map enc).flatten := by
  induction items with
  | nil => simp [encItems]
  | cons v rest ih => simp [encItems, ih]

/-- `canonItems` maps `canon`. -/
theorem canonItems_eq (items : List JsonValue) : canonItems items = items.map canon := by
  induction items with
  | nil => simp [canonItems]
  | cons v rest ih => simp [canonItems, ih]

/-- `encMembers` encodes every value. -/
theorem encMembers_eq (members : List (Bytes × JsonValue)) :
    encMembers members = members.map fun m => (m.1, enc m.2) := by
  induction members with
  | nil => simp [encMembers]
  | cons m rest ih => simp [encMembers, ih]

/-- `canonMembers` maps `canon` over the values. -/
theorem canonMembers_eq (members : List (Bytes × JsonValue)) :
    canonMembers members = members.map fun m => (m.1, canon m.2) := by
  induction members with
  | nil => simp [canonMembers]
  | cons m rest ih => simp [canonMembers, ih]

/-- `joinMembers` concatenates framed members. -/
theorem joinMembers_eq (members : List (Bytes × Bytes)) :
    joinMembers members = (members.map fun m => frame m.1 ++ m.2).flatten := by
  induction members with
  | nil => rfl
  | cons m rest ih => simp [joinMembers, ih]

/-- Sorting members only reorders them. -/
theorem sortMembers_perm {α : Type} (l : List (Bytes × α)) : (sortMembers l).Perm l :=
  sortBy_perm _ l

/-- Changing values commutes with sorting by key. -/
theorem sortMembers_map {α β : Type} (f : α → β) (l : List (Bytes × α)) :
    sortMembers (l.map fun m => (m.1, f m.2)) = (sortMembers l).map fun m => (m.1, f m.2) := by
  unfold sortMembers
  exact sortBy_map (α := Bytes × α) (β := Bytes × β) _ _ _ (fun _ _ => rfl) l

/-- Sorting members twice is sorting once. -/
theorem sortMembers_idem {α : Type} (l : List (Bytes × α)) :
    sortMembers (sortMembers l) = sortMembers l :=
  sortBy_idem _ (fun a b => bytesLe_total a.1 b.1) (fun a b c => bytesLe_trans a.1 b.1 c.1) l

/-- Every item of a well formed array is well formed. -/
theorem wfItems_mem {items : List JsonValue} (wf : JsonValue.wfItems items = true) :
    ∀ v ∈ items, v.wf = true := by
  induction items with
  | nil => simp
  | cons v rest ih =>
    simp only [JsonValue.wfItems, Bool.and_eq_true] at wf
    exact List.forall_mem_cons.mpr ⟨wf.1, ih wf.2⟩

/-- Every member of a well formed object is well formed. -/
theorem wfMembers_mem {members : List (Bytes × JsonValue)}
    (wf : JsonValue.wfMembers members = true) :
    ∀ m ∈ members, Fits m.1.length ∧ m.2.wf = true := by
  induction members with
  | nil => simp
  | cons m rest ih =>
    simp only [JsonValue.wfMembers, Bool.and_eq_true, decide_eq_true_eq] at wf
    exact List.forall_mem_cons.mpr ⟨⟨wf.1.1, wf.1.2⟩, ih wf.2⟩

/-- What prefix-freeness says about one value. -/
private def ReadsBack (v : JsonValue) : Prop :=
  ∀ (w : JsonValue) (restV restW : Bytes), v.wf = true → w.wf = true →
    enc v ++ restV = enc w ++ restW → canon v = canon w ∧ restV = restW

private theorem readsBack : ∀ v : JsonValue, ReadsBack v
  | .null => by
    intro w restV restW _ _ same
    cases w <;> simp [enc] at same
    exact ⟨rfl, same⟩
  | .bool b => by
    intro w restV restW _ _ same
    cases w <;> simp [enc] at same
    rename_i b'
    obtain ⟨flag, rest⟩ := same
    refine ⟨?_, rest⟩
    cases b <;> cases b' <;> simp_all [canon]
  | .num text => by
    intro w restV restW wfV wfW same
    cases w <;> simp only [enc, List.cons_append, List.cons.injEq] at same <;>
      try exact absurd same.1 (by decide)
    simp only [JsonValue.wf, decide_eq_true_eq] at wfV wfW
    obtain ⟨equal, rest⟩ := frame_append_inj wfV wfW same.2
    exact ⟨by rw [equal], rest⟩
  | .str text => by
    intro w restV restW wfV wfW same
    cases w <;> simp only [enc, List.cons_append, List.cons.injEq] at same <;>
      try exact absurd same.1 (by decide)
    simp only [JsonValue.wf, decide_eq_true_eq] at wfV wfW
    obtain ⟨equal, rest⟩ := frame_append_inj wfV wfW same.2
    exact ⟨by rw [equal], rest⟩
  | .arr items => by
    have each : ∀ x ∈ items, ReadsBack x := fun x _ => readsBack x
    intro w restV restW wfV wfW same
    cases w <;> simp only [enc, List.cons_append, List.cons.injEq] at same <;>
      try exact absurd same.1 (by decide)
    rename_i others
    simp only [JsonValue.wf, Bool.and_eq_true, decide_eq_true_eq] at wfV wfW
    simp only [List.append_assoc, encItems_eq] at same
    obtain ⟨count, rest⟩ := be64_append_inj wfV.1 wfW.1 same.2
    obtain ⟨equal, done⟩ := flatten_map_inj enc canon items others restV restW
      (fun x hx y hy r s => each x hx y r s (wfItems_mem wfV.2 x hx) (wfItems_mem wfW.2 y hy))
      count rest
    exact ⟨by simp [canon, canonItems_eq, equal], done⟩
  | .obj members => by
    have each : ∀ m ∈ members, ReadsBack m.2 := fun m _ => readsBack m.2
    intro w restV restW wfV wfW same
    cases w <;> simp only [enc, List.cons_append, List.cons.injEq] at same <;>
      try exact absurd same.1 (by decide)
    rename_i others
    simp only [JsonValue.wf, Bool.and_eq_true, decide_eq_true_eq] at wfV wfW
    simp only [List.append_assoc, joinMembers_eq, encMembers_eq,
      sortMembers_map, List.map_map] at same
    obtain ⟨count, rest⟩ := be64_append_inj wfV.1.1 wfW.1.1 same.2
    obtain ⟨equal, done⟩ := flatten_map_inj
      ((fun m : Bytes × Bytes => frame m.1 ++ m.2) ∘ fun m : Bytes × JsonValue => (m.1, enc m.2))
      (fun m => (m.1, canon m.2)) (sortMembers members) (sortMembers others) restV restW
      (by
        intro x hx y hy r s read
        have inX := (sortMembers_perm members).mem_iff.mp hx
        have inY := (sortMembers_perm others).mem_iff.mp hy
        simp only [Function.comp_apply, List.append_assoc] at read
        obtain ⟨key, value⟩ := frame_append_inj (wfMembers_mem wfV.2 x inX).1
          (wfMembers_mem wfW.2 y inY).1 read
        obtain ⟨inner, done⟩ := each x inX y.2 r s (wfMembers_mem wfV.2 x inX).2
          (wfMembers_mem wfW.2 y inY).2 value
        exact ⟨by rw [key, inner], done⟩)
      (by rw [(sortMembers_perm members).length_eq, (sortMembers_perm others).length_eq, count])
      rest
    exact ⟨by simp only [canon, canonMembers_eq, sortMembers_map, equal], done⟩
termination_by v => sizeOf v
decreasing_by
  · rename_i mem
    have := List.sizeOf_lt_of_mem mem
    simp only [JsonValue.arr.sizeOf_spec]
    omega
  · rename_i mem
    have := List.sizeOf_lt_of_mem mem
    have : sizeOf m.2 < sizeOf m := by
      cases m
      simp only [Prod.mk.sizeOf_spec]
      omega
    simp only [JsonValue.obj.sizeOf_spec]
    omega

/-- PROV-001: an encoded value is read back whatever follows it. -/
theorem enc_append_inj {v w : JsonValue} {restV restW : Bytes} (wfV : v.wf = true)
    (wfW : w.wf = true) (same : enc v ++ restV = enc w ++ restW) :
    canon v = canon w ∧ restV = restW :=
  readsBack v w restV restW wfV wfW same

/-- The encoding does not see the order of object members. -/
theorem enc_canon : ∀ v : JsonValue, enc (canon v) = enc v
  | .null => by simp [canon]
  | .bool b => by simp [canon]
  | .num text => by simp [canon]
  | .str text => by simp [canon]
  | .arr items => by
    have each : ∀ x ∈ items, enc (canon x) = enc x := fun x _ => enc_canon x
    simp only [canon, enc, canonItems_eq, encItems_eq, List.length_map, List.map_map]
    rw [List.map_congr_left (f := enc ∘ canon) (g := enc) each]
  | .obj members => by
    have each : ∀ m ∈ members, enc (canon m.2) = enc m.2 := fun m _ => enc_canon m.2
    have values : (members.map fun m => (m.1, enc (canon m.2))) =
        members.map fun m => (m.1, enc m.2) :=
      List.map_congr_left fun m mem => by rw [each m mem]
    have sorted : sortMembers (encMembers (sortMembers (canonMembers members))) =
        sortMembers (encMembers members) := by
      rw [encMembers_eq, sortMembers_map, sortMembers_idem, ← sortMembers_map, canonMembers_eq,
        List.map_map, encMembers_eq]
      exact congrArg sortMembers values
    simp only [canon, enc]
    rw [sorted, (sortMembers_perm _).length_eq, canonMembers_eq, List.length_map]
termination_by v => sizeOf v
decreasing_by
  · rename_i mem
    have := List.sizeOf_lt_of_mem mem
    simp only [JsonValue.arr.sizeOf_spec]
    omega
  · rename_i mem
    have := List.sizeOf_lt_of_mem mem
    have : sizeOf m.2 < sizeOf m := by
      cases m
      simp only [Prod.mk.sizeOf_spec]
      omega
    simp only [JsonValue.obj.sizeOf_spec]
    omega

end McpExec.Proofs
