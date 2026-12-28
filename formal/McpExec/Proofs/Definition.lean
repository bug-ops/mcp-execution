import McpExec.Proofs.Framing
import McpExec.Proofs.Sort
import McpExec.Spec.Definition

/-! Proofs of PROV-003: a masked definition is read back from its preimage in one way. -/

namespace McpExec.Proofs

open McpExec.Model McpExec.Spec

private theorem encPiece_append_inj {a b : Piece} {r s : Bytes}
    (fitsA : ∀ t, a = .kept t → Fits t.length) (fitsB : ∀ t, b = .kept t → Fits t.length)
    (same : encPiece a ++ r = encPiece b ++ s) : a = b ∧ r = s := by
  cases a with
  | marker =>
    cases b with
    | marker => exact ⟨rfl, by simpa [encPiece] using same⟩
    | kept y => simp [encPiece] at same
  | kept x =>
    cases b with
    | marker => simp [encPiece] at same
    | kept y =>
      simp only [encPiece, List.cons_append, List.cons.injEq, true_and] at same
      obtain ⟨equal, rest⟩ := frame_append_inj (fitsA x rfl) (fitsB y rfl) same
      exact ⟨by rw [equal], rest⟩

private theorem piecesFit_iff {pieces : List Piece} :
    piecesFit pieces = true ↔
      Fits pieces.length ∧ ∀ text, Piece.kept text ∈ pieces → Fits text.length := by
  simp only [piecesFit, Bool.and_eq_true, decide_eq_true_eq, List.all_eq_true]
  constructor
  · exact fun h => ⟨h.1, fun text mem => by simpa using h.2 _ mem⟩
  · refine fun h => ⟨h.1, fun p mem => ?_⟩
    cases p with
    | kept text => simpa using h.2 text mem
    | marker => rfl

private theorem encPieces_append_inj {a b : List Piece} {r s : Bytes} (fitsA : piecesFit a = true)
    (fitsB : piecesFit b = true) (same : encPieces a ++ r = encPieces b ++ s) : a = b ∧ r = s := by
  rw [piecesFit_iff] at fitsA fitsB
  simp only [encPieces, List.append_assoc] at same
  obtain ⟨count, rest⟩ := be64_append_inj fitsA.1 fitsB.1 same
  have read := flatten_map_inj encPiece id a b r s
    (fun x hx y hy _ _ h => encPiece_append_inj (fun t eq => fitsA.2 t (eq ▸ hx))
      (fun t eq => fitsB.2 t (eq ▸ hy)) h) count rest
  simpa using read

private theorem encEntry_append_inj {a b : Bytes × List Piece} {r s : Bytes}
    (fitsA : Fits a.1.length ∧ piecesFit a.2 = true)
    (fitsB : Fits b.1.length ∧ piecesFit b.2 = true)
    (same : encEntry a ++ r = encEntry b ++ s) : a = b ∧ r = s := by
  simp only [encEntry, List.append_assoc] at same
  obtain ⟨name, same⟩ := frame_append_inj fitsA.1 fitsB.1 same
  obtain ⟨value, rest⟩ := encPieces_append_inj fitsA.2 fitsB.2 same
  exact ⟨Prod.ext name value, rest⟩

private theorem names_append_inj {a b : List Bytes} {r s : Bytes}
    (countA : Fits a.length) (countB : Fits b.length) (fitsA : ∀ n ∈ a, Fits n.length)
    (fitsB : ∀ n ∈ b, Fits n.length) (same : encNames a ++ r = encNames b ++ s) :
    a = b ∧ r = s := by
  simp only [encNames, List.append_assoc] at same
  obtain ⟨count, rest⟩ := be64_append_inj countA countB same
  have read := flatten_map_inj frame id a b r s
    (fun x hx y hy _ _ h => frame_append_inj (fitsA x hx) (fitsB y hy) h) count rest
  simpa using read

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

private theorem encDefinition_stdio (command : Bytes) (args : List (List Piece))
    (env : List (Bytes × List Piece)) (cwd : Option Bytes) :
    encDefinition (.stdio command args env cwd) =
      frame (lit "mcp-execution:definition-fingerprint:v1") ++ (frame (lit "stdio") ++
        (frame command ++ (encCwd cwd ++ (be64 args.length ++ ((args.map encPieces).flatten ++
          (be64 env.length ++ (env.map encEntry).flatten)))))) := by
  cases cwd <;> simp [encDefinition, encCwd]

