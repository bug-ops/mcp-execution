import Lean.Data.Json
import McpExec.Model

open Lean McpExec.Model

/-!
JSON Lines server over the model. A request is `{"op": ..., "input": ...}`; the reply is
`{"ok": result}`, or `{"error": message}` when the request itself is malformed.

Every byte string is lowercase hex. A value is tagged: `["null"]`, `["bool",b]`, `["num",hex]`,
`["str",hex]`, `["arr",[v..]]`, `["obj",[[hex,v]..]]`. A tree is a list of nodes, inode `i` at
index `i`, `/` first: `null`, `["dir",[[hex,ino]..]]`, `["file"]`, `["link",hex]`,
`["special"]`.
-/

def hexDigit (n : UInt8) : Char :=
  Nat.digitChar n.toNat

def toHex (b : Bytes) : String :=
  String.ofList (b.flatMap fun c => [hexDigit (c / 16), hexDigit (c % 16)])

def hexValue (c : Char) : Except String UInt8 :=
  if '0' ≤ c ∧ c ≤ '9' then pure (UInt8.ofNat (c.toNat - '0'.toNat))
  else if 'a' ≤ c ∧ c ≤ 'f' then pure (UInt8.ofNat (c.toNat - 'a'.toNat + 10))
  else throw s!"not a hex digit: {c}"

def unhex : List Char → Except String Bytes
  | [] => pure []
  | [_] => throw "odd number of hex digits"
  | a :: b :: rest => do
    pure (((← hexValue a) * 16 + (← hexValue b)) :: (← unhex rest))

def bytesOfJson (json : Json) : Except String Bytes := do
  unhex (← json.getStr?).toList

def hexJson (b : Bytes) : Json :=
  Json.str (toHex b)

def listOfJson {α : Type} (f : Json → Except String α) (json : Json) : Except String (List α) := do
  (← json.getArr?).toList.mapM f

def pairOfJson {α β : Type} (f : Json → Except String α) (g : Json → Except String β)
    (json : Json) : Except String (α × β) := do
  match (← json.getArr?).toList with
  | [a, b] => pure (← f a, ← g b)
  | _ => throw s!"not a pair: {json.compress}"

def arr (items : List Json) : Json :=
  Json.arr items.toArray

def tagged (tag : String) (payload : List Json) : Json :=
  arr (Json.str tag :: payload)

def field (json : Json) (name : String) : Except String Json :=
  json.getObjVal? name

/-- Decodes a tagged value nested at most `fuel` levels. -/
def valueOfJson : Nat → Json → Except String McpExec.Model.JsonValue
  | 0, _ => throw "value nested too deeply"
  | fuel + 1, json => do
    match (← json.getArr?).toList with
    | [.str "null"] => pure .null
    | [.str "bool", b] => .bool <$> b.getBool?
    | [.str "num", text] => .num <$> bytesOfJson text
    | [.str "str", s] => .str <$> bytesOfJson s
    | [.str "arr", items] => .arr <$> listOfJson (valueOfJson fuel) items
    | [.str "obj", members] =>
      .obj <$> listOfJson (pairOfJson bytesOfJson (valueOfJson fuel)) members
    | _ => throw s!"not a tagged value: {json.compress}"

def valueFuel : Nat := 200

def optionOfJson {α : Type} (f : Json → Except String α) : Json → Except String (Option α)
  | .null => pure none
  | json => some <$> f json

def hintOfJson (json : Json) : Except String Hint := do
  match ← json.getNat? with
  | 0 => pure .notStated
  | 1 => pure .statedFalse
  | 2 => pure .statedTrue
  | n => throw s!"not a hint: {n}"

def annotationsOfJson (json : Json) : Except String Annotations := do
  match ← listOfJson hintOfJson (← field json "hints") with
  | [r, d, i, o] =>
    pure ⟨← optionOfJson bytesOfJson (← field json "title"), ⟨r, d, i, o⟩⟩
  | _ => throw "four hints expected"

def toolOfJson (json : Json) : Except String Tool := do
  pure ⟨← bytesOfJson (← field json "name"), ← bytesOfJson (← field json "description"),
    ← valueOfJson valueFuel (← field json "input"),
    ← optionOfJson (valueOfJson valueFuel) (← field json "output"),
    ← optionOfJson annotationsOfJson (← field json "annotations")⟩

