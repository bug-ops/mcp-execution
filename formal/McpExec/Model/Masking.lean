import McpExec.Model.Definition
import McpExec.Model.Url

/-! `masking.rs`: which parts of an argument, environment value or URL are credentials (ADR-786,
section 5). Texts are the bytes of a Rust `str`. Every delimiter is ASCII or one of the UTF-8
sequences of `White_Space`, so reading by bytes finds what reading by characters finds. -/

namespace McpExec.Model

/-! White space. -/

/-- The length of the `White_Space` character that `s` starts with, 0 for none. -/
def spaceAt : Bytes → Nat
  | 9 :: _ | 10 :: _ | 11 :: _ | 12 :: _ | 13 :: _ | 32 :: _ => 1
  | 194 :: 133 :: _ | 194 :: 160 :: _ => 2
  | 225 :: 154 :: 128 :: _ => 3
  | 226 :: 128 :: c :: _ => if (128 ≤ c && c ≤ 138) || c == 168 || c == 169 || c == 175 then 3 else 0
  | 226 :: 129 :: 159 :: _ => 3
  | 227 :: 128 :: 128 :: _ => 3
  | _ => 0

/-- `str::trim_start`; `skip` counts the bytes left of the space being dropped. -/
def trimStart : Nat → Bytes → Bytes
  | _, [] => []
  | skip + 1, _ :: rest => trimStart skip rest
  | 0, c :: rest =>
    match spaceAt (c :: rest) with
    | 0 => c :: rest
    | n + 1 => trimStart n rest

/-- The length of `s` without its trailing white space, `pos` bytes being already read. -/
def textEnd : Nat → Nat → Nat → Bytes → Nat
  | _, _, last, [] => last
  | skip + 1, pos, last, _ :: rest => textEnd skip (pos + 1) last rest
  | 0, pos, last, c :: rest =>
    match spaceAt (c :: rest) with
    | 0 => textEnd 0 (pos + 1) (pos + 1) rest
    | n + 1 => textEnd n (pos + 1) last rest

/-- `str::trim`. -/
def trim (s : Bytes) : Bytes :=
  let start := trimStart 0 s
  start.take (textEnd 0 0 0 start)

/-- `value.contains(char::is_whitespace)`. -/
def hasSpace : Bytes → Bool
  | [] => false
  | c :: rest => spaceAt (c :: rest) != 0 || hasSpace rest

/-- The non-empty stretches without white space, each with its offset; `run` is reversed. -/
def spaceRuns : Nat → Nat → Bytes → Bytes → List (Nat × Bytes)
  | _, pos, run, [] => if run.isEmpty then [] else [(pos - run.length, run.reverse)]
  | skip + 1, pos, run, _ :: rest => spaceRuns skip (pos + 1) run rest
  | 0, pos, run, c :: rest =>
    match spaceAt (c :: rest) with
    | 0 => spaceRuns 0 (pos + 1) (c :: run) rest
    | n + 1 =>
      (if run.isEmpty then [] else [(pos - run.length, run.reverse)]) ++ spaceRuns n (pos + 1) [] rest

/-! Credential names (section 5.1). -/

def credentialWords : List Bytes :=
  ["TOKEN", "TOKENS", "KEY", "KEYS", "SECRET", "SECRETS", "PASS", "PASSWORD", "PASSWD",
    "PASSPHRASE", "PWD", "PAT", "JWT", "AUTH", "AUTHORIZATION", "BEARER", "CREDENTIAL",
    "CREDENTIALS", "CREDS", "COOKIE", "SESSION", "DSN", "SIG", "SIGNATURE"].map lit

def credentialSuffixes : List Bytes :=
  ["TOKEN", "SECRET", "PASSWORD", "APIKEY", "ACCESSKEY"].map lit

def negatingPrefixes : List Bytes :=
  ["--no-", "--skip-", "--disable-", "--without-"].map lit

/-- `u8::is_ascii_lowercase`. -/
def isLower (c : UInt8) : Bool :=
  97 ≤ c && c ≤ 122

/-- `u8::is_ascii_uppercase`. -/
def isUpper (c : UInt8) : Bool :=
  65 ≤ c && c ≤ 90

/-- `eq_ignore_ascii_case`. -/
def eqNoCase (a b : Bytes) : Bool :=
  a.map asciiLower == b.map asciiLower