private theorem encDefinition_inj {p q : Definition} (wfP : p.wf = true) (wfQ : q.wf = true)
    (same : encDefinition p = encDefinition q) : p = q := by
  have stdio := kind_fits.1
  have http := kind_fits.2.1
  have sse := kind_fits.2.2
  cases p <;> cases q <;> (try simp only [encDefinition_stdio] at same) <;>
    (try simp only [encDefinition, List.append_assoc] at same) <;>
    replace same := List.append_cancel_left same
  case stdio.stdio command args env cwd command' args' env' cwd' =>
    simp only [Definition.wf, Bool.and_eq_true, decide_eq_true_eq, List.all_eq_true] at wfP wfQ
    obtain ⟨⟨⟨⟨⟨commandFits, argCount⟩, argsFit⟩, envCount⟩, envFit⟩, cwdFit⟩ := wfP
    obtain ⟨⟨⟨⟨⟨commandFits', argCount'⟩, argsFit'⟩, envCount'⟩, envFit'⟩, cwdFit'⟩ := wfQ
    replace same := List.append_cancel_left same
    obtain ⟨hcommand, same⟩ := frame_append_inj commandFits commandFits' same
    obtain ⟨hcwd, same⟩ := encCwd_append_inj (fun p eq => by subst eq; simpa using cwdFit)
      (fun p eq => by subst eq; simpa using cwdFit') same
    obtain ⟨hargCount, same⟩ := be64_append_inj argCount argCount' same
    obtain ⟨hargs, same⟩ := flatten_map_inj encPieces id args args' _ _
      (fun x hx y hy _ _ h => encPieces_append_inj (argsFit x hx) (argsFit' y hy) h)
      hargCount same
    obtain ⟨henvCount, same⟩ := be64_append_inj envCount envCount' same
    have henv := (flatten_map_inj encEntry id env env' [] []
      (fun x hx y hy _ _ h => encEntry_append_inj (envFit x hx) (envFit' y hy) h)
      henvCount (by simpa using same)).1
    simp only [List.map_id] at hargs henv
    rw [hcommand, hargs, henv, hcwd]
  case http.http url names url' names' =>
    simp only [Definition.wf, Bool.and_eq_true, decide_eq_true_eq, List.all_eq_true] at wfP wfQ
    replace same := List.append_cancel_left same
    obtain ⟨hurl, same⟩ := encPieces_append_inj wfP.1.1 wfQ.1.1 same
    have hnames := (names_append_inj (r := []) (s := []) wfP.1.2 wfQ.1.2 wfP.2 wfQ.2
      (by simpa using same)).1
    rw [hurl, hnames]
  case sse.sse url names url' names' =>
    simp only [Definition.wf, Bool.and_eq_true, decide_eq_true_eq, List.all_eq_true] at wfP wfQ
    replace same := List.append_cancel_left same
    obtain ⟨hurl, same⟩ := encPieces_append_inj wfP.1.1 wfQ.1.1 same
    have hnames := (names_append_inj (r := []) (s := []) wfP.1.2 wfQ.1.2 wfP.2 wfQ.2
      (by simpa using same)).1
    rw [hurl, hnames]
  case stdio.http => exact absurd (frame_append_inj stdio http same).1 kinds_differ.1
  case stdio.sse => exact absurd (frame_append_inj stdio sse same).1 kinds_differ.2.1
  case http.stdio => exact absurd (frame_append_inj http stdio same).1 kinds_differ.1.symm
  case http.sse => exact absurd (frame_append_inj http sse same).1 kinds_differ.2.2
  case sse.stdio => exact absurd (frame_append_inj sse stdio same).1 kinds_differ.2.1.symm
  case sse.http => exact absurd (frame_append_inj sse http same).1 kinds_differ.2.2.symm

/-- Sorting the maps keeps every length. -/
private theorem wf_projection {t : Definition} (wf : t.wf = true) :
    (definitionProjection t).wf = true := by
  have names : ∀ headers : List Bytes, Fits headers.length → (∀ h ∈ headers, Fits h.length) →
      Fits (lowerNames headers).length ∧ ∀ h ∈ lowerNames headers, Fits h.length := by
    intro headers count each
    have perm : (lowerNames headers).Perm (headers.map fun n => n.map asciiLower) :=
      sortBy_perm _ _
    refine ⟨by rw [perm.length_eq, List.length_map]; exact count, fun h mem => ?_⟩
    obtain ⟨original, inHeaders, rfl⟩ := List.mem_map.mp (perm.mem_iff.mp mem)
    rw [List.length_map]
    exact each _ inHeaders
  cases t with
  | stdio command args env cwd =>
    simp only [definitionProjection, Definition.wf, Bool.and_eq_true, decide_eq_true_eq,
      List.all_eq_true] at wf ⊢
    have perm : (sortBy envLe env).Perm env := sortBy_perm _ _
    obtain ⟨⟨⟨⟨⟨commandFits, argCount⟩, argsFit⟩, envCount⟩, envFit⟩, cwdFit⟩ := wf
    exact ⟨⟨⟨⟨⟨commandFits, argCount⟩, argsFit⟩, by rw [perm.length_eq]; exact envCount⟩,
      fun e mem => envFit e (perm.mem_iff.mp mem)⟩, cwdFit⟩
  | http url headers =>
    simp only [definitionProjection, Definition.wf, Bool.and_eq_true, decide_eq_true_eq,
      List.all_eq_true] at wf ⊢
    have kept := names headers wf.1.2 wf.2
    exact ⟨⟨wf.1.1, kept.1⟩, kept.2⟩
  | sse url headers =>
    simp only [definitionProjection, Definition.wf, Bool.and_eq_true, decide_eq_true_eq,
      List.all_eq_true] at wf ⊢
    have kept := names headers wf.1.2 wf.2
    exact ⟨⟨wf.1.1, kept.1⟩, kept.2⟩

/-- PROV-003: preimages are equal exactly when projections are. -/
theorem definitionPreimageExact : McpExec.Spec.definitionPreimageExact := by
  intro t u wfT wfU
  constructor
  · exact encDefinition_inj (wf_projection wfT) (wf_projection wfU)
  · intro same
    unfold definitionPreimage
    rw [same]

/-- PROV-003: so are fingerprints, without a collision. -/
theorem definitionExact : McpExec.Spec.definitionExact := by
  intro H t u wfT wfU free
  rw [← definitionPreimageExact t u wfT wfU]
  constructor
  · exact free _ List.mem_cons_self _ (List.mem_cons_of_mem _ List.mem_cons_self)
  · intro same
    unfold definitionFingerprint
    rw [same]

private theorem eq_of_nodup_names {entries : List (Bytes × List Piece)}
    (unique : (entries.map Prod.fst).Nodup) {x y : Bytes × List Piece} (inX : x ∈ entries)
    (inY : y ∈ entries) (same : x.1 = y.1) : x = y := by
  induction entries with
  | nil => cases inX
  | cons head tail ih =>
    rw [List.map_cons, List.nodup_cons] at unique
    rcases List.mem_cons.mp inX with rfl | laterX <;> rcases List.mem_cons.mp inY with rfl | laterY
    · rfl
    · exact absurd (List.mem_map.mpr ⟨y, laterY, same.symm⟩) unique.1
    · exact absurd (List.mem_map.mpr ⟨x, laterX, same⟩) unique.1
    · exact ih unique.2 laterX laterY

/-- With unique names, sorting by name forgets exactly the order. -/
private theorem sortEnv_eq_iff {env env' : List (Bytes × List Piece)}
    (unique : (env.map Prod.fst).Nodup) :
    sortBy envLe env = sortBy envLe env' ↔ env.Perm env' := by
  have sorted := sortBy_sorted envLe (fun a b => bytesLe_total a.1 b.1)
    (fun a b c => bytesLe_trans a.1 b.1 c.1)
  constructor
  · intro same
    exact (sortBy_perm envLe env).symm.trans (same ▸ sortBy_perm envLe env')
  · intro perm
    refine List.Perm.eq_of_pairwise (le := fun a b => envLe a b = true)
      (fun x y inX inY xy yx => ?_) (sorted env) (sorted env')
      ((sortBy_perm _ env).trans (perm.trans (sortBy_perm _ env').symm))
    exact eq_of_nodup_names unique ((sortBy_perm _ env).mem_iff.mp inX)
      (perm.mem_iff.mpr ((sortBy_perm _ env').mem_iff.mp inY)) (bytesLe_antisymm _ _ xy yx)

/-- PROV-003: what a stdio fingerprint tells apart. -/
theorem definitionStdioExact : McpExec.Spec.definitionStdioExact := by
  intro command command' args args' env env' cwd cwd' wf wf' unique _
  rw [definitionPreimageExact _ _ wf wf']
  simp only [definitionProjection, Definition.stdio.injEq, sortEnv_eq_iff unique]
  constructor
  · rintro ⟨c, a, e, w⟩
    exact ⟨c, a, w, e⟩
  · rintro ⟨c, a, w, e⟩
    exact ⟨c, a, e, w⟩

private theorem lowerNames_eq_iff (a b : List Bytes) :
    lowerNames a = lowerNames b ↔
      (a.map fun n => n.map asciiLower).Perm (b.map fun n => n.map asciiLower) := by
  constructor
  · intro same
    have first : (lowerNames a).Perm (a.map fun n => n.map asciiLower) := sortBy_perm _ _
    have second : (lowerNames b).Perm (b.map fun n => n.map asciiLower) := sortBy_perm _ _
    exact first.symm.trans (same ▸ second)
  · exact sortBytes_perm

/-- PROV-003: what an `http` or `sse` fingerprint tells apart. -/
theorem definitionUrlExact : McpExec.Spec.definitionUrlExact := by
  intro url url' headers headers' wf wf'
  refine ⟨?_, ?_⟩
  · rw [definitionPreimageExact _ _ wf wf']
    simp only [definitionProjection, Definition.http.injEq, lowerNames_eq_iff]
  · rw [definitionPreimageExact (.sse url headers) (.sse url' headers') wf wf']
    simp only [definitionProjection, Definition.sse.injEq, lowerNames_eq_iff]

end McpExec.Proofs
