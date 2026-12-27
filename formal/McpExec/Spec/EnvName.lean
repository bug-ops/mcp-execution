import McpExec.Model.EnvName

/-! Statement ENV-001: which environment variable names `validate_env_name` accepts. -/

namespace McpExec.Spec

open McpExec.Model

/-- ENV-001: the verdict depends only on the ASCII-uppercased name. -/
def envVerdictIgnoresCase : Prop :=
  ∀ a b : Bytes, a.map asciiUpper = b.map asciiUpper → envVerdict a = envVerdict b

/-- ENV-001: a name is accepted exactly when it is an identifier, is no listed name in any case,
and does not start with `DYLD_` in any case. -/
def envAcceptedExactly : Prop :=
  ∀ name : Bytes, envVerdict name = .ok ↔
    envCharset name = true ∧ name.map asciiUpper ∉ forbiddenEnvNames ∧
      ¬ forbiddenEnvPrefix <+: name.map asciiUpper

/-- ENV-001 is not vacuous: names that differ in case, a rejected one and an accepted one. -/
theorem envName_witness :
    [112, 97, 116, 104].map asciiUpper = [80, 65, 84, 72].map asciiUpper ∧
      envVerdict [80, 65, 84, 72] = .forbiddenName ∧ envVerdict [72, 79, 77, 69] = .ok := by
  decide +kernel

end McpExec.Spec