/-- The word read so far, which `run` holds reversed. -/
def flushWord (run : Bytes) : List Bytes :=
  if run.isEmpty then [] else [run.reverse]

/-- `name_words`: split at non-alphanumeric bytes and between a lower and an upper case letter. -/
def nameWords : Bytes → Bytes → List Bytes
  | run, [] => flushWord run
  | run, c :: rest =>
    if !isAlnum c then flushWord run ++ nameWords [] rest
    else
      match run with
      | p :: _ =>
        if isLower p && isUpper c then run.reverse :: nameWords [c] rest
        else nameWords (c :: run) rest
      | [] => nameWords [c] rest

def isCredentialWord (word : Bytes) : Bool :=
  credentialWords.any (eqNoCase word) ||
    credentialSuffixes.any fun suffix =>
      decide (suffix.length ≤ word.length) && eqNoCase (word.drop (word.length - suffix.length)) suffix

def isCredentialName (name : Bytes) : Bool :=
  (nameWords [] name).any isCredentialWord

/-- `names_a_credential_value`: the last word, or the one before a last `id`. -/
def namesCredentialValue (name : Bytes) : Bool :=
  match (nameWords [] name).reverse with
  | [] => false
  | last :: earlier =>
    if eqNoCase last (lit "id") then earlier.head?.any isCredentialWord
    else isCredentialWord last

def isAssignmentNameByte (c : UInt8) : Bool :=
  isAlnum c || c == 95 || c == 46 || c == 45

def isHeaderNameByte (c : UInt8) : Bool :=
  isAlnum c || c == 95 || c == 45

def isCredentialFlag (argument : Bytes) : Bool :=
  match argument with
  | 45 :: rest =>
    !rest.isEmpty && rest.all isAssignmentNameByte && isCredentialName argument &&
      !negatingPrefixes.any fun prefix_ => eqNoCase (argument.take prefix_.length) prefix_
  | _ => false

/-- `split_name`: a non-empty leading name of `isName` bytes and what follows it. -/
def splitName (isName : UInt8 → Bool) (text : Bytes) : Option (Bytes × Bytes) :=
  let name := text.takeWhile isName
  if name.isEmpty then none else some (name, text.drop name.length)

/-! Authorities and userinfo (section 5.4, step 1). -/

/-- `starts_list_member`: `name=`, or a scheme and `://`. -/
def startsListMember (text : Bytes) : Bool :=
  (match splitName isAssignmentNameByte text with
    | some (_, 61 :: _) => true
    | _ => false) ||
    (text.head?.any isAlpha && (lit "://").isPrefixOf (text.dropWhile isSchemeByte))

/-- `authority`; `run` holds the bytes read, reversed. -/
def authorityFrom (quoted : Bool) : Bytes → Bytes → Bytes
  | run, [] => run.reverse
  | run, c :: rest =>
    if c == 47 || c == 63 || c == 35 then run.reverse
    else if (c == 44 || c == 59 || c == 124 || c == 38) && startsListMember rest then run.reverse
    else if c == 34 && !quoted then (run.dropWhile (· == 92)).reverse
    else authorityFrom quoted (c :: run) rest

def isPort : Bytes → Bool
  | [] => true
  | 58 :: digits => decide (1 ≤ digits.length) && decide (digits.length ≤ 5) && digits.all isDigit
  | _ => false

/-- `is_host_and_port`. -/
def isHostAndPort (text : Bytes) : Bool :=
  (match text with
    | 91 :: rest =>
      match rest.dropWhile (· != 93) with
      | _ :: port => isPort port
      | [] => false
    | _ => false) ||
    isPort (text.dropWhile (· != 58))

/-- Where the closing quote of a URL ends it: the same quote after `escapes` backslashes. -/
def closingQuote (quote : UInt8) (escapes : Nat) : Nat → Nat → Bytes → Option Nat
  | _, _, [] => none
  | slashes, at_, c :: rest =>
    if c == quote && slashes == escapes then some (at_ - escapes)
    else closingQuote quote escapes (if c == 92 then slashes + 1 else 0) (at_ + 1) rest