def transportOfJson (json : Json) : Except String Transport := do
  let entries := listOfJson (pairOfJson bytesOfJson bytesOfJson)
  match ← (← field json "kind").getStr? with
  | "stdio" =>
    pure (.stdio (← bytesOfJson (← field json "command"))
      (← listOfJson bytesOfJson (← field json "args")) (← entries (← field json "env"))
      (← optionOfJson bytesOfJson (← field json "cwd")))
  | "http" => pure (.http (← bytesOfJson (← field json "url")) (← entries (← field json "headers")))
  | "sse" => pure (.sse (← bytesOfJson (← field json "url")) (← entries (← field json "headers")))
  | other => throw s!"unknown transport: {other}"

def urlToJson : Option UrlProj → Json
  | none => Json.null
  | some u => Json.mkObj [("canonical", hexJson u.canonical),
      ("query", arr (u.query.map fun | some n => hexJson n | none => Json.null)),
      ("userinfo", Json.bool u.userinfo)]

def projectionToJson : Projection → Json
  | .stdio command cwd argCount envNames => tagged "stdio"
      [hexJson command, (cwd.map hexJson).getD Json.null, toJson argCount,
        arr (envNames.map hexJson)]
  | .http url names => tagged "http" [urlToJson url, arr (names.map hexJson)]
  | .sse url names => tagged "sse" [urlToJson url, arr (names.map hexJson)]

def nodeOfJson (json : Json) : Except String (Option Node) := do
  match json with
  | .null => pure none
  | _ =>
    match (← json.getArr?).toList with
    | [.str "dir", entries] =>
      let entries ← listOfJson (pairOfJson bytesOfJson (·.getNat?)) entries
      pure (some (.dir fun name => entries.lookup name))
    | [.str "file"] => pure (some .file)
    | [.str "link", target] => some <$> Node.symlink <$> bytesOfJson target
    | [.str "special"] => pure (some .special)
    | _ => throw s!"not a node: {json.compress}"

def treeOfJson (json : Json) : Except String Fs := do
  let nodes ← listOfJson nodeOfJson json
  pure ⟨fun i => (nodes[i]?).join, nodes.length⟩

def targetOfJson : Json → Except String (Option Target)
  | .null => pure none
  | json => do
    match (← json.getArr?).toList with
    | [.str "file", name] => some <$> Target.file <$> bytesOfJson name
    | [.str "dir", name] => some <$> Target.directory <$> bytesOfJson name
    | _ => throw s!"not a target: {json.compress}"

def refusalName : Refusal → String
  | .invalidSegment => "invalid_segment"
  | .segmentIsSymlink => "segment_is_symlink"
  | .escape => "escape"
  | .notADirectory => "not_a_directory"
  | .wrongTargetKind => "wrong_target_kind"
  | .createDir => "create_dir"
  | .io => "io"

def pathJson (names : List McpExec.Model.Name) : Json :=
  arr (names.map hexJson)

/-- The names leading to the new directory `target`, found from `/` through directory entries
that the run made or that the input tree listed. -/
def findPath (fs : Fs) (names : List (Ino × McpExec.Model.Name)) (target : Ino) :
    Nat → Ino → Option (List McpExec.Model.Name)
  | 0, _ => none
  | fuel + 1, at_ =>
    if at_ == target then some []
    else
      names.findSome? fun (d, name) =>
        if d == at_ then
          (fs.lookup d name).bind fun c =>
            if fs.isDir c then (findPath fs names target fuel c).map (name :: ·) else none
        else none

def entryNames (json : Json) : Except String (List (Ino × McpExec.Model.Name)) := do
  let nodes := (← json.getArr?).toList
  let perNode ← nodes.zipIdx.mapM fun (node, i) => do
    match node with
    | .null => pure []
    | _ =>
      match (← node.getArr?).toList with
      | [.str "dir", entries] =>
        let entries ← listOfJson (pairOfJson bytesOfJson (·.getNat?)) entries
        pure (entries.map fun (name, _) => (i, name))
      | _ => pure []
  pure perNode.flatten

