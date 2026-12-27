import McpExec.Model.Bytes

/-! `redact::split_url` and the query-parameter names of `provenance.rs`. -/

namespace McpExec.Model

/-- The bytes before and after the first `://`. -/
def splitScheme : Bytes → Option (Bytes × Bytes)
  | [] => none
  | c :: rest =>
    match c :: rest with
    | 58 :: 47 :: 47 :: after => some ([], after)
    | _ => (splitScheme rest).map fun (s, r) => (c :: s, r)

/-- `is_scheme_char`. -/
def isSchemeByte (c : UInt8) : Bool :=
  isAlnum c || c == 43 || c == 45 || c == 46

/-- What `split_url` hands to the fingerprint; `query` is `none` for no or a fragment tail. -/
structure UrlParts where
  scheme : Bytes
  userinfo : Bool
  authority : Bytes
  path : Bytes
  query : Option Bytes
  deriving DecidableEq, Repr

/-- `split_url`. -/
def splitUrl (url : Bytes) : Option UrlParts :=
  match splitScheme url with
  | none => none
  | some (scheme, rest) =>
    if scheme.isEmpty || !scheme.all isSchemeByte then none
    else
      let terminator := fun c : UInt8 => c != 47 && c != 63 && c != 35
      let authority := rest.takeWhile terminator
      let remainder := rest.dropWhile terminator
      if remainder.contains 64 then none
      else
        let host := (authority.reverse.takeWhile (· != 64)).reverse
        let notMark := fun c : UInt8 => c != 63 && c != 35
        let path := remainder.takeWhile notMark
        let query :=
          match remainder.dropWhile notMark with
          | 63 :: tail => some tail
          | _ => none
        some ⟨scheme, authority.contains 64, host, path, query⟩

/-- `QueryParamName`: `none` is `Bare`, which sorts first. -/
def paramLe : Option Bytes → Option Bytes → Bool
  | none, _ => true
  | some _, none => false
  | some a, some b => bytesLe a b

/-- Removes adjacent duplicates, as `Vec::dedup`. -/
def dedup {α : Type} [BEq α] : List α → List α
  | [] => []
  | [x] => [x]
  | x :: y :: rest => if x == y then dedup (y :: rest) else x :: dedup (y :: rest)

/-- `parse_query_param_names`. -/
def queryNames (query : Bytes) : List (Option Bytes) :=
  let segments := (splitOn 38 (query.takeWhile (· != 35))).filter (!·.isEmpty)
  let names := segments.map fun s =>
    if s.contains 61 then some (s.takeWhile (· != 61)) else none
  dedup (sortBy paramLe names)

end McpExec.Model
