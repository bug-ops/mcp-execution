import McpExec.Model.Path

/-! Facts about `Path::components` that the walk and the callers' pre-checks share. -/

namespace McpExec.Proofs

open McpExec.Model

/-- No piece of a split holds the separator. -/
theorem splitOn_not_mem (sep : UInt8) (b : Bytes) : ∀ piece ∈ splitOn sep b, sep ∉ piece := by
  induction b with
  | nil => simp [splitOn]
  | cons c rest ih =>
    unfold splitOn
    split
    · simp
    · rename_i piece pieces split
      rw [split] at ih
      simp only [List.forall_mem_cons] at ih
      split
      · simp only [List.forall_mem_cons]
        exact ⟨List.not_mem_nil, ih⟩
      · rename_i other
        intro found mem
        rcases List.mem_cons.mp mem with rfl | later
        · intro inPiece
          rcases List.mem_cons.mp inPiece with same | deeper
          · exact other (by simp [same])
          · exact ih.1 deeper
        · exact ih.2 found later

/-- A string without the separator is its only piece. -/
theorem splitOn_whole (sep : UInt8) (b : Bytes) (absent : sep ∉ b) : splitOn sep b = [b] := by
  induction b with
  | nil => rfl
  | cons c rest ih =>
    simp only [List.mem_cons, not_or] at absent
    have other : (c == sep) = false := by
      simpa using fun same => absent.1 same.symm
    rw [splitOn, ih absent.2]
    simp [other]

private theorem normal_of_pieces {pieces : List Bytes} {name : Name}
    (clean : ∀ piece ∈ pieces, piece ≠ [] ∧ (47 : UInt8) ∉ piece)
    (mem : Component.normal name ∈ pieces.filterMap pieceComponent) : SimpleName name := by
  obtain ⟨piece, inPieces, made⟩ := List.mem_filterMap.mp mem
  unfold pieceComponent at made
  split at made
  · simp at made
  · split at made
    · simp at made
    · rename_i notDot notDots
      simp only [Option.some.injEq, Component.normal.injEq] at made
      subst made
      exact ⟨(clean _ inPieces).1, (clean _ inPieces).2, by simpa using notDot,
        by simpa using notDots⟩

private theorem clean_pieces (raw : Bytes) :
    ∀ piece ∈ (splitOn 47 raw).filter (!·.isEmpty), piece ≠ [] ∧ (47 : UInt8) ∉ piece := by
  intro piece mem
  obtain ⟨inSplit, filled⟩ := List.mem_filter.mp mem
  exact ⟨by simpa using filled, splitOn_not_mem 47 raw piece inSplit⟩

/-- Every `Normal` component is a simple name. -/
theorem simpleName_of_mem_components {raw : Bytes} {name : Name}
    (mem : Component.normal name ∈ components raw) : SimpleName name := by
  have clean := clean_pieces raw
  unfold components at mem
  simp only at mem
  split at mem
  · simp only [List.mem_cons, reduceCtorEq, false_or] at mem
    exact normal_of_pieces clean mem
  · split at mem
    · rename_i rest pieces
      rw [pieces] at clean
      simp only [List.mem_cons, reduceCtorEq, false_or] at mem
      exact normal_of_pieces (fun p h => clean p (List.mem_cons_of_mem _ h)) mem
    · exact normal_of_pieces clean mem

private theorem rootDir_not_mem_pieces (pieces : List Bytes) :
    Component.rootDir ∉ pieces.filterMap pieceComponent := by
  intro mem
  obtain ⟨piece, _, made⟩ := List.mem_filterMap.mp mem
  unfold pieceComponent at made
  split at made
  · simp at made
  · split at made <;> simp at made

/-- A relative path has no root component. -/
theorem rootDir_not_mem_components {raw : Bytes} (relative : isAbsolute raw = false) :
    Component.rootDir ∉ components raw := by
  unfold components
  simp only [relative, Bool.false_eq_true, ite_false]
  split
  · simp only [List.mem_cons, reduceCtorEq, false_or]
    exact rootDir_not_mem_pieces _
  · exact rootDir_not_mem_pieces _

end McpExec.Proofs
