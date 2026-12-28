import McpExec.Model.Path

/-! The pre-checks callers run before `resolve_confined_dir` and `resolve_confined_file`. -/

namespace McpExec.Model

/-- Why a caller refused a path. -/
inductive PathRefusal where
  | absolute
  | tilde
  | parent
  | noFileName
  deriving DecidableEq, Repr

/-- `mcp-skill`'s `relative_target`, then the split into `parent()` and `file_name()`. -/
def relativeTarget (raw : Bytes) : Except PathRefusal (List Component × Name) :=
  let cs := components raw
  if isAbsolute raw then .error .absolute
  else if cs.contains (.normal [126]) then .error .tilde
  else if cs.contains .parentDir then .error .parent
  else
    match cs.getLast? with
    | some (.normal name) => .ok (cs.dropLast, name)
    | _ => .error .noFileName

/-- `mcp-server`'s `relative_subpath` for a supplied path. -/
def relativeSubpath (raw : Bytes) : Except PathRefusal Bytes :=
  if isAbsolute raw then .error .absolute
  else if (components raw).contains .parentDir then .error .parent
  else .ok raw

/-- `is_reserved_device_name`. -/
def reservedDeviceName (name : Bytes) : Bool :=
  match name.map asciiLower with
  | [a, b, c] => [[99, 111, 110], [112, 114, 110], [97, 117, 120], [110, 117, 108]].contains [a, b, c]
  | [a, b, c, d] => isDigit d && ([[99, 111, 109], [108, 112, 116]].contains [a, b, c])
  | _ => false

/-- `RecipeName::new`. -/
def validRecipeName (name : Bytes) : Bool :=
  !name.isEmpty && decide (name.length ≤ 64) && name.head? != some 45 &&
    !reservedDeviceName name &&
    name.all fun c => (97 ≤ c && c ≤ 122) || isDigit c || c == 45

/-- `file_name_of`. -/
def scriptFileName (name : Bytes) : Bytes :=
  name ++ [46, 116, 115]

end McpExec.Model
