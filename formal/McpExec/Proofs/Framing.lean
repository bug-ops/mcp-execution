import McpExec.Proofs.Encoding

/-! The preimages of a tool entry, of the tool aggregate and of a transport projection are read
back in one way only. -/

namespace McpExec.Proofs

open McpExec.Model McpExec.Spec

/-! Tool entries. -/

private theorem hintByte_inj {a b : Hint} (same : a.byte = b.byte) : a = b := by
  cases a <;> cases b <;> first | rfl | exact absurd same (by decide)

private theorem encAnnotations_inj {a b : Option Annotations}
    (same : encAnnotations a = encAnnotations b) :
    a.map Annotations.hints = b.map Annotations.hints := by
  cases a with
  | none => cases b <;> simp [encAnnotations] at same ⊢
  | some a =>
    cases b with
    | none => simp [encAnnotations] at same
    | some b =>
      obtain ⟨_, ⟨r, d, i, o⟩⟩ := a
      obtain ⟨_, ⟨r', d', i', o'⟩⟩ := b
      simp only [encAnnotations, List.cons.injEq, and_true, true_and] at same
      obtain ⟨hr, hd, hi, ho⟩ := same
      simp [hintByte_inj hr, hintByte_inj hd, hintByte_inj hi, hintByte_inj ho]

private def encOutput : Option JsonValue → Bytes
  | some v => 1 :: enc v
  | none => [0]

private def OutputWf : Option JsonValue → Prop
  | some v => v.wf = true
  | none => True

private theorem encOutput_append_inj {a b : Option JsonValue} {r s : Bytes} (wfA : OutputWf a)
    (wfB : OutputWf b) (same : encOutput a ++ r = encOutput b ++ s) :
    a.map canon = b.map canon ∧ r = s := by
  cases a with
  | none =>
    cases b with
    | none => exact ⟨rfl, by simpa [encOutput] using same⟩
    | some w => simp [encOutput] at same
  | some v =>
    cases b with
    | none => simp [encOutput] at same
    | some w =>
      simp only [encOutput, List.cons_append, List.cons.injEq, true_and] at same
      obtain ⟨equal, rest⟩ := enc_append_inj wfA wfB same
      exact ⟨by simp [equal], rest⟩

private theorem entryPreimage_eq_encOutput (t : Tool) :
    entryPreimage t = frame (lit "mcp-execution:tool-entry:v2") ++ frame t.name ++
      frame t.description ++ enc t.input ++ encOutput t.output ++
      encAnnotations t.annotations := by
  obtain ⟨_, _, _, output, _⟩ := t
  cases output <;> simp [entryPreimage, encOutput]

/-- Equal entry preimages come from equal projections. -/
theorem proj_of_entryPreimage_eq {x y : Tool} (wfX : x.wf = true) (wfY : y.wf = true)
    (same : entryPreimage x = entryPreimage y) : x.proj = y.proj := by
  simp only [Tool.wf, Bool.and_eq_true, decide_eq_true_eq] at wfX wfY
  obtain ⟨⟨⟨nameX, descX⟩, inputX⟩, outputX⟩ := wfX
  obtain ⟨⟨⟨nameY, descY⟩, inputY⟩, outputY⟩ := wfY
  rw [entryPreimage_eq_encOutput, entryPreimage_eq_encOutput] at same
  simp only [List.append_assoc] at same
  have same := List.append_cancel_left same
  obtain ⟨name, same⟩ := frame_append_inj nameX nameY same
  obtain ⟨desc, same⟩ := frame_append_inj descX descY same
  obtain ⟨input, same⟩ := enc_append_inj inputX inputY same
  have wfOut : ∀ t : Tool, (match t.output with | some s => s.wf | none => true) = true →
      OutputWf t.output := by
    rintro ⟨_, _, _, output, _⟩ wf
    cases output
    · trivial
    · exact wf
  obtain ⟨output, same⟩ := encOutput_append_inj (wfOut x outputX) (wfOut y outputY) same
  have hints := encAnnotations_inj same
  simp [Tool.proj, name, desc, input, output, hints]

/-- The entry preimage as a function of the projection alone. -/
def projPreimageOf (p : ToolProj) : Bytes :=
  frame (lit "mcp-execution:tool-entry:v2") ++ frame p.name ++ frame p.description ++ enc p.input ++
    (match p.output with | some s => 1 :: enc s | none => [0]) ++
    (match p.hints with
      | none => [0]
      | some h =>
        [1, h.readOnly.byte, h.destructive.byte, h.idempotent.byte, h.openWorld.byte])

/-- The entry preimage depends on the projection only. -/
theorem entryPreimage_eq_of_proj : ∀ t : Tool, entryPreimage t = projPreimageOf t.proj := by
  intro ⟨name, description, input, output, annotations⟩
  cases output <;> cases annotations <;>
    simp [entryPreimage, projPreimageOf, Tool.proj, encAnnotations, enc_canon]

/-! The aggregate. -/