/-- `url_extent`: what the URL whose `://` is at `schemeEnd` may reach, and whether it is quoted. -/
def urlExtent (url : Bytes) (schemeEnd : Nat) : Bytes × Bool :=
  let rest := url.drop (schemeEnd + 3)
  match (url.take schemeEnd).reverse.dropWhile isSchemeByte with
  | quote :: before =>
    if quote == 34 || quote == 39 || quote == 96 then
      let escapes := (before.takeWhile (· == 92)).length
      (rest.take ((closingQuote quote escapes 0 0 rest).getD rest.length), true)
    else (rest, false)
  | [] => (rest, false)

/-- `rfind`. -/
def lastIndexOf (c : UInt8) (s : Bytes) : Option Nat :=
  (s.reverse.findIdx? (· == c)).map fun i => s.length - 1 - i

/-- A range of a text: start and end offset. -/
abbrev Span := Nat × Nat

/-- The userinfo range after the `://` at `schemeEnd`. -/
def userinfoAt (url : Bytes) (schemeEnd : Nat) : Option Span :=
  let start := schemeEnd + 3
  let (extent, quoted) := urlExtent url schemeEnd
  let server := authorityFrom quoted [] extent
  let at_ := lastIndexOf 64 server
  let host := match at_ with | some i => server.drop (i + 1) | none => server
  let end_ :=
    if isHostAndPort host then at_
    else if quoted then lastIndexOf 64 extent
    else (lastIndexOf 64 url).bind fun i => if start ≤ i then some (i - start) else none
  end_.map fun e => (start, start + e)

/-- `userinfo_ranges`: one for every `://`. -/
def userinfoSpans (url : Bytes) : List Span :=
  ((List.range url.length).filter fun i => (lit "://").isPrefixOf (url.drop i)).filterMap
    (userinfoAt url)

def webSchemes : List Bytes :=
  ["http", "https", "ws", "wss"].map lit

/-- `is_endpoint_url`: one web URL of a host and an optional port. -/
def isEndpointUrl (value : Bytes) : Bool :=
  match splitScheme value with
  | none => false
  | some (scheme, rest) =>
    let beforeQuery := value.takeWhile fun c => c != 63 && c != 35
    let server := authorityFrom true [] rest
    webSchemes.any (eqNoCase scheme) && !server.isEmpty && server.head? != some 58 &&
      isHostAndPort server && !hasSpace value &&
      !value.any (fun c => c == 59 || c == 44 || c == 124) && !beforeQuery.contains 61 &&
      (userinfoSpans value).isEmpty

/-! The URL steps (section 5.4). -/

/-- What one query segment at `offset` masks. -/
def segmentSpan (offset : Nat) (segment : Bytes) : Option Span :=
  let name := segment.takeWhile (· != 61)
  match segment.dropWhile (· != 61) with
  | _ :: value =>
    if isCredentialName name && !isEndpointUrl value then
      some (offset + segment.length - value.length, offset + segment.length)
    else none
  | [] => if segment.isEmpty then none else some (offset, offset + segment.length)

def querySpans : Nat → List Bytes → List Span
  | _, [] => []
  | offset, segment :: rest =>
    (segmentSpan offset segment).toList ++ querySpans (offset + segment.length + 1) rest

/-- `url_ranges`: `base` is the offset of `url` in the text the ranges refer to. -/
def urlSpans (url : Bytes) (base : Nat) : List Span :=
  let rest := match splitScheme url with | some (_, after) => after | none => url
  let start := url.length - rest.length
  let userinfo := (userinfoSpans url).map fun (a, b) => (base + a, base + b)
  let beforeFragment := rest.takeWhile (· != 35)
  let head := beforeFragment.takeWhile (· != 63)
  let query :=
    match beforeFragment.dropWhile (· != 63) with
    | _ :: query =>
      querySpans (base + start + head.length + 1) ((splitOn 38 query).flatMap (splitOn 63))
    | [] => []
  let fragment :=
    if beforeFragment.length < rest.length then
      [(base + start + beforeFragment.length + 1, base + url.length)]
    else []
  userinfo ++ query ++ fragment

/-! The text rules (section 5.3). -/

/-- T1: `name=` is kept. Gives the range of a credential assignment, or else the text the other
rules start on. -/
def assignments (total : Nat) (rest : Bytes) : Option Span × Bytes :=
  match _split : splitName isAssignmentNameByte rest with
  | some (name, 61 :: assigned) =>
    if isCredentialName name && !isEndpointUrl assigned then
      (some (total - assigned.length, total), rest)
    else assignments total assigned
  | _ => (none, rest)
