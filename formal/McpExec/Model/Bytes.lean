/-! Byte strings and the few list operations the Rust code relies on. -/

namespace McpExec.Model

/-- The bytes of a Rust `str` or `OsStr`. -/
abbrev Bytes := List UInt8

/-- The UTF-8 bytes of a literal. -/
def lit (s : String) : Bytes :=
  s.toList.flatMap String.utf8EncodeChar

/-- Byte-lexicographic order, the `Ord` of `str` and `[u8]`. -/
def bytesLe : Bytes → Bytes → Bool
  | [], _ => true
  | _ :: _, [] => false
  | a :: as, b :: bs => a < b || (a == b && bytesLe as bs)

/-- Inserts into a sorted list. -/
def insertBy {α : Type} (le : α → α → Bool) (x : α) : List α → List α
  | [] => [x]
  | y :: ys => if le x y then x :: y :: ys else y :: insertBy le x ys

/-- `sort_unstable`: the order is total on the keys compared, so stability does not matter. -/
def sortBy {α : Type} (le : α → α → Bool) : List α → List α
  | [] => []
  | x :: xs => insertBy le x (sortBy le xs)

/-- Sorted byte strings. -/
def sortBytes (l : List Bytes) : List Bytes :=
  sortBy bytesLe l

/-- `u8::to_ascii_lowercase`. -/
def asciiLower (c : UInt8) : UInt8 :=
  if 65 ≤ c ∧ c ≤ 90 then c + 32 else c

/-- `u8::to_ascii_uppercase`. -/
def asciiUpper (c : UInt8) : UInt8 :=
  if 97 ≤ c ∧ c ≤ 122 then c - 32 else c

/-- `u8::is_ascii_alphabetic`. -/
def isAlpha (c : UInt8) : Bool :=
  (65 ≤ c && c ≤ 90) || (97 ≤ c && c ≤ 122)

/-- `u8::is_ascii_digit`. -/
def isDigit (c : UInt8) : Bool :=
  48 ≤ c && c ≤ 57

/-- `u8::is_ascii_alphanumeric`. -/
def isAlnum (c : UInt8) : Bool :=
  isAlpha c || isDigit c

/-- `str::split` on one ASCII byte: always at least one piece. -/
def splitOn (sep : UInt8) : Bytes → List Bytes
  | [] => [[]]
  | c :: rest =>
    match splitOn sep rest with
    | [] => [[]]
    | piece :: pieces => if c == sep then [] :: piece :: pieces else (c :: piece) :: pieces

end McpExec.Model
