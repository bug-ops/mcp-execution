import McpExec.Model.Bytes

/-! `std::path::Component` on Unix. -/

namespace McpExec.Model

/-- One file name. -/
abbrev Name := Bytes

/-- `std::path::Component`; Unix has no prefix. -/
inductive Component where
  | rootDir
  | curDir
  | parentDir
  | normal (name : Name)
  deriving DecidableEq, Repr

/-- The path starts with `/`. -/
def isAbsolute (raw : Bytes) : Bool :=
  raw.head? == some 47

/-- The component of one non-empty piece that is not a leading `.`. -/
def pieceComponent (piece : Bytes) : Option Component :=
  if piece == [46] then none
  else if piece == [46, 46] then some .parentDir
  else some (.normal piece)

/-- `Path::components`: repeated and trailing separators vanish, `.` stays only in front. -/
def components (raw : Bytes) : List Component :=
  let pieces := (splitOn 47 raw).filter (!·.isEmpty)
  if isAbsolute raw then .rootDir :: pieces.filterMap pieceComponent
  else
    match pieces with
    | [46] :: rest => .curDir :: rest.filterMap pieceComponent
    | _ => pieces.filterMap pieceComponent

/-- A name that is its own single `Normal` component: no separator, not `.` or `..`. -/
def SimpleName (name : Bytes) : Prop :=
  name ≠ [] ∧ (47 : UInt8) ∉ name ∧ name ≠ [46] ∧ name ≠ [46, 46]

instance (name : Bytes) : Decidable (SimpleName name) :=
  inferInstanceAs (Decidable (_ ∧ _ ∧ _ ∧ _))

/-- `EntryName`: the name of exactly one child. An unaccepted name is not a value of the type. -/
abbrev EntryName := { name : Bytes // SimpleName name }

/-- `validate_path_segment`: exactly one `Normal` component. -/
def validSegment (segment : Bytes) : Option Name :=
  match components segment with
  | [.normal name] => some name
  | _ => none

end McpExec.Model
