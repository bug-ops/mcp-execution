import McpExec.Model.Preimage

/-! `serde_json::Value` and `hash_value_into`. -/

namespace McpExec.Model

/-- A JSON value. A number is its `to_string()` text. -/
inductive JsonValue where
  | null
  | bool (b : Bool)
  | num (text : Bytes)
  | str (s : Bytes)
  | arr (items : List JsonValue)
  | obj (members : List (Bytes × JsonValue))
  deriving Inhabited

/-- Members in the byte order of their keys. -/
def sortMembers {α : Type} (l : List (Bytes × α)) : List (Bytes × α) :=
  sortBy (fun a b => bytesLe a.1 b.1) l

/-- Concatenates encoded members, each key framed. -/
def joinMembers : List (Bytes × Bytes) → Bytes
  | [] => []
  | (k, v) :: rest => frame k ++ v ++ joinMembers rest

mutual

/-- The preimage bytes `hash_value_into` writes. -/
def enc : JsonValue → Bytes
  | .null => [0]
  | .bool b => [1, if b then 1 else 0]
  | .num text => 2 :: frame text
  | .str s => 3 :: frame s
  | .arr items => 4 :: be64 items.length ++ encItems items
  | .obj members => 5 :: be64 members.length ++ joinMembers (sortMembers (encMembers members))

/-- The items of an array, in order. -/
def encItems : List JsonValue → Bytes
  | [] => []
  | v :: rest => enc v ++ encItems rest

/-- Every member value encoded, keys kept. -/
def encMembers : List (Bytes × JsonValue) → List (Bytes × Bytes)
  | [] => []
  | (k, v) :: rest => (k, enc v) :: encMembers rest

end

mutual

/-- The value with every object's members in key order. -/
def canon : JsonValue → JsonValue
  | .null => .null
  | .bool b => .bool b
  | .num text => .num text
  | .str s => .str s
  | .arr items => .arr (canonItems items)
  | .obj members => .obj (sortMembers (canonMembers members))

/-- `canon` of every item. -/
def canonItems : List JsonValue → List JsonValue
  | [] => []
  | v :: rest => canon v :: canonItems rest

/-- `canon` of every member value. -/
def canonMembers : List (Bytes × JsonValue) → List (Bytes × JsonValue)
  | [] => []
  | (k, v) :: rest => (k, canon v) :: canonMembers rest

end

mutual

/-- What a `serde_json::Value` guarantees: unique keys, lengths that fit `u64`. -/
def JsonValue.wf : JsonValue → Bool
  | .null => true
  | .bool _ => true
  | .num text => decide (Fits text.length)
  | .str s => decide (Fits s.length)
  | .arr items => decide (Fits items.length) && JsonValue.wfItems items
  | .obj members =>
    decide (Fits members.length) && decide (members.map Prod.fst).Nodup && JsonValue.wfMembers members

/-- Every item is well formed. -/
def JsonValue.wfItems : List JsonValue → Bool
  | [] => true
  | v :: rest => JsonValue.wf v && JsonValue.wfItems rest

/-- Every member is well formed. -/
def JsonValue.wfMembers : List (Bytes × JsonValue) → Bool
  | [] => true
  | (k, v) :: rest => decide (Fits k.length) && JsonValue.wf v && JsonValue.wfMembers rest

end

end McpExec.Model
