import McpExec.Model.Fingerprint

/-! `DefinitionFingerprint::compute` over texts that are already masked. Which parts of a text are
credentials is `Model/Masking.lean`, compared with `masking.rs` by the differential test only. -/

namespace McpExec.Model

/-- One element of a masked text. -/
inductive Piece where
  | kept (text : Bytes)
  | marker
  deriving DecidableEq, Repr

/-- A server definition after masking. Environment names are those of a map, so they are unique;
header values never enter. -/
inductive Definition where
  | stdio (command : Bytes) (args : List (List Piece)) (env : List (Bytes × List Piece))
    (cwd : Option Bytes)
  | http (url : List Piece) (headers : List Bytes)
  | sse (url : List Piece) (headers : List Bytes)
  deriving DecidableEq, Repr

/-- Environment entries are ordered by name. -/
def envLe (a b : Bytes × List Piece) : Bool :=
  bytesLe a.1 b.1

/-- Header names, ASCII-lowercased and sorted; duplicates stay. -/
def lowerNames (headers : List Bytes) : List Bytes :=
  sortBytes (headers.map fun name => name.map asciiLower)

/-- Exactly what a definition fingerprint depends on: the definition with its maps in one order. -/
def definitionProjection : Definition → Definition
  | .stdio command args env cwd => .stdio command args (sortBy envLe env) cwd
  | .http url headers => .http url (lowerNames headers)
  | .sse url headers => .sse url (lowerNames headers)

/-- A tag, then the framed text of a kept piece. -/
def encPiece : Piece → Bytes
  | .kept text => 0 :: frame text
  | .marker => [1]

/-- A count, then each piece. -/
def encPieces (pieces : List Piece) : Bytes :=
  be64 pieces.length ++ (pieces.map encPiece).flatten

/-- One environment entry. -/
def encEntry (entry : Bytes × List Piece) : Bytes :=
  frame entry.1 ++ encPieces entry.2

/-- The preimage of a projection. -/
def encDefinition : Definition → Bytes
  | .stdio command args env cwd =>
    frame (lit "mcp-execution:definition-fingerprint:v1") ++ frame (lit "stdio") ++
      frame command ++ (match cwd with | some path => 1 :: frame path | none => [0]) ++
      be64 args.length ++ (args.map encPieces).flatten ++ be64 env.length ++
      (env.map encEntry).flatten
  | .http url names =>
    frame (lit "mcp-execution:definition-fingerprint:v1") ++ frame (lit "http") ++
      encPieces url ++ encNames names
  | .sse url names =>
    frame (lit "mcp-execution:definition-fingerprint:v1") ++ frame (lit "sse") ++
      encPieces url ++ encNames names

/-- The bytes `DefinitionFingerprint::compute` hashes. -/
def definitionPreimage (t : Definition) : Bytes :=
  encDefinition (definitionProjection t)

/-- `DefinitionFingerprint::compute`, before hex encoding. -/
def definitionFingerprint (H : Bytes → Bytes) (t : Definition) : Bytes :=
  H (definitionPreimage t)

/-- The lengths of a masked text a Rust value has. -/
def piecesFit (pieces : List Piece) : Bool :=
  decide (Fits pieces.length) &&
    pieces.all fun
      | .kept text => decide (Fits text.length)
      | .marker => true

/-- The lengths a Rust value of this type has. -/
def Definition.wf : Definition → Bool
  | .stdio command args env cwd =>
    decide (Fits command.length) && decide (Fits args.length) && args.all piecesFit &&
      decide (Fits env.length) && env.all (fun e => decide (Fits e.1.length) && piecesFit e.2) &&
      (match cwd with | some p => decide (Fits p.length) | none => true)
  | .http url headers =>
    piecesFit url && decide (Fits headers.length) && headers.all (fun h => decide (Fits h.length))
  | .sse url headers =>
    piecesFit url && decide (Fits headers.length) && headers.all (fun h => decide (Fits h.length))

end McpExec.Model
