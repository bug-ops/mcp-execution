import McpExec.Model.Definition
import McpExec.Model.ToolDigest

/-! Statements PROV-003: what equal definition fingerprints say about two masked definitions. -/

namespace McpExec.Spec

open McpExec.Model

/-- PROV-003: two preimages are equal exactly when the projections are. -/
def definitionPreimageExact : Prop :=
  ∀ t u : Definition, t.wf = true → u.wf = true →
    (definitionPreimage t = definitionPreimage u ↔
      definitionProjection t = definitionProjection u)

/-- PROV-003: without a collision between the two preimages, two fingerprints are equal exactly
when the projections are. -/
def definitionExact : Prop :=
  ∀ (H : Bytes → Bytes) (t u : Definition), t.wf = true → u.wf = true →
    CollisionFree H [definitionPreimage t, definitionPreimage u] →
    (definitionFingerprint H t = definitionFingerprint H u ↔
      definitionProjection t = definitionProjection u)

/-- PROV-003: two stdio definitions are alike exactly when command, masked arguments and working
directory are equal and the masked environment holds the same entries, in any order. -/
def definitionStdioExact : Prop :=
  ∀ (command command' : Bytes) (args args' : List (List Piece))
    (env env' : List (Bytes × List Piece)) (cwd cwd' : Option Bytes),
    (Definition.stdio command args env cwd).wf = true →
    (Definition.stdio command' args' env' cwd').wf = true →
    (env.map Prod.fst).Nodup → (env'.map Prod.fst).Nodup →
    (definitionPreimage (.stdio command args env cwd) =
        definitionPreimage (.stdio command' args' env' cwd') ↔
      command = command' ∧ args = args' ∧ cwd = cwd' ∧ env.Perm env')

/-- PROV-003: two `http` or two `sse` definitions are alike exactly when the masked URL is equal and
the header names are the same ignoring ASCII case and order. -/
def definitionUrlExact : Prop :=
  ∀ (url url' : List Piece) (headers headers' : List Bytes),
    (Definition.http url headers).wf = true → (Definition.http url' headers').wf = true →
    (definitionPreimage (.http url headers) = definitionPreimage (.http url' headers') ↔
      url = url' ∧
        (headers.map fun n => n.map asciiLower).Perm (headers'.map fun n => n.map asciiLower)) ∧
    (definitionPreimage (.sse url headers) = definitionPreimage (.sse url' headers') ↔
      url = url' ∧
        (headers.map fun n => n.map asciiLower).Perm (headers'.map fun n => n.map asciiLower))

/-- PROV-003 is not vacuous: two well formed definitions with unique environment names and
different preimages, and a hash that separates them. -/
theorem definition_witness :
    let t := Definition.stdio [97] [[.marker]] [([65], [.kept [49]]), ([66], [.marker])] none
    let u := Definition.stdio [97] [[.kept [42]]] [] (some [47])
    t.wf = true ∧ u.wf = true ∧ (Definition.http [.marker] [[65]]).wf = true ∧
      ([([65], [Piece.kept [49]]), ([66], [.marker])].map Prod.fst).Nodup ∧
      definitionPreimage t ≠ definitionPreimage u ∧
      ∃ H : Bytes → Bytes, CollisionFree H [definitionPreimage t, definitionPreimage u] := by
  intro t u
  refine ⟨by decide +kernel, by decide +kernel, by decide +kernel, by decide, by decide +kernel,
    id, fun _ _ _ _ same => same⟩

end McpExec.Spec
