import McpExec.Model.Preimage
import McpExec.Model.Url

/-! `ConfigFingerprint::compute`: a projection of the transport, then its framing. -/

namespace McpExec.Model

/-- `Transport`, without the key-exchange policy and timeouts that are never hashed. Environment
and header entries are those of a map: names are unique. -/
inductive Transport where
  | stdio (command : Bytes) (args : List Bytes) (env : List (Bytes × Bytes)) (cwd : Option Bytes)
  | http (url : Bytes) (headers : List (Bytes × Bytes))
  | sse (url : Bytes) (headers : List (Bytes × Bytes))

/-- The hashed view of a URL that parses. -/
structure UrlProj where
  canonical : Bytes
  query : List (Option Bytes)
  userinfo : Bool
  deriving DecidableEq, Repr

/-- Exactly what a fingerprint depends on. -/
inductive Projection where
  | stdio (command : Bytes) (cwd : Option Bytes) (argCount : Nat) (envNames : List Bytes)
  | http (url : Option UrlProj) (headerNames : List Bytes)
  | sse (url : Option UrlProj) (headerNames : List Bytes)
  deriving DecidableEq, Repr

/-- The URL part; `none` stands for every URL `split_url` rejects. -/
def urlProj (url : Bytes) : Option UrlProj :=
  (splitUrl url).map fun p =>
    ⟨p.scheme ++ [58, 47, 47] ++ p.authority ++ p.path,
      match p.query with | some q => queryNames q | none => [],
      p.userinfo⟩

/-- Header names, ASCII-lowercased and sorted; duplicates stay. -/
def headerNames (headers : List (Bytes × Bytes)) : List Bytes :=
  sortBytes (headers.map fun h => h.1.map asciiLower)

/-- The projection of a transport. -/
def project : Transport → Projection
  | .stdio command args env cwd => .stdio command cwd args.length (sortBytes (env.map Prod.fst))
  | .http url headers => .http (urlProj url) (headerNames headers)
  | .sse url headers => .sse (urlProj url) (headerNames headers)

/-- A count, then each name framed. -/
def encNames (names : List Bytes) : Bytes :=
  be64 names.length ++ (names.map frame).flatten

/-- One query-parameter name behind its tag. -/
def encParam : Option Bytes → Bytes
  | some name => 0 :: frame name
  | none => [1]

/-- The URL contribution. -/
def encUrl : Option UrlProj → Bytes
  | some u =>
    0 :: frame u.canonical ++ be64 u.query.length ++ (u.query.map encParam).flatten ++
      [if u.userinfo then 1 else 0]
  | none => [1]

/-- The preimage of a projection. -/
def encProjection : Projection → Bytes
  | .stdio command cwd argCount envNames =>
    frame (lit "mcp-execution:config-fingerprint:v1") ++ frame (lit "stdio") ++ frame command ++
      (match cwd with | some path => 1 :: frame path | none => [0]) ++ be64 argCount ++
      encNames envNames
  | .http url names =>
    frame (lit "mcp-execution:config-fingerprint:v1") ++ frame (lit "http") ++ encUrl url ++
      encNames names
  | .sse url names =>
    frame (lit "mcp-execution:config-fingerprint:v1") ++ frame (lit "sse") ++ encUrl url ++
      encNames names

/-- The bytes `ConfigFingerprint::compute` hashes. -/
def fingerprintPreimage (t : Transport) : Bytes :=
  encProjection (project t)

/-- `ConfigFingerprint::compute`, before hex encoding. -/
def fingerprint (H : Bytes → Bytes) (t : Transport) : Bytes :=
  H (fingerprintPreimage t)

/-- The lengths a Rust value of this type has. -/
def Transport.wf : Transport → Bool
  | .stdio command args env cwd =>
    decide (Fits command.length) && decide (Fits args.length) && decide (Fits env.length) &&
      env.all (fun e => decide (Fits e.1.length)) &&
      (match cwd with | some p => decide (Fits p.length) | none => true)
  | .http url headers =>
    decide (Fits url.length) && decide (Fits headers.length) &&
      headers.all (fun h => decide (Fits h.1.length))
  | .sse url headers =>
    decide (Fits url.length) && decide (Fits headers.length) &&
      headers.all (fun h => decide (Fits h.1.length))

end McpExec.Model
