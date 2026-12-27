import McpExec.Model.Json

/-! `hash_tool_entry` and `ToolDigest::compute`, with SHA-256 as the parameter `H`. -/

namespace McpExec.Model

/-- `Hint`. -/
inductive Hint where
  | notStated
  | statedFalse
  | statedTrue
  deriving DecidableEq, Repr, Inhabited

/-- The hashed byte of a hint. -/
def Hint.byte : Hint → UInt8
  | .notStated => 0
  | .statedFalse => 1
  | .statedTrue => 2

/-- The four hashed hints of `ToolAnnotations`. -/
structure Hints where
  readOnly : Hint
  destructive : Hint
  idempotent : Hint
  openWorld : Hint
  deriving DecidableEq, Repr

/-- `ToolAnnotations`; the title is never hashed. -/
structure Annotations where
  title : Option Bytes
  hints : Hints

/-- `ToolDigestEntry`. -/
structure Tool where
  name : Bytes
  description : Bytes
  input : JsonValue
  output : Option JsonValue
  annotations : Option Annotations

/-- What a digest says about a tool: everything but the annotation title and member order. -/
structure ToolProj where
  name : Bytes
  description : Bytes
  input : JsonValue
  output : Option JsonValue
  hints : Option Hints

/-- The projection of a tool. -/
def Tool.proj (t : Tool) : ToolProj :=
  ⟨t.name, t.description, canon t.input, t.output.map canon, t.annotations.map Annotations.hints⟩

/-- The lengths a Rust value of this type has. -/
def Tool.wf (t : Tool) : Bool :=
  decide (Fits t.name.length) && decide (Fits t.description.length) && t.input.wf &&
    (match t.output with | some s => s.wf | none => true)

/-- `push_annotations`. -/
def encAnnotations : Option Annotations → Bytes
  | none => [0]
  | some a =>
    [1, a.hints.readOnly.byte, a.hints.destructive.byte, a.hints.idempotent.byte,
      a.hints.openWorld.byte]

/-- The preimage of one tool entry. -/
def entryPreimage (t : Tool) : Bytes :=
  frame (lit "mcp-execution:tool-entry:v2") ++ frame t.name ++ frame t.description ++ enc t.input ++
    (match t.output with | some s => 1 :: enc s | none => [0]) ++ encAnnotations t.annotations

/-- The aggregate preimage over the entry digests. -/
def digestPreimage (digests : List Bytes) : Bytes :=
  frame (lit "mcp-execution:tool-digest:v1") ++ be64 digests.length ++ (sortBytes digests).flatten

/-- `ToolDigest::compute`, before hex encoding. -/
def toolDigest (H : Bytes → Bytes) (tools : List Tool) : Bytes :=
  H (digestPreimage (tools.map fun t => H (entryPreimage t)))

/-- Every preimage `toolDigest` hashes. -/
def hashedBy (H : Bytes → Bytes) (tools : List Tool) : List Bytes :=
  digestPreimage (tools.map fun t => H (entryPreimage t)) :: tools.map entryPreimage

/-- No two of the preimages in `S` share a hash. -/
def CollisionFree (H : Bytes → Bytes) (S : List Bytes) : Prop :=
  ∀ a ∈ S, ∀ b ∈ S, H a = H b → a = b

end McpExec.Model
