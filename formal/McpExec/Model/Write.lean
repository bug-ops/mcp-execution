import McpExec.Model.Fs

/-! `open_confined_write` on Unix: `O_WRONLY | O_CREAT | O_TRUNC | O_NOFOLLOW` on a path. -/

namespace McpExec.Model

/-- Where an open for writing ended up. `dirs` are the link-free names of `dir`. -/
structure Landing where
  dirs : List Name
  dir : Ino
  name : Name
  ino : Ino
  deriving DecidableEq, Repr

/-- One open of the absolute path `path`: the kernel resolves the parent, following links, and
refuses a link as the last name. -/
def openWrite (fs : Fs) (hops : Nat) (path : List Name) : Except Errno (Landing × Fs) :=
  match path.getLast? with
  | none => .error .isdir
  | some name =>
    match canonicalize fs hops (path.dropLast.map Component.normal) with
    | .error e => .error e
    | .ok (dirs, d) =>
      match fs.nodes d with
      | some (.dir entries) =>
        match entries name with
        | none => .ok (⟨dirs, d, name, fs.next⟩, fs.create d entries name .file)
        | some i =>
          match fs.nodes i with
          | some (.symlink _) => .error .loop
          | some (.dir _) => .error .isdir
          | some _ => .ok (⟨dirs, d, name, i⟩, fs)
          | none => .error .noent
      | _ => .error .notdir

end McpExec.Model