termination_by rest.length
decreasing_by
  have shorter : assigned.length < rest.length := by
    simp only [splitName] at _split
    split at _split
    · cases _split
    · have tail := congrArg (fun r => r.map (·.2.length)) _split
      simp at tail
      omega
  exact shorter

/-- T2 and T3: the range after `name:`, when one of them applies. -/
def headerSpan (total : Nat) (rest : Bytes) : Option Span :=
  match splitName isHeaderNameByte rest with
  | some (name, 58 :: after) =>
    if !(isCredentialName name && isEndpointUrl (trim after)) &&
        (spaceAt after != 0 ||
          (isCredentialName name && !(lit "//").isPrefixOf after && !isImageReference name after))
    then some (total - after.length, total)
    else none
  | _ => none
where
  /-- Longest text read as an image tag. -/
  maxTag : Nat := 48
  /-- `is_image_reference`: `name:tail` names a container image. -/
  isImageReference (name tail : Bytes) : Bool :=
    name.head?.any (fun c => isLower c || isDigit c) && !name.any isUpper &&
      !namesCredentialValue name &&
      match tail.dropWhile (· != 47) with
      | _ :: path =>
        let port := tail.takeWhile (· != 47)
        let repository := path.takeWhile fun c => c != 58 && c != 64
        decide (1 ≤ port.length) && decide (port.length ≤ 5) && port.all isDigit &&
          !repository.isEmpty &&
          repository.all (fun c => isAssignmentNameByte c && !isUpper c || c == 47) &&
          decide (path.length - repository.length ≤ maxTag + (lit "@sha256:").length + 64)
      | [] =>
        let tag := tail.takeWhile (· != 64)
        (match tail.dropWhile (· != 64) with
          | _ :: digest => (lit "sha256:").isPrefixOf digest
          | [] => true) &&
          decide (tag.length ≤ maxTag) && tag.head?.any (fun c => isAlnum c || c == 95) &&
          tag.all isAssignmentNameByte

/-- `text_ranges`: T1 to T5. -/
def textSpans (value : Bytes) : List Span :=
  match assignments value.length value with
  | (some span, _) => [span]
  | (none, rest) =>
    match headerSpan value.length rest with
    | some span => [span]
    | none =>
      (spaceRuns 0 0 [] rest).flatMap fun (offset, url) =>
        if (splitScheme url).isSome then urlSpans url (value.length - rest.length + offset)
        else []

/-! Ranges to pieces (section 5.5). -/

/-- Adds a span that starts no earlier than the last one; `merged` is latest first. -/
def mergeSpan (merged : List Span) (span : Span) : List Span :=
  match merged with
  | (start, end_) :: earlier =>
    if span.1 ≤ end_ then (start, max end_ span.2) :: earlier else span :: merged
  | [] => [span]

/-- `merged`: spans that overlap or touch become one. -/
def mergedSpans (spans : List Span) : List Span :=
  ((sortBy (fun a b : Span => decide (a.1 ≤ b.1)) spans).foldl mergeSpan []).reverse

/-- `pieces`: kept text and one marker for each span; `from_` is the end of the last one. -/
def cutPieces (value : Bytes) : Nat → List Span → List Piece
  | from_, [] => if from_ < value.length then [.kept (value.drop from_)] else []
  | from_, (start, end_) :: rest =>
    (if from_ < start then [.kept ((value.drop from_).take (start - from_))] else []) ++
      .marker :: cutPieces value end_ rest

def textPieces (value : Bytes) : List Piece :=
  cutPieces value 0 (mergedSpans (textSpans value))

/-- `mask_argument`. -/
def maskArgument (previous : Option Bytes) (argument : Bytes) : List Piece :=
  if argument.head? != some 45 && previous.any isCredentialFlag && !isEndpointUrl argument then
    cutPieces argument 0 [(0, argument.length)]
  else textPieces argument

/-- `mask_env_value`. -/
def maskEnvValue (name value : Bytes) : List Piece :=
  if isCredentialName name && !isEndpointUrl value then cutPieces value 0 [(0, value.length)]
  else textPieces value

/-- `mask_url`. -/
def maskUrl (url : Bytes) : List Piece :=
  cutPieces url 0 (mergedSpans (urlSpans url 0))

end McpExec.Model
