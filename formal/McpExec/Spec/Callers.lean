import McpExec.Model.Callers

/-! Statement CONF-002: the callers' pre-checks establish what CONF-001 assumes. -/

namespace McpExec.Spec

open McpExec.Model

/-- No component leaves the directory the path is joined to. -/
def Descends (cs : List Component) : Prop :=
  ∀ c ∈ cs, c ≠ .parentDir ∧ c ≠ .rootDir

/-- CONF-002: an accepted `output_path` yields a simple file name and descending directories. -/
def relativeTargetSimple : Prop :=
  ∀ (raw : Bytes) (dirs : List Component) (name : Name),
    relativeTarget raw = .ok (dirs, name) → SimpleName name ∧ Descends dirs

/-- CONF-002: an accepted recipe name yields a simple file name. -/
def scriptFileNameSimple : Prop :=
  ∀ name : Bytes, validRecipeName name = true → SimpleName (scriptFileName name)

/-- CONF-002: an accepted `base_dir` has no `..` and no root. -/
def relativeSubpathDescends : Prop :=
  ∀ raw path : Bytes, relativeSubpath raw = .ok path → Descends (components path)

/-- CONF-002 is not vacuous: each check accepts some input. -/
theorem callers_witness :
    relativeTarget [97, 47, 102] = .ok ([.normal [97]], [102]) ∧
      validRecipeName [97] = true ∧ relativeSubpath [97] = .ok [97] :=
  ⟨rfl, rfl, rfl⟩

end McpExec.Spec