private theorem digestChunks {a b : List Bytes} (widthA : ∀ x ∈ a, x.length = 32)
    (widthB : ∀ x ∈ b, x.length = 32) (count : a.length = b.length) (same : a.flatten = b.flatten) :
    a = b := by
  have read := flatten_map_inj (α := {x : Bytes // x.length = 32}) Subtype.val Subtype.val
    (a.attachWith _ widthA) (b.attachWith _ widthB) [] []
    (fun x _ y _ r s h => List.append_inj h (by rw [x.property, y.property]))
    (by simpa using count) (by simpa using same)
  simpa using read.1

/-- The aggregate preimage determines the digests up to order. -/
theorem perm_of_digestPreimage_eq {a b : List Bytes} (widthA : ∀ x ∈ a, x.length = 32)
    (widthB : ∀ x ∈ b, x.length = 32) (fitsA : Fits a.length) (fitsB : Fits b.length)
    (same : digestPreimage a = digestPreimage b) : a.Perm b := by
  simp only [digestPreimage, List.append_assoc] at same
  obtain ⟨count, chunks⟩ := be64_append_inj fitsA fitsB (List.append_cancel_left same)
  have sortedA : (sortBytes a).Perm a := sortBy_perm _ a
  have sortedB : (sortBytes b).Perm b := sortBy_perm _ b
  have equal := digestChunks (fun x h => widthA x (sortedA.mem_iff.mp h))
    (fun x h => widthB x (sortedB.mem_iff.mp h))
    (by rw [sortedA.length_eq, sortedB.length_eq, count]) chunks
  exact sortedA.symm.trans (equal ▸ sortedB)

/-! Transport projections. -/

/-- Every count and length the framing of names writes fits `u64`. -/
def NamesFit (names : List Bytes) : Prop :=
  Fits names.length ∧ ∀ n ∈ names, Fits n.length

/-- Every count and length the framing of a URL writes fits `u64`. -/
def UrlFits : Option UrlProj → Prop
  | none => True
  | some u =>
    Fits u.canonical.length ∧ Fits u.query.length ∧ ∀ name, some name ∈ u.query → Fits name.length

/-- Every count and length the framing of a projection writes fits `u64`. -/
def ProjectionFits : Projection → Prop
  | .stdio command cwd argCount envNames =>
    Fits command.length ∧ (∀ p, cwd = some p → Fits p.length) ∧ Fits argCount ∧ NamesFit envNames
  | .http url names => UrlFits url ∧ NamesFit names
  | .sse url names => UrlFits url ∧ NamesFit names

private theorem encNames_append_inj {a b : List Bytes} {r s : Bytes} (fitsA : NamesFit a)
    (fitsB : NamesFit b) (same : encNames a ++ r = encNames b ++ s) : a = b ∧ r = s := by
  simp only [encNames, List.append_assoc] at same
  obtain ⟨count, rest⟩ := be64_append_inj fitsA.1 fitsB.1 same
  have read := flatten_map_inj frame id a b r s
    (fun x hx y hy _ _ h => frame_append_inj (fitsA.2 x hx) (fitsB.2 y hy) h) count rest
  simpa using read

private theorem encParam_append_inj {a b : Option Bytes} {r s : Bytes}
    (fitsA : ∀ n, a = some n → Fits n.length) (fitsB : ∀ n, b = some n → Fits n.length)
    (same : encParam a ++ r = encParam b ++ s) : a = b ∧ r = s := by
  cases a with
  | none =>
    cases b with
    | none => exact ⟨rfl, by simpa [encParam] using same⟩
    | some y => simp [encParam] at same
  | some x =>
    cases b with
    | none => simp [encParam] at same
    | some y =>
      simp only [encParam, List.cons_append, List.cons.injEq, true_and] at same
      obtain ⟨equal, rest⟩ := frame_append_inj (fitsA x rfl) (fitsB y rfl) same
      exact ⟨by rw [equal], rest⟩

private theorem encUrl_append_inj {a b : Option UrlProj} {r s : Bytes} (fitsA : UrlFits a)
    (fitsB : UrlFits b) (same : encUrl a ++ r = encUrl b ++ s) : a = b ∧ r = s := by
  cases a with
  | none =>
    cases b with
    | none => exact ⟨rfl, by simpa [encUrl] using same⟩
    | some y => simp [encUrl] at same
  | some x =>
    cases b with
    | none => simp [encUrl] at same
    | some y =>
      obtain ⟨canonical, query, userinfo⟩ := x
      obtain ⟨canonical', query', userinfo'⟩ := y
      simp only [encUrl, List.cons_append, List.append_assoc, List.cons.injEq, true_and] at same
      obtain ⟨equal, same⟩ := frame_append_inj fitsA.1 fitsB.1 same
      obtain ⟨count, same⟩ := be64_append_inj fitsA.2.1 fitsB.2.1 same
      obtain ⟨names, same⟩ := flatten_map_inj encParam id query query' _ _
        (fun p hp q hq _ _ h => encParam_append_inj
          (fun n eq => fitsA.2.2 n (eq ▸ hp)) (fun n eq => fitsB.2.2 n (eq ▸ hq)) h)
        count same
      simp only [List.map_id] at names
      simp only [List.nil_append, List.cons.injEq] at same
      have flag : userinfo = userinfo' := by
        have byte := same.1
        cases userinfo <;> cases userinfo' <;> simp at byte <;> rfl
      simp only at equal names
      exact ⟨by rw [equal, names, flag], same.2⟩

private theorem kind_fits :
    Fits (lit "stdio").length ∧ Fits (lit "http").length ∧ Fits (lit "sse").length := by
  decide +kernel

private theorem kinds_differ :
    lit "stdio" ≠ lit "http" ∧ lit "stdio" ≠ lit "sse" ∧ lit "http" ≠ lit "sse" := by
  decide +kernel

private def encCwd : Option Bytes → Bytes
  | some path => 1 :: frame path
  | none => [0]

private theorem encCwd_append_inj {a b : Option Bytes} {r s : Bytes}
    (fitsA : ∀ p, a = some p → Fits p.length) (fitsB : ∀ p, b = some p → Fits p.length)
    (same : encCwd a ++ r = encCwd b ++ s) : a = b ∧ r = s := by
  cases a with
  | none =>
    cases b with
    | none => exact ⟨rfl, by simpa [encCwd] using same⟩
    | some y => simp [encCwd] at same
  | some x =>
    cases b with
    | none => simp [encCwd] at same
    | some y =>
      simp only [encCwd, List.cons_append, List.cons.injEq, true_and] at same
      obtain ⟨equal, rest⟩ := frame_append_inj (fitsA x rfl) (fitsB y rfl) same
      exact ⟨by rw [equal], rest⟩

private theorem encProjection_stdio (command : Bytes) (cwd : Option Bytes) (argCount : Nat)
    (envNames : List Bytes) :
    encProjection (.stdio command cwd argCount envNames) =
      frame (lit "mcp-execution:config-fingerprint:v1") ++ (frame (lit "stdio") ++ (frame command ++
        (encCwd cwd ++ (be64 argCount ++ encNames envNames)))) := by
  cases cwd <;> simp [encProjection, encCwd]

/-- A projection is read back from its preimage in one way. -/
theorem encProjection_inj {p q : Projection} (fitsP : ProjectionFits p)
    (fitsQ : ProjectionFits q) (same : encProjection p = encProjection q) : p = q := by
  have stdio := kind_fits.1
  have http := kind_fits.2.1
  have sse := kind_fits.2.2
  cases p <;> cases q <;> (try simp only [encProjection_stdio] at same) <;>
    (try simp only [encProjection, List.append_assoc] at same) <;>
    replace same := List.append_cancel_left same
  case stdio.stdio command cwd argCount envNames command' cwd' argCount' envNames' =>
    obtain ⟨commandFits, cwdFits, countFits, namesFit⟩ := fitsP
    obtain ⟨commandFits', cwdFits', countFits', namesFit'⟩ := fitsQ
    replace same := List.append_cancel_left same
    obtain ⟨hcommand, same⟩ := frame_append_inj commandFits commandFits' same
    obtain ⟨hcwd, same⟩ := encCwd_append_inj cwdFits cwdFits' same
    obtain ⟨hcount, same⟩ := be64_append_inj countFits countFits' same
    have names := (encNames_append_inj (r := []) (s := []) namesFit namesFit'
      (by simpa using same)).1
    rw [hcommand, hcwd, hcount, names]
  case http.http url names url' names' =>
    replace same := List.append_cancel_left same
    obtain ⟨hurl, same⟩ := encUrl_append_inj fitsP.1 fitsQ.1 same
    have hnames := (encNames_append_inj (r := []) (s := []) fitsP.2 fitsQ.2
      (by simpa using same)).1
    rw [hurl, hnames]
  case sse.sse url names url' names' =>
    replace same := List.append_cancel_left same
    obtain ⟨hurl, same⟩ := encUrl_append_inj fitsP.1 fitsQ.1 same
    have hnames := (encNames_append_inj (r := []) (s := []) fitsP.2 fitsQ.2
      (by simpa using same)).1
    rw [hurl, hnames]
  case stdio.http => exact absurd (frame_append_inj stdio http same).1 kinds_differ.1
  case stdio.sse => exact absurd (frame_append_inj stdio sse same).1 kinds_differ.2.1
  case http.stdio => exact absurd (frame_append_inj http stdio same).1 kinds_differ.1.symm
  case http.sse => exact absurd (frame_append_inj http sse same).1 kinds_differ.2.2
  case sse.stdio => exact absurd (frame_append_inj sse stdio same).1 kinds_differ.2.1.symm
  case sse.http => exact absurd (frame_append_inj sse http same).1 kinds_differ.2.2.symm

end McpExec.Proofs
