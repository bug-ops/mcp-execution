import McpExec.Model.Bytes

/-! `command::validate_env_name`. -/

namespace McpExec.Model

/-- `FORBIDDEN_ENV_NAMES`. -/
def forbiddenEnvNames : List Bytes :=
  ["LD_PRELOAD", "LD_LIBRARY_PATH", "LD_AUDIT", "DYLD_INSERT_LIBRARIES", "DYLD_LIBRARY_PATH",
    "DYLD_FRAMEWORK_PATH", "PATH", "NODE_OPTIONS", "BASH_ENV", "PYTHONPATH", "PYTHONSTARTUP",
    "RUBYOPT", "PERL5OPT", "JAVA_TOOL_OPTIONS"].map lit

/-- `FORBIDDEN_ENV_PREFIX`. -/
def forbiddenEnvPrefix : Bytes :=
  lit "DYLD_"

/-- A letter or `_`, then letters, digits and `_`. -/
def envCharset : Bytes → Bool
  | [] => false
  | first :: rest => (isAlpha first || first == 95) && rest.all fun c => isAlnum c || c == 95

/-- The outcome of the name check, in the order the code tests. -/
inductive EnvVerdict where
  | ok
  | badCharset
  | forbiddenName
  | forbiddenPrefix
  deriving DecidableEq, Repr

/-- `validate_env_name`. -/
def envVerdict (name : Bytes) : EnvVerdict :=
  if !envCharset name then .badCharset
  else if forbiddenEnvNames.any fun f => name.map asciiUpper == f.map asciiUpper then .forbiddenName
  else if (name.take forbiddenEnvPrefix.length).map asciiUpper == forbiddenEnvPrefix then
    .forbiddenPrefix
  else .ok

end McpExec.Model