def runResolve (input : Json) : Except String Json := do
  let treeJson ← field input "nodes"
  let fs ← treeOfJson treeJson
  let base ← listOfJson bytesOfJson (← field input "base")
  let segment ← bytesOfJson (← field input "segment")
  let rel ← bytesOfJson (← field input "rel")
  let target ← targetOfJson (← field input "target")
  let hops ← (← field input "hops").getNat?
  let some baseIno := fs.chain rootIno base | throw "base is not a directory of the tree"
  let answer (h : Nat) : Json × World :=
    let (result, world) := runWalk quiet h fs baseIno base segment rel target
    (match result with
      | .ok out => tagged "ok" [pathJson out.path]
      | .error e => tagged "err" [Json.str (refusalName e)], world)
  let (result, world) := answer hops
  let used := (List.range (hops + 1)).find? fun h => (answer h).1.compress == result.compress
  let made := world.log.reverse.filterMap fun s =>
    match s.call with
    | .mkdirat d name (some i) => some (d, name, i)
    | _ => none
  let names := (← entryNames treeJson) ++ made.map fun (d, name, _) => (d, name)
  let created := made.map fun (_, _, i) =>
    match findPath world.fs names i (world.fs.next + 1) rootIno with
    | some path => pathJson path
    | none => Json.null
  pure (Json.mkObj [("result", result), ("created", arr created),
    ("hops_used", toJson (used.getD hops))])

def openWriteErrno : Errno → String
  | .noent => "noent"
  | .notdir => "notdir"
  | .isdir => "isdir"
  | .loop => "loop"
  | .exist => "exist"

def dispatch (op : String) (input : Json) : Except String Json := do
  match op with
  | "preimage_value" => pure (hexJson (enc (← valueOfJson valueFuel input)))
  | "tool_entry_preimage" => pure (hexJson (entryPreimage (← toolOfJson input)))
  | "tool_digest_preimage" => pure (hexJson (digestPreimage (← listOfJson bytesOfJson input)))
  | "fingerprint_projection" =>
    let transport ← transportOfJson input
    pure (Json.mkObj [("preimage", hexJson (fingerprintPreimage transport)),
      ("projection", projectionToJson (project transport))])
  | "env_name" =>
    pure (Json.str (match envVerdict (← bytesOfJson input) with
      | .ok => "ok"
      | .badCharset => "bad_charset"
      | .forbiddenName => "forbidden_name"
      | .forbiddenPrefix => "forbidden_prefix"))
  | "forbidden_env_names" =>
    pure (Json.mkObj [("names", arr (forbiddenEnvNames.map hexJson)),
      ("prefix", hexJson forbiddenEnvPrefix)])
  | "relative_target" =>
    pure (match relativeTarget (← bytesOfJson input) with
      | .ok (dirs, name) => tagged "ok"
          [pathJson (dirs.filterMap fun | .normal n => some n | _ => none), hexJson name]
      | .error e => tagged "err" [Json.str (refusal e)])
  | "relative_subpath" =>
    pure (match relativeSubpath (← bytesOfJson input) with
      | .ok path => tagged "ok" [hexJson path]
      | .error e => tagged "err" [Json.str (refusal e)])
  | "script_file_name" =>
    let name ← bytesOfJson input
    pure (if validRecipeName name then tagged "ok" [hexJson (scriptFileName name)]
      else tagged "err" [Json.str "invalid_name"])
  | "resolve" => runResolve input
  | "open_write" =>
    let fs ← treeOfJson (← field input "nodes")
    let path ← listOfJson bytesOfJson (← field input "path")
    let hops ← (← field input "hops").getNat?
    pure (match openWrite fs hops path with
      | .ok (landing, _) => tagged "ok" [pathJson landing.dirs, hexJson landing.name]
      | .error e => tagged "err" [Json.str (openWriteErrno e)])
  | other => throw s!"unknown op: {other}"
where
  refusal : PathRefusal → String
    | .absolute => "absolute"
    | .tilde => "tilde"
    | .parent => "parent"
    | .noFileName => "no_file_name"

def respond (line : String) : Json :=
  let result : Except String Json := do
    let request ← Json.parse line
    dispatch (← (← field request "op").getStr?) (← field request "input")
  match result with
  | .ok value => Json.mkObj [("ok", value)]
  | .error message => Json.mkObj [("error", Json.str message)]

-- `partial`: it reads until the input ends, which gives no termination measure.
partial def serve (stdin stdout : IO.FS.Stream) : IO Unit := do
  let line ← stdin.getLine
  if line.isEmpty then return
  stdout.putStrLn (respond line).compress
  stdout.flush
  serve stdin stdout

def main : IO Unit := do
  serve (← IO.getStdin) (← IO.getStdout)
