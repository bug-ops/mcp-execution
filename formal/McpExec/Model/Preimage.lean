import McpExec.Model.Bytes

/-! The `Preimage` length framing of `provenance.rs`. -/

namespace McpExec.Model

/-- `u64::to_be_bytes`, of the value modulo `2^64`. -/
def be64 (n : Nat) : Bytes :=
  [UInt8.ofNat (n >>> 56), UInt8.ofNat (n >>> 48), UInt8.ofNat (n >>> 40), UInt8.ofNat (n >>> 32),
   UInt8.ofNat (n >>> 24), UInt8.ofNat (n >>> 16), UInt8.ofNat (n >>> 8), UInt8.ofNat n]

/-- `Preimage::bytes` and `Preimage::str`: length, then the bytes. -/
def frame (b : Bytes) : Bytes :=
  be64 b.length ++ b

/-- A length that `u64` represents. -/
def Fits (n : Nat) : Prop :=
  n < 2 ^ 64

instance (n : Nat) : Decidable (Fits n) :=
  inferInstanceAs (Decidable (n < 2 ^ 64))

end McpExec.Model
